'use strict';

const api = 'http://127.0.0.1:3107/api';
const version = '2.0.0pre5';
const utdSource = 'jm';
const hosts = ['s3.picacomic.com', 'storage1.picacomic.com', 'storage-b.picacomic.com', 'img.picacomic.com'];
const icon = 'api/plugins/pica/assets/icon.svg';
const bookPattern = /^[0-9a-f]{24}$/;
const chapterPattern = /^([0-9a-f]{24})c([1-9][0-9]{0,6})$/;
const requestedPageSize = 30;
const chapterPageSizes = new Map();

function manifest() {
  const auth = {
    supported: true, required: true, kind: 'username_password', accountGroup: 'pica',
    supportsWebLogin: false, supportsCookieImport: false, supportsRefresh: false,
    ui: {
      title: '哔咔漫画', subtitle: '通过本机 Pica Comic Now 登录',
      status: { summaryKey: 'pica', statusEndpoint: '/providers/pica/admin/status', loggedOutHint: '请启动本机 Pica Comic Now 后登录',
        statusTargets: [{ value: 'self', label: '本机 Pica Comic Now' }] },
      actions: [
        { id: 'check', label: '检查登录', method: 'GET', endpoint: '/providers/pica/admin/status', behavior: 'status' },
        { id: 'logout', label: '清除登录', method: 'POST', endpoint: '/providers/pica/admin/logout', behavior: 'logout' }
      ],
      loginMethods: [{
        id: 'password', label: '账号登录', method: 'POST', endpoint: '/providers/pica/admin/login', submitLabel: '登录',
        fields: [
          { name: 'username', label: '哔咔账号', inputType: 'text', required: true, autocomplete: 'username' },
          { name: 'password', label: '密码', inputType: 'password', required: true, autocomplete: 'current-password' }
        ]
      }]
    }
  };
  return {
    id: 'pica', tagTranslationMode: 'none', tokenBoundToGid: true,
    metadata: {
      id: 'pica', name: '哔咔漫画', shortName: 'PICA', version, icon, favicon: icon,
      homepage: 'http://127.0.0.1:3107', searchBucket: 'pica', searchPlaceholder: '输入漫画关键词',
      theme: { defaultTheme: 'modern-dark', accentColor: '#aa365b', surfaceTint: null, classicTheme: null },
      nav: { home: '最新', popular: '热门', watched: '订阅', favorites: '收藏', watchedHref: '#/list?type=watched' }
    },
    capabilities: {
      catalog: { home: true, popular: false, watched: false, random: false, related: false,
        categoryStandard: 'norm', categories: [], singleCategory: false, subToolbars: false },
      search: { keyword: true, tags: true, multiTag: false, excludeTags: false, orTags: false,
        tagSuggest: false, tagMapping: true, syntaxMode: 'eh', languageFilterMode: 'unsupported',
        minRating: false, pageRange: false, totalCount: false, nativeRanking: true, cursorPagination: true,
        tagSearch: {
          type: 'specified', source: utdSource, fallbackPolicy: 'use_sanitized_translation',
          operators: { and: false, or: false, exclude: false, exact: false,
            includeNamespace: false, quoteSpaces: false, maxBranches: 1, maxTermsPerConcept: 1 }
        } },
      auth,
      network: { supportsProxy: false, supportsNodes: false, defaultTimeoutSecs: 25, maxRetries: 0 },
      reader: { chapters: true, resolutions: false, reloadToken: false, descrambledImages: false },
      favorites: { supported: false, cloudSync: false, categories: false, localOnly: false },
      subscription: { supported: false, authors: false, tags: false, adminOnly: false },
      community: {
        comments: false, commentsEndpoint: false, rating: false, likes: true,
        popularity: {
          field: 'likes', label: 'Likes', labels: { 'zh-CN': '点赞数', 'zh-TW': '按讚數' },
          minimum: 200, relaxed: [100, 0], preview: true
        }
      },
      download: { supported: false, multiChapter: false, tokenIsChapterOrGid: true },
      linkParser: { supported: false, hosts: [] }
    },
    config: { enabled: true, searchWeight: 1, defaults: { token: '', username: '' },
      network: { timeoutSecs: 25, maxRetries: 0, supportsProxy: false, supportsNodes: false } }
  };
}

function fail(status, message) {
  const error = new Error(message);
  error.status = status;
  throw error;
}

