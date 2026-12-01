'use strict';
// E-Hentai / ExHentai HTTP client. Handles cookies, proxy, login and API calls.
const { fetch, ProxyAgent, Agent } = require('undici');
const net = require('net');
const config = require('./config');
const parser = require('./parser');

const UA =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Safari/537.36';

const SITES = {
  eh: 'https://e-hentai.org',
  ex: 'https://exhentai.org',
};
const API_URL = { eh: 'https://api.e-hentai.org/api.php', ex: 'https://exhentai.org/api.php' };
const LOGIN_URL = 'https://forums.e-hentai.org/index.php?act=Login&CODE=01';

// Category bits used by f_cats (EhViewer: EhConfig)
const CATEGORIES = {
  misc: 1, doujinshi: 2, manga: 4, artistcg: 8, gamecg: 16,
  imageset: 32, cosplay: 64, asianporn: 128, nonh: 256, western: 512,
};

let dispatcher = null;
let dispatcherKey = null;
function getDispatcher() {
  const { proxy } = config.load();
  const key = proxy || '';
  if (dispatcher && dispatcherKey === key) return dispatcher;
  const previous = dispatcher;
  dispatcher = proxy ? new ProxyAgent(proxy) : new Agent();
  dispatcherKey = key;
  if (previous) void previous.close().catch(() => {});
  return dispatcher;
}

function siteKey(site) {
  return site === 'ex' ? 'ex' : 'eh';
}

// Cookies are only ever sent to E-Hentai owned hosts.
function isCookieHost(host) {
  return /(^|\.)e-hentai\.org$/.test(host) || /(^|\.)exhentai\.org$/.test(host);
}

function cookieHeader(extra = {}) {
  const { cookies } = config.load();
  const jar = { nw: '1', ...cookies, ...extra };
  return Object.entries(jar).filter(([, v]) => v).map(([k, v]) => `${k}=${v}`).join('; ');
}

function parseSetCookies(res) {
  const out = {};
  const list = typeof res.headers.getSetCookie === 'function' ? res.headers.getSetCookie() : [];
  for (const line of list) {
    const [pair] = line.split(';');
    const i = pair.indexOf('=');
    if (i > 0) out[pair.slice(0, i).trim()] = pair.slice(i + 1).trim();
  }
  return out;
}

async function request(url, { method = 'GET', body, headers = {}, redirect = 'follow', cookies = true, timeout = 30000 } = {}) {
  const u = new URL(url);
  const h = { 'User-Agent': UA, 'Accept-Language': 'en-US,en;q=0.9', ...headers };
  if (cookies && isCookieHost(u.hostname)) h.Cookie = cookieHeader(typeof cookies === 'object' ? cookies : {});
  return fetch(url, {
    method,
    body,
    headers: h,
    redirect,
    dispatcher: getDispatcher(),
    signal: AbortSignal.timeout(timeout),
  });
}

/**
 * Follow redirects manually (max 5 hops), carrying Set-Cookie values along the chain.
 * Needed because ExHentai redirect-loops when the account has no access.
 */
async function requestFollow(url, opts = {}) {
  const jar = {};
  let cur = url;
  for (let i = 0; i < 6; i++) {
    const extra = typeof opts.cookies === 'object' ? opts.cookies : {};
    const res = await request(cur, { ...opts, redirect: 'manual', cookies: opts.cookies === false ? false : { ...extra, ...jar } });
    Object.assign(jar, parseSetCookies(res));
    const loc = res.headers.get('location');
    if (res.status >= 300 && res.status < 400 && loc) {
      await res.body?.cancel();
      const next = new URL(loc, cur);
      if (!isCookieHost(next.hostname)) throw httpError(502, 'Unexpected redirect to ' + next.hostname);
      if (/exhentai\.org$/.test(next.hostname) && next.searchParams.get('poni') === 'no' && i > 0) {
        throw httpError(403, 'No ExHentai access: log in on the admin page with an account that has EX access.');
      }
      cur = next.toString();
      continue;
    }
    res.cookieJar = jar;
    return res;
  }
  throw httpError(403, 'Too many redirects (ExHentai access denied?)');
}

