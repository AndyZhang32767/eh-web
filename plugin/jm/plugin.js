'use strict';

/**
 * EH Web Plugin: 18comic / JMComic (jm)
 *
 * Readable JavaScript plugin that delegates only proprietary protocol constants,
 * header signing, payload/domain decryption, media path formatting, and image
 * scramble segmentation to the standalone closed-source `bin/windows-x64/jcon.dll`
 * via the host's standard `eh.nativeInvoke('jcon', op, args)` native library bridge.
 */

const VERSION = '2.0.0pre9';
const CACHE_TTL_MS = 600_000;
const CACHE_SIZE = 64;

const EP_SETTING = 0;
const EP_LOGIN = 1;
const EP_WEEK = 2;
const EP_WEEK_FILTER = 3;
const EP_PROMOTE = 4;
const EP_PROMOTE_LIST = 5;
const EP_FAVORITE = 6;
const EP_SEARCH = 7;
const EP_CATEGORIES_FILTER = 8;
const EP_ALBUM = 9;
const EP_CHAPTER = 10;
const EP_WATCH_LIST = 11;
const EP_FORUM = 12;

const MEDIA_ALBUM_ID = 0;
const MEDIA_ALBUM_FILE = 1;
const MEDIA_PHOTO_FILE = 2;

let settingCache = null;
let runtimeVersion = null;
let liveLines = null;
let lastKeepAliveSlot = '';
const anonCookies = new Map();
const albumCache = new Map();
const chapterCache = new Map();
const keepAliveState = {
  lastTcpingAt: null,
  lastCheckAt: null,
  lastRefreshAt: null,
  bestApiMs: null,
  bestCdnMs: null,
  lastMessage: '',
};

function jcon(op, args) {
  return JSON.parse(eh.nativeInvoke('jcon', op, args ? JSON.stringify(args) : '{}'));
}

function translateError(message, lang) {
  const messages = lang === 'en' ? {
      '请输入 18comic 账号和密码': 'Enter your 18comic username and password.',
      '18comic 登录未返回有效会话（AVS），请检查账号密码、代理或切换 API 线路': '18comic did not return a valid session (AVS). Check your credentials and proxy or switch API servers.',
      '18comic 当前 API 线路返回了 Cloudflare 验证，请更换代理或在管理页切换 API 线路后重试': '18comic requires Cloudflare verification. Change proxies or switch API servers in Admin.',
      '18comic 登录状态已过期，请在管理页重新登录': 'Your 18comic session expired. Sign in again in Admin.',
  } : {
      '请输入 18comic 账号和密码': '請輸入 18comic 帳號和密碼',
      '18comic 登录未返回有效会话（AVS），请检查账号密码、代理或切换 API 线路': '18comic 登入未傳回有效工作階段（AVS），請檢查帳號密碼、代理或切換 API 線路',
      '18comic 当前 API 线路返回了 Cloudflare 验证，请更换代理或在管理页切换 API 线路后重试': '18comic 要求 Cloudflare 驗證，請更換代理或在管理頁面切換 API 線路後重試',
      '18comic 登录状态已过期，请在管理页重新登录': '18comic 登入狀態已過期，請在管理頁面重新登入',
  };
  const patterns = lang === 'en' ? [
      [/^18comic API 线路（(.+)）返回了非 JSON 响应，请更换代理或切换 API 线路$/, 'The 18comic API server ($1) did not return JSON. Change proxies or switch API servers.'],
      [/^18comic API 线路（(.+)）响应缺少状态码$/, 'The 18comic API server ($1) returned no status code.'],
      [/^18comic 接口返回错误码 (.+)$/, '18comic API error $1'],
      [/^18comic API 线路 HTTP (.+)$/, '18comic API HTTP $1'],
      [/^18comic 域名无效：(.+)$/, 'Invalid 18comic domain: $1'],
  ] : [
      [/^18comic API 线路（(.+)）返回了非 JSON 响应，请更换代理或切换 API 线路$/, '18comic API 線路（$1）未傳回 JSON，請更換代理或切換 API 線路'],
      [/^18comic API 线路（(.+)）响应缺少状态码$/, '18comic API 線路（$1）回應缺少狀態碼'],
      [/^18comic 接口返回错误码 (.+)$/, '18comic API 傳回錯誤碼 $1'],
      [/^18comic API 线路 HTTP (.+)$/, '18comic API 線路 HTTP $1'],
      [/^18comic 域名无效：(.+)$/, '18comic 網域無效：$1'],
  ];
  for (const [pattern, replacement] of patterns) {
    if (pattern.test(message)) return message.replace(pattern, replacement);
  }
  return Object.prototype.hasOwnProperty.call(messages, message) ? messages[message] : message;
}

function httpError(status, message) {
  const err = new Error(message);
  err.status = status;
  return err;
}

function getConfig() {
  return JSON.parse(eh.configGet() || '{}');
}

function validGallery(gid, token) {
  return /^[1-9]\d{0,9}$/.test(String(gid || '')) && /^[1-9]\d{0,9}$/.test(String(token || ''));
}

function idStr(val) {
  if (typeof val === 'number' && Number.isInteger(val) && val > 0) return String(val);
  if (typeof val === 'string') {
    const s = val.trim();
    if (/^[1-9]\d{0,9}$/.test(s)) return s;
  }
  return null;
}

function countU64(val) {
  if (typeof val === 'number' && Number.isFinite(val) && val >= 0) return Math.floor(val);
  if (typeof val === 'string') {
    const n = Number(val.trim().replace(/,/g, ''));
    if (Number.isFinite(n) && n >= 0) return Math.floor(n);
  }
  return null;
}