function request(path, token, json) {
  // Older hosts apply their global proxy even to loopback addresses.
  const local = typeof eh.httpLocal === 'function';
  if (!local && String(JSON.parse(eh.configGet()).proxy || '').trim()) {
    fail(400, '请更新 EH Web 以直连本机哔咔服务，或在旧版宿主中清空全局代理');
  }
  const headers = { Accept: 'application/json' };
  if (token) headers.Authorization = token;
  else if (path !== '/auth/sign-in') fail(401, '请先登录哔咔');
  const send = local ? eh.httpLocal : eh.http;
  const reply = JSON.parse(send(JSON.stringify({
    url: api + path, method: json ? 'POST' : 'GET', headers, json,
    followRedirects: false, timeoutMs: 25000
  })));
  if (!reply.ok) {
    const status = reply.status;
    if (status === 429) fail(429, 'HTTP 429 Retry-After: ' + (reply.headers?.['retry-after'] || '5'));
    if (status === 401) fail(401, '请重新登录哔咔');
    if (!status) fail(502, '无法连接 Pica Comic Now，请确认服务已在 127.0.0.1:3107 启动');
    fail(status >= 400 && status <= 599 ? status : 502, '哔咔 HTTP ' + status);
  }
  let data;
  try { data = JSON.parse(reply.text); } catch (_) { fail(502, '哔咔响应格式错误'); }
  if (data?.code !== 200 || !data.body) fail(502, '哔咔响应缺少 body');
  return data.body;
}

function summary(config) {
  return { loggedIn: Boolean(config.token), username: config.username || '' };
}

function status(config) {
  if (!config.token) return { ok: false, loggedIn: false, message: '请登录哔咔' };
  try {
    const user = request('/users/profile', config.token).user;
    if (!user?._id) fail(502, '无法读取账号信息');
    return { ok: true, loggedIn: true, username: user.name || '' };
  } catch (err) {
    return { ok: false, loggedIn: false, message: err.message, error: err.message };
  }
}

function admin(params, config) {
  if (params.action === 'status') return status(config);
  if (params.action === 'logout') {
    eh.configPatch(JSON.stringify({ pica: { token: '', username: '' } }));
    return { ok: true, loggedIn: false };
  }
  if (params.action !== 'login') fail(404, '未知操作');
  const email = String(params.body?.username || '').trim();
  const password = String(params.body?.password || '');
  if (!email || !password) fail(400, '请输入账号和密码');
  const token = request('/auth/sign-in', '', { email, password }).token;
  if (typeof token !== 'string' || !token || /\s/.test(token)) fail(502, '未获取有效登录令牌');
  const user = request('/users/profile', token).user;
  if (!user?._id) fail(502, '无法验证登录');
  const username = user.name || '';
  eh.configPatch(JSON.stringify({ pica: { token, username } }));
  return { ok: true, loggedIn: true, username };
}

function imageUrl(file, required = true) {
  const url = file?.fileUrl || '';
  const match = /^https:\/\/([a-z0-9.-]+)\/static\/[^\s\\]+$/.exec(url);
  if (!match || !hosts.includes(match[1])) {
    if (!required) return null;
    fail(502, '图片地址无效或不在哔咔 CDN 白名单内');
  }
  return url;
}

function bookTags(book) {
  if (!Array.isArray(book.tags)) return [];
  const names = book.tags.map(tag => typeof tag === 'string' ? tag : tag?.name);
  const cleaned = names.filter(name => typeof name === 'string' && name.trim());
  return [...new Set(cleaned.map(name => name.trim()))];
}

function likeCount(book) {
  for (const value of [book.likesCount, book.totalLikes]) {
    if (typeof value !== 'number' && !(typeof value === 'string' && /^\d+$/.test(value.trim()))) continue;
    const count = Number(value);
    if (Number.isSafeInteger(count) && count >= 0) return count;
  }
  return null;
}

function card(book) {
  const gid = book?._id || book?.id;
  if (!bookPattern.test(gid)) fail(502, '作品 ID 格式错误');
  return { gid, token: gid, title: book.title || '', titleJpn: '', thumb: imageUrl(book.thumb, false),
    pages: book.pagesCount ?? null, likes: likeCount(book), tags: bookTags(book),
    uploader: book.author || '', category: book.categories?.[0] || null, language: null, rating: null };
}