function cfBlocked(res) {
  return res.status === 403 && res.headers.get('cf-mitigated') === 'challenge';
}

async function getHtml(url, opts) {
  const res = await requestFollow(url, opts);
  if (cfBlocked(res)) throw httpError(403, 'Blocked by a Cloudflare challenge. Try another proxy node.');
  const html = await res.text();
  if (!res.ok && res.status !== 404) throw httpError(res.status, `Upstream HTTP ${res.status}`);
  checkBlocked(html, url);
  return html;
}

function httpError(status, message) {
  const e = new Error(message);
  e.status = status;
  return e;
}

function checkBlocked(html, url) {
  if (/^https:\/\/exhentai\.org/.test(url) && html.trim().length === 0) {
    throw httpError(403, 'ExHentai returned an empty page: this account has no ExHentai access (igneous cookie missing/invalid).');
  }
  if (/Your IP address has been temporarily banned/i.test(html)) {
    throw httpError(429, html.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim().slice(0, 300));
  }
  if (/This page requires you to log on/i.test(html)) {
    throw httpError(401, 'E-Hentai requires login for this page.');
  }
}

// ---------- Auth ----------

async function login(username, password) {
  const body = new URLSearchParams({
    referer: 'https://forums.e-hentai.org/index.php?',
    b: '', bt: '',
    UserName: username,
    PassWord: password,
    CookieDate: '1',
  });
  const res = await request(LOGIN_URL, {
    method: 'POST',
    body,
    headers: { 'Content-Type': 'application/x-www-form-urlencoded', Referer: 'https://forums.e-hentai.org/index.php?act=Login' },
    redirect: 'manual',
    cookies: false,
  });
  if (cfBlocked(res)) {
    await res.body?.cancel();
    throw httpError(403, 'The E-Hentai forum login is behind a Cloudflare challenge for this network/proxy. Log in with a browser and use "Cookie 登录" instead, or switch proxy nodes.');
  }
  const got = parseSetCookies(res);
  const html = await res.text();
  if (!got.ipb_member_id || !got.ipb_pass_hash) {
    let msg = 'Login failed';
    if (/captcha/i.test(html)) msg = 'Login requires a captcha. Please log in with a browser and import cookies instead.';
    else {
      const m = /<span class="postcolor">([^<]+)<\/span>/.exec(html) || /<div class="errorwrap">[\s\S]*?<p>([^<]+)<\/p>/.exec(html);
      if (m) msg = m[1].trim();
    }
    throw httpError(400, msg);
  }
  config.update({
    cookies: { ipb_member_id: got.ipb_member_id, ipb_pass_hash: got.ipb_pass_hash, igneous: '', sk: '' },
    username,
  });
  const ex = await refreshExCookies();
  return { memberId: got.ipb_member_id, ex };
}

/** Visit exhentai.org to obtain the igneous cookie (what EhViewer does after login). */
async function refreshExCookies() {
  const cfg = config.load();
  if (!cfg.cookies.ipb_member_id) return { ok: false, reason: 'not logged in' };
  let res;
  try {
    // Drop any stale igneous so the server issues a fresh one
    res = await requestFollow(SITES.ex + '/', { cookies: { igneous: '' } });
  } catch (e) {
    return { ok: false, reason: e.message };
  }
  const got = res.cookieJar;
  const body = await res.text();
  const cookies = { ...config.load().cookies };
  const valid = got.igneous && got.igneous !== 'mystery';
  if (valid) cookies.igneous = got.igneous;
  if (got.sk) cookies.sk = got.sk;
  config.update({ cookies });
  const ok = !!valid || (!!cookies.igneous && body.trim().length > 0);
  return { ok, reason: ok ? null : 'No ExHentai access for this account (igneous not issued)' };
}