function normalizeDomain(raw) {
  const s = String(raw || '').trim();
  if (!s) return '';
  const stripped = s.replace(/^https?:\/\//i, '').replace(/\/.*$/, '').toLowerCase();
  if (!stripped || /\s|:|@/.test(stripped) || stripped === 'localhost') return null;
  return stripped;
}

function normalizeImgCdn(raw) {
  const s = String(raw || '').trim();
  if (!s || s.toLowerCase() === 'auto') return '';
  if (s.toLowerCase() === 'main') return 'main';
  return normalizeDomain(s);
}

function apiDomain() {
  const cfg = getConfig();
  const configured = normalizeDomain(cfg?.jm?.apiDomain || '');
  if (configured && configured !== 'www.cdnmhws.cc') return configured;
  return jcon('defaultApiDomain');
}

function imgCdnSetting() {
  const cfg = getConfig();
  return normalizeImgCdn(cfg?.jm?.imgCdn || '') || '';
}

function effectiveImgHost(settingImgHost) {
  const cdn = imgCdnSetting();
  if (cdn === 'main') return `https://${apiDomain()}`;
  if (cdn) return `https://${cdn}`;
  return settingImgHost;
}

function refererFor() {
  return `https://${apiDomain()}/`;
}

function avsCookie() {
  return String(getConfig()?.jm?.avs || '').trim();
}

function allowedImageHost(host) {
  const h = String(host || '').toLowerCase();
  const matchesDom = (d) => d && (h === d || h.endsWith('.' + d));
  if (matchesDom(apiDomain())) return true;
  const cdn = imgCdnSetting();
  if (cdn && cdn !== 'main' && matchesDom(cdn)) return true;
  let cachedImgHost = settingCache?.imgHost || '';
  if (!cachedImgHost) {
    try {
      const saved = JSON.parse(eh.dataReadJson('jm_img_host.json', 'null') || 'null');
      if (saved && typeof saved.imgHost === 'string') cachedImgHost = saved.imgHost;
    } catch { /* ignore */ }
  }
  if (cachedImgHost) {
    const m = cachedImgHost.match(/^https?:\/\/([^/]+)/i);
    if (m && matchesDom(m[1].toLowerCase())) return true;
  }
  const presets = jcon('imgCdnDomains') || [];
  return presets.some((d) => matchesDom(String(d).toLowerCase()));
}

function presetApiLines() {
  const seen = new Set();
  const out = [];
  if (Array.isArray(liveLines)) {
    for (const [domain, label] of liveLines) {
      if (!seen.has(domain)) {
        seen.add(domain);
        out.push({ domain, label });
      }
    }
  }
  const builtins = jcon('apiDomains') || [];
  builtins.forEach((domain, idx) => {
    if (!seen.has(domain)) {
      seen.add(domain);
      out.push({ domain, label: `内置线路 ${idx + 1}` });
    }
  });
  return out;
}

function presetImgCdns() {
  return (jcon('imgCdnDomains') || []).map((domain, idx) => ({
    domain,
    label: `CDN 节点 ${idx + 1}`,
  }));
}

function versionIsNewer(candidate, baseline) {
  const parse = (s) => {
    const parts = String(s || '').trim().split('.').map(Number);
    return parts.length && parts.every(Number.isFinite) ? parts : null;
  };
  const a = parse(candidate);
  const b = parse(baseline);
  if (!a || !b) return false;
  const len = Math.max(a.length, b.length);
  for (let i = 0; i < len; i++) {
    const va = a[i] || 0;
    const vb = b[i] || 0;
    if (va !== vb) return va > vb;
  }
  return false;
}

function extractCookies(setCookies) {
  let foundAvs = null;
  for (const raw of setCookies || []) {
    const first = String(raw).split(';')[0] || '';
    const eq = first.indexOf('=');
    if (eq <= 0) continue;
    const k = first.slice(0, eq).trim();
    const v = first.slice(eq + 1).trim();
    if (k.toLowerCase() === 'avs') {
      if (v && v !== 'deleted') foundAvs = v;
    } else if (k) {
      if (!v || v === 'deleted') anonCookies.delete(k);
      else anonCookies.set(k, v);
    }
  }
  return foundAvs;
}

function buildCookieHeader(cookieOverride) {
  const parts = [];
  const avs = cookieOverride !== undefined ? cookieOverride : avsCookie();
  if (avs) parts.push(`AVS=${avs}`);
  for (const [k, v] of anonCookies.entries()) parts.push(`${k}=${v}`);
  return parts.join('; ');
}

function requestApiOnDomain(host, method, epKind, queryPairs, formObj, useContentSecret, cookieOverride) {
  const path = epKind === EP_FORUM ? '/forum' : jcon('endpoint', { kind: epKind });
  let url = `https://${host}${path}`;
  if (queryPairs && queryPairs.length) {
    url += '?' + queryPairs.map(([k, v]) => `${eh.urlEncode(String(k))}=${eh.urlEncode(String(v))}`).join('&');
  }
  const ts = Math.max(1, Math.floor(Date.now() / 1000));
  const sig = jcon('buildHeadersVer', {
    ts,
    version: runtimeVersion || '',
    useContentSecret: Boolean(useContentSecret),
  });
  const headers = {
    'User-Agent': jcon('userAgent'),
    token: sig.token,
    tokenparam: sig.tokenparam,
    'X-Requested-With': 'com.JMComic3.app',
    Accept: '*/*',
  };
  const cookieStr = buildCookieHeader(cookieOverride);
  if (cookieStr) headers.Cookie = cookieStr;

  const req = { method, url, headers, timeoutMs: 30000, followRedirects: true };
  if (formObj) req.form = formObj;
  const resp = JSON.parse(eh.http(JSON.stringify(req)));
  const newAvs = extractCookies(resp.setCookies || []);
  if (resp.error && !resp.status) {
    throw httpError(502, `连接 18comic (${host}) 失败：${resp.error}`);
  }
  if (!resp.ok) {
    if (resp.status === 429) {
      const ra = resp.headers?.['retry-after'] || '';
      throw httpError(429, ra ? `18comic 请求频繁 (Retry-After: ${ra})` : '18comic 请求过于频繁，请稍后重试');
    }
    if (resp.status === 403 || String(resp.text || '').includes('cf-browser-verification')) {
      throw httpError(403, '18comic 当前 API 线路返回了 Cloudflare 验证，请更换代理或在管理页切换 API 线路后重试');
    }
    throw httpError(resp.status || 502, `18comic API 线路 HTTP ${resp.status}`);
  }

  let envelope;
  try {
    envelope = JSON.parse(resp.text || 'null');
  } catch {
    throw httpError(502, `18comic API 线路（${host}）返回了非 JSON 响应，请更换代理或切换 API 线路`);
  }
  const code = Number(envelope?.code);
  if (!Number.isFinite(code)) {
    throw httpError(502, `18comic API 线路（${host}）响应缺少状态码`);
  }
  if (code === 401) {
    throw httpError(401, '18comic 登录状态已过期，请在管理页重新登录');
  }
  if (code !== 200) {
    const msg = envelope?.errorMsg || envelope?.msg || String(code);
    throw httpError(502, `18comic 接口返回错误码 ${msg}`);
  }

  let data = envelope.data;
  if (typeof data === 'string' && data.length > 0) {
    const decrypted = jcon('decryptData', { ts, data });
    data = JSON.parse(decrypted);
  }
  return { data, avs: newAvs };
}

function getApi(epKind, queryPairs, useContentSecret) {
  return requestApiOnDomain(apiDomain(), 'GET', epKind, queryPairs || [], null, Boolean(useContentSecret)).data;
}

function getApiBatch(epKind, queryPairsList, useContentSecret) {
  if (!Array.isArray(queryPairsList) || !queryPairsList.length) return [];
  const host = apiDomain();
  const path = epKind === EP_FORUM ? '/forum' : jcon('endpoint', { kind: epKind });
  const ua = jcon('userAgent');
  const cookieStr = buildCookieHeader();
  const baseTs = Math.max(1, Math.floor(Date.now() / 1000));
  const reqs = queryPairsList.map((queryPairs, idx) => {
    let url = `https://${host}${path}`;
    if (queryPairs && queryPairs.length) {
      url += '?' + queryPairs.map(([k, v]) => `${eh.urlEncode(String(k))}=${eh.urlEncode(String(v))}`).join('&');
    }
    const ts = baseTs + idx;
    const sig = jcon('buildHeadersVer', {
      ts,
      version: runtimeVersion || '',
      useContentSecret: Boolean(useContentSecret),
    });
    const headers = {
      'User-Agent': ua,
      token: sig.token,
      tokenparam: sig.tokenparam,
      'X-Requested-With': 'com.JMComic3.app',
      Accept: '*/*',
    };
    if (cookieStr) headers.Cookie = cookieStr;
    return { method: 'GET', url, headers, timeoutMs: 22000, followRedirects: true };
  });
  const resps = JSON.parse(eh.httpBatch(JSON.stringify(reqs), JSON.stringify({ concurrency: Math.min(6, reqs.length) })));
  return resps.map((resp, idx) => {
    const ts = baseTs + idx;
    if (!resp || (resp.error && !resp.status)) {
      return { ok: false, error: resp?.error || `连接 18comic (${host}) 失败` };
    }
    extractCookies(resp.setCookies || []);
    if (!resp.ok) {
      return { ok: false, status: resp.status, error: `18comic HTTP ${resp.status}` };
    }
    try {
      const envelope = JSON.parse(resp.text || 'null');
      if (Number(envelope?.code) !== 200) {
        return { ok: false, error: `18comic 错误码 ${envelope?.errorMsg || envelope?.msg || envelope?.code}` };
      }
      let data = envelope.data;
      if (typeof data === 'string' && data.length > 0) {
        data = JSON.parse(jcon('decryptData', { ts, data }));
      }
      return { ok: true, data };
    } catch (e) {
      return { ok: false, error: String(e?.message || e) };
    }
  });
}

function sanitizeJmTerm(raw) {
  let s = String(raw || '');
  // Strip tabs, control chars, emoji/pictographs, variation selectors, ZWJ, ASCII & CJK/fullwidth punctuation
  s = s.replace(/[\t\r\n\u0000-\u001F\u007F\u200D\uFE0E\uFE0F\u20E3]/g, '');
  s = s.replace(/[\u2600-\u27BF\u2B00-\u2BFF\u3000-\u303F\uFF00-\uFF0F\uFF1A-\uFF20\uFF3B-\uFF40\uFF5B-\uFF65]/g, '');
  s = s.replace(/[\uD800-\uDBFF][\uDC00-\uDFFF]/g, '');
  s = s.replace(/[!"#$%&'()*+,\-./:;<=>?@[\\\]^_`{|}~]/g, '');
  return s.replace(/\s+/g, ' ').trim();
}

// tagTokens/textQuery are authoritative, including an empty tag list. Older
// hosts send a single query; only explicit EH syntax opts into tag lookup.
function searchParts(params) {
  if (Array.isArray(params.tagTokens)) return { tokens: params.tagTokens, text: params.textQuery || '' };
  const raw = params.raw || {};
  const tag = String(raw.tag || '').trim();
  const tokens = tag ? [tag] : [];
  const query = String(raw.search || (tag ? '' : params.ehQuery || params.resolvedSearch || ''));
  if (tag && query === tag) return { tokens, text: '' };
  let text = '', end = 0;
  const matches = Array.from(query.matchAll(/(?:[^\s"]+|"[^"]*")+/g));
  const isTag = term => /^[~+\-]*(?:weak:)?(?:language|lang|artist|author|parody|series|works|character|char|actors|group|circle|cosplayer|cos|location|loc|female|male|mixed|other|misc|others|reclass|tags?|type|category|[lapcgfmxor]|语言|語言|作者|原作|角色|社团|社團|地点|地點|女性|男性|标签|標籤):\S|^[^:]+\$"?$/i.test(term);
  for (const [i, match] of matches.entries()) {
    const term = match[0];
    const isOr = /^OR$/i.test(term) && i > 0 && isTag(matches[i - 1][0])
      && (i + 1 === matches.length || isTag(matches[i + 1][0]));
    if (!isTag(term) && !isOr) continue;
    text += query.slice(end, match.index);
    tokens.push(term);
    end = match.index + term.length;
    if (/\s/.test(query.charAt(end))) end++;
    else text = text.replace(/\s$/, '');
  }
  text += query.slice(end);
  return { tokens, text: text.trim() ? text : '' };
}

function parseEhToken(rawTok) {
  let rest = String(rawTok || '').trim();
  if (!rest) return null;
  let operator = 'and';
  while (rest) {
    if (rest.startsWith('~')) { operator = 'or'; rest = rest.slice(1); }
    else if (rest.startsWith('-')) { operator = 'exclude'; rest = rest.slice(1); }
    else if (rest.startsWith('+')) { rest = rest.slice(1); }
    else break;
  }
  if (rest.startsWith('weak:')) rest = rest.slice(5);
  const stripped = rest.replace(/"/g, '').trim().replace(/\$+$/, '').trim();
  const colon = stripped.indexOf(':');
  let ns = null;
  let name = stripped;
  if (colon > 0) {
    ns = stripped.slice(0, colon).trim().toLowerCase();
    name = stripped.slice(colon + 1).trim();
  }
  if (!name) return null;
  return { raw: rawTok.trim(), operator, ns, name };
}

function planJmBranches({ tokens, text }, hostUtdTerms) {
  if (!tokens.length) return text ? [text] : [];
  let utdTerms = Array.isArray(hostUtdTerms) && hostUtdTerms.length ? hostUtdTerms : null;
  if (!utdTerms && typeof eh.utdLoaded === 'function' && eh.utdLoaded()) {
    try {
      utdTerms = JSON.parse(eh.utdResolve('jm', JSON.stringify(tokens.filter(t => !/^OR$/i.test(t)))) || '[]');
    } catch { utdTerms = null; }
  }
  const utdByRaw = new Map();
  if (Array.isArray(utdTerms)) {
    for (const item of utdTerms) {
      if (item?.raw && !utdByRaw.has(item.raw)) utdByRaw.set(item.raw, item);
    }
  }

  const MAX_TARGETS = 4;
  const MAX_BRANCHES = 12;
  const SKIP_NS = new Set(['language', 'l', 'uploader', 'reclass', 'r', 'favnote', 'comment', 'gid']);

  const andGroups = [];
  const orGroups = [];
  const excludeTerms = [];

  for (const rawTok of tokens) {
    if (rawTok.toUpperCase() === 'OR') continue;
    const utd = utdByRaw.get(rawTok);
    const parsed = parseEhToken(rawTok);
    if (!parsed) continue;
    const ns = (utd?.ns || parsed.ns || '').toLowerCase();
    const op = utd?.operator || parsed.operator || 'and';

    // Skip language tags (JM is Chinese-primary) and unsupported EH-only metadata predicates
    if (ns && SKIP_NS.has(ns)) continue;
    if (!ns && utd?.matched && Array.isArray(utd.conceptIds) && utd.conceptIds.length
        && utd.conceptIds.every((id) => String(id).startsWith('language:'))) {
      continue;
    }

    const terms = [];
    const seen = new Set();
    let fallbackTranslation = false;

    if (Array.isArray(utd?.targets) && utd.targets.length) {
      for (const t of utd.targets) {
        const val = String(t?.name || '').trim();
        if (!val) continue;
        const key = val.toLowerCase();
        if (seen.has(key)) continue;
        seen.add(key);
        terms.push(val);
        if (terms.length >= MAX_TARGETS) break;
      }
    } else if (utd?.cn || utd?.tw) {
      // Uncovered tag fallback rule: strip emoji, punctuation, tabs and emit `+<TRANSLATION>`
      fallbackTranslation = true;
      const cleaned = sanitizeJmTerm(utd.cn || utd.tw);
      if (cleaned) terms.push(cleaned);
    } else {
      const cleaned = ns ? sanitizeJmTerm(parsed.name) : parsed.name.trim();
      if (cleaned) {
        terms.push(cleaned);
        if (ns) fallbackTranslation = true;
      }
    }

    if (!terms.length) continue;
    if (op === 'exclude') {
      for (const t of terms) excludeTerms.push(`-${t}`);
    } else if (op === 'or') {
      orGroups.push({ terms, fallbackTranslation });
    } else {
      andGroups.push({ terms, fallbackTranslation });
    }
  }

  const fmtAnd = (term, forcePlus) => (forcePlus ? `+${term}` : term);
  const branches = [];
  const seenQ = new Set();
  const pushBranch = (parts) => {
    const q = [...parts, ...excludeTerms, text].filter(Boolean).join(' ');
    if (!q || seenQ.has(q) || branches.length >= MAX_BRANCHES) return;
    seenQ.add(q);
    branches.push(q);
  };

  if (andGroups.length) {
    const forcePlus = andGroups.length > 1 || andGroups.some((g) => g.fallbackTranslation || g.terms.length > 1);
    let combos = [[]];
    for (const g of andGroups) {
      const next = [];
      for (const prefix of combos) {
        for (const t of g.terms) {
          next.push([...prefix, fmtAnd(t, forcePlus || g.fallbackTranslation)]);
          if (next.length >= MAX_BRANCHES) break;
        }
        if (next.length >= MAX_BRANCHES) break;
      }
      combos = next;
    }
    if (orGroups.length) {
      const orTerms = orGroups.flatMap((g) => g.terms);
      for (const base of combos) {
        for (const ot of orTerms) {
          pushBranch([...base, `+${ot}`]);
        }
      }
    } else {
      for (const base of combos) pushBranch(base);
    }
  } else if (orGroups.length) {
    for (const g of orGroups) {
      for (const t of g.terms) pushBranch([fmtAnd(t, g.fallbackTranslation)]);
    }
  } else if (excludeTerms.length) {
    pushBranch([]);
  }

  return branches.length || !text ? branches : [text];
}

function decodeJmCursor(raw) {
  const s = String(raw || '');
  if (!s.startsWith('jm_mb:')) return null;
  try {
    const obj = JSON.parse(eh.base64Decode(s.slice(6)));
    if (obj && Array.isArray(obj.pages)) return obj;
  } catch { /* ignore */ }
  return null;
}

function encodeJmCursor(state) {
  return 'jm_mb:' + eh.base64Encode(JSON.stringify(state));
}

function ensureSetting() {
  const host = apiDomain();
  if (settingCache && settingCache.apiDomain === host && Date.now() - settingCache.fetchedAt < CACHE_TTL_MS) {
    return settingCache;
  }
  const data = getApi(EP_SETTING, [], false);
  const ver = String(data?.version || '').trim();
  if (ver && versionIsNewer(ver, runtimeVersion || '2.1.14')) {
    runtimeVersion = ver;
  }
  const rawImg = String(data?.img_host || '').trim().replace(/\/+$/, '');
  const imgHost = rawImg ? (rawImg.includes('://') ? rawImg : `https://${rawImg}`) : `https://${host}`;
  const sid = Number(data?.scramble_id) || jcon('defaultScrambleId');
  const prevImgHost = settingCache?.imgHost || '';
  settingCache = { apiDomain: host, imgHost, scrambleId: sid, fetchedAt: Date.now() };
  if (imgHost && imgHost !== prevImgHost) {
    try {
      eh.dataWriteJson('jm_img_host.json', JSON.stringify({ imgHost, apiDomain: host, updatedAt: Date.now() }));
    } catch { /* ignore */ }
  }
  return settingCache;
}

function albumCoverUrl(imgHost, gid, thumbRaw) {
  const t = String(thumbRaw || '').trim();
  if (t.startsWith('http://') || t.startsWith('https://')) return t;
  if (t.startsWith('/')) return `${imgHost}${t}`;
  if (t && !t.includes('/')) return `${imgHost}${jcon('mediaPath', { kind: MEDIA_ALBUM_FILE, id: 0, name: t })}`;
  return `${imgHost}${jcon('mediaPath', { kind: MEDIA_ALBUM_ID, id: Number(gid) || 0, name: '' })}`;
}

function jmImgProxy(rawUrl, aid, imgName, sid) {
  const qs = `u=${eh.urlEncode(rawUrl)}&site=jm&jm_aid=${aid}&jm_img=${eh.urlEncode(imgName)}&jm_sid=${sid}`;
  return `/api/img?${qs}`;
}

function nativeImageProxy(rawUrl) {
  return `/api/img?u=${eh.urlEncode(rawUrl)}&site=jm`;
}

function albumLikes(value) {
  if (typeof value !== 'string' && typeof value !== 'number') return null;
  const text = String(value).trim();
  if (!text) return null;
  try {
    const parsed = jcon('parseLikes', { text });
    if (Number.isSafeInteger(parsed) && parsed >= 0) return parsed;
  } catch { /* older host */ }
  return /^\d+(,\d{3})*$/.test(text) ? countU64(text) : null;
}

function webLikes(gid) {
  if (!/^\d+$/.test(gid)) return null;
  try {
    const response = JSON.parse(eh.http(JSON.stringify({
      method: 'GET', url: 'https://18comic.vip/album/' + gid,
      timeoutMs: 2200, followRedirects: true,
    })));
    if (!response.ok) return null;
    const html = String(response.text || '');
    const match = /<[^<>]*\b(?:id|class)\s*=\s*["'][^"']*\blabel-loveicon\b[^"']*["'][^<>]*>/i.exec(html);
    return match ? albumLikes(html.slice(match.index, match.index + 512)) : null;
  } catch { return null; }
}

function albumPages(album) {
  const value = album?.total_photos;
  const pages = typeof value === 'string' && /^\d+$/.test(value.trim()) ? Number(value) : value;
  return Number.isSafeInteger(pages) && pages > 0 ? pages : null;
}

function buildCard(item, imgHost) {
  const gid = idStr(item?.id) || idStr(item?.aid);
  const title = String(item?.name || item?.title || '').trim();
  if (!gid || !title) return null;
  const author = typeof item.author === 'string'
    ? item.author.trim()
    : Array.isArray(item.author) ? String(item.author[0] || '').trim() : '';
  const category = String(item?.category?.title || item?.category_sub?.title || (typeof item?.category === 'string' ? item.category : '') || '18comic').trim();
  const thumb = albumCoverUrl(imgHost, gid, item.image || item.thumb || '');
  const likes = albumLikes(item.likes);
  const favCount = likes ?? countU64(item.favorite_count ?? item.favorites);
  return {
    gid,
    token: gid,
    title,
    titleJpn: null,
    thumb,
    pages: albumPages(item) ?? albumPages(cachedAlbum(gid)),
    category,
    uploader: author || null,
    rating: null,
    likes,
    favorites: favCount,
  };
}

function hasNextPage(page, itemCount, total) {
  if (total > 0) return page * 80 < total && itemCount > 0;
  return itemCount >= 80;
}

function cachedAlbum(key) {
  const cached = albumCache.get(key);
  return cached && Date.now() - cached.ts < CACHE_TTL_MS ? cached.data : null;
}

function rawAlbum(gid) {
  const key = String(gid);
  const cached = cachedAlbum(key);
  if (cached) return cached;
  const data = getApi(EP_ALBUM, [['id', key]], false);
  albumCache.delete(key);
  if (albumCache.size >= CACHE_SIZE) albumCache.delete(albumCache.keys().next().value);
  albumCache.set(key, { ts: Date.now(), data });
  return data;
}

function rawChapter(chapterId) {
  const key = `${apiDomain()}:${chapterId}`;
  const cached = chapterCache.get(key);
  if (cached && Date.now() - cached.ts < CACHE_TTL_MS) return cached.data;
  const data = getApi(EP_CHAPTER, [['id', String(chapterId)]], true);
  if (chapterCache.size >= CACHE_SIZE) chapterCache.clear();
  chapterCache.set(key, { ts: Date.now(), data });
  return data;
}

function chapterImages(chapter) {
  if (Array.isArray(chapter?.images)) {
    return chapter.images.map((x) => String(x || '').trim()).filter(Boolean);
  }
  return [];
}

function stripHtmlText(html) {
  return String(html || '')
    .replace(/<br\s*\/?>/gi, '\n')
    .replace(/<[^>]+>/g, '')
    .replace(/&amp;/g, '&')
    .replace(/&lt;/g, '<')
    .replace(/&gt;/g, '>')
    .replace(/&quot;/g, '"')
    .replace(/&#39;/g, "'")
    .trim();
}

function mapComment(row) {
  return {
    head: row?.nickname || row?.username || '',
    score: row?.addtime || '',
    text: stripHtmlText(row?.content || ''),
    replies: Array.isArray(row?.replys) ? row.replys.map(mapComment) : [],
  };
}

// ---------- Auth, lines, TCPing & keep-alive ----------

function handleLogin(usernameRaw, passwordRaw) {
  const username = String(usernameRaw || '').trim();
  const password = String(passwordRaw || '');
  if (!username || !password) throw httpError(400, '请输入 18comic 账号和密码');
  const { data, avs } = requestApiOnDomain(
    apiDomain(), 'POST', EP_LOGIN, [], { username, password }, false, '',
  );
  const finalAvs = avs || String(data?.s || '').trim();
  if (!finalAvs) {
    throw httpError(502, '18comic 登录未返回有效会话（AVS），请检查账号密码、代理或切换 API 线路');
  }
  const uid = idStr(data?.uid) || String(data?.uid || '');
  const displayName = String(data?.username || username).trim();
  const cfg = getConfig();
  const jm = Object.assign({}, cfg.jm || {}, {
    username: displayName,
    loginUsername: username,
    password,
    uid,
    avs: finalAvs,
  });
  eh.configPatch(JSON.stringify({ jm }));
  return { ok: true, username: displayName, uid };
}

function handleLogout() {
  const cfg = getConfig();
  const jm = Object.assign({}, cfg.jm || {}, {
    username: '', loginUsername: '', password: '', uid: '', avs: '',
  });
  eh.configPatch(JSON.stringify({ jm }));
  anonCookies.clear();
  return { ok: true };
}

function handleLines(refresh) {
  let refreshed = false;
  let fetchError = null;
  if (refresh) {
    const urls = jcon('domainServerUrls') || [];
    for (const url of urls) {
      const resp = JSON.parse(eh.http(JSON.stringify({
        method: 'GET',
        url,
        headers: { 'User-Agent': jcon('userAgent') },
        timeoutMs: 12000,
      })));
      if (resp.ok && resp.text) {
        try {
          const decoded = JSON.parse(jcon('decryptDomainServer', { data: resp.text.trim() }));
          const list = [];
          const seen = new Set();
          for (const [idx, item] of (decoded?.jm3_Server || []).entries()) {
            const rawDom = Array.isArray(item) ? item[0] : (item?.domain || item);
            const rawLbl = Array.isArray(item) ? item[1] : (item?.label || '');
            const dom = normalizeDomain(rawDom);
            if (dom && !seen.has(dom)) {
              seen.add(dom);
              list.push([dom, rawLbl || `官方线路 ${idx + 1}`]);
            }
          }
          if (list.length) {
            liveLines = list;
            refreshed = true;
            fetchError = null;
            break;
          }
        } catch (e) {
          fetchError = e.message;
        }
      } else {
        fetchError = resp.error || `线路服务器返回 HTTP ${resp.status}`;
      }
    }
  }
  return {
    apiLines: presetApiLines(),
    imgCdns: presetImgCdns(),
    apiDomain: apiDomain(),
    imgCdn: imgCdnSetting(),
    resolvedImgHost: settingCache ? effectiveImgHost(settingCache.imgHost) : null,
    refreshed,
    error: fetchError,
  };
}

function tcpingBest() {
  const apiCandidates = [...new Set([...presetApiLines().map((x) => x.domain), apiDomain()])];
  const cdnCandidates = [...new Set([...(jcon('imgCdnDomains') || []), ...(imgCdnSetting() && imgCdnSetting() !== 'main' ? [imgCdnSetting()] : [])])];

  const apiMsList = JSON.parse(eh.tcpingBatch(JSON.stringify(apiCandidates.map((host) => ({ host, port: 443, timeoutMs: 3500 })))) || '[]');
  const cdnMsList = JSON.parse(eh.tcpingBatch(JSON.stringify(cdnCandidates.map((host) => ({ host, port: 443, timeoutMs: 3500 })))) || '[]');

  const apiRanked = apiCandidates.map((host, i) => ({ host, ms: apiMsList[i] })).filter((x) => x.ms > 0).sort((a, b) => a.ms - b.ms);
  const cdnRanked = cdnCandidates.map((host, i) => ({ host, ms: cdnMsList[i] })).filter((x) => x.ms > 0).sort((a, b) => a.ms - b.ms);

  let bestApi = null;
  for (const cand of apiRanked) {
    try {
      requestApiOnDomain(cand.host, 'GET', EP_SETTING, [], null, false);
      bestApi = cand;
      break;
    } catch { /* try next */ }
  }
  const bestCdn = cdnRanked[0] || null;

  if (bestApi || bestCdn) {
    const cfg = getConfig();
    const jm = Object.assign({}, cfg.jm || {});
    let changed = false;
    if (bestApi && bestApi.host !== apiDomain()) { jm.apiDomain = bestApi.host; changed = true; }
    if (bestCdn && bestCdn.host !== imgCdnSetting()) { jm.imgCdn = bestCdn.host; changed = true; }
    if (changed) {
      eh.configPatch(JSON.stringify({ jm }));
      settingCache = null;
      anonCookies.clear();
    }
  }

  keepAliveState.lastTcpingAt = Date.now();
  keepAliveState.bestApiMs = bestApi ? bestApi.ms : null;
  keepAliveState.bestCdnMs = bestCdn ? bestCdn.ms : null;
  return { bestApi, bestCdn };
}

function checkAndRelogin() {
  const avs = avsCookie();
  let needRelogin = !avs;
  if (!needRelogin) {
    try {
      requestApiOnDomain(apiDomain(), 'POST', EP_LOGIN, [], null, false);
      keepAliveState.lastCheckAt = Date.now();
      keepAliveState.lastMessage = '登录状态正常';
      return '登录状态正常';
    } catch (e) {
      if (e.status === 401) needRelogin = true;
      else throw e;
    }
  }
  if (needRelogin) {
    const cfg = getConfig();
    const u = String(cfg?.jm?.loginUsername || '').trim();
    const p = String(cfg?.jm?.password || '');
    if (u && p) {
      handleLogin(u, p);
      keepAliveState.lastCheckAt = Date.now();
      keepAliveState.lastMessage = '检测到会话失效，已自动重新登录';
      return keepAliveState.lastMessage;
    }
  }
  const msg = avs ? '无法确认登录状态' : '未登录 18comic（缺少自动重登凭据）';
  keepAliveState.lastCheckAt = Date.now();
  keepAliveState.lastMessage = msg;
  return msg;
}

function handleTick() {
  const cfg = getConfig();
  if (!cfg?.jm?.autoKeepAlive) return;
  const now = new Date();
  const min = now.getMinutes();
  const hour = now.getHours();
  if (min !== 10 && min !== 40) return;
  const slot = `${now.getFullYear()}-${now.getMonth()}-${now.getDate()}-${hour}-${min}`;
  if (lastKeepAliveSlot === slot) return;
  lastKeepAliveSlot = slot;

  if (hour === 0 && min === 10) {
    const r = handleLines(true);
    if (r.refreshed) keepAliveState.lastRefreshAt = Date.now();
    const { bestApi, bestCdn } = tcpingBest();
    let loginMsg = '';
    try { loginMsg = checkAndRelogin(); } catch (e) { loginMsg = `自动检查登录失败：${e.message}`; }
    keepAliveState.lastMessage = `00:10 定时维护：已刷新线路 · API ${bestApi ? bestApi.ms + 'ms' : '超时'} · CDN ${bestCdn ? bestCdn.ms + 'ms' : '超时'} · ${loginMsg}`;
  } else if (min === 10) {
    const { bestApi, bestCdn } = tcpingBest();
    let loginMsg = '';
    try { loginMsg = checkAndRelogin(); } catch (e) { loginMsg = `自动检查登录失败：${e.message}`; }
    keepAliveState.lastMessage = `:10 测速优选：API ${bestApi ? bestApi.ms + 'ms' : '超时'} · CDN ${bestCdn ? bestCdn.ms + 'ms' : '超时'} · ${loginMsg}`;
  } else if (min === 40) {
    try { checkAndRelogin(); } catch (e) { keepAliveState.lastMessage = `:40 检查登录失败：${e.message}`; }
  }
}

// ---------- Search, Gallery, Page, Favorites ----------

function handleSearch(params) {
  const raw = params?.raw || {};
  const kind = String(raw.type || '');
  let page = 1;
  for (const k of ['next', 'prev']) {
    const n = Number(raw[k]);
    if (Number.isInteger(n) && n >= 1 && n <= 100_000) { page = n; break; }
  }
  const setting = ensureSetting();
  const imgHost = effectiveImgHost(setting.imgHost);

  if (kind === 'favorites') {
    if (!avsCookie()) throw httpError(401, '请先在管理页登录 18comic 账号以查看收藏');
    const data = getApi(EP_FAVORITE, [['page', String(page)], ['o', 'mr'], ['folder_id', '0']], false);
    const items = Array.isArray(data?.list) ? data.list : [];
    const total = countU64(data?.total) || 0;
    const galleries = items.map((it) => buildCard(it, imgHost)).filter(Boolean);
    return {
      galleries,
      next: hasNextPage(page, items.length, total) ? String(page + 1) : null,
      prev: page > 1 ? String(page - 1) : null,
      favCats: [],
      notice: galleries.length ? null : '暂无收藏的本子',
    };
  }

  if (kind === 'popular') {
    const meta = getApi(EP_WEEK, [], false);
    const categories = Array.isArray(meta?.categories) ? meta.categories : [];
    const types = Array.isArray(meta?.type) ? meta.type : [];
    const weekId = raw.weekId || (categories[0]?.id ? String(categories[0].id) : '0');
    const weekType = raw.weekType || (types[0]?.id ? String(types[0].id) : 'manga');
    const data = getApi(EP_WEEK_FILTER, [['id', weekId], ['type', weekType], ['page', String(page)]], false);
    const items = Array.isArray(data?.list) ? data.list : [];
    const total = countU64(data?.total) || 0;
    const galleries = items.map((it) => buildCard(it, imgHost)).filter(Boolean);
    return {
      galleries,
      next: hasNextPage(page, items.length, total) ? String(page + 1) : null,
      prev: page > 1 ? String(page - 1) : null,
      favCats: [],
      weekCategories: categories,
      weekTypes: types,
      selectedWeekId: weekId,
      selectedWeekType: weekType,
      notice: galleries.length ? null : '本周必看暂无内容',
    };
  }

  if (kind === 'watched') {
    const blocks = getApi(EP_PROMOTE, [['page', '0']], false);
    const visible = (Array.isArray(blocks) ? blocks : []).filter((b) => !/广告|赞助|APP/i.test(String(b?.title || '')));
    const sections = [{ id: '0', title: '全部推荐' }, ...visible.map((b) => ({ id: String(b.id), title: String(b.title || '') }))];
    const selectedId = String(raw.promoteId || '0');
    let items = [];
    let total = 0;
    if (selectedId === '0') {
      for (const b of visible) {
        const list = Array.isArray(b?.content) ? b.content : Array.isArray(b?.list) ? b.list : [];
        items.push(...list);
      }
    } else if (page > 1) {
      const data = getApi(EP_PROMOTE_LIST, [['id', selectedId], ['page', String(page)]], false);
      items = Array.isArray(data?.list) ? data.list : [];
      total = countU64(data?.total) || 0;
    } else {
      const chosen = visible.find((b) => String(b.id) === selectedId) || visible[0];
      items = Array.isArray(chosen?.content) ? chosen.content : Array.isArray(chosen?.list) ? chosen.list : [];
      total = countU64(chosen?.total) || 0;
    }
    const galleries = items.map((it) => buildCard(it, imgHost)).filter(Boolean);
    const hasNext = selectedId !== '0' && (total > 0 ? hasNextPage(page, items.length, total) : (page === 1 && galleries.length > 0));
    return {
      galleries,
      next: hasNext ? String(page + 1) : null,
      prev: page > 1 ? String(page - 1) : null,
      favCats: [],
      promoteSections: sections,
      selectedPromoteId: selectedId,
      notice: galleries.length ? null : '当前推荐板块暂无内容',
    };
  }

  const sortMap = {
    '': 'mr', mr: 'mr', date: 'mr',
    mv: 'mv', popular: 'mv',
    mv_t: 'mv_t', 'popular-today': 'mv_t',
    mv_w: 'mv_w', 'popular-week': 'mv_w',
    mv_m: 'mv_m', 'popular-month': 'mv_m',
    mp: 'mp', tf: 'tf',
  };
  const sort = sortMap[String(raw.sort || '')] || 'mr';
  const parts = searchParts(params);
  if (parts.tokens.length || parts.text) {
    const jmNum = !parts.tokens.length && parts.text.trim().match(/^jm([1-9]\d{0,9})$/i);
    if (jmNum) {
      const album = rawAlbum(jmNum[1]);
      const c = buildCard(album, imgHost);
      return {
        galleries: c ? [c] : [],
        next: null,
        prev: null,
        favCats: [],
        notice: c ? null : '找不到指定车号本子',
      };
    }

    const branches = planJmBranches(parts, params?.utdTerms);
    if (!branches.length) {
      // Query consisted solely of stripped tokens (e.g. `language:chinese$`) -> fall through to category browse
    } else if (branches.length === 1) {
      const data = getApi(EP_SEARCH, [['search_query', branches[0]], ['page', String(page)], ['o', sort], ['main_tag', '0']], false);
      const redir = idStr(data?.redirect_aid);
      if (redir) {
        const album = rawAlbum(redir);
        const c = buildCard(album, imgHost);
        return {
          galleries: c ? [c] : [],
          next: null,
          prev: null,
          favCats: [],
          notice: c ? null : '找不到指定车号本子',
        };
      }
      const items = Array.isArray(data?.content) ? data.content : Array.isArray(data?.list) ? data.list : [];
      const total = countU64(data?.total) || 0;
      const galleries = items.map((it) => buildCard(it, imgHost)).filter(Boolean);
      return {
        galleries,
        next: hasNextPage(page, items.length, total) ? String(page + 1) : null,
        prev: page > 1 ? String(page - 1) : null,
        favCats: [],
        notice: galleries.length ? null : '18comic 上没有符合条件的本子',
      };
    } else {
      // Multi-branch Cartesian product: execute all active branches concurrently via `eh.httpBatch`
      const incoming = decodeJmCursor(raw.next);
      const pages = branches.map((_, i) => (incoming && Number.isInteger(incoming.pages[i]) ? incoming.pages[i] : 1));
      const exhausted = branches.map((_, i) => Boolean(incoming?.exhausted?.[i]));
      const activeIndices = [];
      const reqPairs = [];
      for (let i = 0; i < branches.length; i++) {
        if (exhausted[i]) continue;
        activeIndices.push(i);
        reqPairs.push([['search_query', branches[i]], ['page', String(pages[i])], ['o', sort], ['main_tag', '0']]);
      }
      if (!activeIndices.length) {
        return { galleries: [], next: null, prev: null, favCats: [], notice: '没有更多结果' };
      }
      const outcomes = getApiBatch(EP_SEARCH, reqPairs, false);
      const perBranch = [];
      let anySuccess = false;
      let firstErr = '';
      for (let k = 0; k < activeIndices.length; k++) {
        const idx = activeIndices[k];
        const out = outcomes[k];
        if (!out?.ok) {
          if (!firstErr) firstErr = out?.error || '18comic 搜索失败';
          continue;
        }
        anySuccess = true;
        const data = out.data;
        const items = Array.isArray(data?.content) ? data.content : Array.isArray(data?.list) ? data.list : [];
        const total = countU64(data?.total) || 0;
        const cards = items.map((it) => buildCard(it, imgHost)).filter(Boolean);
        perBranch.push(cards);
        if (hasNextPage(pages[idx], items.length, total)) {
          pages[idx] += 1;
        } else {
          exhausted[idx] = true;
        }
      }
      if (!anySuccess) throw httpError(502, firstErr || '18comic 搜索失败');

      // Round-robin interleave & deduplicate by gid across all concurrent branches
      const galleries = [];
      const seen = new Set();
      let round = 0;
      let added = true;
      while (added) {
        added = false;
        for (const list of perBranch) {
          if (round < list.length) {
            added = true;
            const card = list[round];
            if (!seen.has(card.gid)) {
              seen.add(card.gid);
              galleries.push(card);
            }
          }
        }
        round += 1;
      }
      const hasMore = exhausted.some((ex) => !ex);
      return {
        galleries,
        next: hasMore ? encodeJmCursor({ pages, exhausted }) : null,
        prev: null,
        favCats: [],
        notice: galleries.length ? null : '18comic 上没有符合条件的本子',
      };
    }
  }

  const cat = /^[a-zA-Z0-9_]{1,32}$/.test(String(raw.cats || '')) ? String(raw.cats) : '0';
  const data = getApi(EP_CATEGORIES_FILTER, [['page', String(page)], ['o', sort], ['c', cat]], false);
  const items = Array.isArray(data?.content) ? data.content : Array.isArray(data?.list) ? data.list : [];
  const total = countU64(data?.total) || 0;
  const galleries = items.map((it) => buildCard(it, imgHost)).filter(Boolean);
  return {
    galleries,
    next: hasNextPage(page, items.length, total) ? String(page + 1) : null,
    prev: page > 1 ? String(page - 1) : null,
    favCats: [],
    notice: galleries.length ? null : '当前分类暂无内容',
  };
}

function handleGallery(gid, token) {
  if (!validGallery(gid, token)) throw httpError(400, 'Invalid gallery id');
  const setting = ensureSetting();
  const imgHost = effectiveImgHost(setting.imgHost);
  const album = rawAlbum(gid);

  const series = Array.isArray(album?.series) ? album.series : [];
  const chapters = series
    .map((s, idx) => {
      const cid = idStr(s?.id);
      if (!cid) return null;
      const sort = idStr(s?.sort) || String(idx + 1);
      const name = String(s?.name || '').trim() || `第${sort}话`;
      return { id: cid, sort, name, active: false };
    })
    .filter(Boolean);

  let chapterId = gid;
  if (!chapters.length) {
    chapters.push({ id: gid, sort: '1', name: '全一话', active: true });
  } else {
    chapterId = chapters.some((c) => c.id === token) ? token : chapters[0].id;
    chapters.forEach((c) => { c.active = c.id === chapterId; });
  }

  const chapter = rawChapter(chapterId);
  const aidNum = Number(chapterId) || 0;
  const sid = Number(chapter?.scramble_id) || setting.scrambleId;
  const imgs = chapterImages(chapter);
  chapters.forEach((c) => {
    if (c.id === chapterId) c.pages = imgs.length;
  });
  const thumbs = imgs.map((name, idx) => {
    const pageNum = idx + 1;
    const rawUrl = `${imgHost}${jcon('mediaPath', { kind: MEDIA_PHOTO_FILE, id: aidNum, name })}`;
    return {
      page: pageNum,
      ptoken: chapterId,
      title: `第 ${pageNum} 页`,
      sprite: {
        url: jmImgProxy(rawUrl, aidNum, name, sid),
        nativeSrc: nativeImageProxy(rawUrl),
        segments: jcon('scrambleNum', { photoId: aidNum, filename: name, scrambleId: sid }),
        x: 0, y: 0, w: 100, h: 142,
      },
    };
  });

  const tags = [];
  for (const [field, ns, label] of [['author', 'artist', '作者'], ['works', 'parody', '作品'], ['actors', 'character', '角色'], ['tags', 'tag', '标签']]) {
    const list = (Array.isArray(album?.[field]) ? album[field] : [])
      .map((v) => String(v || '').trim())
      .filter(Boolean)
      .map((name) => ({ name, translation: name, ns }));
    if (list.length) tags.push({ namespace: ns, translation: label, tags: list });
  }

  const info = { '车号': `JM${gid}` };
  if (chapters.length > 1) info['章节数'] = chapters.length;
  if (album?.total_views) info['浏览量'] = album.total_views;
  const likes = albumLikes(album?.likes) ?? webLikes(gid);
  if (likes !== null) info['喜欢数'] = likes;
  const desc = String(album?.description || '').trim();
  if (desc) info['简介'] = desc;

  const uploader = Array.isArray(album?.author) ? String(album.author[0] || '') : '';
  const favorited = Boolean(album?.is_favorite);

  return {
    title: album?.name || '',
    titleJpn: null,
    category: album?.category?.title || '18comic',
    uploader,
    cover: albumCoverUrl(imgHost, gid, ''),
    info,
    pages: thumbs.length,
    rating: null,
    likes,
    ratingCount: 0,
    favorited,
    favoriteName: favorited ? '已收藏' : null,
    tags,
    thumbs,
    detailPageCount: 1,
    detailPage: 0,
    comments: [],
    chapters,
    activeChapter: chapterId,
    site: 'jm',
  };
}

function handlePage(gid, token, pageStr) {
  if (!validGallery(gid, token)) throw httpError(400, 'Invalid gallery id');
  if (!/^[1-9]\d{0,6}$/.test(String(pageStr || ''))) throw httpError(400, 'Invalid page id');
  const idx = Number(pageStr) - 1;
  const setting = ensureSetting();
  const imgHost = effectiveImgHost(setting.imgHost);
  const chapter = rawChapter(token);
  const imgs = chapterImages(chapter);
  const name = imgs[idx];
  if (!name) throw httpError(404, `找不到第 ${idx + 1} 页`);
  const aidNum = Number(token) || 0;
  const sid = Number(chapter?.scramble_id) || setting.scrambleId;
  const rawUrl = `${imgHost}${jcon('mediaPath', { kind: MEDIA_PHOTO_FILE, id: aidNum, name })}`;
  const proxied = jmImgProxy(rawUrl, aidNum, name, sid);
  const segments = jcon('scrambleNum', { photoId: aidNum, filename: name, scrambleId: sid });
  return {
    src: proxied,
    nativeSrc: nativeImageProxy(rawUrl),
    segments,
    descrambleSegments: segments,
    rawUrl,
    nl: null,
    referer: refererFor(),
    original: proxied,
    info: name,
  };
}

globalThis.plugin = {
  manifest() {
    return {
      id: 'jm',
      tagTranslationMode: 'none',
      tokenBoundToGid: true,
      metadata: {
        id: 'jm',
        shortName: 'JM',
        name: '18comic',
        icon: 'api/plugins/jm/assets/jm-icon.jpg',
        favicon: 'api/plugins/jm/assets/jm-icon.jpg',
        version: VERSION,
        homepage: 'https://18comic.vip',
        theme: {
          defaultTheme: 'jm-classic',
          accentColor: '#ff8c00',
          surfaceTint: '#212121',
          classicTheme: 'jm-classic',
        },
        nav: {
          home: '首页',
          popular: '每周',
          watched: '推荐',
          favorites: '收藏',
          watchedHref: '#/list?type=watched',
        },
        searchBucket: 'jm',
        searchPlaceholder: '标题或关键词（+并且 -排除）',
      },
      capabilities: {
        catalog: {
          home: true, popular: true, watched: true, random: false, related: false,
          categoryStandard: 'norm',
          categories: [
            { id: '0', label: '全部', cssClass: 'c-misc' },
            { id: 'doujin', label: '同人', cssClass: 'c-palette-orange' },
            { id: 'single', label: '单本', cssClass: 'c-palette-teal' },
            { id: 'short', label: '短篇', cssClass: 'c-palette-sky' },
            { id: 'another', label: '其他', cssClass: 'c-misc' },
            { id: 'hanman', label: '韩漫', cssClass: 'c-palette-rose' },
            { id: 'meiman', label: '美漫', cssClass: 'c-palette-brown' },
            { id: 'doujin_cosplay', label: 'Cosplay', cssClass: 'c-cosplay' },
            { id: '3D', label: '3D', cssClass: 'c-palette-indigo' },
          ],
          categoryParam: 'cats',
          singleCategory: true,
          categoryLabel: '18comic 分类',
          subToolbars: true,
          lazyPageCount: true,
          defaultLanguage: 'chinese',
          singleLanguageOnly: true,
          categoryMapping: {
            supportsNativeFilter: true,
            supportsMultipleCategories: false,
            supportsCategoryExclusion: false,
            rules: [
              { nativeId: 'doujin', canonicalIds: ['doujinshi'], mappingType: 'exact' },
              { nativeId: '同人', canonicalIds: ['doujinshi'], mappingType: 'exact' },
              { nativeId: 'single', canonicalIds: ['manga'], mappingType: 'exact' },
              { nativeId: '单本', canonicalIds: ['manga'], mappingType: 'exact' },
              { nativeId: '單本', canonicalIds: ['manga'], mappingType: 'exact' },
              { nativeId: 'short', canonicalIds: ['manga'], mappingType: 'exact' },
              { nativeId: '短篇', canonicalIds: ['manga'], mappingType: 'exact' },
              { nativeId: 'hanman', canonicalIds: ['manga'], mappingType: 'overlap' },
              { nativeId: '韩漫', canonicalIds: ['manga'], mappingType: 'overlap' },
              { nativeId: '韓漫', canonicalIds: ['manga'], mappingType: 'overlap' },
              { nativeId: 'meiman', canonicalIds: ['western'], mappingType: 'exact' },
              { nativeId: '美漫', canonicalIds: ['western'], mappingType: 'exact' },
              { nativeId: 'doujin_cosplay', canonicalIds: ['cosplay'], mappingType: 'exact' },
              { nativeId: 'cosplay', canonicalIds: ['cosplay'], mappingType: 'exact' },
              { nativeId: '3D', canonicalIds: ['artist_cg', 'game_cg'], mappingType: 'overlap' },
              { nativeId: 'another', canonicalIds: ['misc'], mappingType: 'overlap' },
              { nativeId: '其他', canonicalIds: ['misc'], mappingType: 'overlap' },
            ],
          },
        },
        search: {
          keyword: true, tags: true, multiTag: true, excludeTags: true, orTags: true,
          tagSuggest: false, tagMapping: true, syntaxMode: 'jm',
          languageFilterMode: 'unsupported',
          languages: [],
          sorts: [
            { value: 'mr', label: '最新上传' }, { value: 'mv', label: '最多浏览' },
            { value: 'mv_t', label: '今日热门' }, { value: 'mv_w', label: '本周热门' },
            { value: 'mv_m', label: '本月热门' }, { value: 'mp', label: '最多图片' },
            { value: 'tf', label: '最多喜欢' },
          ],
          splitPopularSort: false, popularRanges: [], minRating: false, pageRange: false,
          extraFlags: [], filtersOnPopular: false, totalCount: true, nativeRanking: true,
          cursorPagination: true,
          hint: '多条件语法：+词条 = 并且（包含搜尋），-词条 = 排除搜尋，无符号 = 我都要搜尋（包含）',
          searchGuide: false, panelTitle: '分类与排序',
          tagSearch: {
            type: 'specified',
            source: 'jm',
            fallbackPolicy: 'use_sanitized_translation',
            operators: {
              and: true,
              or: true,
              exclude: true,
              exact: false,
              includeNamespace: false,
              quoteSpaces: false,
              andPrefix: '+',
              excludePrefix: '-',
              maxBranches: 12,
              maxTermsPerConcept: 4,
            },
            concurrency: {
              maxConcurrency: 3,
              minIntervalMs: 1000,
              timeoutMs: 20000,
            },
          },
        },
        auth: {
          supported: true, required: false, kind: 'username_password', accountGroup: 'jm',
          supportsWebLogin: false, supportsCookieImport: false, supportsRefresh: false,
          ui: {
            title: '18comic (JM) 账号与线路设置',
            subtitle: '登录后可同步收藏和历史，也能在这里切换线路和图片节点。',
            style: {
              layout: 'stacked',
              dialogWidth: 'lg',
              accentColor: '#f59e0b',
              badgeStyle: 'tonal',
              showStatusCard: true,
              customClass: 'auth-ui-jm',
            },
            status: {
              summaryKey: 'jm',
              statusEndpoint: '/providers/jm/admin/status',
              loggedOutHint: '未登录 18comic 账号（登录后可同步收藏夹与云端浏览历史）',
              statusTargets: [{ value: 'self', label: '18comic 站点' }],
            },
            actions: [
              {
                id: 'check', label: '检测站点', method: 'GET', endpoint: '/providers/jm/admin/status',
                busyLabel: '检测中…', behavior: 'status',
              },
              {
                id: 'logout', label: '退出 18comic', method: 'POST', endpoint: '/providers/jm/admin/logout',
                danger: true, requireLoggedIn: true,
                confirmTitle: '退出 18comic',
                confirmMessage: '确定退出 18comic 账号？已保存的登录会话将被清除。',
                confirmText: '退出',
                successToast: '已退出 18comic',
                behavior: 'logout',
              },
            ],
            loginMethods: [
              {
                id: 'password',
                label: '登录 18comic (JM)',
                endpoint: '/providers/jm/admin/login',
                method: 'POST',
                submitLabel: '登录 18comic',
                fields: [
                  {
                    name: 'username',
                    label: '18comic 用户名',
                    inputType: 'text',
                    required: true,
                    autocomplete: 'username',
                  },
                  {
                    name: 'password',
                    label: '密码',
                    inputType: 'password',
                    required: true,
                    autocomplete: 'current-password',
                  },
                ],
              },
            ],
            extraSections: [
              {
                id: 'lines',
                title: '线路与 CDN 设置',
                description: '开启后会定期自动测速优选线路并保持账号在线。',
                endpoint: '/providers/jm/admin/settings',
                method: 'POST',
                submitLabel: '保存线路与 CDN',
                fields: [
                  {
                    name: 'apiDomain',
                    label: 'API 线路',
                    inputType: 'select',
                    optionsSource: 'jm.apiLines',
                    valueSource: 'jm.apiDomain',
                    allowCustom: true,
                    customLabel: '自定义 API 域名',
                    customPlaceholder: 'www.cdnutc.club',
                  },
                  {
                    name: 'imgCdn',
                    label: '图片 CDN',
                    inputType: 'select',
                    options: [
                      { value: '', label: '自动（服务器推荐图床）' },
                      { value: 'main', label: '主线路直连（不使用 CDN）' },
                    ],
                    optionsSource: 'jm.imgCdns',
                    valueSource: 'jm.imgCdn',
                    allowCustom: true,
                    customLabel: '自定义图片 CDN 域名',
                    customPlaceholder: 'cdn-msp3.jmapiproxy3.cc',
                  },
                  {
                    name: 'autoKeepAlive',
                    label: '自动保持连接',
                    inputType: 'checkbox',
                    valueSource: 'jm.autoKeepAlive',
                    immediateSubmit: true,
                  },
                ],
                actions: [
                  {
                    id: 'refresh-lines',
                    label: '刷新官方线路',
                    method: 'POST',
                    endpoint: '/providers/jm/admin/lines?refresh=1',
                    busyLabel: '刷新中…',
                    behavior: 'custom',
                  },
                  {
                    id: 'tcping',
                    label: '立即测速优选',
                    method: 'POST',
                    endpoint: '/providers/jm/admin/tcping',
                    busyLabel: '测速中…',
                    behavior: 'custom',
                  },
                ],
              },
            ],
          },
        },
        network: { supportsProxy: true, supportsNodes: true, defaultTimeoutSecs: 30, maxRetries: 2 },
        reader: { chapters: true, resolutions: false, reloadToken: false, descrambledImages: true },
        favorites: { supported: true, cloudSync: true, categories: false, localOnly: false },
        subscription: { supported: false, authors: false, tags: false, adminOnly: false },
        community: { popularity: { field: 'likes', label: 'Likes', labels: { 'zh-CN': '点赞数', 'zh-TW': '按讚數' }, minimum: 200, relaxed: [100, 0], preview: true }, comments: true, commentsEndpoint: true, rating: false, likes: true },
        download: { supported: true, multiChapter: true, tokenIsChapterOrGid: true },
        linkParser: { supported: true, hosts: ['18comic.vip', '18comic.org'] },
      },
      config: {
        enabled: true,
        searchWeight: 1.0,
        network: { timeoutSecs: 30, maxRetries: 2, supportsProxy: true, supportsNodes: true },
        defaults: {
          username: '', loginUsername: '', password: '', uid: '', avs: '',
          apiDomain: '', imgCdn: '', autoKeepAlive: false,
        },
      },
    };
  },

  invoke(req) {
    try {
      return this.dispatch(req);
    } catch (err) {
      const lang = req?.ctx?.language;
      if (err?.message && (lang === 'en' || lang === 'zh-TW')) {
        err.message = translateError(err.message, lang);
      }
      throw err;
    }
  },

  dispatch(req) {
    const method = req?.method || '';
    const params = req?.params || {};
    switch (method) {
      case 'valid_gallery':
        return { valid: validGallery(params.gid, params.token) };
      case 'parse_link': {
        const input = String(params.input || '').trim();
        const bare = input.match(/^(?:jm)?([1-9]\d{0,9})$/i);
        if (bare) return { providerId: 'jm', gid: bare[1], token: null, isChapter: false };
        const m = input.match(/^(?:https?:\/\/)?(?:www\.)?([a-z0-9.-]+)\/(album|photo)\/([1-9]\d{0,9})(?:\/|$|\?)/i);
        if (m && /(?:^|\.)(?:18comic|18jm|jm-?comic|jmtt|jm18|jm365|jm)[0-9]*\.[a-z]+$/i.test(m[1])) {
          return { providerId: 'jm', gid: m[3], token: null, isChapter: m[2].toLowerCase() === 'photo' };
        }
        return null;
      }
      case 'matches_image_host':
        return { matched: allowedImageHost(params.host) };
      case 'image_fetch_spec':
        return {
          referer: refererFor(),
          userAgent: jcon('userAgent'),
          extraHeaders: [
            ['X-Requested-With', 'com.JMComic3.app'],
            ['Accept', 'image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8'],
          ],
        };
      case 'descramble_segments': {
        const q = params.query || {};
        const aid = Number(q.jm_aid) || 0;
        const img = String(q.jm_img || '');
        const sid = Number(q.jm_sid) || 0;
        const n = (aid > 0 && img) ? jcon('scrambleNum', { photoId: aid, filename: img, scrambleId: sid }) : 0;
        return { segments: n };
      }
      case 'search':
        return handleSearch(params);
      case 'preview': {
        const gid = String(params.gid || '');
        if (!validGallery(gid, gid)) throw httpError(400, 'Invalid gallery id');
        if (params.query?.pagesOnly === '1' && params.query?.photo !== '1') {
          return { gid, token: gid, pages: albumPages(rawAlbum(gid)) };
        }
        const setting = ensureSetting();
        const imgHost = effectiveImgHost(setting.imgHost);
        let albumId = gid;
        const isPhoto = params.query?.photo === '1';
        if (isPhoto) {
          const ch = rawChapter(gid);
          const sid = idStr(ch?.series_id);
          if (sid) albumId = sid;
        }
        const album = Object.assign({}, rawAlbum(albumId), { id: albumId });
        const card = buildCard(album, imgHost);
        if (!card) throw httpError(502, 'Invalid JM album');
        if (card.likes === null) card.likes = webLikes(albumId);
        if (isPhoto) card.token = gid;
        // Include album native tags/authors/works/actors on preview so unified search
        // can verify fuzzy tag recall in 1 single fast request (no chapter image fetch)!
        const cardTags = [];
        for (const [field, ns] of [['author', 'artist'], ['works', 'parody'], ['actors', 'character'], ['tags', 'tag']]) {
          const list = (Array.isArray(album?.[field]) ? album[field] : [])
            .map((v) => String(v || '').trim())
            .filter(Boolean);
          for (const name of list) cardTags.push(`${ns}:${name}`);
        }
        if (cardTags.length) card.tags = cardTags;
        return card;
      }
      case 'gallery':
        return handleGallery(params.gid, params.token);
      case 'page':
        return handlePage(params.gid, params.token, params.page);
      case 'chapter_page_count': {
        const cid = idStr(params.chapterId);
        if (!cid) throw httpError(400, 'Invalid chapter id');
        const ch = rawChapter(cid);
        return { pages: chapterImages(ch).length };
      }
      case 'comments': {
        if (!validGallery(params.gid, params.token)) throw httpError(400, 'Invalid gallery');
        const data = getApi(EP_FORUM, [['mode', 'all'], ['aid', String(params.gid)], ['page', String(Number(params.page) || 1)]], false);
        if (!Array.isArray(data?.list)) throw httpError(502, 'Invalid JM comments');
        return { comments: data.list.map(mapComment), total: countU64(data.total) };
      }
      case 'favorite': {
        if (!validGallery(params.gid, params.token)) throw httpError(400, 'Invalid gallery id');
        if (!avsCookie()) throw httpError(401, '请先在管理页登录 18comic 账号');
        const fresh = getApi(EP_ALBUM, [['id', String(params.gid)]], false);
        const current = Boolean(fresh?.is_favorite);
        if (!params.body || params.body === null) return { favorited: current };
        if (typeof params.body.favorited !== 'boolean') throw httpError(400, '无效的收藏操作');
        if (params.body.favorited !== current) {
          requestApiOnDomain(apiDomain(), 'POST', EP_FAVORITE, [], { aid: String(params.gid) }, false);
          albumCache.delete(String(params.gid));
        }
        return { ok: true, favorited: params.body.favorited };
      }
      case 'cloud_history': {
        if (!avsCookie()) return [];
        try {
          const setting = ensureSetting();
          const imgHost = effectiveImgHost(setting.imgHost);
          const data = getApi(EP_WATCH_LIST, [['page', '1']], false);
          return (Array.isArray(data?.list) ? data.list : []).map((it) => buildCard(it, imgHost)).filter(Boolean);
        } catch { return []; }
      }
      case 'health':
      case 'auth_status': {
        try {
          settingCache = null;
          const setting = ensureSetting();
          const activeImg = effectiveImgHost(setting.imgHost);
          if (avsCookie()) requestApiOnDomain(apiDomain(), 'POST', EP_LOGIN, [], null, false);
          return { ok: true, domain: apiDomain(), apiDomain: apiDomain(), imgHost: activeImg };
        } catch (e) {
          return { ok: false, error: e.message || '连接失败', domain: apiDomain(), apiDomain: apiDomain() };
        }
      }
      case 'settings_summary': {
        const c = getConfig();
        const curApi = apiDomain();
        const curCdn = imgCdnSetting();
        const autoKeep = Boolean(c?.jm?.autoKeepAlive);
        const hasPwd = Boolean(c?.jm?.password);
        const cdnLabel = !curCdn ? '自动（服务器推荐）' : curCdn === 'main' ? '主线路直连' : curCdn;
        const keepLine = autoKeep
          ? (keepAliveState?.lastMessage ? `自动保活：已开启（${keepAliveState.lastMessage}）` : '自动保活：已开启')
          : '自动保活：未开启';
        const statusLines = [
          `API 线路：${curApi || '默认'}${keepAliveState?.bestApiMs ? ` (${keepAliveState.bestApiMs} ms)` : ''}`,
          `图片 CDN：${cdnLabel}${keepAliveState?.bestCdnMs ? ` (${keepAliveState.bestCdnMs} ms)` : ''}`,
          keepLine,
        ];
        if (autoKeep && !hasPwd) {
          statusLines.push('提示：请重新输入账号密码登录一次，以保存自动重登凭据');
        }
        return {
          loggedIn: Boolean(avsCookie()),
          username: c?.jm?.username || '',
          uid: c?.jm?.uid || '',
          apiDomain: curApi,
          imgCdn: curCdn,
          autoKeepAlive: autoKeep,
          hasSavedPassword: hasPwd,
          keepAlive: keepAliveState,
          apiLines: presetApiLines(),
          imgCdns: presetImgCdns(),
          statusLines,
        };
      }
      case 'admin_action': {
        const action = String(params.action || '');
        if (action === 'status') return this.invoke({ method: 'health', params: {} });
        if (action === 'lines') {
          const result = handleLines(params.query?.refresh === '1');
          result.message = result.refreshed ? '已获取 ' + result.apiLines.length + ' 条 API 线路'
            : result.error ? '已保留内置线路（' + result.error + '）' : '已使用当前线路列表';
          return result;
        }
        if (action === 'login') return handleLogin(params.body?.username, params.body?.password);
        if (action === 'logout') return handleLogout();
        if (action === 'settings') {
          const body = params.body || {};
          const cfg = getConfig();
          const jm = Object.assign({}, cfg.jm || {});
          if (body.apiDomain !== undefined) {
            const d = normalizeDomain(body.apiDomain);
            if (d === null) throw httpError(400, '18comic API 域名无效');
            jm.apiDomain = d;
          }
          if (body.imgCdn !== undefined) {
            const c = normalizeImgCdn(body.imgCdn);
            if (c === null) throw httpError(400, '18comic 图片 CDN 域名无效');
            jm.imgCdn = c;
          }
          if (typeof body.autoKeepAlive === 'boolean') jm.autoKeepAlive = body.autoKeepAlive;
          eh.configPatch(JSON.stringify({ jm }));
          settingCache = null;
          anonCookies.clear();
          return { ok: true };
        }
        if (action === 'tcping') {
          const { bestApi, bestCdn } = tcpingBest();
          let loginStatus = '';
          try { loginStatus = checkAndRelogin(); } catch (e) { loginStatus = e.message; }
          return {
            ok: Boolean(bestApi || bestCdn),
            apiDomain: apiDomain(),
            imgCdn: imgCdnSetting(),
            bestApi: bestApi ? bestApi.host : null,
            bestApiMs: bestApi ? bestApi.ms : null,
            bestCdn: bestCdn ? bestCdn.host : null,
            bestCdnMs: bestCdn ? bestCdn.ms : null,
            loginStatus,
            message: '测速完成 · API ' + (bestApi ? bestApi.host + ' (' + bestApi.ms + 'ms)' : '未切换')
              + ' · CDN ' + (bestCdn ? bestCdn.host + ' (' + bestCdn.ms + 'ms)' : '未切换')
              + (loginStatus ? ' · ' + loginStatus : ''),
          };
        }
        throw httpError(404, 'Not found');
      }
      case 'tick':
        handleTick();
        return { ok: true };
      default:
        throw httpError(400, `Unsupported plugin method: ${method}`);
    }
  },
};
