'use strict';

/**
 * EH Web Plugin: Hitomi.la (ht)
 *
 * Pure readable JavaScript plugin (zero native DLLs).
 * Uses Hitomi's static CDN JSON/JS metadata, compressed `.nozomi` binary ID lists
 * (with Range pagination), `gg.js` dynamic image routing, multi-tag intersection/OR/exclude,
 * and local `hitomi_favorites.json` favorites storage.
 */

const VERSION = '2.0.0pre4';
const LTN_BASE = 'https://ltn.gold-usergeneratedcontent.net';
const CDN_DOMAIN = 'gold-usergeneratedcontent.net';
const REFERER = 'https://hitomi.la/';
const PAGE_SIZE = 25;
const GG_TTL_MS = 1_800_000;
const NOZOMI_TTL_MS = 300_000;
const GALLERY_TTL_MS = 600_000;
const MAX_GALLERY_CACHE = 256;
const MAX_NOZOMI_CACHE = 128;

const TYPES = ['doujinshi', 'manga', 'artistcg', 'gamecg', 'imageset', 'anime'];
const LANG_MAP = {
  chinese: { code: 'cn', label: '中文' },
  cn: { code: 'cn', label: '中文', norm: 'chinese' },
  japanese: { code: 'jp', label: '日语' },
  jp: { code: 'jp', label: '日语', norm: 'japanese' },
  english: { code: 'us', label: '英语' },
  us: { code: 'us', label: '英语', norm: 'english' },
  korean: { code: 'kr', label: '韩语' },
  kr: { code: 'kr', label: '韩语', norm: 'korean' },
  all: { code: 'all', label: '全部' },
};

const TYPE_DISPLAY = {
  doujinshi: 'Doujinshi',
  manga: 'Manga',
  artistcg: 'Artist CG',
  gamecg: 'Game CG',
  imageset: 'Image Set',
  anime: 'Anime',
};

let ggCache = null;
const nozomiCache = new Map();
const galleryCache = new Map();

function httpError(status, message) {
  const err = new Error(message);
  err.status = status;
  return err;
}

function validGallery(gid, token) {
  return /^[1-9]\d{0,9}$/.test(String(gid || '')) && (!token || String(token) === String(gid));
}

function allowedImageHost(host) {
  const h = String(host || '').toLowerCase();
  return h === CDN_DOMAIN || h.endsWith('.' + CDN_DOMAIN);
}

function normalizeLang(raw) {
  const s = String(raw || '').trim().toLowerCase();
  if (!s) return null;
  if (s === 'chinese' || s === 'cn' || s === 'zh' || s === '中文') return 'chinese';
  if (s === 'japanese' || s === 'jp' || s === 'ja' || s === '日语' || s === '日文') return 'japanese';
  if (s === 'english' || s === 'us' || s === 'en' || s === '英语' || s === '英文') return 'english';
  if (s === 'korean' || s === 'kr' || s === 'ko' || s === '韩语' || s === '韩文') return 'korean';
  if (s === 'all' || s === '全部') return 'all';
  return null;
}

function normalizeType(raw) {
  const s = String(raw || '').trim().toLowerCase().replace(/[\s_-]+/g, '');
  return TYPES.includes(s) ? s : null;
}

