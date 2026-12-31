'use strict';

/**
 * EH Web Plugin: Hitomi.la (ht)
 *
 * Pure readable JavaScript plugin (zero native DLLs).
 * Uses Hitomi's static CDN JSON/JS metadata, compressed `.nozomi` binary ID lists
 * (with Range pagination), `gg.js` dynamic image routing, multi-tag intersection/OR/exclude,
 * and local `hitomi_favorites.json` favorites storage.
 */

const VERSION = '2.0.0pre7';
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

function fetchNozomiRange(relPath, offset, count = PAGE_SIZE) {
  const start = offset * 4;
  const end = start + count * 4 - 1;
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
  // Some mirrors ignore Range and return the entire index.
  if (resp.status === 200) {
    return { ids: ids.slice(offset, offset + count), total: ids.length };
  }
  let total = offset + ids.length + (ids.length === count ? 1 : 0);
  const cr = resp.headers?.['content-range'];
  if (cr && cr.includes('/')) {
    const actual = /^bytes (\d+)-/i.exec(cr);
    if (actual && Number(actual[1]) !== start) throw httpError(502, 'Hitomi 索引分页位置不匹配');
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
      if (!r?.ok && r?.status !== 404) {
        throw httpError(r?.status || 502, 'Hitomi 索引加载失败，请稍后重试');
      }
      const ids = r.ok ? JSON.parse(eh.base64ToU32BE(r.base64 || '') || '[]') : [];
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

function parseSearchTerm(rawToken, chineseCandidates, utdEntry) {
  let tok = String(rawToken || '').trim();
  if (!tok || tok.toUpperCase() === 'OR') return null;
  let isOr = false;
  let isNeg = false;
  if (tok.startsWith('~')) { isOr = true; tok = tok.slice(1); }
  if (tok.startsWith('-')) { isNeg = true; tok = tok.slice(1); }
  if (tok.startsWith('~')) { isOr = true; tok = tok.slice(1); }
  if (tok.startsWith('+')) tok = tok.slice(1);
  if (tok.startsWith('weak:')) tok = tok.slice(5);

  if (Array.isArray(utdEntry?.targets) && utdEntry.targets.length) {
    const langTarget = utdEntry.targets.find((t) => String(t?.ns || '').toLowerCase() === 'language');
    if (langTarget && utdEntry.targets.every((t) => String(t?.ns || '').toLowerCase() === 'language')) {
      return { isOr, isNeg, kind: 'language', area: 'tag', value: String(langTarget.name || '') };
    }
    const cands = utdEntry.targets
      .map((t) => {
        const tns = String(t?.ns || '').toLowerCase();
        const tname = String(t?.name || '').trim();
        return tname ? (tns ? `${tns}:${tname}` : tname) : '';
      })
      .filter(Boolean);
    if (cands.length) {
      return { isOr, isNeg, kind: 'candidates', area: 'tag', value: cands };
    }
  }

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
  if (term.kind === 'language') {
    const code = normalizeLang(term.value);
    if (!code) throw httpError(400, '语言筛选无效');
    return [allNozomiPath('date', code)];
  }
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
        const prefix = c.slice(0, idx).toLowerCase().replace(/^parody$/, 'series');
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

// Pupil preserves global popular-all order when intersecting tags. Always
// score global positions, independently of filters and local page offsets.
let heatCache;
function globalHeat() {
  const now = Date.now();
  if (heatCache && now - heatCache.ts < NOZOMI_TTL_MS) return heatCache;
  const limit = 10000;
  function read(paths) {
    const requests = paths.map(path => ({
      method: 'GET', url: LTN_BASE + '/n/' + path, binary: true, timeoutMs: 3500,
      headers: { Referer: REFERER, 'Accept-Encoding': 'identity', Range: 'bytes=0-' + (limit * 4 - 1) },
    }));
    const responses = JSON.parse(eh.httpBatch(JSON.stringify(requests)) || '[]');
    return paths.map((_, i) => {
      const r = responses[i];
      if (!r?.ok || !r.base64) return null;
      const range = r.headers?.['content-range'];
      if (range && !/^bytes 0-/i.test(range)) return null;
      const ids = JSON.parse(eh.base64ToU32BE(r.base64));
      return ids.length ? ids.slice(0, limit) : null;
    });
  }
  let lists = read(['today', 'week', 'month', 'year'].map(p => allNozomiPath('popular-' + p, 'all')));
  let weights = [1, 3, 4, 2];
  if (!lists.some(Boolean)) {
    lists = read(['popular-all.nozomi']);
    weights = [1];
  }
  const scores = new Map();
  let total = 0;
  lists.forEach((ids, i) => {
    if (!ids) return;
    total += weights[i];
    ids.forEach((id, index) => {
      const points = weights[i] * 2000 / (1 + index / 500);
      scores.set(id, (scores.get(id) || 0) + points);
    });
  });
  if (!total) return null;
  heatCache = { ts: now, scores, total, complete: lists.every(Boolean) };
  return heatCache;
}

function handleSearch(params) {
  const result = searchCatalog(params);
  if (params?.raw?.includePopularity === '1' && result.galleries.length) {
    try {
      const heat = globalHeat();
      if (heat) for (const card of result.galleries) {
        const points = heat.scores.get(Number(card.gid));
        if (points !== undefined || heat.complete) {
          card.estimatedLikes = Math.round((points || 0) / heat.total);
        }
      }
    } catch {
      // Preserve exact searches and leave the metric unknown on index failure.
    }
  }
  return result;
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

function searchCatalog(params) {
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

  const { tokens, text } = searchParts(params);
  const title = text.toLowerCase();
  let utdTerms = Array.isArray(params?.utdTerms) && params.utdTerms.length ? params.utdTerms : null;
  if (!utdTerms && tokens.length && typeof eh.utdLoaded === 'function' && eh.utdLoaded()) {
    try {
      utdTerms = JSON.parse(eh.utdResolve('ht', JSON.stringify(tokens.filter(t => !/^OR$/i.test(t)))) || '[]');
    } catch { utdTerms = null; }
  }
  const utdByRaw = new Map();
  if (Array.isArray(utdTerms)) {
    for (const item of utdTerms) {
      if (item?.raw && !utdByRaw.has(item.raw)) utdByRaw.set(item.raw, item);
    }
  }
  // Each required group is an OR of paths. Intersect separate groups.
  const groups = [];
  const negative = [];
  const optional = [];
  let joinNext = false;
  let canJoin = false;
  for (const tok of tokens) {
    if (tok.toUpperCase() === 'OR') {
      if (!canJoin || joinNext) throw httpError(400, 'OR 两侧需要标签');
      joinNext = true;
      continue;
    }
    const term = parseSearchTerm(tok, params?.chineseCandidates || {}, utdByRaw.get(tok));
    if (!term) throw httpError(400, '标签无效');
    if (term.isNeg || term.isOr) {
      if (joinNext) throw httpError(400, 'OR 后需要普通标签');
      (term.isNeg ? negative : optional).push(term);
      canJoin = false;
    } else {
      if (joinNext) groups[groups.length - 1].push(term);
      else groups.push([term]);
      canJoin = true;
    }
    joinNext = false;
  }
  if (joinNext) throw httpError(400, 'OR 后需要标签');
  if (optional.length) groups.push(optional);
  const required = [];
  for (const group of groups) {
    if (group.length === 1 && group[0].kind === 'language') {
      const lang = normalizeLang(group[0].value);
      if (!lang) throw httpError(400, '语言筛选无效');
      if (lang !== 'all') {
        if (effectiveLang !== 'all' && effectiveLang !== lang) {
          return { galleries: [], next: null, prev: null, favCats: [], notice: '语言筛选条件冲突' };
        }
        effectiveLang = lang;
      }
    } else required.push(group);
  }
  const paths = terms => [...new Set(terms.flatMap(t => candidatePathsForTerm(t, effectiveLang, 'date')))];
  const filters = required.map(paths);
  if (activeTypes.length) filters.push(activeTypes.map(t => areaNozomiPath('date', 'type', t, effectiveLang)));
  const excluded = paths(negative);
  // A single date-ordered index already provides the exact display order.
  const seed = sortMode === 'date' ? filters.findIndex(g => g.length === 1) : -1;
  const basePath = seed < 0 ? allNozomiPath(sortMode, effectiveLang) : filters.splice(seed, 1)[0][0];
  const router = getGg(false);
  const singleIndex = !filters.length && !excluded.length;
  if (singleIndex && !title && minPages === null && maxPages === null) {
    const rangeRes = fetchNozomiRange(basePath, (page - 1) * PAGE_SIZE);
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

  // Title searches use the existing gallery metadata, never the tag index for text.
  // Read only the requested range when no intersection is needed.
  const ranged = singleIndex && !!title;
  const indexes = ranged ? new Map() : fetchNozomiBatch([basePath, ...filters.flat(), ...excluded]);
  let matched = indexes.get(basePath) || [];
  // Only the seed determines ordering, including popular and published-date sorts.
  const members = group => {
    const ids = new Set();
    for (const path of group) for (const id of indexes.get(path) || []) ids.add(id);
    return ids;
  };
  for (const group of filters) {
    if (!matched.length) break;
    const include = members(group);
    matched = matched.filter(id => include.has(id));
  }
  if (excluded.length) {
    const omit = members(excluded);
    matched = matched.filter(id => !omit.has(id));
  }

  // Track the consumed source position, not the number of accepted cards.
  // Reverse scans use an exclusive upper bound and restore display order.
  const filtered = !!title || minPages !== null || maxPages !== null;
  const cursor = /^offset:(\d+)$/.exec(String(raw.next || raw.prev || ''));
  const reverse = !!(filtered && cursor && !raw.next && raw.prev);
  let total = ranged ? Infinity : matched.length;
  let pos = filtered && cursor ? Math.min(Number(cursor[1]), total) : (page - 1) * PAGE_SIZE;
  const origin = pos;
  const galleries = [];
  for (let batch = 0; batch < (filtered ? 4 : 1) && galleries.length < PAGE_SIZE; batch++) {
    let ids;
    if (ranged) {
      if (reverse ? pos <= 0 : pos >= total) break;
      const offset = reverse ? Math.max(0, pos - PAGE_SIZE) : pos;
      const range = fetchNozomiRange(basePath, offset, reverse ? pos - offset : PAGE_SIZE);
      total = range?.total || 0;
      ids = range?.ids || [];
      if (reverse) ids.reverse();
    } else {
      ids = reverse ? matched.slice(Math.max(0, pos - PAGE_SIZE), pos).reverse()
        : matched.slice(pos, pos + PAGE_SIZE);
    }
    if (!ids.length) break;
    const gmap = fetchGalleriesBatch(ids);
    for (const id of ids) {
      pos += reverse ? -1 : 1;
      const gallery = gmap.get(String(id));
      const card = gallery && buildCard(gallery, router);
      if (title && ![card?.title, card?.titleJpn].some(t => t && t.toLowerCase().includes(title))) continue;
      if (!card || (minPages !== null && card.pages < minPages)
          || (maxPages !== null && card.pages > maxPages)) continue;
      galleries.push(card);
      if (galleries.length === PAGE_SIZE) break;
    }
  }
  if (reverse) galleries.reverse();
  const start = reverse ? pos : origin;
  const end = reverse ? origin : pos;
  return {
    galleries,
    next: end < total ? (filtered ? 'offset:' + end : String(page + 1)) : null,
    prev: start > 0 ? (filtered ? 'offset:' + start : String(page - 1)) : null,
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
    const isFemale = r?.female === true || r?.female === 1 || r?.female === '1' || u.startsWith('/tag/female:') || u.startsWith('/tag/female%3a');
    const isMale = r?.male === true || r?.male === 1 || r?.male === '1' || u.startsWith('/tag/male:') || u.startsWith('/tag/male%3a');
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
      tagTranslationMode: 'standard',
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
            subtitle: '无需登录，收藏和历史会直接保存在本地。',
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
        community: { popularity: { field: 'estimatedLikes', label: 'Estimated likes', labels: { 'zh-CN': '等效赞数', 'zh-TW': '等效讚數' }, minimum: 200, relaxed: [100, 0], estimated: true }, comments: false, commentsEndpoint: false, rating: false, likes: false },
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
          const rangeRes = fetchNozomiRange('index-all.nozomi', 0);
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