function setCookies(c) {
  const cookies = {
    ipb_member_id: String(c.ipb_member_id || '').trim(),
    ipb_pass_hash: String(c.ipb_pass_hash || '').trim(),
    igneous: String(c.igneous || '').trim(),
    sk: String(c.sk || '').trim(),
  };
  for (const [k, v] of Object.entries(cookies)) {
    if (!/^[A-Za-z0-9_-]*$/.test(v)) throw httpError(400, `Invalid characters in ${k}`);
  }
  config.update({ cookies });
}

function logout() {
  config.update({ cookies: { ipb_member_id: '', ipb_pass_hash: '', igneous: '', sk: '' }, username: '' });
}

async function accountStatus() {
  const cfg = config.load();
  const loggedIn = !!(cfg.cookies.ipb_member_id && cfg.cookies.ipb_pass_hash);
  const result = { loggedIn, username: cfg.username, memberId: cfg.cookies.ipb_member_id || null, eh: null, ex: null, hasIgneous: !!cfg.cookies.igneous };
  const probe = async (site) => {
    try {
      const res = await requestFollow(SITES[site] + '/', { timeout: 15000 });
      const html = await res.text();
      if (site === 'ex' && html.trim().length === 0) return { ok: false, error: '无权限 (空白页)' };
      return { ok: res.ok, status: res.status };
    } catch (e) {
      return { ok: false, error: e.status === 403 ? '无权限' : e.cause?.code || e.message };
    }
  };
  [result.eh, result.ex] = await Promise.all([probe('eh'), probe('ex')]);
  return result;
}

// ---------- Listing ----------

function buildListUrl(site, q) {
  const base = SITES[siteKey(site)];
  const type = q.type || 'home';
  const params = new URLSearchParams();
  const advanced = type === 'home' || type === 'watched' || type === 'tag';
  const minRating = /^[2-5]$/.test(String(q.minRating)) ? q.minRating : null;
  const pageLimit = (value) => /^[1-9]\d{0,4}$/.test(String(value)) ? value : '';
  const minPages = pageLimit(q.minPages);
  const maxPages = pageLimit(q.maxPages);
  const flags = Object.entries({ torrents: 'f_sto', expunged: 'f_sh', ignoreLanguage: 'f_sfl', ignoreUploader: 'f_sfu', ignoreTags: 'f_sft' })
    .filter(([key]) => q[key] === '1');
  const hasAdvanced = minRating || minPages || maxPages || flags.length;
  let path = '/';
  if (type === 'popular') path = '/popular';
  else if (type === 'watched') path = '/watched';
  else if (type === 'favorites') {
    path = '/favorites.php';
    if (q.favcat !== undefined && q.favcat !== '' && q.favcat !== 'all') params.set('favcat', String(q.favcat));
  } else if (type === 'tag' && q.tag) {
    if (q.cats || hasAdvanced) {
      const colon = q.tag.indexOf(':');
      const prefix = colon < 0 ? 'tag:' : q.tag.slice(0, colon + 1);
      const name = q.tag.slice(colon + 1).replace(/["$]/g, '');
      params.set('f_search', `${prefix}"${name}$"`);
    } else path = '/tag/' + encodeURIComponent(q.tag).replace(/%20/g, '+');
  }
  if (q.search) params.set('f_search', q.search);
  if (advanced && q.cats) {
    // q.cats = comma separated enabled categories; f_cats is the disabled mask
    const enabled = String(q.cats).split(',').reduce((m, c) => m | (Object.hasOwn(CATEGORIES, c) ? CATEGORIES[c] : 0), 0);
    if (enabled) params.set('f_cats', String(1023 & ~enabled));
  }
  if (advanced && hasAdvanced) {
    params.set('advsearch', '1');
    for (const [, parameter] of flags) params.set(parameter, 'on');
    if (minRating) {
      params.set('f_sr', 'on');
      params.set('f_srdd', minRating);
    }
    if (minPages || maxPages) {
      params.set('f_sp', 'on');
      params.set('f_spf', minPages);
      params.set('f_spt', maxPages);
    }
  }
  if (q.next) params.set('next', String(q.next));
  if (q.prev) params.set('prev', String(q.prev));
  const qs = params.toString();
  return base + path + (qs ? '?' + qs : '');
}

/** gdata API: metadata for up to 25 galleries per request. */
async function gdata(site, items) {
  const out = [];
  for (let i = 0; i < items.length; i += 25) {
    const chunk = items.slice(i, i + 25);
    const res = await request(API_URL[siteKey(site)], {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ method: 'gdata', gidlist: chunk.map((x) => [x.gid, x.token]), namespace: 1 }),
    });
    const text = await res.text();
    let json;
    try { json = JSON.parse(text); } catch { throw httpError(502, 'Invalid API response'); }
    if (json.error) throw httpError(502, json.error);
    out.push(...(json.gmetadata || []));
  }
  return out
    .filter((g) => !g.error)
    .map((g) => ({
      gid: g.gid,
      token: g.token,
      title: decodeEntities(g.title),
      titleJpn: decodeEntities(g.title_jpn),
      category: g.category,
      thumb: g.thumb,
      uploader: g.uploader,
      posted: Number(g.posted) * 1000,
      pages: Number(g.filecount),
      rating: Number(g.rating),
      tags: g.tags || [],
      expunged: g.expunged,
    }));
}

