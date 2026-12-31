'use strict';

/**
 * EH Web Plugin: Nhentai (nh)
 *
 * Pure readable JavaScript plugin (zero native DLLs).
 * Connects to nhentai.net via the official API v2 (https://nhentai.net/api/v2/docs).
 */

const VERSION = '2.0.0pre6';
const API_BASE = 'https://nhentai.net/api/v2';
const USER_AGENT = `EH-Web/${VERSION} (https://github.com/AndyZhang32767/eh-web)`;
const REFERER = 'https://nhentai.net/';

const IMAGE_SERVERS = [
  'https://i1.nhentai.net',
  'https://i2.nhentai.net',
  'https://i3.nhentai.net',
  'https://i4.nhentai.net',
];
const THUMB_SERVERS = [
  'https://t1.nhentai.net',
  'https://t2.nhentai.net',
  'https://t3.nhentai.net',
  'https://t4.nhentai.net',
];

const COUNTRIES = [
  { code: 'cn', lang: 'chinese', label: '中文' },
  { code: 'jp', lang: 'japanese', label: '日语' },
  { code: 'us', lang: 'english', label: '英语' },
];
const LANGUAGE_IDS = [
  [29963, 'cn'],
  [12227, 'us'],
  [6346, 'jp'],
];

const EH_NAMESPACES = {
  language: 'language', l: 'language',
  artist: 'artist', a: 'artist',
  parody: 'parody', p: 'parody',
  character: 'character', c: 'character',
  group: 'group', g: 'group',
  female: 'female', f: 'female',
  male: 'male', m: 'male',
  mixed: 'mixed', x: 'mixed',
  other: 'other', o: 'other',
  location: 'location',
  cosplayer: 'cosplayer', cos: 'cosplayer',
  reclass: 'reclass', r: 'reclass',
  temp: 'temp',
};

const CACHE_TTL_MS = 600_000;
const CACHE_SIZE = 64;
const galleryCache = new Map();

