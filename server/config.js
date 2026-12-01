'use strict';
// Persistent settings stored in data/config.json (gitignored).
const fs = require('fs');
const path = require('path');
const crypto = require('crypto');

const DATA_DIR = process.env.EH_DATA_DIR || path.join(__dirname, '..', 'data');
const CONFIG_FILE = path.join(DATA_DIR, 'config.json');

const DEFAULTS = {
  secret: '',            // HMAC key for session tokens
  passwordHash: '',      // scrypt hash of the app (admin) password
  proxy: 'http://127.0.0.1:10808',
  defaultSite: 'eh',     // 'eh' | 'ex'
  remoteAccess: { enabled: false, port: 8080, tls: false },
  downloadDirectory: '',
  downloads: { enabled: true, concurrency: 3, resolution: 0, ascending: true },
  reader: { preload: 5, resolution: 0 },
  sessions: {},
  cookies: {             // EH account cookies
    ipb_member_id: '',
    ipb_pass_hash: '',
    igneous: '',
    sk: '',
  },
  username: '',
};

let config = null;

function load() {
  if (config) return config;
  let saved = {};
  try {
    saved = JSON.parse(fs.readFileSync(CONFIG_FILE, 'utf8'));
  } catch {
    // first run
  }
  config = { ...DEFAULTS, ...saved, cookies: { ...DEFAULTS.cookies, ...(saved.cookies || {}) },
    remoteAccess: { ...DEFAULTS.remoteAccess, ...saved.remoteAccess },
    downloads: { ...DEFAULTS.downloads, ...saved.downloads }, reader: { ...DEFAULTS.reader, ...saved.reader } };
  if (!config.secret) {
    config.secret = crypto.randomBytes(32).toString('hex');
    save();
  }
  return config;
}

function save(value = config) {
  fs.mkdirSync(DATA_DIR, { recursive: true });
  const tmp = CONFIG_FILE + '.tmp';
  fs.writeFileSync(tmp, JSON.stringify(value, null, 2), { mode: 0o600 });
  fs.renameSync(tmp, CONFIG_FILE);
}

function update(patch) {
  const next = { ...load(), ...patch };
  save(next);
  config = next;
  return config;
}

module.exports = { DATA_DIR, load, update };