function batch(data, number) {
  if (!Array.isArray(data?.docs) || Number(data.page) !== number ||
      !Number.isSafeInteger(Number(data.pages)) || Number(data.pages) < 0) fail(502, '上游分页格式错误');
  return data;
}

function resolveTagTerms(params, tokens) {
  const mappings = new Map();
  if (!tokens.length) return mappings;
  function add(terms) {
    if (!Array.isArray(terms)) return;
    for (const term of terms) {
      if (typeof term?.raw !== 'string') continue;
      const previous = mappings.get(term.raw);
      mappings.set(term.raw, {
        targets: term.targets,
        cn: term.cn || previous?.cn,
        tw: term.tw || previous?.tw,
      });
    }
  }
  const supplied = Array.isArray(params.utdTerms) ? params.utdTerms : [];
  // Only translations are portable across dictionaries.
  if (params.utdSite === utdSource) add(supplied);
  else add(supplied.map(term => ({ raw: term?.raw, cn: term?.cn, tw: term?.tw })));
  const missing = tokens.filter(key => params.utdSite !== utdSource || !mappings.has(key));
  if (missing.length && typeof eh.utdResolve === 'function') {
    try {
      if (typeof eh.utdLoaded !== 'function' || eh.utdLoaded()) {
        add(JSON.parse(eh.utdResolve(utdSource, JSON.stringify(missing))));
      }
    } catch (_) { /* Use the supplied translation or the original term. */ }
  }
  return mappings;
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

function searchKeyword(params, raw) {
  const { tokens, text } = searchParts({ ...params, raw });
  if (!tokens.length) return text;
  const mappings = resolveTagTerms(params, tokens.filter(t => !/^OR$/i.test(t)));
  const words = tokens.map(token => {
    if (/^[~-]/u.test(token) || /^OR$/i.test(token)) {
      fail(400, '哔咔只支持关键词搜索，请移除排除或 OR 条件');
    }
    const word = token.replace(/^\+?(?:weak:)?(?:[\w.-]+:)?/u, '')
      .replace(/"/g, '').replace(/\$/u, '').trim();
    if (!word) fail(400, '请输入有效关键词');
    const match = mappings.get(token);
    const targets = Array.isArray(match?.targets) ? match.targets : [];
    const nativeNames = new Set();
    for (const target of targets) {
      if (typeof target?.name === 'string' && target.name.trim()) nativeNames.add(target.name.trim());
    }
    if (nativeNames.size === 1) return nativeNames.values().next().value;
    return match?.cn || match?.tw || word;
  }).filter(Boolean);
  if (!words.length) fail(400, '请输入有效关键词');
  return [...words, text].filter(Boolean).join(' ');
}

function search(params, token) {
  const raw = params.raw || {};
  const number = Number(raw.next || raw.prev || raw.page || 1);
  if (!Number.isSafeInteger(number) || number < 1) fail(400, '无效页码');
  const keyword = searchKeyword(params, raw);
  const data = keyword
    ? request('/comics/advanced-search?page=' + number, token, { keyword, sort: 'dd' })
    : request('/comics?page=' + number + '&s=dd', token);
  const books = batch(data.comics, number);
  return { galleries: books.docs.map(card), favCats: [],
    next: number < books.pages ? String(number + 1) : null, prev: number > 1 ? String(number - 1) : null };
}

function valid(gid, key) {
  return bookPattern.test(gid) && (key === gid || chapterPattern.exec(key)?.[1] === gid);
}

function chapters(gid, token) {
  const list = [];
  let page = 1;
  while (true) {
    const data = batch(request('/comics/' + gid + '/eps?page=' + page + '&limit=100', token).eps, page);
    for (const ep of data.docs) {
      const id = gid + 'c' + ep.order;
      if (!valid(gid, id)) fail(502, '章节序号无效');
      list.push({ id, sort: String(ep.order), name: ep.title || '第 ' + ep.order + ' 话' });
    }
    if (page >= data.pages) break;
    if (++page > 100) fail(502, '章节列表超出分页上限');
  }
  if (!list.length) fail(404, '没有可读章节');
  return list.sort((a, b) => Number(a.sort) - Number(b.sort));
}

function pictures(key, page, token) {
  const match = chapterPattern.exec(key);
  if (!match) fail(400, '无效章节');
  const path = '/comics/' + match[1] + '/order/' + match[2] + '/pages?page=' + page + '&limit=' + requestedPageSize;
  const data = batch(request(path, token).pages, page);
  const limit = Number(data.limit);
  const total = Number(data.total);
  if (!Number.isSafeInteger(limit) || limit < 1 || data.docs.length > limit
      || !Number.isSafeInteger(total) || total < 0) fail(502, '无效的图片分页数据');
  if (chapterPageSizes.size >= 128) chapterPageSizes.clear();
  chapterPageSizes.set(key, limit);
  return { ...data, limit, total };
}

function picture(key, number, token) {
  const first = chapterPageSizes.has(key) ? null : pictures(key, 1, token);
  let batchNumber = Math.ceil(number / (first?.limit ?? chapterPageSizes.get(key)));
  let data = batchNumber === 1 && first ? first : pictures(key, batchNumber, token);
  const actualBatch = Math.ceil(number / data.limit);
  if (actualBatch !== batchNumber) {
    batchNumber = actualBatch;
    data = pictures(key, batchNumber, token);
    if (Math.ceil(number / data.limit) !== batchNumber) fail(502, '哔咔图片分页大小发生变化');
  }
  if (number > data.total) fail(404, '页面不存在');
  const doc = data.docs[number - (batchNumber - 1) * data.limit - 1];
  if (!doc) fail(404, '页面不存在');
  return imageUrl(doc.media);
}

function gallery(params, token) {
  const { gid } = params;
  const index = Number(params.page ?? 0);
  if (!Number.isSafeInteger(index) || index < 0) fail(400, '无效详情页');
  const book = request('/comics/' + gid, token).comic;
  const item = card(book);
  if (item.gid !== gid) fail(502, '作品 ID 不匹配');
  const list = chapters(gid, token);
  const key = params.token === gid ? list[0].id : params.token;
  if (!list.some(ch => ch.id === key)) fail(404, '章节不存在');
  const data = pictures(key, index + 1, token);
  const thumbs = data.docs.map((doc, i) => {
    const page = index * data.limit + i + 1;
    return { page, ptoken: key, title: '第 ' + page + ' 页',
      sprite: { url: imageUrl(doc.media, false), fit: true } };
  });
  const tags = item.tags.map(name => ({ name, translation: name, ns: 'tag' }));
  return { ...item, token: params.token, site: 'pica', cover: item.thumb, pages: Number(data.total),
    info: { '作者': book.author || '', '简介': book.description || '' }, thumbs, comments: [],
    tags: tags.length ? [{ namespace: 'tag', translation: '标签', tags }] : [],
    chapters: list.map(ch => ({ ...ch, active: ch.id === key })), activeChapter: key,
    detailPage: index, detailPageCount: Number(data.pages) };
}

function invoke(req) {
  const p = req.params || {};
  const config = req.ctx?.config?.pica || {};
  const token = config.token;
  switch (req.method) {
    case 'admin_action': return admin(p, config);
    case 'settings_summary': return summary(config);
    case 'health':
    case 'auth_status': return status(config);
    case 'valid_gallery': return { valid: valid(p.gid, p.token) };
    case 'matches_image_host': return { matched: hosts.includes(String(p.host).toLowerCase()) };
    case 'image_fetch_spec': return { referer: null, userAgent: null, extraHeaders: [] };
    case 'parse_link': return null;
    case 'tick': return {};
    case 'search': return search(p, token);
    case 'preview':
      if (!bookPattern.test(p.gid)) fail(400, '无效作品');
      return card(request('/comics/' + p.gid, token).comic);
    case 'chapter_page_count': return { pages: Number(pictures(p.chapterId, 1, token).total) };
    case 'gallery':
    case 'page': {
      if (!valid(p.gid, p.token)) fail(400, '作品与章节不匹配');
      if (req.method === 'gallery') return gallery(p, token);
      const n = Number(p.page);
      if (!Number.isSafeInteger(n) || n < 1) fail(400, '无效页码');
      const key = p.token === p.gid ? chapters(p.gid, token)[0].id : p.token;
      const src = picture(key, n, token);
      return { src, url: src, original: src, nl: null, referer: null };
    }
    default: fail(400, '不支持该方法');
  }
}

globalThis.plugin = { manifest, invoke };