function sanitizeNozomiTag(raw) {
  return String(raw || '').replace(/[\/#]/g, '').trim().replace(/\s+/g, ' ').toLowerCase();
}

function encodeSegment(raw) {
  return encodeURIComponent(sanitizeNozomiTag(raw)).replace(/%20/g, '%20');
}

// ---------- gg.js image router ----------

function parseGg(script) {
  const bMatch = script.match(/b\s*:\s*['"]([^'"]+)['"]/);
  if (!bMatch) throw httpError(502, '无法解析 Hitomi 图片路由 (gg.js b)');
  const defMatch = script.match(/var\s+o\s*=\s*(\d+)/);
  const defaultO = defMatch ? Number(defMatch[1]) : 0;
  const matchedMatch = script.match(/case\s+\d+\s*:[\s\S]*?\bo\s*=\s*(\d+)/);
  const matchedO = matchedMatch ? Number(matchedMatch[1]) : (defaultO === 0 ? 1 : 0);
  const cases = new Set();
  const re = /case\s+(\d+)\s*:/g;
  let m;
  while ((m = re.exec(script)) !== null) {
    cases.add(Number(m[1]));
  }
  return { fetched: Date.now(), b: bMatch[1], defaultO, matchedO, cases };
}

function getGg(forceRefresh) {
  if (!forceRefresh && ggCache && Date.now() - ggCache.fetched < GG_TTL_MS) {
    return ggCache;
  }
  const resp = JSON.parse(eh.http(JSON.stringify({
    method: 'GET',
    url: `${LTN_BASE}/gg.js`,
    headers: { Referer: REFERER },
    timeoutMs: 20000,
  })));
  if (!resp.ok) throw httpError(resp.status || 502, `获取 Hitomi gg.js 失败：HTTP ${resp.status}`);
  ggCache = parseGg(resp.text || '');
  return ggCache;
}

function ggM(router, g) {
  return router.cases.has(g) ? router.matchedO : router.defaultO;
}

function hashSNum(hash) {
  const s = String(hash || '');
  if (s.length < 3) return null;
  const n = s.length;
  const hex = s[n - 1] + s[n - 3] + s[n - 2];
  const v = parseInt(hex, 16);
  return Number.isFinite(v) ? v : null;
}

function imageUrl(router, hash, hasWebp, hasAvif) {
  const g = hashSNum(hash);
  if (g === null) return null;
  const bucket = ggM(router, g) + 1;
  if (hasWebp || !hasAvif) {
    return `https://w${bucket}.${CDN_DOMAIN}/${router.b}${g}/${hash}.webp`;
  }
  return `https://a${bucket}.${CDN_DOMAIN}/${router.b}${g}/${hash}.avif`;
}

function thumbUrl(router, hash, small) {
  const g = hashSNum(hash);
  const s = String(hash || '');
  if (g === null || s.length < 3) return null;
  const dir = small ? 'webpsmalltn' : 'webpbigtn';
  const subChar = String.fromCharCode(97 + Math.min(25, ggM(router, g)));
  const last = s.slice(-1);
  const prev2 = s.slice(-3, -1);
  return `https://${subChar}tn.${CDN_DOMAIN}/${dir}/${last}/${prev2}/${s}.webp`;
}

// ---------- .nozomi & galleryinfo helpers ----------

function allNozomiPath(sortMode, lang) {
  if (sortMode === 'date-published') return `date/published-${lang}.nozomi`;
  if (sortMode.startsWith('popular-')) {
    const period = sortMode.slice('popular-'.length);
    return `popular/${period}-${lang}.nozomi`;
  }
  return `index-${lang}.nozomi`;
}

function areaNozomiPath(sortMode, area, tag, lang) {
  const enc = encodeSegment(tag);
  if (sortMode === 'date-published') return `${area}/date/published/${enc}-${lang}.nozomi`;
  if (sortMode.startsWith('popular-')) {
    const period = sortMode.slice('popular-'.length);
    return `${area}/popular/${period}/${enc}-${lang}.nozomi`;
  }
  return `${area}/${enc}-${lang}.nozomi`;
}

function fetchNozomiRange(relPath, page) {
  const start = Math.max(0, page - 1) * PAGE_SIZE * 4;
  const end = start + PAGE_SIZE * 4 - 1;
  const resp = JSON.parse(eh.http(JSON.stringify({
    method: 'GET',
    url: `${LTN_BASE}/n/${relPath}`,
    headers: {
      Referer: REFERER,
      'Accept-Encoding': 'identity',
      Range: `bytes=${start}-${end}`,
    },
    binary: true,
    timeoutMs: 25000,
  })));
  if (resp.status === 404) return null;
  if (resp.status === 416) return { ids: [], total: 0 };
  if (!resp.ok) throw httpError(resp.status || 502, `Hitomi 索引请求失败：HTTP ${resp.status}`);
  const ids = JSON.parse(eh.base64ToU32BE(resp.base64 || '') || '[]');
  let total = Math.max(0, page - 1) * PAGE_SIZE + ids.length;
  const cr = resp.headers?.['content-range'];
  if (cr && cr.includes('/')) {
    const totalBytes = Number(cr.split('/').pop());
    if (Number.isFinite(totalBytes) && totalBytes >= 0) total = Math.floor(totalBytes / 4);
  }
  return { ids, total };
}

function fetchNozomiBatch(paths) {
  const now = Date.now();
  const out = new Map();
  const missing = [];
  for (const p of paths) {
    const cached = nozomiCache.get(p);
    if (cached && now - cached.ts < NOZOMI_TTL_MS) {
      out.set(p, cached.ids);
    } else if (!missing.includes(p)) {
      missing.push(p);
    }
  }
  if (missing.length) {
    const reqs = missing.map((p) => ({
      method: 'GET',
      url: `${LTN_BASE}/n/${p}`,
      headers: { Referer: REFERER },
      binary: true,
      timeoutMs: 25000,
    }));
    const resps = JSON.parse(eh.httpBatch(JSON.stringify(reqs)) || '[]');
    if (nozomiCache.size >= MAX_NOZOMI_CACHE) nozomiCache.clear();
    for (let i = 0; i < missing.length; i++) {
      const p = missing[i];
      const r = resps[i];
      const ids = r && r.ok ? JSON.parse(eh.base64ToU32BE(r.base64 || '') || '[]') : null;
      nozomiCache.set(p, { ts: now, ids });
      out.set(p, ids);
    }
  }
  return out;
}

function parseGalleryInfoJs(text) {
  const s = String(text || '').trim();
  const eq = s.indexOf('=');
  const body = (s.startsWith('var ') && eq > 0) ? s.slice(eq + 1).trim().replace(/;+$/, '') : s;
  return JSON.parse(body);
}

function fetchGalleriesBatch(gids) {
  const now = Date.now();
  const out = new Map();
  const missing = [];
  for (const rawId of gids) {
    const key = String(rawId);
    const cached = galleryCache.get(key);
    if (cached && now - cached.ts < GALLERY_TTL_MS) {
      out.set(key, cached.data);
    } else if (!missing.includes(key)) {
      missing.push(key);
    }
  }
  if (missing.length) {
    const reqs = missing.map((id) => ({
      method: 'GET',
      url: `${LTN_BASE}/galleries/${id}.js`,
      headers: { Referer: REFERER },
      timeoutMs: 20000,
    }));
    const resps = JSON.parse(eh.httpBatch(JSON.stringify(reqs)) || '[]');
    if (galleryCache.size >= MAX_GALLERY_CACHE) galleryCache.clear();
    for (let i = 0; i < missing.length; i++) {
      const id = missing[i];
      const r = resps[i];
      if (r && r.ok && r.text) {
        try {
          const parsed = parseGalleryInfoJs(r.text);
          galleryCache.set(id, { ts: now, data: parsed });
          out.set(id, parsed);
        } catch { /* skip malformed */ }
      }
    }
  }
  return out;
}

function rawGallery(gid) {
  const key = String(gid);
  const map = fetchGalleriesBatch([key]);
  const data = map.get(key);
  if (!data) throw httpError(404, '找不到该 Hitomi 画廊');
  return data;
}

function buildCard(raw, router) {
  const id = String(raw?.id || '');
  if (!/^[1-9]\d{0,9}$/.test(id)) return null;
  const files = Array.isArray(raw.files) ? raw.files : [];
  const firstHash = files[0]?.hash || '';
  const thumb = firstHash ? thumbUrl(router, firstHash, false) : null;
  const rawType = String(raw.type || '').toLowerCase();
  const category = TYPE_DISPLAY[rawType] || raw.type || '';
  const langName = String(raw.language || '').toLowerCase();
  const langCode = LANG_MAP[langName]?.code || null;
  const artists = (raw.artists || []).map((a) => a?.artist).filter(Boolean);
  return {
    gid: id,
    token: id,
    title: raw.title || '',
    titleJpn: raw.japanese_title || '',
    thumb,
    pages: files.length,
    category,
    language: langCode,
    rating: null,
    uploader: artists.join(', '),
    posted: raw.date || '',
  };
}

// ---------- Search query parser & set algebra ----------

function intersectOrdered(base, filter) {
  if (!base.length || !filter.length) return [];
  const set = new Set(filter);
  return base.filter((id) => set.has(id));
}

function subtractIds(base, excluded) {
  if (!base.length || !excluded.length) return base;
  const set = new Set(excluded);
  return base.filter((id) => !set.has(id));
}

function unionDesc(lists) {
  const set = new Set();
  for (const list of lists) {
    for (const id of list) set.add(id);
  }
  return [...set].sort((a, b) => b - a);
}

function parseSearchTerm(rawToken, chineseCandidates) {
  let tok = String(rawToken || '').trim();
  if (!tok || tok.toUpperCase() === 'OR') return null;
  let isOr = false;
  let isNeg = false;
  if (tok.startsWith('~')) { isOr = true; tok = tok.slice(1); }
  if (tok.startsWith('-')) { isNeg = true; tok = tok.slice(1); }
  if (tok.startsWith('~')) { isOr = true; tok = tok.slice(1); }
  if (tok.startsWith('+')) tok = tok.slice(1);

  const colon = tok.indexOf(':');
  let ns = '';
  let val = tok;
  if (colon > 0 && !tok.slice(0, colon).includes('"')) {
    ns = tok.slice(0, colon).toLowerCase();
    val = tok.slice(colon + 1);
  }
  val = val.replace(/"/g, '').trim().replace(/\$+$/, '').trim();
  if (!val) return null;

  let kind = 'untyped';
  let area = 'tag';
  let tagValue = val;
  if (ns === 'language' || ns === 'l') {
    kind = 'language';
  } else if (ns === 'type' || ns === 'category') {
    kind = 'type';
  } else if (ns === 'female' || ns === 'f') {
    kind = 'area'; area = 'tag'; tagValue = `female:${val}`;
  } else if (ns === 'male' || ns === 'm') {
    kind = 'area'; area = 'tag'; tagValue = `male:${val}`;
  } else if (ns === 'artist' || ns === 'a') {
    kind = 'area'; area = 'artist';
  } else if (ns === 'group' || ns === 'g') {
    kind = 'area'; area = 'group';
  } else if (ns === 'parody' || ns === 'series' || ns === 'p') {
    kind = 'area'; area = 'series';
  } else if (ns === 'character' || ns === 'c') {
    kind = 'area'; area = 'character';
  } else if (ns === 'tag' || ns === 'mixed' || ns === 'other' || ns === 'x' || ns === 'o') {
    kind = 'untyped';
  } else if (!ns) {
    const cands = chineseCandidates?.[val];
    if (Array.isArray(cands) && cands.length) {
      kind = 'candidates';
      tagValue = cands;
    } else {
      kind = 'untyped';
    }
  }
  return { isOr, isNeg, kind, area, value: tagValue };
}

function candidatePathsForTerm(term, lang, sortMode) {
  if (term.kind === 'type') {
    const t = normalizeType(term.value);
    return t ? [areaNozomiPath(sortMode, 'type', t, lang)] : [];
  }
  if (term.kind === 'area') {
    return [areaNozomiPath(sortMode, term.area, term.value, lang)];
  }
  if (term.kind === 'candidates') {
    const out = [];
    for (const c of term.value) {
      const idx = String(c).indexOf(':');
      if (idx > 0) {
        const prefix = c.slice(0, idx).toLowerCase();
        const name = c.slice(idx + 1);
        if (prefix === 'female' || prefix === 'male') {
          out.push(areaNozomiPath(sortMode, 'tag', `${prefix}:${name}`, lang));
        } else if (['artist', 'group', 'character', 'series', 'type'].includes(prefix)) {
          out.push(areaNozomiPath(sortMode, prefix, name, lang));
        } else {
          out.push(areaNozomiPath(sortMode, 'tag', name, lang));
        }
      } else {
        out.push(areaNozomiPath(sortMode, 'tag', c, lang));
      }
    }
    return out;
  }
  // Untyped tag: check tag, female:tag, male:tag
  const v = term.value;
  return [
    areaNozomiPath(sortMode, 'tag', v, lang),
    areaNozomiPath(sortMode, 'tag', `female:${v}`, lang),
    areaNozomiPath(sortMode, 'tag', `male:${v}`, lang),
  ];
}

// ---------- Local favorites ----------

function readFavorites() {
  const data = JSON.parse(eh.dataReadJson('hitomi_favorites.json', '[]') || '[]');
  return Array.isArray(data) ? data : [];
}

function handleFavorite(gid, token, body) {
  if (!validGallery(gid, token)) throw httpError(400, 'Invalid gallery id');
  const favs = readFavorites();
  const isFav = favs.some((item) => String(item?.gid) === String(gid));
  if (!body || body === null) return { favorited: isFav };
  if (typeof body.favorited !== 'boolean') throw httpError(400, '无效的收藏操作');
  if (body.favorited === isFav) return { ok: true, favorited: body.favorited };

  const next = favs.filter((item) => String(item?.gid) !== String(gid));
  if (body.favorited) {
    const raw = rawGallery(gid);
    const router = getGg(false);
    const card = buildCard(raw, router);
    if (!card) throw httpError(502, '无法构建 Hitomi 画廊收藏记录');
    card.savedAt = Date.now();
    next.unshift(card);
  }
  eh.dataWriteJson('hitomi_favorites.json', JSON.stringify(next));
  return { ok: true, favorited: body.favorited };
}

function listFavorites(rawQuery, page) {
  const search = String(rawQuery.search || '').trim().toLowerCase();
  const all = readFavorites().filter((item) => {
    if (!search) return true;
    return String(item.title || '').toLowerCase().includes(search)
      || String(item.titleJpn || '').toLowerCase().includes(search)
      || String(item.category || '').toLowerCase().includes(search)
      || String(item.gid || '').toLowerCase().includes(search);
  });
  const start = (page - 1) * PAGE_SIZE;
  const slice = all.slice(start, start + PAGE_SIZE);
  return {
    galleries: slice,
    next: start + PAGE_SIZE < all.length ? String(page + 1) : null,
    prev: page > 1 ? String(page - 1) : null,
    favCats: [],
    notice: slice.length ? null : '暂无收藏的画廊',
  };
}

// ---------- Public handlers ----------

function handleSearch(params) {
  const raw = params?.raw || {};
  const kind = String(raw.type || '');
  if (kind === 'watched') throw httpError(400, 'Hitomi.la 不支持订阅');
  let page = 1;
  for (const k of ['next', 'prev']) {
    const n = Number(raw[k]);
    if (Number.isInteger(n) && n >= 1 && n <= 100_000) { page = n; break; }
  }
  if (kind === 'favorites') return listFavorites(raw, page);

  let effectiveLang = raw.lang ? normalizeLang(raw.lang) : 'all';
  if (!effectiveLang) throw httpError(400, '语言筛选无效');

  let sortMode = String(raw.sort || '');
  if (!sortMode || sortMode === 'date') {
    sortMode = kind === 'popular' ? 'popular-week' : 'date';
  }
  if (!['date', 'date-published', 'popular-today', 'popular-week', 'popular-month', 'popular-year'].includes(sortMode)) {
    throw httpError(400, '排序参数无效');
  }

  const selectedTypes = [];
  if (raw.types) {
    for (const part of String(raw.types).split(',')) {
      const t = normalizeType(part);
      if (!t) throw httpError(400, '分类筛选无效');
      if (!selectedTypes.includes(t)) selectedTypes.push(t);
    }
  }
  const activeTypes = selectedTypes.length === TYPES.length ? [] : selectedTypes;

  const minPages = raw.minPages ? Number(raw.minPages) : null;
  const maxPages = raw.maxPages ? Number(raw.maxPages) : null;
  if ((minPages !== null && (!Number.isInteger(minPages) || minPages < 1))
      || (maxPages !== null && (!Number.isInteger(maxPages) || maxPages < 1))
      || (minPages !== null && maxPages !== null && minPages > maxPages)) {
    throw httpError(400, '请输入有效的页数范围');
  }

  const combinedText = params?.resolvedSearch || String(raw.search || raw.tag || '').trim();
  const tokens = combinedText
    ? (combinedText.match(/(?:[~+-]?(?:[\w.-]+:)?"[^"]*"\$?)|(?:[^\s]+)/g) || [])
    : [];
  const positive = [];
  const negative = [];
  const orTerms = [];
  for (const tok of tokens) {
    const parsed = parseSearchTerm(tok, params?.chineseCandidates || {});
    if (!parsed) continue;
    if (parsed.kind === 'language' && !parsed.isNeg) {
      const nl = normalizeLang(parsed.value);
      if (nl && nl !== 'all') effectiveLang = nl;
      continue;
    }
    if (parsed.isNeg) negative.push(parsed);
    else if (parsed.isOr) orTerms.push(parsed);
    else positive.push(parsed);
  }

  const router = getGg(false);

  // Fast path: no tag/type/page filters -> single Range request (~100 bytes)!
  if (!positive.length && !negative.length && !orTerms.length && !activeTypes.length && minPages === null && maxPages === null) {
    const rangeRes = fetchNozomiRange(allNozomiPath(sortMode, effectiveLang), page);
    if (!rangeRes || !rangeRes.ids.length) {
      return { galleries: [], next: null, prev: page > 1 ? String(page - 1) : null, favCats: [], notice: '没有找到匹配的画廊' };
    }
    const gmap = fetchGalleriesBatch(rangeRes.ids);
    const galleries = rangeRes.ids.map((id) => gmap.get(String(id))).filter(Boolean).map((g) => buildCard(g, router)).filter(Boolean);
    const hasNext = page * PAGE_SIZE < rangeRes.total;
    return {
      galleries,
      next: hasNext ? String(page + 1) : null,
      prev: page > 1 ? String(page - 1) : null,
      favCats: [],
      notice: galleries.length ? null : '没有找到匹配的画廊',
    };
  }

  // Multi-filter path: fetch all required `.nozomi` files concurrently in ONE batch!
  const allPaths = [];
  const basePath = allNozomiPath(sortMode, effectiveLang);
  allPaths.push(basePath);
  const typePaths = activeTypes.map((t) => areaNozomiPath('date', 'type', t, effectiveLang));
  allPaths.push(...typePaths);

  const posPathGroups = positive.map((term) => candidatePathsForTerm(term, effectiveLang, 'date'));
  const orPathGroups = orTerms.map((term) => candidatePathsForTerm(term, effectiveLang, 'date'));
  const negPathGroups = negative.map((term) => candidatePathsForTerm(term, effectiveLang, 'date'));
  for (const g of [...posPathGroups, ...orPathGroups, ...negPathGroups]) allPaths.push(...g);

  const nozomiMap = fetchNozomiBatch(allPaths);
  let matched = nozomiMap.get(basePath) || [];

  if (typePaths.length) {
    const typeUnion = unionDesc(typePaths.map((p) => nozomiMap.get(p) || []));
    matched = intersectOrdered(matched, typeUnion);
  }
  for (const group of posPathGroups) {
    if (!matched.length) break;
    const lists = group.map((p) => nozomiMap.get(p)).filter(Boolean);
    const unioned = unionDesc(lists);
    matched = intersectOrdered(matched, unioned);
  }
  if (orPathGroups.length && matched.length) {
    const lists = [];
    for (const group of orPathGroups) {
      for (const p of group) {
        const l = nozomiMap.get(p);
        if (l) lists.push(l);
      }
    }
    matched = intersectOrdered(matched, unionDesc(lists));
  }
  for (const group of negPathGroups) {
    if (!matched.length) break;
    const lists = group.map((p) => nozomiMap.get(p)).filter(Boolean);
    matched = subtractIds(matched, unionDesc(lists));
  }

  const start = (page - 1) * PAGE_SIZE;
  const windowSize = (minPages === null && maxPages === null) ? PAGE_SIZE : PAGE_SIZE * 4;
  const slice = matched.slice(start, start + windowSize);
  const gmap = fetchGalleriesBatch(slice);
  let galleries = slice.map((id) => gmap.get(String(id))).filter(Boolean).map((g) => buildCard(g, router)).filter(Boolean);
  if (minPages !== null || maxPages !== null) {
    galleries = galleries.filter((c) => {
      const p = Number(c.pages) || 0;
      return (minPages === null || p >= minPages) && (maxPages === null || p <= maxPages);
    }).slice(0, PAGE_SIZE);
  }
  const hasNext = start + windowSize < matched.length;
  return {
    galleries,
    next: hasNext ? String(page + 1) : null,
    prev: page > 1 ? String(page - 1) : null,
    favCats: [],
    notice: galleries.length ? null : '没有找到匹配的画廊',
  };
}

function handleGallery(gid, token) {
  if (!validGallery(gid, token)) throw httpError(400, 'Invalid gallery id');
  const raw = rawGallery(gid);
  const router = getGg(false);

  const groups = ['language', 'parody', 'character', 'group', 'artist', 'female', 'male', 'tag'].map((ns) => [ns, []]);
  const pushTag = (ns, name) => {
    const clean = String(name || '').trim();
    if (!clean) return;
    const g = groups.find(([k]) => k === ns);
    if (g && !g[1].some((t) => t.name === clean)) g[1].push({ name: clean, ns });
  };

  if (raw.language) pushTag('language', raw.language);
  for (const r of raw.parodys || []) pushTag('parody', r?.parody);
  for (const r of raw.characters || []) pushTag('character', r?.character);
  for (const r of raw.groups || []) pushTag('group', r?.group);
  for (const r of raw.artists || []) pushTag('artist', r?.artist);
  for (const r of raw.tags || []) {
    const name = String(r?.tag || '').trim();
    const u = String(r?.url || '').toLowerCase();
    const isFemale = r?.female === 1 || r?.female === '1' || u.startsWith('/tag/female:') || u.startsWith('/tag/female%3a');
    const isMale = r?.male === 1 || r?.male === '1' || u.startsWith('/tag/male:') || u.startsWith('/tag/male%3a');
    pushTag(isFemale ? 'female' : isMale ? 'male' : 'tag', name);
  }
  const tags = groups.filter(([, l]) => l.length > 0).map(([namespace, list]) => ({ namespace, tags: list }));

  const files = Array.isArray(raw.files) ? raw.files : [];
  const thumbs = files.map((f, i) => ({
    page: i + 1,
    ptoken: String(gid),
    title: `第 ${i + 1} 页`,
    sprite: {
      url: thumbUrl(router, f.hash, true),
      x: 0, y: 0,
      w: f.width || 0,
      h: f.height || 0,
    },
  }));

  const rawType = String(raw.type || '').toLowerCase();
  const category = TYPE_DISPLAY[rawType] || raw.type || '';
  const langKey = String(raw.language || '').toLowerCase();
  const langInfo = LANG_MAP[langKey];

  const info = {};
  if (category) info['分类'] = category;
  if (langInfo) info['语言'] = langInfo.label;
  else if (raw.language) info['语言'] = raw.language;
  if (raw.date) info['发布时间'] = raw.date;
  info['页数'] = files.length;

  const isFav = readFavorites().some((item) => String(item?.gid) === String(gid));
  const coverHash = files[0]?.hash || '';

  return {
    title: raw.title || '',
    titleJpn: raw.japanese_title || '',
    category,
    uploader: (raw.artists || []).map((a) => a?.artist).filter(Boolean).join(', '),
    cover: coverHash ? thumbUrl(router, coverHash, false) : null,
    info,
    pages: files.length,
    rating: null,
    ratingCount: 0,
    favorited: isFav,
    favoriteName: null,
    tags,
    thumbs,
    detailPageCount: 1,
    detailPage: 0,
    comments: [],
    language: langInfo?.code || null,
    site: 'ht',
  };
}

function handlePage(gid, token, pageStr) {
  if (!validGallery(gid, token)) throw httpError(400, 'Invalid gallery id');
  if (!/^[1-9]\d{0,6}$/.test(String(pageStr || ''))) throw httpError(400, 'Invalid page id');
  const idx = Number(pageStr) - 1;
  const raw = rawGallery(gid);
  const files = Array.isArray(raw.files) ? raw.files : [];
  const entry = files[idx];
  if (!entry) throw httpError(404, `找不到第 ${idx + 1} 页`);
  const router = getGg(false);
  const src = imageUrl(router, entry.hash, Boolean(entry.haswebp), Boolean(entry.hasavif));
  if (!src) throw httpError(502, 'Hitomi 图片地址无效');
  return {
    src,
    nl: null,
    referer: REFERER,
    original: src,
    info: `${entry.width || 0} × ${entry.height || 0}`,
  };
}

globalThis.plugin = {
  manifest() {
    return {
      id: 'ht',
      tagTranslationMode: 'hitomi',
      tokenBoundToGid: true,
      metadata: {
        id: 'ht',
        shortName: 'HT',
        name: 'Hitomi.la',
        icon: 'api/plugins/ht/assets/hitomi-icon.png',
        favicon: 'api/plugins/ht/assets/hitomi-icon.png',
        version: VERSION,
        homepage: 'https://hitomi.la',
        theme: { defaultTheme: 'modern-dark', accentColor: '#f2994a' },
        nav: { home: 'Recent', popular: '热门', watched: '', favorites: '收藏', watchedHref: '' },
        searchBucket: 'ht',
        searchPlaceholder: '标题或中文标签',
      },
      capabilities: {
        catalog: {
          home: true, popular: true, watched: false, random: false, related: false,
          categoryStandard: 'eh',
          categories: [
            { id: 'doujinshi', label: 'Doujinshi', cssClass: 'c-doujinshi' },
            { id: 'manga', label: 'Manga', cssClass: 'c-manga' },
            { id: 'artistcg', label: 'Artist CG', cssClass: 'c-artistcg' },
            { id: 'gamecg', label: 'Game CG', cssClass: 'c-gamecg' },
            { id: 'imageset', label: 'Image Set', cssClass: 'c-imageset' },
            { id: 'anime', label: 'Anime', cssClass: 'c-anime' },
          ],
          categoryParam: 'types',
          singleCategory: false,
          categoryLabel: '分类 (Type)',
          subToolbars: false,
          categoryMapping: {
            supportsNativeFilter: true,
            supportsMultipleCategories: true,
            supportsCategoryExclusion: false,
            rules: [
              { nativeId: 'doujinshi', canonicalIds: ['doujinshi'], mappingType: 'exact' },
              { nativeId: 'manga', canonicalIds: ['manga'], mappingType: 'exact' },
              { nativeId: 'artistcg', canonicalIds: ['artist_cg'], mappingType: 'exact' },
              { nativeId: 'gamecg', canonicalIds: ['game_cg'], mappingType: 'exact' },
              { nativeId: 'imageset', canonicalIds: ['image_set'], mappingType: 'exact' },
              { nativeId: 'anime', canonicalIds: ['misc'], mappingType: 'overlap' },
            ],
          },
        },
        search: {
          keyword: true, tags: true, multiTag: true, excludeTags: true, orTags: true,
          tagSuggest: true, tagMapping: true, syntaxMode: 'eh',
          languageFilterMode: 'advanced',
          languageParamMap: { chinese: 'chinese', japanese: 'japanese', english: 'english', korean: 'korean' },
          languages: [
            { value: 'all', label: '全部语言' },
            { value: 'chinese', label: '中文' },
            { value: 'japanese', label: '日语' },
            { value: 'english', label: '英语' },
            { value: 'korean', label: '韩语' },
          ],
          languageParam: 'lang',
          languageUi: 'select',
          languageLabel: '语言',
          sorts: [
            { value: 'date', label: '最新上传 (Recent)' },
            { value: 'date-published', label: '按发布时间' },
            { value: 'popular-today', label: '今日热门' },
            { value: 'popular-week', label: '本周热门' },
            { value: 'popular-month', label: '本月热门' },
            { value: 'popular-year', label: '今年热门' },
          ],
          splitPopularSort: false, popularRanges: [], minRating: false, pageRange: true,
          extraFlags: [], filtersOnPopular: true, totalCount: true, nativeRanking: true,
          cursorPagination: true,
          hint: '支持多标签交集（空格分隔）、OR（~标签 或 OR）、排除（-标签）、中文标签联想及标题关键词搜索。',
          searchGuide: true, panelTitle: '分类与进阶搜索',
          tagSearch: {
            type: 'specified',
            source: 'ht',
            fallbackPolicy: 'keep_original',
            operators: {
              and: true,
              or: true,
              exclude: true,
              exact: false,
              orPrefix: '~',
              excludePrefix: '-',
              maxBranches: 4,
              maxTermsPerConcept: 4,
            },
          },
        },
        auth: {
          supported: false, required: false, kind: 'none',
          supportsWebLogin: false, supportsCookieImport: false, supportsRefresh: false,
          ui: {
            title: 'Hitomi.la 站点设置',
            subtitle: 'Hitomi.la 无需远程账号登录，所有收藏与浏览历史均保存在本地服务端。',
            emptyNotice: 'Hitomi.la 通过静态 CDN 与压缩 .nozomi 索引提供匿名浏览与多标签交集搜索，无需配置账号凭证。',
            style: {
              layout: 'card',
              dialogWidth: 'sm',
              accentColor: '#3b82f6',
              badgeStyle: 'outlined',
              showStatusCard: true,
              customClass: 'auth-ui-ht',
            },
            status: {
              summaryKey: 'ht',
              statusEndpoint: '/providers/ht/admin/status',
              loggedOutHint: '匿名访问模式（本地收藏与历史无需登录）',
              statusTargets: [{ value: 'self', label: 'Hitomi.la CDN' }],
            },
            actions: [
              {
                id: 'check', label: '检测站点', method: 'GET', endpoint: '/providers/ht/admin/status',
                busyLabel: '检测中…', behavior: 'status',
              },
            ],
            loginMethods: [],
            extraSections: [],
          },
        },
        network: { supportsProxy: true, supportsNodes: false, defaultTimeoutSecs: 30, maxRetries: 2 },
        reader: { chapters: false, resolutions: false, reloadToken: false, descrambledImages: false },
        favorites: { supported: true, cloudSync: false, categories: false, localOnly: true },
        subscription: { supported: false, authors: false, tags: false, adminOnly: false },
        community: { comments: false, commentsEndpoint: false, rating: false, likes: false },
        download: { supported: true, multiChapter: false, tokenIsChapterOrGid: true },
        linkParser: { supported: true, hosts: ['hitomi.la'] },
      },
      config: {
        enabled: true,
        searchWeight: 1.0,
        network: { timeoutSecs: 30, maxRetries: 2, supportsProxy: true, supportsNodes: false },
        defaults: {},
      },
    };
  },

  invoke(req) {
    const method = req?.method || '';
    const params = req?.params || {};
    switch (method) {
      case 'valid_gallery':
        return { valid: validGallery(params.gid, params.token) };
      case 'parse_link': {
        const input = String(params.input || '').trim();
        const m = input.match(/^(?:https?:\/\/)?(?:www\.)?hitomi\.la\/(?:(?:galleries|reader)\/|[^?#]*-)([1-9]\d{0,9})\.html/i);
        return m ? { providerId: 'ht', gid: m[1], token: null, isChapter: false } : null;
      }
      case 'matches_image_host':
        return { matched: allowedImageHost(params.host) };
      case 'image_fetch_spec':
        return { referer: REFERER, userAgent: null, extraHeaders: [] };
      case 'search':
        return handleSearch(params);
      case 'preview': {
        if (!/^[1-9]\d{0,9}$/.test(String(params.gid || ''))) throw httpError(400, 'Invalid gallery id');
        const raw = rawGallery(params.gid);
        const router = getGg(false);
        const card = buildCard(raw, router);
        if (!card) throw httpError(502, 'Invalid Hitomi gallery');
        return card;
      }
      case 'gallery':
        return handleGallery(params.gid, params.token);
      case 'page':
        return handlePage(params.gid, params.token, params.page);
      case 'comments':
        if (!validGallery(params.gid, params.token)) throw httpError(400, 'Invalid gallery');
        return { comments: [], more: false };
      case 'favorite':
        return handleFavorite(params.gid, params.token, params.body);
      case 'health': {
        try {
          const router = getGg(false);
          const rangeRes = fetchNozomiRange('index-all.nozomi', 1);
          if (!rangeRes || !rangeRes.ids.length) return { ok: false, message: 'Hitomi.la 索引返回为空' };
          return { ok: true, message: `CDN 正常（共 ${rangeRes.total} 部，路由 ${router.b.replace(/\/$/, '')}）` };
        } catch (e) {
          return { ok: false, message: e.message || '连接失败' };
        }
      }
      case 'admin_action': {
        const action = String(params.action || '');
        if (action === 'status') return this.invoke({ method: 'health', params: {} });
        throw httpError(404, 'Not found');
      }
      default:
        throw httpError(400, `Unsupported plugin method: ${method}`);
    }
  },
};