function translateError(message, lang) {
  const messages = lang === 'en' ? {
      '请输入有效的 Nhentai API Key': 'Enter a valid nHentai API key.',
      '未能读取 Nhentai 用户名': 'Could not read the nHentai username.',
      'Nhentai 账号凭证无效或已过期，请在管理页重新登录': 'The nHentai credentials are invalid or expired. Sign in again in Admin.',
      'nhentai 返回了 Cloudflare 验证页面，请更换代理节点后重试': 'nHentai requires Cloudflare verification. Try a different proxy.',
      'nhentai 请求过于频繁，请稍后再试（未登录时每分钟最多搜索 10 次）': 'Too many nHentai requests. Try again later. Signed-out users can search 10 times per minute.',
  } : {
      '请输入有效的 Nhentai API Key': '請輸入有效的 nHentai API 金鑰',
      '未能读取 Nhentai 用户名': '無法讀取 nHentai 使用者名稱',
      'Nhentai 账号凭证无效或已过期，请在管理页重新登录': 'nHentai 帳號憑證無效或已過期，請在管理頁面重新登入',
      'nhentai 返回了 Cloudflare 验证页面，请更换代理节点后重试': 'nHentai 要求 Cloudflare 驗證，請切換代理節點後重試',
      'nhentai 请求过于频繁，请稍后再试（未登录时每分钟最多搜索 10 次）': 'nHentai 請求過於頻繁，請稍後再試（未登入時每分鐘最多搜尋 10 次）',
  };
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

function getApiKey() {
  const cfg = getConfig();
  return String(cfg?.nh?.apiKey || '').trim();
}

function maskValue(raw) {
  const chars = Array.from(String(raw || ''));
  if (!chars.length) return '';
  return chars.slice(0, 4).join('') + '…' + chars.slice(Math.max(0, chars.length - 2)).join('');
}

function validGallery(gid, token) {
  return /^[1-9]\d{0,9}$/.test(String(gid || '')) && /^\d{1,16}$/.test(String(token || ''));
}

function formatUtcDate(seconds) {
  const d = new Date(Number(seconds || 0) * 1000);
  const pad = (n) => String(n).padStart(2, '0');
  return `${d.getUTCFullYear()}-${pad(d.getUTCMonth() + 1)}-${pad(d.getUTCDate())} ${pad(d.getUTCHours())}:${pad(d.getUTCMinutes())}`;
}

function mediaUrl(servers, relPath, seed) {
  const p = String(relPath || '');
  if (!/^galleries\/\d{1,16}\/[\w.]{1,64}$/.test(p)) return null;
  const idx = Math.abs(Number(seed) || 0) % servers.length;
  return `${servers[idx]}/${p}`;
}

function buildUrl(path, queryPairs) {
  if (!queryPairs || !queryPairs.length) return `${API_BASE}${path}`;
  const qs = queryPairs
    .map(([k, v]) => `${eh.urlEncode(String(k))}=${eh.urlEncode(String(v))}`)
    .join('&');
  return `${API_BASE}${path}?${qs}`;
}

function requestJson(method, path, queryPairs, explicitKey) {
  const key = explicitKey !== undefined ? String(explicitKey || '').trim() : getApiKey();
  const headers = {
    'User-Agent': USER_AGENT,
    Accept: 'application/json',
  };
  if (key) headers.Authorization = `Key ${key}`;
  const resp = JSON.parse(eh.http(JSON.stringify({
    method,
    url: buildUrl(path, queryPairs),
    headers,
    timeoutMs: 30000,
  })));
  if (resp.error && !resp.status) {
    throw httpError(502, `连接 nhentai 失败：${resp.error}`);
  }
  if (resp.ok) {
    try {
      return JSON.parse(resp.text || 'null');
    } catch (e) {
      throw httpError(502, `nhentai 返回了无法识别的数据：${e.message}`);
    }
  }
  const challenge = String(resp.headers?.['cf-mitigated'] || '') === 'challenge';
  let body = null;
  try { body = JSON.parse(resp.text || 'null'); } catch { /* ignore */ }
  const detail = body?.error || body?.detail || '';
  if (challenge) throw httpError(403, 'nhentai 返回了 Cloudflare 验证页面，请更换代理节点后重试');
  if (resp.status === 401) throw httpError(401, 'Nhentai 账号凭证无效或已过期，请在管理页重新登录');
  if (resp.status === 404) throw httpError(404, 'nhentai 上找不到该画廊');
  if (resp.status === 429) throw httpError(429, 'nhentai 请求过于频繁，请稍后再试（未登录时每分钟最多搜索 10 次）');
  throw httpError(resp.status || 502, detail ? `nhentai：${detail}` : `nhentai HTTP ${resp.status}`);
}

function getJson(path, queryPairs) {
  return requestJson('GET', path, queryPairs || []);
}

function quoteTerm(negate, namespace, value) {
  const val = /\s/.test(value) ? `"${value}"` : value;
  return namespace ? `${negate}${namespace}:${val}` : `${negate}${val}`;
}

function convertTerm(term) {
  let rest = String(term || '').replace(/^~+/, '');
  let negate = '';
  if (rest.startsWith('-')) {
    negate = '-';
    rest = rest.slice(1).replace(/^~+/, '');
  }
  const bare = rest.startsWith('weak:') ? rest.slice(5) : rest;
  let prefix = null;
  let value = bare;
  const colonIdx = bare.indexOf(':');
  if (colonIdx > 0 && !bare.slice(0, colonIdx).includes('"')) {
    prefix = bare.slice(0, colonIdx).toLowerCase();
    value = bare.slice(colonIdx + 1);
  }
  value = value.replace(/"/g, '').trim().replace(/\$+$/, '').trim();
  if (!value) return null;

  let namespace = null;
  if (prefix === null || prefix === 'title') {
    namespace = null;
  } else if (prefix === 'tag' || prefix === 'tags') {
    namespace = 'tag';
  } else if (prefix === 'category') {
    namespace = 'category';
  } else if (prefix === 'pages' || prefix === 'favorites' || prefix === 'uploaded') {
    return `${negate}${prefix}:${value}`;
  } else if (prefix === 'uploader' || prefix === 'comment' || prefix === 'favnote' || prefix === 'gid') {
    return null;
  } else {
    const mapped = EH_NAMESPACES[prefix];
    if (mapped === 'language' || mapped === 'artist' || mapped === 'parody' || mapped === 'character' || mapped === 'group') {
      namespace = mapped;
    } else if (mapped === 'female' || mapped === 'male' || mapped === 'mixed' || mapped === 'other' || mapped === 'location' || mapped === 'cosplayer') {
      namespace = 'tag';
    } else if (mapped) {
      return null;
    } else {
      return quoteTerm(negate, null, bare.replace(/"/g, '').trim());
    }
  }
  return quoteTerm(negate, namespace, value);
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

function formatNhNativeTarget(negate, ns, name) {
  const clean = String(name || '').replace(/"/g, '').trim();
  if (!clean) return null;
  const n = String(ns || '').toLowerCase();
  if (['tag', 'artist', 'parody', 'character', 'group', 'language', 'category'].includes(n)) {
    return quoteTerm(negate, n, clean);
  }
  return quoteTerm(negate, 'tag', clean);
}

function planNhBranches({ tokens, text }, hostUtdTerms, filters = '') {
  text = [filters, text].filter(Boolean).join(' ');
  if (!tokens.length) return [text];
  let utdTerms = Array.isArray(hostUtdTerms) && hostUtdTerms.length ? hostUtdTerms : null;
  if (!utdTerms && typeof eh.utdLoaded === 'function' && eh.utdLoaded()) {
    try {
      utdTerms = JSON.parse(eh.utdResolve('nh', JSON.stringify(tokens.filter(t => !/^OR$/i.test(t)))) || '[]');
    } catch { utdTerms = null; }
  }
  const utdByRaw = new Map();
  if (Array.isArray(utdTerms)) {
    for (const item of utdTerms) {
      if (item?.raw && !utdByRaw.has(item.raw)) utdByRaw.set(item.raw, item);
    }
  }

  const MAX_BRANCHES = 8;
  const andGroups = [];
  const orGroups = [];
  const excludes = [];

  for (const tok of tokens) {
    if (tok.toUpperCase() === 'OR') continue;
    const utd = utdByRaw.get(tok);
    const isExclude = utd ? utd.operator === 'exclude' : tok.startsWith('-');
    const isOr = utd ? utd.operator === 'or' : tok.startsWith('~');
    const negate = isExclude ? '-' : '';

    let candidates = [];
    if (Array.isArray(utd?.targets) && utd.targets.length) {
      const seen = new Set();
      for (const t of utd.targets) {
        const formatted = formatNhNativeTarget(negate, t.ns, t.name);
        if (formatted && !seen.has(formatted)) {
          seen.add(formatted);
          candidates.push(formatted);
        }
        if (candidates.length >= 4) break;
      }
    } else {
      const fallback = convertTerm(tok);
      if (fallback) candidates.push(fallback);
    }
    if (!candidates.length) continue;
    if (isExclude) {
      excludes.push(...candidates);
    } else if (isOr) {
      orGroups.push(candidates);
    } else {
      andGroups.push(candidates);
    }
  }

  const branches = [];
  const seen = new Set();
  const push = (parts) => {
    const q = [...parts, ...excludes, text].filter(Boolean).join(' ');
    if (!q || seen.has(q) || branches.length >= MAX_BRANCHES) return;
    seen.add(q);
    branches.push(q);
  };

  if (andGroups.length) {
    let combos = [[]];
    for (const grp of andGroups) {
      const next = [];
      for (const prefix of combos) {
        for (const t of grp) {
          next.push([...prefix, t]);
          if (next.length >= MAX_BRANCHES) break;
        }
        if (next.length >= MAX_BRANCHES) break;
      }
      combos = next;
    }
    if (orGroups.length) {
      const flatOr = orGroups.flat();
      for (const base of combos) {
        for (const ot of flatOr) push([...base, ot]);
      }
    } else {
      for (const base of combos) push(base);
    }
  } else if (orGroups.length) {
    for (const grp of orGroups) {
      for (const t of grp) push([t]);
    }
  } else if (excludes.length) {
    push([]);
  }
  return branches.length ? branches : [text];
}

function decodeNhCursor(raw) {
  const s = String(raw || '');
  if (!s.startsWith('nh_mb:')) return null;
  try {
    const obj = JSON.parse(eh.base64Decode(s.slice(6)));
    if (obj && Array.isArray(obj.pages)) return obj;
  } catch { /* ignore */ }
  return null;
}

function encodeNhCursor(state) {
  return 'nh_mb:' + eh.base64Encode(JSON.stringify(state));
}

function countryTerms(codes) {
  if (!codes) return [];
  const selected = new Set();
  for (const code of String(codes).split(',')) {
    const entry = COUNTRIES.find((c) => c.code === code);
    if (!entry) throw httpError(400, '国家/地区筛选无效');
    selected.add(entry.lang);
  }
  if (selected.size === 0 || selected.size === COUNTRIES.length) return [];
  if (selected.size === 1) return [`language:${[...selected][0]}`];
  return COUNTRIES.filter((c) => !selected.has(c.lang)).map((c) => `-language:${c.lang}`);
}

function rawGallery(gid) {
  const key = String(gid);
  const now = Date.now();
  const cached = galleryCache.get(key);
  if (cached && now - cached.ts < CACHE_TTL_MS) {
    return cached.data;
  }
  const data = getJson(`/galleries/${key}`);
  if (galleryCache.size >= CACHE_SIZE) {
    for (const [k, v] of galleryCache.entries()) {
      if (now - v.ts >= CACHE_TTL_MS) galleryCache.delete(k);
    }
    if (galleryCache.size >= CACHE_SIZE) galleryCache.clear();
  }
  galleryCache.set(key, { ts: now, data });
  return data;
}

function checkedGallery(gid, token) {
  if (!validGallery(gid, token)) throw httpError(400, 'Invalid gallery id');
  const raw = rawGallery(gid);
  if (String(raw?.media_id || '') !== String(token)) {
    throw httpError(404, 'nhentai 画廊编号不匹配');
  }
  return raw;
}

function buildCard(g) {
  const id = Number(g?.id);
  const token = String(g?.media_id || '');
  if (!Number.isFinite(id) || id <= 0 || !/^\d{1,16}$/.test(token)) return null;
  const tagIds = new Set(Array.isArray(g.tag_ids) ? g.tag_ids.map(Number) : []);
  const langMatch = LANGUAGE_IDS.find(([tid]) => tagIds.has(tid));
  return {
    gid: id,
    token,
    title: g.english_title || '',
    titleJpn: g.japanese_title || '',
    thumb: mediaUrl(THUMB_SERVERS, g.thumbnail, id),
    pages: g.num_pages ?? null,
    favorites: g.num_favorites ?? null,
    language: langMatch ? langMatch[1] : null,
    category: null,
    rating: null,
    uploader: null,
  };
}

function parsePageNum(raw, key) {
  const v = String(raw?.[key] || '');
  if (!v) return null;
  if (!/^[1-9]\d{0,4}$/.test(v)) {
    throw httpError(400, '请输入有效的页数范围，最少页数应小于或等于最多页数');
  }
  return Number(v);
}

function handleSearch(params) {
  const raw = params?.raw || {};
  const parts = searchParts(params);
  const kind = String(raw.type || '');
  if (kind === 'watched') {
    throw httpError(400, 'Nhentai 不支持订阅，请使用随机或切换到 EH/EX');
  }
  let page = 1;
  for (const k of ['next', 'prev']) {
    const n = Number(raw[k]);
    if (Number.isInteger(n) && n >= 1 && n <= 1_000_000) {
      page = n;
      break;
    }
  }

  if (kind === 'favorites') {
    if (!getApiKey()) throw httpError(401, '请先在管理页登录 Nhentai 账号以查看收藏');
    const qPairs = [['page', String(page)]];
    const converted = [...parts.tokens.map(convertTerm), parts.text].filter(Boolean).join(' ');
    if (converted) qPairs.push(['q', converted]);
    const data = getJson('/favorites', qPairs);
    const items = Array.isArray(data?.result) ? data.result : [];
    const totalPages = Number(data?.num_pages) || 1;
    const galleries = items.map(buildCard).filter(Boolean);
    return {
      galleries,
      next: page < totalPages ? String(page + 1) : null,
      prev: page > 1 ? String(page - 1) : null,
      favCats: [],
      notice: galleries.length ? null : '暂无收藏的画廊',
    };
  }

  const sort = raw.sort || 'date';
  if (!['date', 'popular', 'popular-today', 'popular-week', 'popular-month'].includes(sort)) {
    throw httpError(400, '排序参数无效');
  }

  let items = [];
  let totalPages = 1;
  if (kind === 'popular') {
    const data = getJson('/galleries/popular');
    items = Array.isArray(data) ? data : [];
  } else {
    const suffixTerms = [...countryTerms(raw.countries || '')];
    const minP = parsePageNum(raw, 'minPages');
    const maxP = parsePageNum(raw, 'maxPages');
    if (minP !== null && maxP !== null && minP > maxP) {
      throw httpError(400, '请输入有效的页数范围，最少页数应小于或等于最多页数');
    }
    if (minP !== null) suffixTerms.push(`pages:>=${minP}`);
    if (maxP !== null) suffixTerms.push(`pages:<=${maxP}`);
    const suffix = suffixTerms.join(' ').trim();

    const branches = planNhBranches(parts, params?.utdTerms, suffix);

    if (branches.length > 1) {
      const incoming = decodeNhCursor(raw.next);
      const pages = branches.map((_, i) => (incoming && Number.isInteger(incoming.pages[i]) ? incoming.pages[i] : 1));
      const exhausted = branches.map((_, i) => Boolean(incoming?.exhausted?.[i]));
      const activeIdx = [];
      const reqs = [];
      const headers = { Accept: 'application/json', 'User-Agent': USER_AGENT };
      const apiKey = getApiKey();
      if (apiKey) headers.Authorization = `Key ${apiKey}`;
      for (let i = 0; i < branches.length; i++) {
        if (exhausted[i]) continue;
        activeIdx.push(i);
        const q = branches[i] || 'pages:>0';
        const url = `${API_BASE}/search?query=${eh.urlEncode(q)}&page=${pages[i]}&sort=${eh.urlEncode(sort)}`;
        reqs.push({ method: 'GET', url, headers, timeoutMs: 25000, followRedirects: true });
      }
      if (!activeIdx.length) {
        return { galleries: [], next: null, prev: null, favCats: [], notice: '没有更多结果' };
      }
      const resps = JSON.parse(eh.httpBatch(JSON.stringify(reqs), JSON.stringify({ concurrency: Math.min(4, reqs.length) })));
      const perBranch = [];
      let anyOk = false;
      for (let k = 0; k < activeIdx.length; k++) {
        const idx = activeIdx[k];
        const r = resps[k];
        if (!r || !r.ok) continue;
        anyOk = true;
        try {
          const data = JSON.parse(r.text || '{}');
          const list = Array.isArray(data?.result) ? data.result : [];
          const tp = Number(data?.num_pages) || 1;
          perBranch.push(list.map(buildCard).filter(Boolean));
          if (pages[idx] < tp) pages[idx] += 1;
          else exhausted[idx] = true;
        } catch { exhausted[idx] = true; }
      }
      if (!anyOk) throw httpError(502, 'nhentai 多分支搜索失败');
      const galleries = [];
      const seen = new Set();
      let round = 0;
      let added = true;
      while (added) {
        added = false;
        for (const list of perBranch) {
          if (round < list.length) {
            added = true;
            const c = list[round];
            if (!seen.has(c.gid)) { seen.add(c.gid); galleries.push(c); }
          }
        }
        round += 1;
      }
      const hasMore = exhausted.some((ex) => !ex);
      return {
        galleries,
        next: hasMore ? encodeNhCursor({ pages, exhausted }) : null,
        prev: null,
        favCats: [],
        notice: galleries.length ? null : '没有找到匹配的画廊',
      };
    }

    const text = branches[0] || '';
    const data = (!text && sort === 'date')
      ? getJson('/galleries', [['page', String(page)], ['per_page', '25']])
      : getJson('/search', [['query', text || 'pages:>0'], ['page', String(page)], ['sort', sort]]);
    items = Array.isArray(data?.result) ? data.result : [];
    totalPages = Number(data?.num_pages) || 1;
  }

  const galleries = items.map(buildCard).filter(Boolean);
  return {
    galleries,
    next: page < totalPages ? String(page + 1) : null,
    prev: page > 1 ? String(page - 1) : null,
    favCats: [],
    notice: galleries.length ? null : 'nhentai 上没有符合条件的画廊',
  };
}

function handlePreview(gid) {
  if (!/^[1-9]\d{0,9}$/.test(String(gid || ''))) throw httpError(400, 'Invalid gallery id');
  const raw = rawGallery(gid);
  const tagIds = (raw?.tags || []).map((t) => Number(t.id)).filter(Number.isFinite);
  const title = raw?.title || {};
  const thumb = raw?.thumbnail?.path || raw?.cover?.path || '';
  const result = buildCard({
    id: raw.id,
    media_id: raw.media_id,
    tag_ids: tagIds,
    english_title: title.english || title.pretty || '',
    japanese_title: title.japanese || '',
    num_pages: raw.num_pages,
    num_favorites: raw.num_favorites,
    thumbnail: thumb,
  });
  if (!result) throw httpError(502, 'Invalid nhentai gallery');
  return result;
}

function handleGallery(gid, token) {
  const raw = checkedGallery(gid, token);
  const id = Number(raw.id) || 0;
  let category = '';
  let language = null;
  const groups = ['language', 'parody', 'character', 'group', 'artist', 'tag'].map((ns) => [ns, []]);
  for (const tag of raw.tags || []) {
    const kind = String(tag?.type || '');
    const name = String(tag?.name || '');
    if (!name) continue;
    if (kind === 'category') { category = name; continue; }
    if (kind === 'language' && !language) {
      const found = COUNTRIES.find((c) => c.lang === name);
      if (found) language = found.code;
    }
    const g = groups.find(([ns]) => ns === kind);
    if (g) g[1].push({ name, ns: kind });
  }
  const tags = groups
    .filter(([, list]) => list.length > 0)
    .map(([namespace, list]) => ({ namespace, tags: list }));

  const thumbs = (raw.pages || [])
    .filter((p) => Number.isFinite(Number(p?.number)))
    .map((p) => {
      const number = Number(p.number);
      return {
        page: number,
        ptoken: token,
        title: `第 ${number} 页`,
        sprite: {
          url: mediaUrl(THUMB_SERVERS, p.thumbnail, number),
          x: 0, y: 0,
          w: p.thumbnail_width,
          h: p.thumbnail_height,
        },
      };
    });

  const info = {};
  const langInfo = COUNTRIES.find((c) => c.code === language);
  if (langInfo) info['语言'] = langInfo.label;
  if (Number.isFinite(Number(raw.upload_date))) {
    info['上传时间'] = `${formatUtcDate(raw.upload_date)} UTC`;
  }
  info['页数'] = raw.num_pages;
  info['收藏数'] = raw.num_favorites;
  const scanlator = String(raw.scanlator || '').trim();
  if (scanlator) info['翻译组'] = scanlator;

  let favorited = false;
  if (getApiKey()) {
    try {
      const fav = getJson(`/galleries/${gid}/favorite`);
      favorited = Boolean(fav?.favorited);
    } catch { /* ignore */ }
  }

  const title = raw.title || {};
  return {
    title: title.english || title.pretty || '',
    titleJpn: title.japanese || '',
    category,
    uploader: '',
    cover: mediaUrl(THUMB_SERVERS, raw?.cover?.path, id) || mediaUrl(THUMB_SERVERS, raw?.thumbnail?.path, id),
    info,
    pages: Number(raw.num_pages) || thumbs.length,
    rating: null,
    ratingCount: 0,
    favorited,
    favoriteName: null,
    tags,
    thumbs,
    detailPageCount: 1,
    detailPage: 0,
    comments: [],
    language,
    site: 'nh',
  };
}

function handlePage(gid, token, pageStr) {
  if (!/^[1-9]\d{0,6}$/.test(String(pageStr || ''))) throw httpError(400, 'Invalid page id');
  const number = Number(pageStr);
  const raw = checkedGallery(gid, token);
  const entry = (raw.pages || []).find((p) => Number(p?.number) === number);
  if (!entry) throw httpError(404, `找不到第 ${number} 页`);
  const src = mediaUrl(IMAGE_SERVERS, entry.path, number);
  if (!src) throw httpError(502, 'nhentai 图片地址无效');
  return {
    src,
    nl: null,
    referer: REFERER,
    original: src,
    info: `${entry.width} × ${entry.height}`,
  };
}

function handleComments(gid, token, page) {
  if (!validGallery(gid, token)) throw httpError(400, 'Invalid gallery');
  const p = Number(page) || 1;
  const data = getJson(`/galleries/${gid}/comments`, [['page', String(p)]]);
  if (!Array.isArray(data?.result)) throw httpError(502, 'Invalid NH comments');
  const comments = data.result.map((row) => ({
    head: row?.poster?.username ?? null,
    score: Number.isFinite(Number(row?.post_date)) ? formatUtcDate(row.post_date) : null,
    text: row?.body ?? '',
  }));
  return { comments, more: p < (Number(data.num_pages) || 1) };
}

function handleFavorite(gid, token, body) {
  if (!validGallery(gid, token)) throw httpError(400, 'Invalid gallery id');
  if (!getApiKey()) throw httpError(401, '请先在管理页登录 Nhentai 账号');
  const path = `/galleries/${gid}/favorite`;
  if (!body || body === null) {
    const data = getJson(path);
    return { favorited: Boolean(data?.favorited) };
  }
  if (typeof body.favorited !== 'boolean') throw httpError(400, '无效的收藏操作');
  const data = requestJson(body.favorited ? 'POST' : 'DELETE', path, []);
  return {
    ok: true,
    favorited: typeof data?.favorited === 'boolean' ? data.favorited : body.favorited,
    numFavorites: data?.num_favorites ?? null,
  };
}

function handleStatus() {
  try {
    if (getApiKey()) getJson('/user');
    else getJson('/cdn');
    return { ok: true };
  } catch (e) {
    return { ok: false, error: e.message || '连接失败' };
  }
}

function handleLogin(apiKeyRaw) {
  const key = String(apiKeyRaw || '').trim();
  if (!key || key.length > 256 || /[\s\x00-\x1f\x7f]/.test(key)) {
    throw httpError(400, '请输入有效的 Nhentai API Key');
  }
  const user = requestJson('GET', '/user', [], key);
  const username = String(user?.username || '').trim();
  if (!username) throw httpError(502, '未能读取 Nhentai 用户名');
  const userId = user?.id ?? null;
  eh.configPatch(JSON.stringify({ nh: { apiKey: key, username, userId } }));
  return { ok: true, username, userId };
}

function handleLogout() {
  eh.configPatch(JSON.stringify({ nh: { apiKey: '', username: '', userId: null } }));
  return { ok: true };
}

globalThis.plugin = {
  manifest() {
    return {
      id: 'nh',
      tagTranslationMode: 'resolve_untyped',
      tokenBoundToGid: false,
      metadata: {
        id: 'nh',
        shortName: 'NH',
        name: 'Nhentai',
        icon: 'api/plugins/nh/assets/nh.svg',
        favicon: 'api/plugins/nh/assets/nh-favicon.png',
        version: VERSION,
        homepage: 'https://nhentai.net',
        theme: {
          defaultTheme: 'nh-classic',
          accentColor: '#ed2553',
          surfaceTint: '#1f1f1f',
          classicTheme: 'nh-classic',
        },
        nav: {
          home: '首页',
          popular: '热门',
          watched: '随机',
          favorites: '收藏',
          watchedHref: '#/random',
        },
        searchBucket: 'nh',
        searchPlaceholder: '标题或中文标签',
      },
      capabilities: {
        catalog: {
          home: true, popular: true, watched: false, random: true, related: false,
          categoryStandard: 'norm',
          categories: [], singleCategory: false, subToolbars: false,
          categoryMapping: {
            supportsNativeFilter: false,
            supportsMultipleCategories: false,
            supportsCategoryExclusion: false,
            rules: [
              { nativeId: 'doujinshi', canonicalIds: ['doujinshi'], mappingType: 'exact' },
              { nativeId: 'manga', canonicalIds: ['manga'], mappingType: 'exact' },
              { nativeId: 'artistcg', canonicalIds: ['artist_cg'], mappingType: 'exact' },
              { nativeId: 'gamecg', canonicalIds: ['game_cg'], mappingType: 'exact' },
              { nativeId: 'western', canonicalIds: ['western'], mappingType: 'exact' },
              { nativeId: 'non-h', canonicalIds: ['non_h'], mappingType: 'exact' },
              { nativeId: 'imageset', canonicalIds: ['image_set'], mappingType: 'exact' },
              { nativeId: 'cosplay', canonicalIds: ['cosplay'], mappingType: 'exact' },
              { nativeId: 'asianporn', canonicalIds: ['asian_porn'], mappingType: 'exact' },
              { nativeId: 'misc', canonicalIds: ['misc'], mappingType: 'exact' },
            ],
          },
        },
        search: {
          keyword: true, tags: true, multiTag: true, excludeTags: true, orTags: false,
          tagSuggest: true, tagMapping: true, syntaxMode: 'eh',
          languageFilterMode: 'advanced',
          languageParamMap: { chinese: 'cn', japanese: 'jp', english: 'us' },
          languages: [
            { value: 'cn', label: '中文', cssClass: 'country-chip l-cn' },
            { value: 'jp', label: '日本', cssClass: 'country-chip l-jp' },
            { value: 'us', label: '英语', cssClass: 'country-chip l-us' },
          ],
          languageParam: 'countries',
          languageUi: 'chips',
          languageLabel: '指定国家/地区',
          sorts: [
            { value: 'date', label: '最新上传' },
            { value: 'popular', label: '按热门排序' },
          ],
          splitPopularSort: true,
          popularRanges: [
            { value: 'popular', label: '全部时间' },
            { value: 'popular-today', label: '今日' },
            { value: 'popular-week', label: '本周' },
            { value: 'popular-month', label: '本月' },
          ],
          minRating: false, pageRange: false, extraFlags: [], filtersOnPopular: false,
          totalCount: true, nativeRanking: true, cursorPagination: true,
          searchGuide: true, panelTitle: '国家/地区与排序',
          tagSearch: {
            type: 'specified',
            source: 'nh',
            fallbackPolicy: 'keep_original',
            operators: {
              and: true,
              or: false,
              exclude: true,
              exact: false,
              excludePrefix: '-',
              maxBranches: 4,
              maxTermsPerConcept: 4,
            },
          },
        },
        auth: {
          supported: true, required: false, kind: 'api_key', accountGroup: 'nh',
          supportsWebLogin: false, supportsCookieImport: false, supportsRefresh: false,
          ui: {
            title: 'Nhentai 账号设置',
            subtitle: '填入 API Key 即可同步收藏夹并提高搜索额度。',
            style: {
              layout: 'stacked',
              dialogWidth: 'md',
              accentColor: '#ed2553',
              badgeStyle: 'tonal',
              showStatusCard: true,
              customClass: 'auth-ui-nh',
            },
            status: {
              summaryKey: 'nh',
              statusEndpoint: '/providers/nh/admin/status',
              loggedOutHint: '未登录 Nhentai 账号（登录后可查看和管理 Nhentai 收藏，并提升搜索限频）',
              statusTargets: [{ value: 'self', label: 'Nhentai' }],
            },
            actions: [
              {
                id: 'check', label: '检测站点', method: 'GET', endpoint: '/providers/nh/admin/status',
                busyLabel: '检测中…', behavior: 'status',
              },
              {
                id: 'logout', label: '退出 Nhentai', method: 'POST', endpoint: '/providers/nh/admin/logout',
                danger: true, requireLoggedIn: true,
                confirmTitle: '退出 Nhentai',
                confirmMessage: '确定退出 Nhentai 账号？已保存的 API Key 会被清除。',
                confirmText: '退出',
                successToast: '已退出 Nhentai',
                behavior: 'logout',
              },
            ],
            loginMethods: [
              {
                id: 'api_key',
                label: 'API Key 登录',
                endpoint: '/providers/nh/admin/login',
                method: 'POST',
                submitLabel: '登录 Nhentai',
                description: '在账号设置里生成 API Key 并粘贴到下方：',
                helpLink: {
                  label: '前往 Nhentai 账号设置生成 API Key',
                  href: 'https://nhentai.net/user/settings#apikeys',
                },
                fields: [
                  {
                    name: 'apiKey',
                    label: 'API Key',
                    inputType: 'password',
                    required: true,
                    autocomplete: 'off',
                    spellcheck: false,
                  },
                ],
              },
            ],
            extraSections: [],
          },
        },
        network: { supportsProxy: true, supportsNodes: false, defaultTimeoutSecs: 30, maxRetries: 2 },
        reader: { chapters: false, resolutions: false, reloadToken: false, descrambledImages: false },
        favorites: { supported: true, cloudSync: true, categories: false, localOnly: false },
        subscription: { supported: false, authors: false, tags: false, adminOnly: false },
        community: { popularity: { field: 'favorites', label: 'Favorites', labels: { 'zh-CN': '收藏数', 'zh-TW': '收藏數' }, minimum: 200 }, comments: true, commentsEndpoint: true, rating: false, likes: false },
        download: { supported: true, multiChapter: false, tokenIsChapterOrGid: false },
        linkParser: { supported: true, hosts: ['nhentai.net'] },
      },
      config: {
        enabled: true,
        searchWeight: 1.0,
        network: { timeoutSecs: 30, maxRetries: 2, supportsProxy: true, supportsNodes: false },
        defaults: { apiKey: '', username: '', userId: null },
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
        const m = input.match(/^(?:https?:\/\/)?(?:www\.)?nhentai\.net\/g\/([1-9]\d{0,9})(?:\/|$|\?)/i);
        return m ? { providerId: 'nh', gid: m[1], token: null, isChapter: false } : null;
      }
      case 'matches_image_host': {
        const host = String(params.host || '').toLowerCase();
        return { matched: host === 'nhentai.net' || host.endsWith('.nhentai.net') };
      }
      case 'image_fetch_spec':
        return { referer: REFERER, userAgent: null, extraHeaders: [] };
      case 'search':
        return handleSearch(params);
      case 'preview':
        return handlePreview(params.gid);
      case 'random': {
        const data = getJson('/galleries/random');
        const id = Number(data?.id);
        if (!Number.isFinite(id) || id <= 0) throw httpError(502, 'nhentai 未返回有效的随机画廊编号');
        const raw = rawGallery(id);
        const token = String(raw?.media_id || '');
        if (!/^\d{1,16}$/.test(token)) throw httpError(502, 'nhentai 画廊媒体编号无效');
        return { gid: id, token };
      }
      case 'gallery':
        return handleGallery(params.gid, params.token);
      case 'page':
        return handlePage(params.gid, params.token, params.page);
      case 'comments':
        return handleComments(params.gid, params.token, params.page);
      case 'favorite':
        return handleFavorite(params.gid, params.token, params.body);
      case 'health':
      case 'auth_status':
        return handleStatus();
      case 'settings_summary': {
        const cfg = getConfig();
        const key = String(cfg?.nh?.apiKey || '');
        const masked = maskValue(key);
        return {
          loggedIn: Boolean(key),
          username: cfg?.nh?.username || '',
          userId: cfg?.nh?.userId ?? null,
          apiKey: masked,
          statusLines: [`API Key：${masked || '无'}`],
        };
      }
      case 'admin_action': {
        const action = String(params.action || '');
        if (action === 'status') return handleStatus();
        if (action === 'login') return handleLogin(params.body?.apiKey);
        if (action === 'logout') return handleLogout();
        throw httpError(404, 'Not found');
      }
      default:
        throw httpError(400, `Unsupported plugin method: ${method}`);
    }
  },
};