function decodeEntities(s) {
  if (!s) return '';
  return s
    .replace(/&#(\d+);/g, (_, n) => String.fromCodePoint(Number(n)))
    .replace(/&#x([0-9a-f]+);/gi, (_, n) => String.fromCodePoint(parseInt(n, 16)))
    .replace(/&quot;/g, '"').replace(/&#039;/g, "'").replace(/&lt;/g, '<').replace(/&gt;/g, '>').replace(/&amp;/g, '&');
}

async function list(site, q) {
  const url = buildListUrl(site, q);
  const html = await getHtml(url);
  const parsed = parser.parseList(html);
  const galleries = parsed.items.length ? await gdata(site, parsed.items) : [];
  // Keep the page order
  const order = new Map(parsed.items.map((x, i) => [x.gid, i]));
  galleries.sort((a, b) => order.get(a.gid) - order.get(b.gid));
  return { galleries, next: parsed.next, prev: parsed.prev, favCats: parsed.favCats, notice: parsed.notice };
}

// ---------- Gallery / images ----------

function checkId(gid, token) {
  if (!/^\d+$/.test(String(gid)) || !/^[0-9a-f]{10}$/.test(String(token))) throw httpError(400, 'Invalid gallery id');
}

async function gallery(site, gid, token, p = 0) {
  checkId(gid, token);
  const page = Math.max(0, Number(p) || 0);
  const url = `${SITES[siteKey(site)]}/g/${gid}/${token}/?p=${page}&hc=1`;
  return parser.parseGallery(await getHtml(url));
}

async function imagePage(site, gid, ptoken, page, nl, resolution) {
  if (!/^\d+$/.test(String(gid)) || !/^[0-9a-f]{10}$/.test(String(ptoken)) || !/^\d+$/.test(String(page))) {
    throw httpError(400, 'Invalid page id');
  }
  const referer = `${SITES[siteKey(site)]}/s/${ptoken}/${gid}-${page}`;
  let url = referer;
  if (nl && /^[\w-]+$/.test(nl)) url += `?nl=${nl}`;
  const options = resolution ? { cookies: { uconfig: `xr_${resolution}` } } : undefined;
  const result = parser.parseImagePage(await getHtml(url, options));
  return { ...result, src: new URL(result.src, url).href, referer };
}

// ---------- Favorites ----------

async function favoriteInfo(site, gid, token) {
  checkId(gid, token);
  const url = `${SITES[siteKey(site)]}/gallerypopups.php?gid=${gid}&t=${token}&act=addfav`;
  return parser.parseFavPopup(await getHtml(url));
}

/** favcat: 0-9 to add/move, 'favdel' to remove. */
async function setFavorite(site, gid, token, favcat, note = '') {
  checkId(gid, token);
  if (!(favcat === 'favdel' || /^[0-9]$/.test(String(favcat)))) throw httpError(400, 'Invalid favcat');
  const url = `${SITES[siteKey(site)]}/gallerypopups.php?gid=${gid}&t=${token}&act=addfav`;
  const body = new URLSearchParams({ favcat: String(favcat), favnote: String(note).slice(0, 200), apply: 'Apply Changes', update: '1' });
  const res = await request(url, { method: 'POST', body, headers: { 'Content-Type': 'application/x-www-form-urlencoded', Referer: url } });
  const html = await res.text();
  checkBlocked(html, url);
  if (!res.ok) throw httpError(502, `Upstream HTTP ${res.status}`);
  return { ok: true };
}

// The same account-backed tag sets used by the upstream Android client.
async function myTags(site, set, changes) {
  const { ipb_member_id, ipb_pass_hash } = config.load().cookies;
  if (!ipb_member_id || !ipb_pass_hash) throw httpError(401, '请先在管理页登录 EH 账号');
  if (set !== undefined && (typeof set !== 'string' || !/^\d{1,2}$/.test(set))) throw httpError(400, '无效的标签组');
  const url = new URL('/mytags', SITES[siteKey(site)]);
  if (set) url.searchParams.set('tagset', set);
  if (!changes) return parser.parseMyTags(await getHtml(url.href));

  const body = new URLSearchParams({ usertag_target: '0', ...changes });
  const res = await request(url.href, { method: 'POST', body, redirect: 'manual',
    headers: { 'Content-Type': 'application/x-www-form-urlencoded', Referer: url.href, Origin: url.origin } });
  if (res.status >= 300 && res.status < 400 && res.headers.has('location')) {
    await res.body?.cancel();
    return parser.parseMyTags(await getHtml(url.href));
  }
  const html = await res.text();
  checkBlocked(html, url.href);
  if (!res.ok) throw httpError(res.status, `Upstream HTTP ${res.status}`);
  return parser.parseMyTags(html);
}

// ---------- Image proxy ----------

const ALLOWED_HOST_RE = /(^|\.)(ehgt\.org|e-hentai\.org|exhentai\.org|hath\.network|ehtracker\.org)$/;

function isPrivateIp(ip) {
  if (net.isIPv4(ip)) {
    const [a, b] = ip.split('.').map(Number);
    return a === 10 || a === 127 || a === 0 || (a === 169 && b === 254) || (a === 172 && b >= 16 && b <= 31) ||
      (a === 192 && b === 168) || (a === 100 && b >= 64 && b <= 127) || a >= 224;
  }
  return true; // reject all IPv6 literals for simplicity
}

function isAllowedImageUrl(raw) {
  let u;
  try { u = new URL(raw); } catch { return false; }
  if (u.protocol !== 'https:' && u.protocol !== 'http:') return false;
  if (u.username || u.password) return false;
  const host = u.hostname;
  if (net.isIP(host)) return !isPrivateIp(host); // H@H clients served from raw public IPs
  return ALLOWED_HOST_RE.test(host);
}

/** Fetch an image, following redirects manually so every hop passes the allowlist. */
async function fetchImage(raw, { referer, timeout = 60000 } = {}) {
  let url = raw;
  for (let i = 0; i < 4; i++) {
    if (!isAllowedImageUrl(url)) throw httpError(400, 'Image host not allowed');
    const u = new URL(url);
    const fallback = /exhentai\.org$/.test(u.hostname) ? SITES.ex + '/' : SITES.eh + '/';
    const res = await request(url, { redirect: 'manual', headers: { Referer: referer || fallback }, timeout });
    if (res.status >= 300 && res.status < 400 && res.headers.get('location')) {
      await res.body?.cancel();
      url = new URL(res.headers.get('location'), url).toString();
      continue;
    }
    return res;
  }
  throw httpError(502, 'Too many redirects');
}

module.exports = {
  myTags,
  login, logout, setCookies, refreshExCookies, accountStatus,
  list, gallery, imagePage, favoriteInfo, setFavorite,
  fetchImage, isAllowedImageUrl, buildListUrl,
};
