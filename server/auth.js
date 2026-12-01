'use strict';
// App-level password protection. The app holds an EH account, so every route is gated.
const crypto = require('crypto');
const config = require('./config');

const COOKIE = 'ehweb_session';
const SESSION_TTL = 30 * 24 * 3600 * 1000;

function hashPassword(pw) {
  const salt = crypto.randomBytes(16);
  const hash = crypto.scryptSync(pw, salt, 64);
  return `scrypt$${salt.toString('hex')}$${hash.toString('hex')}`;
}

function verifyPassword(pw, stored) {
  const [alg, saltHex, hashHex] = String(stored || '').split('$');
  if (alg !== 'scrypt' || !saltHex || !hashHex) return false;
  const hash = crypto.scryptSync(pw, Buffer.from(saltHex, 'hex'), 64);
  const expected = Buffer.from(hashHex, 'hex');
  return expected.length === hash.length && crypto.timingSafeEqual(hash, expected);
}

// Token = expiry.hmac(expiry + passwordHash). Changing the password invalidates all sessions.
function sign(value) {
  const { secret, passwordHash } = config.load();
  return crypto.createHmac('sha256', secret).update(`${value}.${passwordHash}`).digest('hex');
}

function sessionRecord(req, expires) {
  return { expires, lastSeen: Date.now(), ip: req.ip, agent: (req.get('user-agent') || '').slice(0, 240) };
}

function saveSession(id, record) {
  const now = Date.now();
  const sessions = Object.fromEntries(Object.entries(config.load().sessions).filter(([, session]) => session.expires > now));
  if (record) sessions[id] = record; else delete sessions[id];
  config.update({ sessions });
}

function readCookie(req, name) {
  const header = req.headers.cookie || '';
  for (const part of header.split(';')) {
    const i = part.indexOf('=');
    if (i > 0 && part.slice(0, i).trim() === name) {
      try { return decodeURIComponent(part.slice(i + 1).trim()); } catch { return null; }
    }
  }
  return null;
}

function startSession(req, res) {
  const old = currentSession(req);
  if (old) revokeSession(old.id);
  const id = crypto.randomUUID();
  const expires = Date.now() + SESSION_TTL;
  saveSession(id, sessionRecord(req, expires));
  const value = `${id}.${expires}`;
  const token = `${value}.${sign(value)}`;
  const secure = req.secure ? '; Secure' : '';
  res.setHeader('Set-Cookie', `${COOKIE}=${token}; Path=/; HttpOnly; SameSite=Strict; Max-Age=${SESSION_TTL / 1000}${secure}`);
}

function clearSessionCookie(res) {
  res.setHeader('Set-Cookie', `${COOKIE}=; Path=/; HttpOnly; SameSite=Strict; Max-Age=0`);
}

function currentSession(req) {
  const token = readCookie(req, COOKIE);
  const match = /^(?:([a-f0-9-]{36})\.)?(\d{13})\.([a-f0-9]{64})$/.exec(token || '');
  const now = Date.now();
  if (!match || Number(match[2]) <= now || !config.load().passwordHash) return null;
  const [, uuid, timestamp, sig] = match;
  const signed = uuid ? `${uuid}.${timestamp}` : timestamp;
  if (!crypto.timingSafeEqual(Buffer.from(sign(signed)), Buffer.from(sig))) return null;
  // Older signed cookies are registered on their first request after upgrading.
  const id = uuid || `legacy-${crypto.createHash('sha256').update(token).digest('hex')}`;
  const existing = config.load().sessions[id];
  if (existing?.revoked || (uuid && !existing)) return null;
  const record = existing || sessionRecord(req, Number(timestamp));
  if (!existing || now - record.lastSeen >= 60_000) saveSession(id, { ...record, ...sessionRecord(req, record.expires) });
  return { id, ...record };
}

function listSessions(current) {
  return Object.entries(config.load().sessions)
    .filter(([, record]) => !record.revoked && record.expires > Date.now())
    .map(([id, record]) => ({ id, ...record, current: id === current }))
    .sort((a, b) => Number(b.current) - Number(a.current) || b.lastSeen - a.lastSeen);
}

function revokeSession(id) {
  if (!/^(?:legacy-[a-f0-9]{64}|[a-f0-9-]{36})$/.test(id)) return false;
  const record = config.load().sessions[id];
  if (!record || record.revoked) return false;
  saveSession(id, id.startsWith('legacy-') ? { expires: record.expires, revoked: true } : null);
  return true;
}

function requireAuth(req, res, next) {
  req.session = currentSession(req);
  if (req.session) return next();
  res.status(401).json({ error: 'Unauthorized' });
}

// Simple per-IP throttle for password attempts
const attempts = new Map();
function throttle(req) {
  const ip = req.ip;
  const now = Date.now();
  const rec = attempts.get(ip) || { count: 0, reset: now + 15 * 60 * 1000 };
  if (now > rec.reset) { rec.count = 0; rec.reset = now + 15 * 60 * 1000; }
  rec.count++;
  attempts.set(ip, rec);
  return rec.count > 10;
}

module.exports = {
  hashPassword, verifyPassword, currentSession, requireAuth,
  startSession, clearSessionCookie, listSessions, revokeSession, throttle,
};
