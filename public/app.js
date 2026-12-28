'use strict';
/* EH Web frontend — vanilla JS SPA, hash routing. All DOM is built with textContent (no innerHTML) to avoid XSS. */

const $main = document.getElementById('main');
const $layerHost = document.getElementById('layerHost');
const desktopWebLogin = window.ehDesktopWebLogin === true && typeof window.ipc?.postMessage === 'function';
const state = {
  site: localStorage.getItem('site') || null, // null = server default
  readerWidth: Number(localStorage.getItem('readerWidth')) || 900,
  galleryLayout: localStorage.getItem('galleryLayout') === 'list' ? 'list' : 'cards',
};
let sharedGallery = null;
let appAuthed = false;
let appAdmin = false;
let appUsername = '';
let allowedSites = ['eh', 'ex', 'nh', 'jm', 'ht'];
let routeVersion = 0;
let galleryVersion = 0;
let readerVersion = 0;
let baseRoute = null;
let galleryLayer = null;
let readerLayer = null;
let listCleanup = null;
let searchDirty = false;
let suppressNextEnterAnim = false;
let siteSwitchSeq = 0;
let siteStatus = null;
let nhSiteStatus = null;
let jmSiteStatus = null;

function clearListObserver() {
  listCleanup?.();
  listCleanup = null;
}

function syncTopbarOffset() {
  const topbar = document.getElementById('topbar');
  if (!topbar || topbar.hidden) return;
  const rect = topbar.getBoundingClientRect();
  if (rect.height > 0) {
    document.documentElement.style.setProperty('--topbar-offset', `${Math.ceil(rect.bottom)}px`);
  }
}
window.addEventListener('resize', syncTopbarOffset, { passive: true });

let savedOverlayScrollY = 0;

function syncLayerInert() {
  const drawerOpen = document.body.classList.contains('mobile-nav-open');
  const topbar = document.getElementById('topbar');
  if (readerLayer) {
    $main.inert = true;
    if (topbar) topbar.inert = true;
    if (galleryLayer) galleryLayer.el.inert = true;
    readerLayer.el.inert = false;
  } else if (galleryLayer) {
    $main.inert = true;
    if (topbar) topbar.inert = true;
    galleryLayer.el.inert = drawerOpen;
  } else {
    $main.inert = drawerOpen;
    if (topbar) topbar.inert = false;
  }
}

function syncOverlayBodyState() {
  const hasOverlay = Boolean(galleryLayer || readerLayer);
  if (hasOverlay && !document.body.classList.contains('has-overlay')) {
    savedOverlayScrollY = window.scrollY;
    document.body.classList.add('has-overlay');
  } else if (!hasOverlay && document.body.classList.contains('has-overlay')) {
    document.body.classList.remove('has-overlay');
    if (savedOverlayScrollY > 0 && Math.abs(window.scrollY - savedOverlayScrollY) > 2) {
      window.scrollTo(0, savedOverlayScrollY);
    }
    savedOverlayScrollY = 0;
  }
  document.body.classList.toggle('reading', Boolean(readerLayer));
  syncLayerInert();
}

function createViewLayer(kind, noEnterAnim = false) {
  const scrollEl = h('div', { class: 'view-layer-scroll', tabindex: '-1' });
  const el = h('div', { class: `view-layer layer-${kind}${noEnterAnim ? ' no-enter-anim' : ''}` }, scrollEl);
  if (kind === 'gallery') {
    const bar = h('header', { class: 'gallery-top-bar' });
    const contentEl = h('div', { class: 'view-layer-content' });
    scrollEl.append(contentEl);
    el.prepend(bar);
    return { el, scrollEl, contentEl, bar };
  }
  return { el, scrollEl };
}

function removeLayerEl(el, immediate = false) {
  if (!el || !el.isConnected) return;
  if (immediate || !window.AppMotion?.full()) {
    el.remove();
    return;
  }
  el.inert = true;
  el.classList.add('is-leaving');
  let done = false;
  const finish = () => {
    if (done) return;
    done = true;
    el.remove();
  };
  el.addEventListener('animationend', finish, { once: true });
  setTimeout(finish, 260);
}

function closeReaderLayer(immediate = false) {
  ++readerVersion;
  clearReader();
  if (readerLayer) {
    const el = readerLayer.el;
    readerLayer = null;
    removeLayerEl(el, immediate);
  }
  syncOverlayBodyState();
}

function closeGalleryLayer(immediate = false) {
  ++galleryVersion;
  if (galleryLayer) {
    const el = galleryLayer.el;
    galleryLayer = null;
    removeLayerEl(el, immediate);
  }
  syncOverlayBodyState();
}

function clearOverlayStack(immediate = true) {
  closeReaderLayer(immediate);
  closeGalleryLayer(immediate);
}

// ---------- helpers ----------

function h(tag, attrs = {}, ...children) {
  const el = document.createElement(tag);
  for (const [k, v] of Object.entries(attrs || {})) {
    if (v === null || v === undefined || v === false) continue;
    if (k === 'class') el.className = v;
    else if (k === 'style' && typeof v === 'object') Object.assign(el.style, v);
    else if (k.startsWith('on')) el.addEventListener(k.slice(2), v);
    else if (k === 'text') el.textContent = v;
    else el.setAttribute(k, v === true ? '' : v);
  }
  for (const c of children.flat()) {
    if (c === null || c === undefined || c === false) continue;
    el.append(c instanceof Node ? c : document.createTextNode(String(c)));
  }
  return el;
}

function toast(msg, ms = 3000) {
  const t = document.getElementById('toast');
  t.textContent = msg;
  t.classList.add('show');
  clearTimeout(toast._t);
  toast._t = setTimeout(() => t.classList.remove('show'), ms);
}

async function api(path, { method = 'GET', body, withSite = true, signal, keepalive = false } = {}) {
  let url = '/api' + path;
  const site = withSite && (overlaySite() || state.site);
  if (site) url += (url.includes('?') ? '&' : '?') + `site=${encodeURIComponent(site)}`;
  const res = await fetch(url, {
    method,
    signal,
    keepalive,
    headers: body !== undefined ? { 'Content-Type': 'application/json' } : {},
    body: body !== undefined ? JSON.stringify(body) : undefined,
    credentials: 'same-origin',
  });
  let data = null;
  try { data = await res.json(); } catch { /* non-JSON */ }
  if (res.status === 401 && data?.error === 'Unauthorized') {
    if (!appAuthed && !appAdmin) throw new Error('浏览器未返回登录会话，请允许此站点使用 Cookie 后重试。');
    showGate();
    throw new Error('需要登录');
  }
  if (!res.ok) throw new Error((data && data.error) || `HTTP ${res.status}`);
  return data;
}

function img(url, width = 0, cacheKind = '') {
  const raw = String(url || '');
  if (raw.startsWith('/api/share/')) return raw;
  const suffix = (width ? `&width=${width}` : '') + (cacheKind ? `&cache_kind=${encodeURIComponent(cacheKind)}` : '');
  if (raw.startsWith('/api/img?')) {
    let out = raw;
    if (width && !out.includes('&width=')) out += `&width=${width}`;
    if (cacheKind && !out.includes('&cache_kind=')) out += `&cache_kind=${encodeURIComponent(cacheKind)}`;
    return out;
  }
  return '/api/img?u=' + encodeURIComponent(raw) + suffix;
}

function loading() {
  return h('div', { class: 'center', role: 'status', 'aria-label': '加载中' }, h('div', { class: 'spinner', 'aria-hidden': 'true' }));
}

function errorBox(e, retry) {
  return h('div', { class: 'panel', role: 'alert' },
    h('p', { class: 'error', text: '出错了：' + e.message }),
    retry ? h('button', { onclick: retry }, '重试') : null);
}

function catClass(cat) {
  return 'c-' + String(cat || 'misc').toLowerCase().replace(/[^a-z]/g, '');
}

function parseHash() {
  const raw = location.hash.slice(1) || '/';
  const [path, qs] = raw.split('?');
  return { path, params: new URLSearchParams(qs || '') };
}

function go(path) {
  location.hash = '#' + path;
}

function updateSiteButtons(defaultSite) {
  const cur = currentSite(defaultSite);
  appearance.updateSite(cur, defaultSite);
  document.querySelectorAll('.site-switch button').forEach((b) => {
    const allowed = allowedSites.includes(b.dataset.site);
    b.hidden = !allowed;
    b.setAttribute('aria-pressed', String(allowed && b.dataset.site === cur));
  });
  const isNh = cur === 'nh';
  const isJm = cur === 'jm';
  const isHt = cur === 'ht';
  const icon = isJm ? 'jm-icon.jpg' : isNh ? 'nh.svg' : isHt ? 'hitomi-icon.png' : 'app.ico';
  for (const id of ['brandIcon', 'drawerIcon']) {
    const el = document.getElementById(id);
    if (el && el.getAttribute('src') !== icon) el.setAttribute('src', icon);
  }
  for (const id of ['brandLabel', 'drawerLabel']) {
    const el = document.getElementById(id);
    if (el) el.textContent = isJm ? '18comic' : isNh ? 'Nhentai' : isHt ? 'Hitomi.la' : 'EH Web';
  }
  const brandLink = document.querySelector('.topbar .brand');
  if (brandLink) brandLink.setAttribute('aria-label', isJm ? '18comic 首页' : isNh ? 'Nhentai 首页' : isHt ? 'Hitomi.la Recent' : 'EH Web 首页');
  const homeDrawer = document.querySelector('[data-nav="home"]');
  if (homeDrawer) homeDrawer.textContent = isHt ? 'Recent' : '首页';
  const popularNav = document.querySelector('[data-nav="popular"]');
  if (popularNav) {
    popularNav.textContent = isJm ? '每周' : '热门';
    popularNav.setAttribute('href', '#/list?type=popular');
  }
  const watchedNav = document.querySelector('[data-nav="watched"]');
  if (watchedNav) {
    watchedNav.hidden = isHt || (!appAdmin && !isJm && !isNh);
    watchedNav.textContent = isJm ? '推荐' : isNh ? '随机' : '订阅';
    watchedNav.setAttribute('href', isNh ? '#/random' : '#/list?type=watched');
  }
  const favNav = document.querySelector('[data-nav="favorites"]');
  if (favNav) {
    favNav.textContent = '收藏';
    favNav.setAttribute('href', '#/list?type=favorites');
  }
  requestAnimationFrame(() => syncNavIndicator(false));
}

// Mixed results open on their own platform without changing the underlying list.
function overlaySite() {
  if (!/^#\/(?:g|read)\//.test(location.hash)) return null;
  const source = parseHash().params.get('source');
  return ['eh', 'ex', 'nh', 'jm', 'ht'].includes(source) ? source : null;
}

function currentSite(defaultSite = serverDefaultSite) {
  if (sharedGallery) return sharedGallery.site;
  const raw = overlaySite() || state.site || defaultSite;
  const normalized = raw === 'ex' || raw === 'nh' || raw === 'jm' || raw === 'ht' ? raw : 'eh';
  if (allowedSites.includes(normalized)) return normalized;
  if (allowedSites.includes(defaultSite)) return defaultSite;
  return allowedSites[0] || 'eh';
}

// ---------- app password gate ----------

async function showGate() {
  appAuthed = false;
  appAdmin = false;
  appUsername = '';
  allowedSites = ['eh', 'ex', 'nh', 'jm', 'ht'];
  lastSavedSearch = { key: '', ts: 0 };
  siteStatus = null;
  nhSiteStatus = null;
  jmSiteStatus = null;
  if (desktopWebLogin) window.ipc.postMessage('cancel-web-login');
  const version = ++routeVersion;
  setDrawer(false);
  clearListObserver();
  clearOverlayStack(true);
  baseRoute = null;
  gcache.clear();
  document.getElementById('topbar').hidden = true;
  $main.replaceChildren(loading());
  let s;
  try { s = await api('/session', { withSite: false }); }
  catch (e) {
    if (version === routeVersion) $main.replaceChildren(errorBox(e, showGate));
    return;
  }
  if (version !== routeVersion) return;
  if (s.setup) return showSetup();
  const desktopForcedWelcome = Boolean(s.desktopOnly);
  const retained = desktopForcedWelcome
    ? { username: s.retained?.username || s.adminUsername || 'admin', admin: true }
    : (s.retained && s.retained.username ? s.retained : null);
  let useRetained = Boolean(retained);

  const renderGate = () => {
    const err = h('p', { class: 'error', role: 'alert' });
    const submit = h('button', { class: 'primary', type: 'submit' }, '进入');
    const isAdminPasscode = s.desktopOnly || (useRetained && retained?.admin);
    const pw = h('input', {
      type: 'password',
      id: 'gatePw',
      required: true,
      ...(isAdminPasscode ? passcodeAttributes : {}),
      autocomplete: 'current-password',
    });
    const userInput = useRetained
      ? null
      : h('input', {
        type: 'text',
        id: 'gateUser',
        required: true,
        maxlength: 80,
        autocomplete: 'username',
      });
    const welcome = useRetained
      ? h('p', { class: 'gate-welcome' },
        h('strong', { 'data-no-i18n': 'true' }, retained.username),
        h('span', {}, '，欢迎回来'))
      : null;
    const switchBtn = retained && !desktopForcedWelcome
      ? h('button', {
        type: 'button',
        class: 'm3-text-btn gate-switch-btn',
        async onclick(ev) {
          const btn = ev.currentTarget;
          btn.disabled = true;
          try {
            await api('/session/switch-account', { method: 'POST', body: {}, withSite: false });
          } catch { /* proceed to reload */ }
          location.reload();
        },
      }, '切换账号')
      : null;
    const form = h('form', { class: 'form' },
      welcome,
      userInput ? h('label', { for: 'gateUser' }, '用户名', userInput) : null,
      h('label', { for: 'gatePw' }, '密码', pw),
      err,
      h('div', { class: 'row' }, submit, switchBtn));
    form.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      err.textContent = '';
      submit.disabled = true;
      try {
        const body = useRetained
          ? { password: pw.value }
          : { username: userInput.value.trim(), password: pw.value };
        const session = await api('/session/login', {
          method: 'POST', body, withSite: false,
        });
        await openApp(session);
        route();
      } catch (e) { err.textContent = e.message; }
      finally { submit.disabled = false; }
    });
    $main.replaceChildren(h('div', { class: 'panel gate' },
      h('h2', {}, 'EH Web'),
      form));
    (userInput || pw).focus();
  };

  renderGate();
}

window.lockEhWeb = function lockEhWeb() {
  document.querySelectorAll('dialog[open]').forEach((dlg) => {
    if (!dlg.classList.contains('version-warning-dialog')) dlg.close();
  });
  if (document.fullscreenElement) document.exitFullscreen?.().catch(() => {});
  void fetch('/api/session/lock', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: '{}',
  }).catch(() => {});
  const gatePw = document.getElementById('gatePw');
  if (!appAuthed && gatePw) {
    gatePw.value = '';
    return;
  }
  void showGate();
};

// ---------- list view ----------

const CATS = [
  ['doujinshi', 'Doujinshi'], ['manga', 'Manga'], ['artistcg', 'Artist CG'], ['gamecg', 'Game CG'],
  ['western', 'Western'], ['nonh', 'Non-H'], ['imageset', 'Image Set'], ['cosplay', 'Cosplay'],
  ['asianporn', 'Asian Porn'], ['misc', 'Misc'],
];
const COUNTRIES = [
  ['cn', '中文'], ['jp', '日本'], ['us', '英语'], ['kr', '韩语'],
];
const COUNTRY_LABELS = Object.fromEntries(COUNTRIES);
const NH_COUNTRIES = COUNTRIES.slice(0, 3);
const HT_TYPES = [
  ['doujinshi', 'Doujinshi'], ['manga', 'Manga'], ['artistcg', 'Artist CG'],
  ['gamecg', 'Game CG'], ['imageset', 'Image Set'], ['anime', 'Anime'],
];
const HT_LANGS = [
  ['all', '全部语言'], ['chinese', '中文'], ['japanese', '日语'], ['english', '英语'], ['korean', '韩语'],
];
const HT_LANG_ALIAS_MAP = {
  chinese: 'chinese', cn: 'chinese', zh: 'chinese', 中文: 'chinese', 汉语: 'chinese', 漢語: 'chinese', 华语: 'chinese', 華語: 'chinese',
  japanese: 'japanese', jp: 'japanese', ja: 'japanese', 日语: 'japanese', 日語: 'japanese', 日文: 'japanese', 日本語: 'japanese',
  english: 'english', us: 'english', en: 'english', 英语: 'english', 英語: 'english', 英文: 'english',
  korean: 'korean', kr: 'korean', ko: 'korean', 韩语: 'korean', 韓語: 'korean', 韩文: 'korean',
};
const HT_SORTS = [
  ['date', '最新上传 (Recent)'], ['date-published', '按发布时间'], ['popular-today', '今日热门'],
  ['popular-week', '本周热门'], ['popular-month', '本月热门'], ['popular-year', '今年热门'],
];

function extractHtLanguageTokens(rawQuery) {
  const text = String(rawQuery || '').trim();
  if (!text) return { cleaned: '', lang: '', hasExplicitLangOp: false };
  const tokenRe = /[+-~]*(?:weak:)?(?:[^\s":]+:"[^"]*"|"[^"]*"|\S+)/g;
  const kept = [];
  const langs = [];
  let hasExplicitLangOp = false;
  for (const match of text.matchAll(tokenRe)) {
    const token = match[0];
    const isOr = token.startsWith('~');
    const isNeg = token.startsWith('-') || token.startsWith('~-');
    const bare = token.replace(/^[+-~]+/, '').replace(/^weak:/i, '');
    let mappedLang = '';
    const colonIdx = bare.indexOf(':');
    if (colonIdx > 0 && !bare.slice(0, colonIdx).includes('"')) {
      const ns = bare.slice(0, colonIdx).toLowerCase();
      if (['language', 'l', 'lang', '语言', '語言'].includes(ns)) {
        const val = bare.slice(colonIdx + 1).replaceAll('"', '').replace(/\$$/, '').trim().toLowerCase();
        mappedLang = HT_LANG_ALIAS_MAP[val] || (/^[a-z]{2,24}$/.test(val) && val !== 'all' ? val : '');
        if (isOr || isNeg) hasExplicitLangOp = true;
      }
    } else if (!isOr && !isNeg) {
      const val = bare.replaceAll('"', '').replace(/\$$/, '').trim().toLowerCase();
      if (HT_LANG_ALIAS_MAP[val] && /[\u4e00-\u9fff]/.test(val)) {
        mappedLang = HT_LANG_ALIAS_MAP[val];
      }
    }
    if (mappedLang && !isOr && !isNeg) {
      if (!langs.includes(mappedLang)) langs.push(mappedLang);
      continue;
    }
    kept.push(token);
  }
  if (langs.length === 1 && !hasExplicitLangOp) {
    return { cleaned: kept.join(' ').trim(), lang: langs[0], hasExplicitLangOp: false };
  }
  return { cleaned: text, lang: '', hasExplicitLangOp: hasExplicitLangOp || langs.length > 1 };
}
const NH_SORT_MODES = [
  ['date', '最新上传'], ['popular', '按热门排序'],
];
const NH_POPULAR_RANGES = [
  ['popular', '全部时间'], ['popular-today', '今日'], ['popular-week', '本周'], ['popular-month', '本月'],
];
const EXTRA_FILTERS = [
  ['torrents', '仅有种子的画廊'], ['expunged', '仅已撤下的画廊'],
  ['ignoreLanguage', '忽略默认语言筛选'], ['ignoreUploader', '忽略默认上传者筛选'], ['ignoreTags', '忽略默认标签筛选'],
];
const FILTER_KEYS = ['cats', 'types', 'lang', 'countries', 'sort', 'minRating', 'minPages', 'maxPages', ...EXTRA_FILTERS.map(([key]) => key)];

function nhSearchFilters(params) {
  const keys = NH_COUNTRIES.map(([key]) => key);
  const selected = keys.filter((key) => (params.get('countries') || '').split(',').includes(key));
  const enabled = new Set(selected.length ? selected : keys);
  const countries = h('fieldset', {}, h('legend', {}, '指定国家/地区'));
  const countryButtons = NH_COUNTRIES.map(([key, label]) => h('button', {
    type: 'button', class: `m3-filter-chip country-chip l-${key}`, 'aria-pressed': String(enabled.has(key)),
    onclick(event) {
      if (enabled.has(key)) enabled.delete(key); else enabled.add(key);
      event.currentTarget.setAttribute('aria-pressed', String(enabled.has(key)));
    },
  }, h('span', { class: 'm3-chip-check', 'aria-hidden': 'true' }), h('span', { class: 'm3-chip-label' }, label)));
  countries.append(h('div', { class: 'filters' }, countryButtons,
    h('button', { type: 'button', onclick() {
      keys.forEach((key) => enabled.add(key));
      countryButtons.forEach((button) => button.setAttribute('aria-pressed', 'true'));
    } }, '全选')));

  const savedSort = params.get('sort') || 'date';
  const isPopular = savedSort.startsWith('popular');
  const sortMode = h('select', { name: 'sortMode' },
    NH_SORT_MODES.map(([value, label]) => h('option', { value, selected: (isPopular ? 'popular' : 'date') === value }, label)));
  const popularRange = h('select', { name: 'popularRange', disabled: !isPopular },
    NH_POPULAR_RANGES.map(([value, label]) => h('option', { value, selected: (isPopular ? savedSort : 'popular') === value }, label)));
  sortMode.addEventListener('change', () => {
    popularRange.disabled = sortMode.value !== 'popular';
  });

  const error = h('p', { class: 'error', role: 'alert', hidden: true });
  const form = h('form', { class: 'form' }, countries,
    h('fieldset', {}, h('legend', {}, '进阶筛选'),
      h('div', { class: 'filter-values' },
        h('label', {}, '排序方式', sortMode),
        h('label', {}, '热门时段', popularRange))),
    error,
    h('div', { class: 'row' }, h('button', { type: 'submit', class: 'primary' }, '应用筛选'),
      h('button', { type: 'button', onclick: () => apply(false) }, '清除筛选'), h('a', { href: '#/search-guide' }, '搜索指引')));
  const panel = h('section', { class: 'panel search-filters', id: 'searchFilters', hidden: true, 'aria-labelledby': 'searchFiltersHeading' },
    h('h2', { id: 'searchFiltersHeading' }, '国家/地区与排序'), form);

  function apply(withValues) {
    const query = new URLSearchParams(params);
    for (const key of [...FILTER_KEYS, 'next', 'prev']) query.delete(key);
    if (withValues) {
      if (enabled.size !== keys.length) query.set('countries', keys.filter((key) => enabled.has(key)).join(','));
      if (sortMode.value === 'popular') query.set('sort', popularRange.value);
    }
    setSearchFiltersOpen(false);
    const target = '/list?' + query;
    if (location.hash === '#' + target) route({ forceBase: true });
    else go(target);
  }
  form.addEventListener('submit', (event) => {
    event.preventDefault();
    const issue = !enabled.size ? '请至少选择一个国家/地区。' : '';
    error.textContent = issue;
    error.hidden = !issue;
    if (issue) return;
    apply(true);
  });
  return panel;
}

const JM_CATEGORIES = [
  ['0', '全部'], ['doujin', '同人'], ['single', '单本'], ['short', '短篇'],
  ['another', '其他'], ['hanman', '韩漫'], ['meiman', '美漫'], ['doujin_cosplay', 'Cosplay'], ['3D', '3D'],
];
const JM_SORTS = [
  ['mr', '最新上传'], ['mv', '最多浏览'], ['mv_t', '今日热门'], ['mv_w', '本周热门'],
  ['mv_m', '本月热门'], ['mp', '最多图片'], ['tf', '最多喜欢'],
];

function jmSearchFilters(params) {
  let activeCat = params.get('cats') || '0';
  const catsField = h('fieldset', {}, h('legend', {}, '18comic 分类'));
  const catBtns = JM_CATEGORIES.map(([key, label]) => {
    const btn = h('button', {
      type: 'button',
      class: 'm3-filter-chip',
      'aria-pressed': String(activeCat === key),
      onclick() {
        activeCat = key;
        catBtns.forEach((b, idx) => b.setAttribute('aria-pressed', String(JM_CATEGORIES[idx][0] === activeCat)));
      },
    }, h('span', { class: 'm3-chip-check', 'aria-hidden': 'true' }), h('span', { class: 'm3-chip-label' }, label));
    return btn;
  });
  catsField.append(h('div', { class: 'filters' }, catBtns));

  const savedSort = params.get('sort') || 'mr';
  const sortSelect = h('select', { name: 'sort' },
    JM_SORTS.map(([value, label]) => h('option', { value, selected: savedSort === value }, label)));

  const legend = h('div', { class: 'jm-search-legend' },
    h('span', {}, '多条件语法：'),
    h('span', { class: 'jm-cond-badge jm-cond-and' }, '+词条 = 并且（包含搜尋）'),
    h('span', { class: 'jm-cond-badge jm-cond-not' }, '-词条 = 排除搜尋'),
    h('span', { class: 'jm-cond-badge jm-cond-or' }, '无符号 = 我都要搜尋（包含）'));

  const form = h('form', { class: 'form' },
    catsField,
    h('fieldset', {}, h('legend', {}, '排序与搜索说明'),
      h('div', { class: 'filter-values' }, h('label', {}, '排序方式', sortSelect)),
      legend),
    h('div', { class: 'row' },
      h('button', { type: 'submit', class: 'primary' }, '应用筛选'),
      h('button', { type: 'button', onclick: () => apply(false) }, '清除筛选')));

  const panel = h('section', { class: 'panel search-filters', id: 'searchFilters', hidden: true, 'aria-labelledby': 'searchFiltersHeading' },
    h('h2', { id: 'searchFiltersHeading' }, '分类与排序'), form);

  function apply(withValues) {
    const query = new URLSearchParams(params);
    for (const key of [...FILTER_KEYS, 'next', 'prev']) query.delete(key);
    if (withValues) {
      if (activeCat && activeCat !== '0') query.set('cats', activeCat);
      if (sortSelect.value && sortSelect.value !== 'mr') query.set('sort', sortSelect.value);
    }
    setSearchFiltersOpen(false);
    const target = '/list?' + query;
    if (location.hash === '#' + target) route({ forceBase: true });
    else go(target);
  }
  form.addEventListener('submit', (event) => {
    event.preventDefault();
    apply(true);
  });
  return panel;
}

function htSearchFilters(params) {
  const keys = HT_TYPES.map(([key]) => key);
  const selected = keys.filter((key) => (params.get('types') || '').split(',').includes(key));
  const enabled = new Set(selected.length ? selected : keys);
  const typesField = h('fieldset', {}, h('legend', {}, '分类 (Type)'));
  const typeButtons = HT_TYPES.map(([key, label]) => h('button', {
    type: 'button', class: `m3-filter-chip cat ${catClass(key)}`, 'aria-pressed': String(enabled.has(key)),
    onclick(event) {
      if (enabled.has(key)) enabled.delete(key); else enabled.add(key);
      event.currentTarget.setAttribute('aria-pressed', String(enabled.has(key)));
    },
  }, h('span', { class: 'm3-chip-check', 'aria-hidden': 'true' }), h('span', { class: 'm3-chip-label' }, label)));
  typesField.append(h('div', { class: 'filters' }, typeButtons,
    h('button', { type: 'button', onclick() {
      keys.forEach((key) => enabled.add(key));
      typeButtons.forEach((button) => button.setAttribute('aria-pressed', 'true'));
    } }, '全选')));

  const extractedSearch = extractHtLanguageTokens(params.get('search') || '');
  const savedLang = params.get('lang') || extractedSearch.lang || 'all';
  const langSelect = h('select', { name: 'lang' },
    HT_LANGS.map(([value, label]) => h('option', { value, selected: savedLang === value }, label)));
  const defaultSort = params.get('type') === 'popular' ? 'popular-week' : 'date';
  const savedSort = params.get('sort') || defaultSort;
  const sortSelect = h('select', { name: 'sort' },
    HT_SORTS.map(([value, label]) => h('option', { value, selected: savedSort === value }, label)));
  const pages = (name) => h('input', { name, type: 'number', inputmode: 'numeric', min: 1, max: 99999, value: params.get(name) || '' });

  const hint = h('p', { class: 'muted', style: { margin: '8px 0 0', fontSize: '12px' } },
    '支持多标签交集（空格分隔）、OR（~标签 或 OR）、排除（-标签）、中文标签联想及标题关键词搜索。');
  const error = h('p', { class: 'error', role: 'alert', hidden: true });
  const form = h('form', { class: 'form' },
    typesField,
    h('fieldset', {}, h('legend', {}, '进阶搜索'),
      h('div', { class: 'filter-values' },
        h('label', {}, '语言', langSelect),
        h('label', {}, '排序方式', sortSelect),
        h('label', {}, '最少页数', pages('minPages')),
        h('label', {}, '最多页数', pages('maxPages'))),
      hint),
    error,
    h('div', { class: 'row' },
      h('button', { type: 'submit', class: 'primary' }, '应用筛选'),
      h('button', { type: 'button', onclick: () => apply(null) }, '清除筛选'),
      h('a', { href: '#/search-guide' }, '搜索指引')));

  const panel = h('section', { class: 'panel search-filters', id: 'searchFilters', hidden: true, 'aria-labelledby': 'searchFiltersHeading' },
    h('h2', { id: 'searchFiltersHeading' }, '分类与进阶搜索'), form);

  function apply(values) {
    const query = new URLSearchParams(params);
    for (const key of [...FILTER_KEYS, 'next', 'prev']) query.delete(key);
    // Avoid duplicating positive language filters between `lang` dropdown and `search` box.
    const rawSearch = query.get('search') || '';
    if (rawSearch) {
      const stripped = extractHtLanguageTokens(rawSearch);
      if (stripped.lang) {
        if (stripped.cleaned) query.set('search', stripped.cleaned);
        else query.delete('search');
      }
    }
    if (values) {
      if (enabled.size !== keys.length) query.set('types', keys.filter((key) => enabled.has(key)).join(','));
      const lang = values.get('lang');
      if (lang && lang !== 'all') query.set('lang', String(lang));
      const sort = values.get('sort');
      if (sort && sort !== defaultSort) query.set('sort', String(sort));
      for (const name of ['minPages', 'maxPages']) {
        const val = values.get(name);
        if (val) query.set(name, String(Number(val)));
      }
    }
    setSearchFiltersOpen(false);
    const target = '/list?' + query;
    if (location.hash === '#' + target) route({ forceBase: true });
    else go(target);
  }
  form.addEventListener('submit', (event) => {
    event.preventDefault();
    const values = new FormData(form);
    const minimum = values.get('minPages');
    const maximum = values.get('maxPages');
    const issue = !enabled.size ? '请至少选择一个分类。'
      : minimum && maximum && Number(minimum) > Number(maximum) ? '最少页数不能大于最多页数。' : '';
    error.textContent = issue;
    error.hidden = !issue;
    if (issue) return;
    apply(values);
  });
  return panel;
}

function searchFilters(params) {
  if (currentSite() === 'jm') return jmSearchFilters(params);
  if (currentSite() === 'nh') return nhSearchFilters(params);
  if (currentSite() === 'ht') return htSearchFilters(params);
  const keys = CATS.map(([key]) => key);
  const selected = keys.filter((key) => (params.get('cats') || '').split(',').includes(key));
  const enabled = new Set(selected.length ? selected : keys);
  const cats = h('fieldset', {}, h('legend', {}, '画廊分类'));
  const catButtons = CATS.map(([key, label]) => h('button', {
    type: 'button', class: `m3-filter-chip cat ${catClass(key)}`, 'aria-pressed': String(enabled.has(key)),
    onclick(event) {
      if (enabled.has(key)) enabled.delete(key); else enabled.add(key);
      event.currentTarget.setAttribute('aria-pressed', String(enabled.has(key)));
    },
  }, h('span', { class: 'm3-chip-check', 'aria-hidden': 'true' }), h('span', { class: 'm3-chip-label' }, label)));
  cats.append(h('div', { class: 'filters' }, catButtons,
    h('button', { type: 'button', onclick() {
      keys.forEach((key) => enabled.add(key));
      catButtons.forEach((button) => button.setAttribute('aria-pressed', 'true'));
    } }, '全选')));

  const rating = h('select', { name: 'minRating' }, h('option', { value: '' }, '不限'),
    [2, 3, 4, 5].map((value) => h('option', { value, selected: params.get('minRating') === String(value) }, `${value} 星`)));
  const pages = (name) => h('input', { name, type: 'number', inputmode: 'numeric', min: 1, max: 99999, value: params.get(name) || '' });
  const flags = EXTRA_FILTERS.map(([key, label]) =>
    h('label', { class: 'checkbox-label' }, h('input', { name: key, type: 'checkbox', value: '1', checked: params.get(key) === '1' }), label));
  const error = h('p', { class: 'error', role: 'alert', hidden: true });
  const form = h('form', { class: 'form' }, cats,
    h('fieldset', {}, h('legend', {}, '进阶搜索'),
      h('div', { class: 'filter-values' }, h('label', {}, '最低评分', rating),
        h('label', {}, '最少页数', pages('minPages')), h('label', {}, '最多页数', pages('maxPages'))),
      h('div', { class: 'filter-flags' }, flags)), error,
    h('div', { class: 'row' }, h('button', { type: 'submit', class: 'primary' }, '应用筛选'),
      h('button', { type: 'button', onclick: () => apply(null) }, '清除筛选'), h('a', { href: '#/search-guide' }, '搜索指引')));
  const panel = h('section', { class: 'panel search-filters', id: 'searchFilters', hidden: true, 'aria-labelledby': 'searchFiltersHeading' },
    h('h2', { id: 'searchFiltersHeading' }, '分类与筛选'), form);

  function apply(values) {
    const query = new URLSearchParams(params);
    for (const key of [...FILTER_KEYS, 'next', 'prev']) query.delete(key);
    if (values) {
      if (enabled.size !== keys.length) query.set('cats', keys.filter((key) => enabled.has(key)).join(','));
      for (const [key, value] of values) if (value) query.set(key, String(value));
    }
    setSearchFiltersOpen(false);
    const target = '/list?' + query;
    if (location.hash === '#' + target) route({ forceBase: true });
    else go(target);
  }
  form.addEventListener('submit', (event) => {
    event.preventDefault();
    const values = new FormData(form);
    const minimum = values.get('minPages');
    const maximum = values.get('maxPages');
    const issue = !enabled.size ? '请至少选择一个分类。'
      : minimum && maximum && Number(minimum) > Number(maximum) ? '最少页数不能大于最多页数。' : '';
    error.textContent = issue;
    error.hidden = !issue;
    if (issue) return;
    for (const name of ['minPages', 'maxPages']) if (values.get(name)) values.set(name, String(Number(values.get(name))));
    apply(values);
  });
  return panel;
}

function galleryText(value) {
  const text = typeof value === 'string' ? value.trim() : '';
  return /^(?:null\s*)+$/.test(text) ? '' : text;
}

function galleryCard(g, source = null) {
  const title = galleryText(g.title) || galleryText(g.titleJpn);
  const category = galleryText(g.category);
  const language = galleryText(g.language);
  const uploader = galleryText(g.uploader);
  const summary = [
    Number.isFinite(g.rating) && g.rating > 0 ? '★ ' + g.rating.toFixed(1) : '',
    Number.isSafeInteger(g.favorites) ? '♥ ' + g.favorites : '',
    Number.isSafeInteger(g.pages) && g.pages > 0 ? g.pages + ' 页' : '',
  ].filter(Boolean).join('  ');
  const badge = category
    ? h('span', { class: `badge ${catClass(category)}` }, category)
    : language
      ? h('span', { class: `badge lang-badge l-${language}` }, COUNTRY_LABELS[language] || language.toUpperCase())
      : null;
  const dlIcon = g.downloaded
    ? h('span', { class: 'meta-downloaded', title: '已下载', 'aria-label': '已下载' })
    : null;
  const isJm = (source || currentSite()) === 'jm';
  const platform = source && SITE_SOURCE[source];
  const icon = platform && h('img', { class: 'meta-source', 'data-site': source,
    src: platform.icon, alt: platform.label, title: platform.label });
  const metaLead = icon || (isJm && dlIcon)
    ? h('span', { class: 'meta-lead' }, icon, badge, isJm ? dlIcon : null)
    : badge;
  const metaSummary = (!isJm && dlIcon) || summary
    ? h('span', { class: 'meta-summary' }, !isJm ? dlIcon : null, summary || null)
    : null;
  const href = `#/g/${g.gid}/${g.token}` + (source ? '?source=' + source : '');
  return h('a', { class: 'card', href },
    h('div', { class: 'thumb' }, g.thumb ? h('img', { src: img(g.thumb, 0, 'cover'), alt: '', loading: 'lazy' }) : null),
    h('div', { class: 'body' },
      title ? h('div', { class: 'title', title }, title) : null,
      uploader ? h('div', { class: 'list-uploader muted' }, uploader) : null,
      metaLead || metaSummary ? h('div', { class: 'meta' }, metaLead, metaSummary) : null));
}

let searchNavigation;

async function viewList(params, version = routeVersion) {
  clearListObserver();
  let activeParams = new URLSearchParams(params);
  let subLoadSeq = 0;
  let subResizeObserver = null;
  const type = activeParams.get('type') || 'home';
  const search = activeParams.get('search') || '';
  if (searchNavigation === location.hash) void searchTokens.refresh();
  else searchTokens.set(search || (activeParams.get('tag') || ''));
  searchNavigation = undefined;
  searchDirty = false;
  if (!activeParams.has('next') && !activeParams.has('prev')) {
    const recordQuery = (search || activeParams.get('tag') || '').trim();
    if (recordQuery) saveSearchHistory(recordQuery);
  }

  const favSelect = h('select', { 'aria-label': '收藏夹', hidden: true });
  const toolbar = type === 'favorites' && appAdmin && currentSite() !== 'nh' && currentSite() !== 'ht' ? h('div', { class: 'results-toolbar' }, favSelect) : null;
  const subBar = currentSite() === 'jm' && ['popular', 'watched'].includes(type) ? h('div', { class: 'jm-subtoolbar', hidden: true }) : null;
  const advanced = (['home', 'watched', 'tag'].includes(type) || (currentSite() === 'ht' && type === 'popular')) ? searchFilters(activeParams) : null;
  const heading = { home: currentSite() === 'ht' ? 'Recent' : '首页', popular: currentSite() === 'jm' ? '每周' : '热门', watched: currentSite() === 'jm' ? '推荐' : '订阅', favorites: '收藏', tag: '标签：' + (activeParams.get('tag') || '') }[type] || '列表';
  const results = h('div', {}, loading());
  $main.replaceChildren(...[h('h1', { class: 'sr-only' }, heading), toolbar, subBar, advanced, results].filter(Boolean));
  filterToggle.toggleAttribute('data-active', !!advanced && FILTER_KEYS.some((key) => activeParams.has(key)));
  if (advanced) filterToggle.setAttribute('aria-controls', advanced.id);
  setSearchFiltersOpen(openFiltersOnList && !!advanced);
  openFiltersOnList = false;

  const qs = new URLSearchParams(activeParams);
  qs.set('type', type);
  let data;
  try {
    data = await api('/list?' + qs);
  } catch (e) {
    if (version === routeVersion) results.replaceChildren(errorBox(e, () => viewList(params)));
    return;
  }
  if (version !== routeVersion) return;

  if (toolbar) {
    favSelect.hidden = false;
    const cur = activeParams.get('favcat') || 'all';
    const hasAll = (data.favCats || []).some((c) => String(c.index) === '0');
    if (!hasAll) favSelect.append(h('option', { value: 'all', selected: cur === 'all' }, '全部收藏'));
    (data.favCats || []).forEach((c) => favSelect.append(h('option', { value: String(c.index), selected: cur === String(c.index) || (cur === 'all' && String(c.index) === '0') }, `${c.name} (${c.count})`)));
    favSelect.addEventListener('change', () => {
      const p = new URLSearchParams({ type: 'favorites' });
      if (favSelect.value !== 'all' && favSelect.value !== '0') p.set('favcat', favSelect.value);
      go('/list?' + p);
    });
  }

  let io = null;
  const disconnectIo = () => {
    io?.disconnect();
    io = null;
  };
  listCleanup = () => {
    disconnectIo();
    subResizeObserver?.disconnect();
    subResizeObserver = null;
  };

  const renderResultsData = (resData, currentParams, reqSeq = subLoadSeq) => {
    disconnectIo();
    const grid = h('div', { id: 'galleryResults', class: `grid${state.galleryLayout === 'list' ? ' as-list' : ''}` });
    const seen = new Set();
    const appendGalleries = (items) => {
      const frag = document.createDocumentFragment();
      let added = 0;
      for (const g of items) {
        const key = `${g.gid}:${g.token}`;
        if (seen.has(key)) continue;
        seen.add(key);
        frag.append(galleryCard(g));
        added++;
      }
      if (added) grid.append(frag);
      return added;
    };
    appendGalleries(resData.galleries || []);

    const footer = h('div', { class: 'list-load-more', role: 'status', 'aria-live': 'polite' });
    let nextCursor = resData.next || null;
    let loadingMore = false;
    let loadFailed = false;
    let loadError = null;

    const renderFooter = () => {
      if (loadingMore) {
        footer.replaceChildren(
          h('div', { class: 'spinner spinner-sm', 'aria-hidden': 'true' }),
          h('span', { class: 'muted' }, '正在加载下一页…'),
        );
      } else if (loadFailed) {
        footer.replaceChildren(
          h('span', { class: 'error' }, '加载下一页失败：' + (loadError?.message || '未知错误')),
          h('button', { type: 'button', onclick: () => void loadNextPage(true) }, '重试'),
        );
      } else if (!nextCursor && seen.size > 0) {
        footer.replaceChildren(h('span', { class: 'muted' }, '已加载全部内容'));
      } else {
        footer.replaceChildren();
      }
    };

    const loadNextPage = async (manual = false) => {
      if (!nextCursor || loadingMore || version !== routeVersion || reqSeq !== subLoadSeq) return;
      if (!manual && (galleryLayer || readerLayer || loadFailed)) return;
      loadingMore = true;
      loadFailed = false;
      loadError = null;
      renderFooter();
      const cursorUsed = nextCursor;
      const nextQs = new URLSearchParams(currentParams);
      nextQs.set('type', type);
      nextQs.delete('prev');
      nextQs.set('next', cursorUsed);
      try {
        const more = await api('/list?' + nextQs);
        if (version !== routeVersion || reqSeq !== subLoadSeq) return;
        appendGalleries(more.galleries || []);
        nextCursor = more.next && more.next !== cursorUsed ? more.next : null;
        loadingMore = false;
        renderFooter();
        if (!nextCursor) {
          disconnectIo();
        } else {
          requestAnimationFrame(() => {
            if (version === routeVersion && reqSeq === subLoadSeq && !galleryLayer && !readerLayer && footer.isConnected
                && footer.getBoundingClientRect().top <= window.innerHeight + 360) {
              void loadNextPage();
            }
          });
        }
      } catch (e) {
        if (version !== routeVersion || reqSeq !== subLoadSeq) return;
        loadingMore = false;
        loadFailed = true;
        loadError = e;
        renderFooter();
      }
    };

    if (nextCursor) {
      io = new IntersectionObserver((entries) => {
        if (entries.some((en) => en.isIntersecting)) void loadNextPage();
      }, { rootMargin: '0px 0px 420px 0px' });
      io.observe(footer);
    }

    const content = [];
    if (!seen.size) content.push(h('p', { class: 'muted' }, galleryText(resData.notice) || '没有结果'));
    content.push(grid);
    if (seen.size || nextCursor) {
      renderFooter();
      content.push(footer);
    }
    results.replaceChildren(...content);
  };

  const switchSubtoolbar = async (nextParams) => {
    activeParams = new URLSearchParams(nextParams);
    const destHash = '#/list?' + activeParams;
    if (location.hash !== destHash) history.replaceState(history.state, '', destHash);
    if (baseRoute && baseRoute.site === currentSite()) baseRoute.hash = normalizeHash(destHash);
    const seq = ++subLoadSeq;
    disconnectIo();
    results.replaceChildren(loading());
    const nextQs = new URLSearchParams(activeParams);
    nextQs.set('type', type);
    try {
      const nextData = await api('/list?' + nextQs);
      if (version !== routeVersion || seq !== subLoadSeq) return;
      renderResultsData(nextData, activeParams, seq);
    } catch (e) {
      if (version === routeVersion && seq === subLoadSeq) {
        results.replaceChildren(errorBox(e, () => void switchSubtoolbar(activeParams)));
      }
    }
  };

  const buildSubTabs = (items, activeId, onSelect) => {
    const indicator = h('span', { class: 'nav-indicator jm-subtoolbar-indicator', 'aria-hidden': 'true' });
    const tabsWrap = h('div', { class: 'jm-subtoolbar-tabs has-indicator', role: 'tablist' }, indicator);
    let ready = false;
    const syncIndicator = (animate = true) => {
      const activeBtn = tabsWrap.querySelector('.jm-subtoolbar-tab.active');
      ready = window.positionSlidingIndicator?.(tabsWrap, indicator, activeBtn, {
        animate,
        ready,
        visible: true,
      }) ?? false;
    };
    const tabButtons = items.map((item) => {
      const isActive = String(item.id) === String(activeId);
      const btn = h('button', {
        type: 'button',
        role: 'tab',
        class: `jm-subtoolbar-tab${isActive ? ' active' : ''}`,
        'aria-selected': String(isActive),
        onclick() {
          if (btn.classList.contains('active')) return;
          tabButtons.forEach((b) => {
            const on = b === btn;
            b.classList.toggle('active', on);
            b.setAttribute('aria-selected', String(on));
          });
          syncIndicator(true);
          onSelect(item.id);
        },
      }, item.title);
      return btn;
    });
    tabsWrap.append(...tabButtons);
    if (typeof ResizeObserver === 'function') {
      subResizeObserver?.disconnect();
      subResizeObserver = new ResizeObserver(() => syncIndicator(false));
      subResizeObserver.observe(tabsWrap);
    }
    return { tabsWrap, syncIndicator };
  };

  if (subBar && data.weekFilters) {
    const wf = data.weekFilters;
    subBar.hidden = false;
    let curWeekId = String(wf.selectedId || '0');
    let curWeekType = String(wf.selectedType || 'all');
    if (wf.categories?.length) {
      const weekSel = h('select', { 'aria-label': '每周期数' },
        wf.categories.map((c) => h('option', { value: c.id, selected: String(c.id) === curWeekId }, c.title)));
      weekSel.addEventListener('change', () => {
        curWeekId = weekSel.value;
        const p = new URLSearchParams({ type: 'popular', weekId: curWeekId });
        if (curWeekType) p.set('weekType', curWeekType);
        void switchSubtoolbar(p);
      });
      subBar.append(weekSel);
    }
    if (wf.types?.length) {
      const { tabsWrap, syncIndicator } = buildSubTabs(wf.types, curWeekType, (nextType) => {
        curWeekType = String(nextType);
        void switchSubtoolbar(new URLSearchParams({ type: 'popular', weekId: curWeekId, weekType: curWeekType }));
      });
      subBar.append(tabsWrap);
      requestAnimationFrame(() => syncIndicator(false));
    }
  }

  if (subBar && data.promoteSections?.length) {
    subBar.hidden = false;
    const { tabsWrap, syncIndicator } = buildSubTabs(data.promoteSections, data.selectedPromoteId, (nextPromoteId) => {
      void switchSubtoolbar(new URLSearchParams({ type: 'watched', promoteId: String(nextPromoteId) }));
    });
    subBar.append(tabsWrap);
    requestAnimationFrame(() => syncIndicator(false));
  }

  renderResultsData(data, activeParams, subLoadSeq);
}

// ---------- gallery cache (shared with reader) ----------

const gcache = new Map();

function cacheKey(gid, token) { return `${currentSite()}:${gid}:${token}`; }

function clearSiteCache(sitePrefix) {
  const prefix = `${sitePrefix}:`;
  for (const key of gcache.keys()) {
    if (key.startsWith(prefix)) gcache.delete(key);
  }
}

function getEntry(gid, token) {
  const k = cacheKey(gid, token);
  if (!gcache.has(k)) gcache.set(k, { perPage: 0, ptokens: new Map(), fetched: new Map() });
  return gcache.get(k);
}

function fetchDetailPage(gid, token, p) {
  const e = getEntry(gid, token);
  if (!e.fetched.has(p)) {
    const request = sharedGallery
      ? sharedGallery.detail(token, p)
      : api(`/gallery/${gid}/${token}?p=${p}`);
    const pr = request.then((info) => {
      if (info.site === 'jm' && info.pages === 0) {
        e.fetched.delete(p);
      }
      // Thumbs per detail page is only reliable from a non-last page; page 0 is used when possible
      if (!e.perPage && (p < info.detailPageCount - 1 || info.detailPageCount === 1)) e.perPage = Math.max(info.thumbs.length, 1);
      info.thumbs.forEach((t) => e.ptokens.set(t.page, t.ptoken));
      return info;
    });
    pr.catch(() => e.fetched.delete(p));
    e.fetched.set(p, pr);
  }
  return e.fetched.get(p);
}

async function ptokenFor(gid, token, page) {
  const e = getEntry(gid, token);
  if (e.ptokens.has(page)) return e.ptokens.get(page);
  if (!e.perPage) await fetchDetailPage(gid, token, 0);
  if (e.ptokens.has(page)) return e.ptokens.get(page);
  if (!e.perPage) throw new Error('无法确定分页');
  await fetchDetailPage(gid, token, Math.floor((page - 1) / e.perPage));
  if (!e.ptokens.has(page)) throw new Error('找不到第 ' + page + ' 页');
  return e.ptokens.get(page);
}

function sprite(s, box = { w: 100, h: 142 }) {
  if (!s || !s.url) return h('div', { class: 'sprite-wrap' });
  if (s.nativeSrc) {
    const wrap = h('div', { class: 'sprite-wrap jm-thumb', 'aria-hidden': 'true' });
    const image = h('img', { alt: '', loading: 'lazy', decoding: 'async' });
    image.onload = () => {
      const rendered = renderJmImage(image, s.segments);
      if (rendered !== image) {
        rendered.style.width = Math.min(box.w, box.h * image.naturalWidth / image.naturalHeight) + 'px';
        image.replaceWith(rendered);
      }
    };
    image.src = s.nativeSrc;
    wrap.append(image);
    return wrap;
  }
  if (s.fit) {
    const wrap = h('div', { class: 'sprite-wrap fit-thumb-wrap', 'aria-hidden': 'true' });
    const image = h('img', {
      class: 'fit-thumb',
      src: img(s.url, 0, 'cover'),
      alt: '',
      loading: 'lazy',
      decoding: 'async',
    });
    wrap.append(image);
    return wrap;
  }
  const el = h('div', { class: 'sprite', role: 'img', 'aria-hidden': 'true' });
  const w = s.w || 100, hh = s.h || 142;
  const scale = Math.min(box.w / w, box.h / hh, 1);
  Object.assign(el.style, {
    width: w + 'px', height: hh + 'px',
    backgroundImage: `url("${img(s.url, 0, 'cover')}")`,
    backgroundPosition: `${s.x}px ${s.y}px`,
    transform: `scale(${scale})`,
    flex: 'none',
  });
  return h('div', { class: 'sprite-wrap' }, el);
}

function galleryTabs(comments, loadThumbs, showThumbs = false) {
  const panels = [
    h('div', { id: 'gallery-comments-panel', role: 'tabpanel', 'aria-labelledby': 'gallery-comments-tab', tabindex: 0 }, comments),
    h('div', { id: 'gallery-thumbs-panel', role: 'tabpanel', 'aria-labelledby': 'gallery-thumbs-tab', tabindex: 0, hidden: true }),
  ];
  let selected = 0;
  let loaded = false;
  let mounted = false;
  const tabs = ['评论', '缩略图'].map((label, index) => h('button', {
    id: index ? 'gallery-thumbs-tab' : 'gallery-comments-tab',
    type: 'button', role: 'tab', 'aria-controls': panels[index].id,
    onclick: () => select(index),
  }, label));
  const tablist = h('div', { class: 'tabs', role: 'tablist', 'aria-label': '画廊内容' }, tabs);
  const tabbar = h('div', { class: 'tab-strip-bar' }, tablist);
  const region = h('div', { class: 'gallery-panels tab-surface' }, panels);
  function select(index) {
    const changed = mounted && selected !== index;
    selected = index;
    tabs.forEach((tab, i) => {
      tab.setAttribute('aria-selected', String(i === index));
      tab.tabIndex = i === index ? 0 : -1;
      panels[i].hidden = i !== index;
    });
    if (changed) {
      window.fadeThroughTabPanel?.(panels[index]);
      window.animateConnectedButtonGroup?.(tablist, tabs[index]);
    }
    if (index === 1 && !loaded) {
      loaded = true;
      loadThumbs(panels[1]);
    }
  }
  window.wireTablist?.(tablist, tabs, select);
  let start;
  region.addEventListener('touchstart', (event) => {
    start = event.touches.length === 1 ? event.touches[0] : null;
  }, { passive: true });
  region.addEventListener('touchcancel', () => { start = null; }, { passive: true });
  region.addEventListener('touchend', (event) => {
    if (!start || event.touches.length) { start = null; return; }
    const end = event.changedTouches[0];
    const dx = end.clientX - start.clientX;
    const dy = end.clientY - start.clientY;
    start = null;
    if (Math.abs(dx) >= 45 && Math.abs(dx) > 1.4 * Math.abs(dy)) {
      select(dx < 0 ? 1 : 0);
    }
  }, { passive: true });
  select(showThumbs ? 1 : 0);
  mounted = true;
  return h('section', { class: 'gallery-tabs tab-group' }, tabbar, region);
}

function galleryComments(comments, endpoint) {
  const section = h('section', { class: 'comments', 'aria-label': '评论' });
  const heading = h('h2');
  const list = h('div');
  const footer = h('div');
  section.append(heading, list, footer);
  const item = (c) => h('div', { class: 'comment' },
    h('div', { class: 'head' }, h('span', {}, c.head), h('span', {}, c.score)),
    h('p', {}, c.text), (c.replies || []).map(item));
  function append(rows) {
    list.append(...rows.map(item));
    heading.hidden = !list.childElementCount;
    heading.textContent = `评论 (${list.childElementCount})`;
    footer.replaceChildren();
    if (heading.hidden) footer.append(h('p', { class: 'muted' }, '暂无评论'));
  }
  async function load(page) {
    footer.replaceChildren(loading());
    try {
      const data = await api(endpoint + '?page=' + page, { withSite: !sharedGallery });
      if (!section.isConnected) return;
      append(data.comments);
      if (data.comments.length && (data.more || list.childElementCount < data.total)) {
        footer.append(h('button', { type: 'button', onclick: () => load(page + 1) }, '加载更多评论'));
      }
    } catch (error) {
      footer.replaceChildren(errorBox(error, () => load(page)));
    }
  }
  if (endpoint) void load(1);
  else append(comments);
  return section;
}

function ratingButton(gid, token, gallery, update) {
  const button = h('button', { type: 'button', onclick: open, 'aria-label': '评分' },
    gallery.myRating ? `★ ${gallery.myRating / 2}` : '评分');
  function open() {
    const select = h('select', { 'aria-label': '评分', required: true },
      h('option', { value: '', disabled: true, selected: !gallery.myRating }, '选择评分'),
      Array.from({ length: 10 }, (_, i) => {
        const value = 10 - i;
        return h('option', { value, selected: gallery.myRating === value }, `★ ${value / 2} / 5`);
      }));
    const save = h('button', { type: 'submit', class: 'primary', disabled: !select.value }, '保存');
    const cancel = h('button', { type: 'button', onclick: () => dlg.close() }, '取消');
    const form = h('form', { class: 'form' }, h('h2', {}, '评分'), select,
      h('div', { class: 'm3-dialog-actions' }, cancel, save));
    const dlg = h('dialog', { class: 'panel m3-dialog', 'aria-label': '评分' }, form);
    select.addEventListener('change', () => { save.disabled = !select.value; });
    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      if (!select.value || save.disabled) return;
      save.disabled = cancel.disabled = select.disabled = true;
      const rating = Number(select.value);
      try {
        const result = await api(`/rating/${gid}/${token}`, { method: 'POST', body: { rating } });
        Object.assign(gallery, result, { myRating: rating });
        update();
        button.textContent = `★ ${rating / 2}`;
        dlg.close();
      } catch (error) {
        save.disabled = cancel.disabled = select.disabled = false;
        toast(error.message);
      }
    });
    dlg.addEventListener('close', () => dlg.remove(), { once: true });
    document.body.append(dlg);
    dlg.showModal();
  }
  return button;
}

function shareGalleryButton(site, gid, token, title) {
  return h('button', { type: 'button', async onclick(event) {
    const button = event.currentTarget;
    button.disabled = true;
    try {
      await copyShareLinks(api('/shares', { method: 'POST', body: { site, gid, token, title }, withSite: false })
        .then(({ url }) => url));
    } catch (error) {
      toast(error.message);
    } finally {
      button.disabled = false;
    }
  } }, '分享');
}

function renderJmImage(image, segments) {
  const height = image.naturalHeight;
  if (!Number.isInteger(segments) || segments <= 1 || segments > height) return image;
  const remainder = height % segments;
  const step = Math.floor(height / segments);
  const strips = Array.from({ length: segments }, (_, i) => {
    const stripHeight = step + (i === 0 ? remainder : 0);
    const sourceY = height - step * (i + 1) - remainder;
    const destY = i === 0 ? 0 : step * i + remainder;
    return h('span', { class: 'jm-image-strip', 'aria-hidden': 'true', style: {
      top: `${100 * destY / height}%`,
      height: `${100 * stripHeight / height}%`,
      backgroundSize: `100% ${100 * height / stripHeight}%`,
      backgroundPosition: `0 ${100 * sourceY / (height - stripHeight)}%`,
    } });
  });
  const rendered = h('div', {
    class: 'jm-image',
    role: 'img',
    'aria-label': image.alt,
    style: { aspectRatio: `${image.naturalWidth} / ${height}` },
  }, strips);
  rendered.style.setProperty('--jm-image-src', `url("${image.src}")`);
  return rendered;
}

// ---------- gallery view ----------

const galleryRoute = /^#\/(?:g|read|local|local-read)\//;
let galleryOrigin = history.state?.ehGalleryOrigin;
let returnScroll;

function backIcon(href, label, onclick) {
  return h('a', { href, class: 'icon-button gallery-back', title: label, 'aria-label': label, onclick }, h('span', { 'aria-hidden': 'true' }));
}

function tagSearchQuery(ns, name) {
  if (currentSite() === 'jm') {
    const clean = String(name || '').trim().replaceAll('"', '');
    return /\s/.test(clean) ? `+"${clean}"` : `+${clean}`;
  }
  return name.includes(' ') ? `${ns}:"${name}$"` : `${ns}:${name}$`;
}

function tagSearch(ns, name) {
  if (currentSite() === 'ht' && ns === 'language') {
    const lang = HT_LANG_ALIAS_MAP[String(name || '').trim().toLowerCase()];
    if (lang) {
      return '#/list?' + new URLSearchParams({ type: 'home', lang });
    }
  }
  return '#/list?' + new URLSearchParams({ type: 'home', search: tagSearchQuery(ns, name) });
}

let pendingSearchSave = Promise.resolve();
let lastSavedSearch = { key: '', ts: 0 };

function saveSearchHistory(query) {
  const trimmed = String(query || '').trim();
  if (!trimmed) return;
  const site = currentSite();
  const bucket = site === 'nh' ? 'nh' : site === 'jm' ? 'jm' : 'eh';
  const key = `${bucket}:${trimmed.toLowerCase()}`;
  const now = Date.now();
  if (lastSavedSearch.key === key && now - lastSavedSearch.ts < 1500) return;
  lastSavedSearch = { key, ts: now };
  const req = api('/search-history', { method: 'POST', body: { query: trimmed } }).catch(() => {});
  pendingSearchSave = pendingSearchSave.then(() => req, () => req);
}

async function viewGallery(gid, token, params, opts = {}) {
  setDrawer(false);
  const p = Math.max(0, Number(params.get('p')) || 0);
  const site = currentSite();
  const currentHash = location.hash || `#/g/${gid}/${token}`;
  const reusing = Boolean(galleryLayer && galleryLayer.site === site && galleryLayer.gid === gid && galleryLayer.token === token);
  if (!reusing) {
    closeGalleryLayer(true);
    const created = createViewLayer('gallery', Boolean(opts.noEnterAnim));
    $layerHost.append(created.el);
    galleryLayer = {
      ...created,
      site,
      gid,
      token,
      hash: currentHash,
      p,
      openedFromBase: Boolean(opts.fromBase && baseRoute),
      updateProgress: null,
    };
    syncOverlayBodyState();
  } else {
    if (galleryLayer.p !== p) galleryLayer.openedFromBase = false;
    galleryLayer.hash = currentHash;
    galleryLayer.p = p;
    galleryLayer.scrollEl.scrollTop = 0;
  }

  const version = ++galleryVersion;
  const targetLayer = galleryLayer;
  const contentEl = targetLayer.contentEl;
  const backHash = baseRoute?.hash || galleryOrigin?.hash || '#/list?type=home';
  const back = backIcon(backHash, '返回', (event) => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    if (targetLayer.openedFromBase && baseRoute && targetLayer.p === 0 && history.length > 1) {
      event.preventDefault();
      history.back();
    } else if (!baseRoute && galleryOrigin) {
      returnScroll = galleryOrigin;
    }
  });
  if (sharedGallery) targetLayer.bar.remove();
  else targetLayer.bar.replaceChildren(back);
  contentEl.replaceChildren(loading());
  let g, historyList;
  try {
    [g, historyList] = await Promise.all([fetchDetailPage(gid, token, p),
      sharedGallery ? [] : getHistory(site === 'jm' ? { site, gid } : { site, gid, token }).catch(() => [])]);
  } catch (e) {
    if (version === galleryVersion && galleryLayer === targetLayer) {
      contentEl.replaceChildren(errorBox(e, () => viewGallery(gid, token, params, opts)));
    }
    return;
  }
  if (version !== galleryVersion || galleryLayer !== targetLayer) return;
  const activeToken = g.activeChapter || token;
  const sourceParam = overlaySite() ? '&source=' + site : '';
  const savedPage = historyList.find((entry) => entry.token === activeToken)?.page;
  const progress = Math.min(g.pages, savedPage ?? (appAdmin ? Number(localStorage.getItem(`progress:${gid}`)) || 0 : 0));

  const kv = h('dl', { class: 'kv' });
  const add = (k, v) => { if (v) kv.append(h('dt', {}, k), h('dd', {}, v)); };
  add('分类', g.category);
  add('上传者', g.uploader);
  for (const [k, v] of Object.entries(g.info)) add(k, v);
  const ratingValue = h('dd');
  const updateRating = () => {
    if (!ratingValue.parentNode) kv.append(h('dt', {}, '评分'), ratingValue);
    ratingValue.textContent = `${g.rating} (${g.ratingCount})`;
  };
  if (g.rating != null) updateRating();

  const isNh = site === 'nh';
  const isJm = site === 'jm';
  const isHt = site === 'ht';
  let favToggleState = Boolean(g.favorited);
  const favBtn = sharedGallery ? h('button', { disabled: true }, '♡ 收藏') : (!appAdmin || isNh || isJm || isHt)
    ? h('button', { type: 'button', async onclick(event) {
      const btn = event.currentTarget;
      btn.disabled = true;
      try {
        const res = await api(`/favorite/${gid}/${activeToken}`, { method: 'POST', body: { favorited: !favToggleState } });
        favToggleState = Boolean(res.favorited);
        btn.textContent = favToggleState ? '♥ 已收藏' : '♡ 收藏';
        gcache.delete(cacheKey(gid, token));
        toast(favToggleState ? '已收藏' : '已取消收藏');
      } catch (e) {
        toast('操作失败：' + e.message);
      } finally {
        btn.disabled = false;
      }
    } }, favToggleState ? '♥ 已收藏' : '♡ 收藏')
    : h('button', { type: 'button', onclick: () => openFavDialog(gid, token, favBtn) }, g.favorited ? '♥ ' + g.favoriteName : '♡ 收藏');

  const tags = h('div', { class: 'tags' });
  for (const group of g.tags) {
    tags.append(h('div', { class: 'ns', title: group.namespace }, group.translation || group.namespace),
      h('div', { class: 'list' }, group.tags.map((t) => {
        const ns = t.ns || group.namespace;
        return h('a', {
          class: 'tag' + (t.weak ? ' weak' : ''),
          title: `${ns}:${t.name}`,
          ...(!sharedGallery && {
            href: tagSearch(ns, t.name),
            onclick: () => saveSearchHistory(tagSearchQuery(ns, t.name)),
          }),
        }, t.translation || t.name);
      })));
  }

  const chapters = isJm ? g.chapters || [] : [];
  const listChapters = chapters.length > 1;
  const chapterPages = new Map(historyList.map((entry) => [entry.token, entry.page]));
  let localJobId = '';
  let downloadingJobId = '';
  let localChapters = null;
  const readPath = (chapter, page) => {
    const useLocal = localJobId && (!listChapters || !localChapters || localChapters[chapter]);
    const path = `/read/${gid}/${chapter}?page=${page}${sourceParam}`;
    if (useLocal) return path + '&local=' + encodeURIComponent(localJobId);
    if (downloadingJobId) return path + '&dl=' + encodeURIComponent(downloadingJobId);
    return path;
  };
  let chaptersBar = null;
  const chapterReadBtns = new Map();
  if (listChapters) {
    const chapterRows = chapters.map((ch) => {
      const chBtn = h('button', { type: 'button', class: 'primary', onclick: () => go(readPath(ch.id, chapterPages.get(ch.id) || 1)) }, '阅读');
      chapterReadBtns.set(ch.id, chBtn);
      return h('details', { name: 'jm-chapters', class: 'jm-chapter' },
        h('summary', {}, ch.name),
        h('div', { class: 'jm-chapter-actions' }, chBtn));
    });
    chaptersBar = h('section', { class: 'jm-chapters', 'aria-label': '章节列表' }, chapterRows);
  }

  let thumbs;

  let currentProgress = progress;
  const readBtn = h('button', { class: 'primary', type: 'button', tabindex: '-1' });
  const renderReadBtn = (pageVal) => {
    readBtn.textContent = pageVal >= 1 ? `继续 ${pageVal}页` : '开始阅读';
  };
  renderReadBtn(currentProgress);
  const readLink = h('a', { href: '#' + readPath(activeToken, currentProgress >= 1 ? currentProgress : 1) }, readBtn);
  targetLayer.updateProgress = (chapter, page) => {
    chapterPages.set(chapter, page);
    if (chapter !== activeToken || listChapters) return;
    currentProgress = Math.min(Math.max(1, Math.trunc(Number(page)) || 1), g.pages || 1);
    renderReadBtn(currentProgress);
    readLink.setAttribute('href', '#' + readPath(activeToken, currentProgress));
  };

  let coverEl = null;
  if (g.cover) {
    coverEl = h('img', { class: 'cover', src: img(g.cover, 0, 'cover'), alt: '封面' });
    const syncCoverRatio = () => {
      if (coverEl.naturalWidth > 0 && coverEl.naturalHeight > 0) {
        coverEl.style.setProperty('--cover-ratio', String(coverEl.naturalWidth / coverEl.naturalHeight));
      }
    };
    coverEl.addEventListener('load', syncCoverRatio);
    if (coverEl.complete) syncCoverRatio();
  }

  let pollTimer = 0;
  const syncReadLinks = () => {
    if (!listChapters) {
      renderReadBtn(currentProgress);
      readLink.setAttribute('href', '#' + readPath(activeToken, currentProgress >= 1 ? currentProgress : 1));
      thumbs?.querySelectorAll('a[href^="#/read/"]').forEach((a) => {
        const rawHref = a.getAttribute('href') || '';
        const baseHref = rawHref.replace(/&(?:local|dl)=[^&]*/g, '');
        if (localJobId) a.setAttribute('href', `${baseHref}&local=${encodeURIComponent(localJobId)}`);
        else if (downloadingJobId) a.setAttribute('href', `${baseHref}&dl=${encodeURIComponent(downloadingJobId)}`);
        else a.setAttribute('href', baseHref);
      });
    }
  };
  const applyLocalReady = (jobId, chaptersMap) => {
    clearTimeout(pollTimer);
    downloadingJobId = '';
    localJobId = jobId;
    localChapters = chaptersMap || null;
    dlBtn?.markDone?.();
    syncReadLinks();
  };
  const verifyQs = new URLSearchParams({ site, gid, token: activeToken, title: g.title || '' });
  const checkDownloadStatus = () => {
    if (!appAdmin || version !== galleryVersion || galleryLayer !== targetLayer) return;
    void api('/downloads/verify?' + verifyQs, { withSite: false }).then((res) => {
      if (version !== galleryVersion || galleryLayer !== targetLayer) return;
      if (res?.status === 'valid' && res.jobId) {
        applyLocalReady(res.jobId, res.chapters);
      } else if (res?.status === 'downloading' && res.jobId) {
        downloadingJobId = res.jobId;
        dlBtn?.markDownloading?.();
        syncReadLinks();
        clearTimeout(pollTimer);
        pollTimer = setTimeout(checkDownloadStatus, 2000);
      } else if (res?.status === 'invalid' && res.jobId) {
        downloadingJobId = '';
        dlBtn?.markInvalid?.(res.jobId);
      }
    }).catch(() => {});
  };
  targetLayer.onDownloadCompleted = (jobId, chaptersMap) => {
    if (version !== galleryVersion || galleryLayer !== targetLayer) return;
    applyLocalReady(jobId, chaptersMap);
  };

  const dlBtn = downloadButton(gid, activeToken, g.title, (job) => {
    if (job?.id && ['queued', 'downloading', 'pausing'].includes(job.status)) {
      downloadingJobId = job.id;
      dlBtn?.markDownloading?.();
      syncReadLinks();
      clearTimeout(pollTimer);
      pollTimer = setTimeout(checkDownloadStatus, 2000);
    } else if (job?.status === 'completed') {
      checkDownloadStatus();
    }
  });
  contentEl.replaceChildren(...[
    h('div', { class: 'gallery-head' },
      coverEl,
      h('div', { class: 'info' },
        h('h1', {}, g.title),
        g.titleJpn ? h('h2', {}, g.titleJpn) : null,
        kv,
        h('div', { class: 'actions' },
          listChapters ? null : readLink,
          dlBtn,
          appAdmin && !isNh && !isJm && !isHt
            ? h('div', { class: 'rating-actions' }, favBtn, ratingButton(gid, token, g, updateRating))
            : favBtn,
          sharedGallery ? h('button', { disabled: true }, '分享') : shareGalleryButton(site, gid, token, g.title)))),
    chaptersBar,
    tags,
    galleryTabs(galleryComments(g.comments, isJm || isNh
      ? (sharedGallery ? sharedGallery.prefix + '/comments' : `/comments/${gid}/${token}`)
      : null), (panel) => {
      if (!g.thumbs.length) panel.append(h('p', { class: 'muted' }, '暂无缩略图'));
      thumbs = h('div', { class: 'thumbs' }, g.thumbs.map((t) =>
        h('a', { href: '#' + readPath(activeToken, t.page), title: t.title, 'aria-label': `第 ${t.page} 页` },
          sprite(t.sprite), h('span', {}, t.page))));
      panel.append(thumbs);
      if (g.detailPageCount > 1) {
        const pager = h('nav', { class: 'pager', 'aria-label': '缩略图分页' });
        const link = (label, page) => h('a', { href: `#/g/${gid}/${token}?p=${page}&tab=thumbs${sourceParam}` }, label);
        if (p > 0) pager.append(link('‹ 上一页', p - 1));
        pager.append(h('span', { class: 'muted' }, `${p + 1} / ${g.detailPageCount}`));
        if (p < g.detailPageCount - 1) pager.append(link('下一页 ›', p + 1));
        panel.append(pager);
      }
    }, params.get('tab') === 'thumbs' || isHt),
  ].filter(Boolean));
  targetLayer.scrollEl.focus({ preventScroll: true });

  if (appAdmin) checkDownloadStatus();
}

async function viewLocalGallery(jobId, opts = {}) {
  setDrawer(false);
  const currentHash = location.hash || `#/local/${encodeURIComponent(jobId)}`;
  closeGalleryLayer(true);
  const created = createViewLayer('gallery', Boolean(opts.noEnterAnim));
  $layerHost.append(created.el);
  galleryLayer = {
    ...created,
    site: 'local',
    gid: jobId,
    token: 'local',
    hash: currentHash,
    p: 0,
    openedFromBase: Boolean(opts.fromBase && baseRoute),
    updateProgress: null,
  };
  syncOverlayBodyState();

  const version = ++galleryVersion;
  const targetLayer = galleryLayer;
  const contentEl = targetLayer.contentEl;
  const backHash = baseRoute?.hash || galleryOrigin?.hash || '#/downloads';
  const back = backIcon(backHash, '返回', (event) => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    if (targetLayer.openedFromBase && baseRoute && history.length > 1) {
      event.preventDefault();
      history.back();
    } else if (!baseRoute && galleryOrigin) {
      returnScroll = galleryOrigin;
    }
  });
  targetLayer.bar.replaceChildren(back);
  contentEl.replaceChildren(loading());

  let detail;
  try {
    detail = await api(`/downloads/local/${encodeURIComponent(jobId)}/detail`, { withSite: false });
  } catch (e) {
    if (version === galleryVersion && galleryLayer === targetLayer) {
      contentEl.replaceChildren(errorBox(e, () => viewLocalGallery(jobId, opts)));
    }
    return;
  }
  if (version !== galleryVersion || galleryLayer !== targetLayer) return;

  const chapters = Array.isArray(detail.chapters) ? detail.chapters : [];
  const listChapters = chapters.length > 1;
  const totalPages = Number(detail.pages) || 0;
  const localReadHref = (page, chapter = '') =>
    `#/local-read/${encodeURIComponent(jobId)}?page=${page}${chapter ? `&chapter=${encodeURIComponent(chapter)}` : ''}`;

  let coverEl = null;
  if (detail.available) {
    coverEl = h('img', { class: 'cover', src: `/api/downloads/local/${encodeURIComponent(jobId)}/1`, alt: '首页预览' });
    const syncCoverRatio = () => {
      if (coverEl.naturalWidth > 0 && coverEl.naturalHeight > 0) {
        coverEl.style.setProperty('--cover-ratio', String(coverEl.naturalWidth / coverEl.naturalHeight));
      }
    };
    coverEl.addEventListener('load', syncCoverRatio);
    if (coverEl.complete) syncCoverRatio();
  }

  const isDownloading = ['queued', 'downloading', 'pausing'].includes(detail.status);
  const canOpenReader = Boolean(detail.available || isDownloading);
  const readBtn = h('button', { class: 'primary', type: 'button', tabindex: '-1', disabled: !canOpenReader }, '开始阅读');
  const readLink = canOpenReader
    ? h('a', { href: localReadHref(1, chapters[0]?.id || '') }, readBtn)
    : readBtn;

  const dlBtn = detail.gid && detail.token
    ? downloadButton(detail.gid, detail.token, detail.title || '')
    : null;
  if (dlBtn && detail.site && detail.site !== currentSite()) {
    const targetSite = detail.site;
    const origClick = dlBtn.onclick;
    dlBtn.addEventListener('click', () => {
      if (currentSite() !== targetSite) {
        state.site = targetSite;
        localStorage.setItem('site', targetSite);
        updateSiteButtons(serverDefaultSite);
      }
    }, true);
    void origClick;
  }

  const chapterReadBtns = new Map();
  let chaptersBar = null;
  if (listChapters) {
    chaptersBar = h('section', { class: 'jm-chapters', 'aria-label': '章节列表' },
      chapters.map((ch) => {
        const chBtn = h('button', { type: 'button', class: 'primary', onclick: () => go(localReadHref(1, ch.id).slice(1)) }, '阅读');
        chapterReadBtns.set(ch.id, chBtn);
        return h('details', { name: 'jm-chapters', class: 'jm-chapter' },
          h('summary', {}, `${ch.name} (${ch.pages} 页)`),
          h('div', { class: 'jm-chapter-actions' }, chBtn));
      }));
  }

  let thumbs;
  const chParam = chapters[0]?.id || '';
  const chQs = chParam ? `?chapter=${encodeURIComponent(chParam)}` : '';
  const availablePages = new Set(detail.available && !listChapters
    ? Array.from({ length: totalPages }, (_, idx) => idx + 1) : []);
  const renderThumb = (pageNum) => h('a', { href: localReadHref(pageNum, chParam), 'aria-label': `第 ${pageNum} 页` },
    h('img', { class: 'local-thumb-img', src: `/api/downloads/local/${encodeURIComponent(jobId)}/${pageNum}${chQs}`, alt: '', loading: 'lazy' }),
    h('span', {}, pageNum));

  contentEl.replaceChildren(...[
    h('div', { class: 'gallery-head' },
      coverEl,
      h('div', { class: 'info' },
        h('h1', {}, detail.title || '本地下载'),
        h('div', { class: 'actions' },
          listChapters ? null : readLink,
          dlBtn,
          detail.gid && detail.token && detail.site ? shareGalleryButton(detail.site, detail.gid, detail.token, detail.title) : null))),
    chaptersBar,
    galleryTabs(galleryComments([]), (panel) => {
      thumbs = h('div', { class: 'thumbs' }, [...availablePages].sort((a, b) => a - b).map(renderThumb));
      panel.append(thumbs);
    }),
  ].filter(Boolean));
  targetLayer.scrollEl.focus({ preventScroll: true });

  const runLocalVerify = () => {
    void api('/downloads/verify?' + new URLSearchParams({ id: jobId }), { withSite: false }).then((res) => {
      if (version !== galleryVersion || galleryLayer !== targetLayer) return;
      if (res?.status === 'valid') {
        dlBtn?.markDone?.();
      } else if (res?.status === 'downloading') {
        dlBtn?.markDownloading?.();
      } else if (res?.status === 'invalid') {
        dlBtn?.markInvalid?.(jobId);
      }
    }).catch(() => {});
  };

  if (detail.status === 'completed') {
    runLocalVerify();
  } else if (isDownloading) {
    dlBtn?.markDownloading?.();
    const pollLocalProgress = () => {
      if (version !== galleryVersion || galleryLayer !== targetLayer) return;
      void api(`/downloads/local/${encodeURIComponent(jobId)}/progress?` + new URLSearchParams({ chapter: chParam }), { withSite: false }).then((prog) => {
        if (version !== galleryVersion || galleryLayer !== targetLayer) return;
        const availPages = Array.isArray(prog?.pages) ? prog.pages : [];
        if (!listChapters) {
          const newPages = availPages.filter((page) => !availablePages.has(page));
          newPages.forEach((page) => availablePages.add(page));
          if (thumbs && newPages.length) {
            thumbs.replaceChildren(...[...availablePages].sort((a, b) => a - b).map(renderThumb));
          }
        }
        if (prog?.status === 'completed') {
          runLocalVerify();
        } else if (['queued', 'downloading', 'pausing'].includes(prog?.status)) {
          setTimeout(pollLocalProgress, 1500);
        }
      }).catch(() => {
        if (version === galleryVersion && galleryLayer === targetLayer) setTimeout(pollLocalProgress, 2500);
      });
    };
    setTimeout(pollLocalProgress, 1500);
  }
}

async function openFavDialog(gid, token, btn) {
  let info;
  try { info = await api(`/favorite/${gid}/${token}`); } catch (e) { toast('获取收藏信息失败：' + e.message); return; }
  if (!info.cats.length) { toast('请先在管理页登录 EH 账号'); return; }
  const note = h('textarea', { rows: 2, maxlength: 200, id: 'favNote' });
  note.value = info.note;
  const folders = info.cats.filter((c) => /^\d$/.test(c.value));
  const folder = h('select', { name: 'favcat', 'aria-label': '收藏到' }, folders.map((c) =>
    h('option', { value: c.value, selected: c.checked }, c.name || 'Favorites ' + c.value)));
  const dlg = h('dialog', { class: 'panel m3-dialog', 'aria-label': '收藏' });
  const close = () => {
    if (dlg.open) dlg.close();
    const done = () => dlg.remove();
    if (!window.AppMotion?.full()) done();
    else setTimeout(done, 260);
  };
  const submit = async (favcat) => {
    try {
      await api(`/favorite/${gid}/${token}`, { method: 'POST', body: { favcat, note: note.value } });
      gcache.delete(cacheKey(gid, token));
      toast(favcat === 'favdel' ? '已取消收藏' : '已收藏');
      btn.textContent = favcat === 'favdel' ? '♡ 收藏' : '♥ ' + (info.cats.find((c) => c.value === favcat)?.name || '已收藏');
      close();
    } catch (e) { toast('操作失败：' + e.message); }
  };
  const form = h('form', { class: 'form', method: 'dialog' },
    h('h2', {}, '收藏到'), folder,
    h('label', { for: 'favNote' }, '备注', note),
    h('div', { class: 'row' },
      h('button', { class: 'primary', type: 'submit' }, '保存'),
      info.cats.some((c) => c.checked) ? h('button', { type: 'button', onclick: () => submit('favdel') }, '取消收藏') : null,
      h('button', { type: 'button', onclick: close }, '关闭')));
  form.addEventListener('submit', (ev) => {
    ev.preventDefault();
    submit(folder.value);
  });
  dlg.append(form);
  dlg.addEventListener('cancel', (ev) => { ev.preventDefault(); close(); });
  dlg.addEventListener('click', (ev) => { if (ev.target === dlg) close(); });
  document.body.append(dlg);
  dlg.showModal();
}

// ---------- reading history ----------

const HISTORY_KEY = 'ehweb:reading-history';
let historyMigration;
const pendingHistory = new Set();

function legacyHistory() {
  try {
    const value = JSON.parse(localStorage.getItem(HISTORY_KEY) || '[]');
    return Array.isArray(value) ? value.filter((entry) => entry &&
      ['eh', 'ex', 'nh', 'jm'].includes(entry.site) && typeof entry.gid === 'string' && /^\d{1,16}$/.test(entry.gid) &&
      typeof entry.token === 'string' && (entry.site === 'nh' || entry.site === 'jm' ? /^\d{1,16}$/.test(entry.token) : /^[\da-f]{10}$/i.test(entry.token)) &&
      typeof entry.title === 'string' && Number.isSafeInteger(entry.page) && Number.isSafeInteger(entry.total) &&
      entry.page >= 1 && entry.page <= entry.total && entry.total <= 1_000_000 &&
      Number.isSafeInteger(entry.time) && entry.time >= 0 && entry.time <= 8.64e15) : [];
  } catch {
    return [];
  }
}

function migrateHistory() {
  if (!appAdmin) return Promise.resolve();
  if (historyMigration) return historyMigration;
  const entries = legacyHistory().map(entry => ({
    ...entry, token: entry.token.toLowerCase(), title: Array.from(entry.title).slice(0, 500).join(''),
  }));
  if (!entries.length) return Promise.resolve();
  historyMigration = (async () => {
    for (let i = 0; i < entries.length; i += 20) {
      if (!appAdmin) return;
      await api('/history', { method: 'POST', body: { entries: entries.slice(i, i + 20) }, withSite: false });
    }
    localStorage.removeItem(HISTORY_KEY);
  })().finally(() => { historyMigration = undefined; });
  return historyMigration;
}

async function getHistory(filter) {
  await migrateHistory().catch(() => {});
  await Promise.allSettled(pendingHistory);
  return api('/history?' + new URLSearchParams(filter), { withSite: false });
}

let historySaveFailed = false;
function saveHistory(entry) {
  const record = { ...entry, time: Date.now() };
  const pending = api('/history', { method: 'POST', body: { entries: [record] }, withSite: false, keepalive: true })
    .then(() => { historySaveFailed = false; }, () => {
      if (!historySaveFailed) toast('未能保存阅读进度');
      historySaveFailed = true;
    }).finally(() => pendingHistory.delete(pending));
  pendingHistory.add(pending);
}

async function viewHistory(version = routeVersion) {
  const site = currentSite();
  $main.replaceChildren(loading());
  let entries;
  try { entries = await getHistory({ site }); }
  catch (error) {
    if (version === routeVersion) $main.replaceChildren(errorBox(error, () => viewHistory()));
    return;
  }
  if (version !== routeVersion) return;
  const heading = h('div', { class: 'history-heading' },
    h('h1', {}, '历史'), h('span', { class: 'muted' }, site === 'jm' ? '18comic' : site === 'nh' ? 'nhentai' : site === 'ex' ? 'ExHentai' : 'E-Hentai'));
  const list = h('ul', { class: 'history-list' });
  const dateFormat = new Intl.DateTimeFormat('zh-CN', { dateStyle: 'medium', timeStyle: 'short' });
  for (const entry of entries) {
    const gallery = `${entry.gid}/${entry.token}`;
    const remove = async (event) => {
      const button = event.currentTarget;
      button.disabled = true;
      try {
        await api('/history/remove', { method: 'POST', body: { site: entry.site, gid: entry.gid, token: entry.token }, withSite: false });
        if (version !== routeVersion) return;
        await viewHistory(version);
        if (version === routeVersion) $main.focus({ preventScroll: true });
      } catch (error) {
        toast('无法更新阅读历史：' + error.message);
        button.disabled = false;
      }
    };
    list.append(h('li', { class: 'history-item' },
      h('div', { class: 'history-info' },
        h('a', { href: `#/g/${gallery}` }, entry.title),
        h('span', { class: 'muted' }, `第 ${entry.page} / ${entry.total} 页 · ${dateFormat.format(entry.time)}${entry.cloud ? ' · 云端' : ''}`)),
      h('div', { class: 'history-actions' },
        h('a', { class: 'history-resume', href: `#/read/${gallery}?page=${entry.page}` }, '继续阅读'),
        h('button', { type: 'button', onclick: remove, 'aria-label': `移除 ${entry.title} 的阅读记录` }, '移除'))));
  }
  $main.replaceChildren(h('section', { class: 'panel history-panel' }, heading,
    entries.length ? list : h('p', { class: 'muted' }, '当前站点暂无阅读记录。')));
}

// ---------- reader ----------

let readerCleanup = null;

function clearReader() {
  readerCleanup?.();
  readerCleanup = null;
  document.body.classList.remove('reading');
}

async function viewReader(gid, token, params, opts = {}) {
  closeReaderLayer(true);
  setDrawer(false);
  const version = ++readerVersion;
  const site = currentSite();
  const created = createViewLayer('reader', Boolean(opts.noEnterAnim));
  const { el: layerEl, scrollEl } = created;
  const isLocalRoute = Boolean(opts.isLocalRoute);
  let localJobId = isLocalRoute ? gid : (sharedGallery ? '' : params.get('local') || '');
  let activeDownloadJobId = !sharedGallery && !isLocalRoute ? (params.get('dl') || '') : '';
  const localChapterParam = isLocalRoute ? (params.get('chapter') || '') : '';
  const matchingGallery = Boolean(galleryLayer && (isLocalRoute
    ? galleryLayer.site === 'local' && galleryLayer.gid === gid
    : galleryLayer.site === site && galleryLayer.gid === gid && (galleryLayer.token === token || site === 'jm')));
  $layerHost.append(layerEl);
  readerLayer = {
    el: layerEl,
    scrollEl,
    site: isLocalRoute ? 'local' : site,
    gid,
    token,
    openedFromGallery: Boolean(opts.fromGallery && matchingGallery),
  };
  syncOverlayBodyState();
  scrollEl.replaceChildren(loading());
  const sourceParam = overlaySite() ? '?source=' + site : '';
  const backHash = matchingGallery ? galleryLayer.hash : sharedGallery ? `#/g/${gid}/${sharedGallery.token}` : (isLocalRoute ? `#/local/${encodeURIComponent(gid)}` : `#/g/${gid}/${token}${sourceParam}`);
  const backBtn = backIcon(backHash, '返回画廊', (event) => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    if (readerLayer?.openedFromGallery && history.length > 1) {
      event.preventDefault();
      history.back();
    }
  });

  let info, preferences;
  try {
    if (sharedGallery) {
      info = await fetchDetailPage(gid, token, 0);
      preferences = { preload: 5, resolution: 0 };
    } else if (isLocalRoute) {
      [info, preferences] = await Promise.all([
        api(`/downloads/local/${encodeURIComponent(localJobId)}/detail`, { withSite: false }),
        api('/reader-settings', { withSite: false }),
      ]);
      if (localChapterParam && Array.isArray(info.chapters)) {
        const matchedCh = info.chapters.find((c) => String(c.id) === String(localChapterParam));
        if (matchedCh) info.pages = matchedCh.pages;
      }
    } else {
      const detailPromise = fetchDetailPage(gid, token, 0).catch((err) => {
        if (localJobId) return api(`/downloads/local/${encodeURIComponent(localJobId)}/detail`, { withSite: false });
        throw err;
      });
      [info, preferences] = await Promise.all([detailPromise, api('/reader-settings', { withSite: false })]);
    }
  } catch (e) {
    if (version === readerVersion && readerLayer?.el === layerEl) {
      scrollEl.replaceChildren(backBtn, errorBox(e, () => viewReader(gid, token, params, opts)));
    }
    return;
  }
  if (version !== readerVersion || readerLayer?.el !== layerEl) return;
  const chapterToken = isLocalRoute
    ? (localChapterParam || info.chapters?.[0]?.id || info.token || '')
    : (site === 'jm' ? info.activeChapter || token : token);
  const cacheTitle = !sharedGallery && !isLocalRoute ? String(info.title || '').trim() : '';
  const cacheChapter = (!isLocalRoute && site === 'jm')
    ? (() => {
      const list = Array.isArray(info.chapters) ? info.chapters : [];
      const matched = list.find((c) => String(c.id) === String(chapterToken)) || list[0];
      const chName = String(matched?.name || '').trim();
      if (chName) return chName;
      const chSort = String(matched?.sort || '').trim();
      if (chSort) return `第${chSort}话`;
      return String(chapterToken || gid);
    })()
    : '';
  let cacheEnabled = false;
  const cachedPages = new Set();
  const downloadedPages = new Set();
  if (isLocalRoute && ['queued', 'downloading', 'pausing'].includes(info.status)) {
    activeDownloadJobId = localJobId;
  } else if (!isLocalRoute && appAdmin && !localJobId && !activeDownloadJobId) {
    try {
      const vRes = await api('/downloads/verify?' + new URLSearchParams({
        site, gid, token: chapterToken, title: info.title || '',
      }), { withSite: false });
      if (version !== readerVersion || readerLayer?.el !== layerEl) return;
      if (vRes?.status === 'valid' && vRes.jobId) {
        localJobId = vRes.jobId;
      } else if (vRes?.status === 'downloading' && vRes.jobId) {
        activeDownloadJobId = vRes.jobId;
      }
    } catch { /* ignore */ }
  }
  if (activeDownloadJobId) {
    try {
      const prog = await api(`/downloads/local/${encodeURIComponent(activeDownloadJobId)}/progress?` + new URLSearchParams({ chapter: chapterToken }), { withSite: false });
      if (version !== readerVersion || readerLayer?.el !== layerEl) return;
      for (const p of prog?.pages || []) downloadedPages.add(Number(p));
      if (isLocalRoute && !info.chapters?.length && Number(prog?.total) > Number(info.pages || 0)) {
        info.pages = Number(prog.total);
      }
    } catch { /* ignore */ }
  }
  if (cacheTitle) {
    try {
      const cacheInfo = await api('/cache/pages?' + new URLSearchParams({ title: cacheTitle, chapter: cacheChapter }), { withSite: false });
      if (version !== readerVersion || readerLayer?.el !== layerEl) return;
      cacheEnabled = Boolean(cacheInfo?.enabled);
      for (const p of cacheInfo?.pages || []) cachedPages.add(Number(p));
    } catch { /* fallback to cloud */ }
  }
  let total = Math.max(Number(info.pages) || 0, isLocalRoute ? Number(info.total) || 0 : 0);
  if ((!Number.isSafeInteger(total) || total < 1) && isLocalRoute && activeDownloadJobId) {
    total = Math.max(1, downloadedPages.size);
  }
  if (!Number.isSafeInteger(total) || total < 1) {
    const error = new Error(site === 'jm' ? 'JM 暂未返回该章节的图片' : '没有可阅读的页面');
    scrollEl.replaceChildren(backBtn, errorBox(error, site === 'jm' ? () => viewReader(gid, token, params, opts) : undefined));
    return;
  }
  const clampPage = (page) => Math.min(Math.max(1, Math.trunc(Number(page)) || 1), total);
  const start = clampPage(params.get('page'));
  const saveProgress = (page) => {
    if (!isLocalRoute) {
      if (!sharedGallery) saveHistory({ site, gid, token: chapterToken, title: info.title, page, total });
      if (matchingGallery) {
        galleryLayer?.updateProgress?.(chapterToken, page);
      }
    }
  };
  document.documentElement.style.setProperty('--reader-width', state.readerWidth + 'px');

  const counter = h('span', { 'aria-live': 'off' }, `${start} / ${total}`);
  const jump = h('input', { type: 'number', min: 1, max: total, value: start, 'aria-label': '跳转页码', style: { width: '80px' } });
  const width = h('select', { 'aria-label': '阅读宽度' }, [600, 900, 1200, 1600, 9999].map((w) =>
    h('option', { value: w, selected: w === state.readerWidth }, w === 9999 ? '全宽' : w + 'px')));
  width.addEventListener('change', () => {
    state.readerWidth = Number(width.value);
    localStorage.setItem('readerWidth', String(state.readerWidth));
    document.documentElement.style.setProperty('--reader-width', state.readerWidth + 'px');
  });
  const bar = h('div', { class: 'reader-bar' },
    backBtn,
    h('span', { class: 'title', title: info.title }, info.title),
    h('div', { class: 'reader-desktop-controls' }, counter, jump, width, downloadButton(gid, chapterToken, info.title)));

  const bottomCounter = h('span', { class: 'reader-bottom-counter', 'aria-live': 'off' }, `${start} / ${total}`);
  const sliderDisabled = total <= 1;
  const sliderInput = h('input', {
    type: 'range',
    class: 'm3-slider-input',
    min: 1,
    max: total,
    step: 1,
    value: start,
    disabled: sliderDisabled,
    'aria-label': '选择页码',
    'aria-valuetext': `第 ${start} 页，共 ${total} 页`,
  });
  const trackActive = h('span', { class: 'm3-slider-track-active', 'aria-hidden': 'true' });
  const trackInactive = h('span', { class: 'm3-slider-track-inactive', 'aria-hidden': 'true' });
  const stopsEl = h('span', { class: 'm3-slider-stops', 'aria-hidden': 'true' });
  const stopDots = [];
  if (!sliderDisabled) {
    const stopCount = total <= 30 ? total : 15;
    for (let i = 0; i < stopCount; i++) {
      const ratio = i / (stopCount - 1);
      const dot = h('span', { class: 'm3-slider-stop', 'data-ratio': String(ratio), style: { '--stop-ratio': String(ratio) } });
      stopDots.push(dot);
      stopsEl.append(dot);
    }
  }
  const sliderHandle = h('span', { class: 'm3-slider-handle', 'aria-hidden': 'true' });
  const valueBubble = h('span', { class: 'm3-slider-value', 'aria-hidden': 'true' }, String(start));
  const sliderWrap = h('div', { class: `m3-slider${sliderDisabled ? ' is-disabled' : ''}` },
    trackActive, trackInactive, stopsEl, sliderHandle, valueBubble, sliderInput);
  const bottomBar = h('div', { class: 'reader-bottom-bar', role: 'region', 'aria-label': '页面导航' },
    bottomCounter, sliderWrap);

  const reader = h('div', { class: 'reader' });
  const pages = [];
  for (let i = 1; i <= total; i++) {
    const el = h('div', { class: 'page', 'data-page': i }, h('div', { class: 'ph' }, h('span', {}, i)));
    pages.push(el);
    reader.append(el);
  }
  scrollEl.replaceChildren(reader);
  layerEl.replaceChildren(bar, scrollEl, bottomBar);

  // Load images with limited concurrency
  const status = new Map(); // page -> 'loading' | 'done'
  const queue = [];
  let active = 0;
  const pump = () => {
    while (version === readerVersion && active < 3 && queue.length) {
      const n = queue.shift();
      active++;
      loadPage(n).finally(() => { active--; pump(); });
    }
  };
  const enqueue = (n, visible = false) => {
    if (n < 1 || n > total) return;
    if (status.has(n)) {
      const i = visible ? queue.indexOf(n) : -1;
      if (i > 0) queue.unshift(queue.splice(i, 1)[0]);
      return;
    }
    status.set(n, 'loading');
    if (visible) queue.unshift(n); else queue.push(n);
    pump();
  };

  async function loadPage(n, nl, autoRetried = false) {
    const el = pages[n - 1];
    if (!el) return;
    try {
      const fromLiveDownload = Boolean(activeDownloadJobId && nl !== 'cloud' && downloadedPages.has(n));
      const fromCompletedLocal = Boolean(localJobId && !activeDownloadJobId && (isLocalRoute || nl !== 'cloud'));
      if (isLocalRoute && activeDownloadJobId && !downloadedPages.has(n)) {
        el.replaceChildren(h('div', { class: 'ph' }, h('span', {}, `第 ${n} 页 · 下载中，完成后自动加载…`)));
        status.set(n, 'waiting');
        return;
      }
      const fromLocal = fromLiveDownload || fromCompletedLocal;
      const fromCache = !fromLocal && Boolean(cacheTitle && nl !== 'cloud' && cachedPages.has(n));
      let data = null;
      let srcUrl = '';
      let needsJsDescramble = false;
      if (fromLocal) {
        const jobRef = fromLiveDownload ? activeDownloadJobId : localJobId;
        const localQs = chapterToken && (isLocalRoute ? Boolean(info.chapters?.length) : site === 'jm')
          ? '?' + new URLSearchParams({ chapter: chapterToken })
          : '';
        srcUrl = `/api/downloads/local/${encodeURIComponent(jobRef)}/${n}${localQs}`;
      } else if (sharedGallery) {
        const query = new URLSearchParams({
          p: Math.floor((n - 1) / Math.max(1, info.thumbs.length)),
          chapter: site === 'jm' ? chapterToken : '',
          page: n,
        });
        data = await api(sharedGallery.prefix + '/page?' + query, { withSite: false });
        if (version !== readerVersion) return;
        srcUrl = data.src;
      } else if (fromCache) {
        srcUrl = '/api/cache/page?' + new URLSearchParams({
          title: cacheTitle,
          chapter: cacheChapter,
          page: String(n),
        });
      } else {
        const ptoken = site === 'jm' ? chapterToken : await ptokenFor(gid, token, n);
        if (version !== readerVersion) return;
        const pageQuery = new URLSearchParams();
        if (nl && nl !== 'cloud') pageQuery.set('nl', nl);
        if (site !== 'jm' && preferences.resolution) pageQuery.set('width', preferences.resolution);
        data = await api(`/page/${gid}/${ptoken}/${n}?${pageQuery}`);
        if (version !== readerVersion) return;
        if (cacheEnabled && cacheTitle) {
          const baseImg = site === 'jm' ? img(data.src, 0) : img(data.src, preferences.resolution);
          const cacheQs = new URLSearchParams({
            cache_title: cacheTitle,
            cache_page: String(n),
          });
          if (cacheChapter) cacheQs.set('cache_chapter', cacheChapter);
          srcUrl = `${baseImg}&${cacheQs}`;
          needsJsDescramble = false;
        } else {
          srcUrl = data.nativeSrc || img(data.src, preferences.resolution);
          needsJsDescramble = Boolean(data?.nativeSrc);
        }
      }
      await new Promise((resolve, reject) => {
        const im = h('img', { alt: `第 ${n} 页`, decoding: 'async' });
        im.onload = () => {
          const rendered = needsJsDescramble ? renderJmImage(im, data.segments) : im;
          el.replaceChildren(rendered, h('span', { class: 'num' }, n));
          el.classList.add('loaded');
          status.set(n, 'done');
          if (cacheEnabled && cacheTitle) cachedPages.add(n);
          resolve();
        };
        im.onerror = () => {
          if (fromCache) cachedPages.delete(n);
          if (fromLiveDownload) downloadedPages.delete(n);
          if (isLocalRoute && activeDownloadJobId) {
            el.replaceChildren(h('div', { class: 'ph' }, h('span', {}, `第 ${n} 页 · 下载中，完成后自动加载…`)));
            status.set(n, 'waiting');
            resolve();
            return;
          }
          reject(Object.assign(
            new Error(fromLocal || fromCache ? '本地缓存读取失败' : '图片加载失败'),
            { nl: fromLocal || fromCache ? 'cloud' : data?.nl },
          ));
        };
        im.src = srcUrl;
      });
    } catch (e) {
      if (version !== readerVersion) return;
      // Like EhViewer: on image failure, reload the page with nl= to get another H@H node (once automatically)
      if (e.nl && !autoRetried) return loadPage(n, e.nl, true);
      const retry = h('button', { type: 'button', onclick: () => { el.replaceChildren(h('div', { class: 'spinner' })); active++; loadPage(n, e.nl).finally(() => { active--; pump(); }); } }, '重试');
      el.replaceChildren(h('div', { class: 'ph' }, h('span', {}, `第 ${n} 页：${e.message}`), retry));
      status.set(n, 'error');
    }
  }

  let current = start;
  let draggingSlider = false;
  let seekingUntil = 0;
  let seekTimer = 0;

  const syncPageUi = (n) => {
    counter.textContent = `${n} / ${total}`;
    bottomCounter.textContent = `${n} / ${total}`;
    jump.value = n;
    sliderInput.value = n;
    sliderInput.setAttribute('aria-valuetext', `第 ${n} 页，共 ${total} 页`);
    const pct = total <= 1 ? 0 : (n - 1) / (total - 1);
    sliderWrap.style.setProperty('--slider-pct', String(pct));
    valueBubble.textContent = String(n);
    for (const dot of stopDots) {
      dot.classList.toggle('is-active', Number(dot.dataset.ratio) <= pct + 1e-6);
    }
  };
  syncPageUi(start);

  const setBarsHidden = (hidden) => {
    if (hidden && (draggingSlider || performance.now() < seekingUntil)) return;
    bar.classList.toggle('hidden', hidden);
    bottomBar.classList.toggle('hidden', hidden);
  };

  const io = new IntersectionObserver((entries) => {
    for (const en of entries) {
      if (!en.isIntersecting) continue;
      const n = Number(en.target.dataset.page);
      enqueue(n, true);
      for (let k = n + 1; k <= n + preferences.preload; k++) enqueue(k);
    }
  }, { root: scrollEl });
  pages.forEach((p) => io.observe(p));

  const scrollTo = (n) => {
    const target = pages[n - 1];
    if (!target) return;
    const top = Math.max(0, target.offsetTop - (bar.offsetHeight || 0));
    scrollEl.scrollTo({ top });
  };

  const seekFromSlider = (rawVal) => {
    const n = clampPage(rawVal);
    seekingUntil = performance.now() + 260;
    clearTimeout(seekTimer);
    seekTimer = setTimeout(() => { seekingUntil = 0; }, 270);
    syncPageUi(n);
    if (n !== current) {
      current = n;
      enqueue(n, true);
      for (let k = n + 1; k <= n + preferences.preload; k++) enqueue(k);
      scrollTo(n);
      saveProgress(n);
    }
  };

  sliderInput.addEventListener('pointerdown', () => {
    if (sliderDisabled) return;
    draggingSlider = true;
    sliderWrap.classList.add('is-dragging');
    setBarsHidden(false);
  });
  sliderInput.addEventListener('input', () => seekFromSlider(sliderInput.value));
  sliderInput.addEventListener('change', () => seekFromSlider(sliderInput.value));
  const stopDrag = () => {
    draggingSlider = false;
    sliderWrap.classList.remove('is-dragging');
  };
  sliderInput.addEventListener('pointerup', stopDrag);
  sliderInput.addEventListener('pointercancel', stopDrag);
  sliderInput.addEventListener('blur', stopDrag);

  // Track current page by viewport center
  const onScroll = () => {
    if (draggingSlider || performance.now() < seekingUntil) return;
    const rect = scrollEl.getBoundingClientRect();
    const mid = rect.top + scrollEl.clientHeight / 2;
    for (const p of pages) {
      const r = p.getBoundingClientRect();
      if (r.top <= mid && r.bottom >= mid) {
        const n = Number(p.dataset.page);
        if (n !== current) {
          current = n;
          syncPageUi(n);
          saveProgress(n);
        }
        break;
      }
    }
  };
  let scrollFrame = 0;
  let lastY = scrollEl.scrollTop;
  const scrollHandler = () => {
    const y = scrollEl.scrollTop;
    setBarsHidden(y > lastY && y > 100);
    lastY = y;
    if (!scrollFrame) scrollFrame = requestAnimationFrame(() => { scrollFrame = 0; onScroll(); });
  };
  jump.addEventListener('change', () => {
    const n = clampPage(jump.value);
    seekingUntil = performance.now() + 260;
    current = n;
    syncPageUi(n);
    scrollTo(n);
    saveProgress(n);
  });
  const keyHandler = (ev) => {
    if (ev.target.matches('input, select, textarea')) return;
    if (ev.key === 'ArrowRight' || ev.key === 'd') scrollTo(Math.min(current + 1, total));
    else if (ev.key === 'ArrowLeft' || ev.key === 'a') scrollTo(Math.max(current - 1, 1));
    else if (ev.key === 'Escape') {
      if (readerLayer?.openedFromGallery && history.length > 1) history.back();
      else go(backHash.slice(1));
    }
  };
  const clickHandler = (ev) => { if (ev.target.closest('.reader')) setBarsHidden(!bar.classList.contains('hidden')); };
  scrollEl.addEventListener('scroll', scrollHandler, { passive: true });
  window.addEventListener('keydown', keyHandler);
  reader.addEventListener('click', clickHandler);

  enqueue(start);
  const startFrame = requestAnimationFrame(() => scrollTo(start));
  saveProgress(start);
  scrollEl.focus({ preventScroll: true });

  let dlWatchTimer = 0;
  const pollActiveDownload = () => {
    if (version !== readerVersion || !activeDownloadJobId) return;
    const watchingId = activeDownloadJobId;
    void api(`/downloads/local/${encodeURIComponent(watchingId)}/progress?` + new URLSearchParams({ chapter: chapterToken }), { withSite: false }).then(async (prog) => {
      if (version !== readerVersion || activeDownloadJobId !== watchingId) return;
      const incomingPages = Array.isArray(prog?.pages) ? prog.pages : [];
      if (isLocalRoute && !info.chapters?.length && Number(prog?.total) > total) {
        const nextTotal = Number(prog.total);
        for (let p = total + 1; p <= nextTotal; p++) {
          const node = h('div', { class: 'page', 'data-page': p }, h('div', { class: 'spinner' }));
          pages.push(node);
          reader.append(node);
          io.observe(node);
        }
        total = nextTotal;
        jump.max = total;
        sliderInput.max = total;
        syncPageUi(current);
      }
      for (const p of incomingPages) {
        const num = Number(p);
        const isNew = !downloadedPages.has(num);
        downloadedPages.add(num);
        if (isNew && (status.get(num) === 'waiting' || (isLocalRoute && status.get(num) === 'error'))) {
          status.delete(num);
          enqueue(num, Math.abs(num - current) <= 2);
        }
      }
      if (prog?.status === 'completed') {
        const vRes = await api('/downloads/verify?' + new URLSearchParams({ id: watchingId }), { withSite: false }).catch(() => null);
        if (version !== readerVersion) return;
        activeDownloadJobId = '';
        if (vRes?.status === 'valid' || isLocalRoute) {
          localJobId = watchingId;
          for (let p = 1; p <= total; p++) {
            if (status.get(p) === 'waiting') {
              status.delete(p);
              enqueue(p, Math.abs(p - current) <= 2);
            }
          }
          if (matchingGallery) galleryLayer?.onDownloadCompleted?.(localJobId, vRes?.chapters || null);
          toast('下载已完成，已切换至本地缓存模式');
        }
      } else if (['queued', 'downloading', 'pausing'].includes(prog?.status)) {
        dlWatchTimer = setTimeout(pollActiveDownload, 1200);
      } else {
        activeDownloadJobId = '';
      }
    }).catch(() => {
      if (version === readerVersion && activeDownloadJobId === watchingId) {
        dlWatchTimer = setTimeout(pollActiveDownload, 2500);
      }
    });
  };
  if (activeDownloadJobId) dlWatchTimer = setTimeout(pollActiveDownload, 1200);

  readerCleanup = () => {
    io.disconnect();
    clearTimeout(seekTimer);
    clearTimeout(dlWatchTimer);
    cancelAnimationFrame(startFrame);
    cancelAnimationFrame(scrollFrame);
    scrollEl.removeEventListener('scroll', scrollHandler);
    window.removeEventListener('keydown', keyHandler);
  };
}

// ---------- admin ----------

const passcodeAttributes = { inputmode: 'numeric', pattern: '[0-9]{6}', maxlength: 6, title: '请输入 6 位数字' };

function statusLine(label, s) {
  const ok = s && s.ok;
  const txt = !s ? '未检测' : ok ? '可访问' : `不可访问 (${s.error || s.status})`;
  return h('span', {}, h('span', { class: 'dot ' + (s ? (ok ? 'ok' : 'bad') : '') }), `${label}：${txt}`);
}

async function saveAccountCookies(body) {
  return api('/admin/cookies', { method: 'POST', body, withSite: false });
}

if (desktopWebLogin) {
  window.completeEhWebLogin = async (cookies) => {
    const wizard = document.querySelector('.setup-shell[data-step=eh]');
    if (!appAuthed && !wizard) return;
    toast('正在保存 Web 登录会话…');
    try {
      const result = await saveAccountCookies(cookies);
      siteStatus = null;
      toast(result.ex?.ok ? 'Web 登录成功，已获取 ExHentai 权限。'
        : 'Web 登录成功。' + (result.ex?.reason ? ' ExHentai：' + result.ex.reason : ''));
      if (wizard) return wizard.dispatchEvent(new Event('eh:connected'));
      if (['/admin', '/tags'].includes(parseHash().path)) viewAdmin();
    } catch (error) {
      toast('Web 登录保存失败：' + error.message);
    }
  };
}

async function viewAdmin(version = routeVersion, section = parseHash().params.get('section'), opts = {}) {
  const keepExisting = Boolean(opts.keepContent && $main.querySelector('.admin-content'));
  if (!keepExisting) $main.replaceChildren(loading());
  let settings;
  try { settings = await api('/admin/settings', { withSite: false }); }
  catch (e) {
    if (version === routeVersion) $main.replaceChildren(errorBox(e, () => viewAdmin(routeVersion, section)));
    return;
  }
  if (version !== routeVersion) return;

  // --- account status (EH, NH & JM unified card)
  let siteTab = currentSite() === 'jm' ? 'jm' : currentSite() === 'nh' ? 'nh' : 'eh';
  const tabSiteEh = h('button', {
    type: 'button', role: 'tab', id: 'tab-site-eh',
    'aria-selected': String(siteTab === 'eh'), 'aria-controls': 'panel-site-eh',
    tabindex: siteTab === 'eh' ? 0 : -1,
  }, 'E-Hentai / ExHentai');
  const tabSiteNh = h('button', {
    type: 'button', role: 'tab', id: 'tab-site-nh',
    'aria-selected': String(siteTab === 'nh'), 'aria-controls': 'panel-site-nh',
    tabindex: siteTab === 'nh' ? 0 : -1,
  }, 'Nhentai');
  const tabSiteJm = h('button', {
    type: 'button', role: 'tab', id: 'tab-site-jm',
    'aria-selected': String(siteTab === 'jm'), 'aria-controls': 'panel-site-jm',
    tabindex: siteTab === 'jm' ? 0 : -1,
  }, '18comic (JM)');

  const statusBox = h('div', {});
  const renderStatus = (st = siteStatus) => {
    const cookies = settings.cookies;
    statusBox.replaceChildren(
      h('p', {}, cookies.ipb_member_id && cookies.ipb_pass_hash
        ? `已登录：${settings.username || '(Cookie 导入)'}  · member_id ${cookies.ipb_member_id}`
        : '未登录 EH 账号（未登录也可以浏览 E-Hentai 公开内容）'),
      h('div', { class: 'status-row' }, statusLine('E-Hentai', st && st.eh), statusLine('ExHentai', st && st.ex)),
      h('p', { class: 'muted' }, `igneous：${cookies.igneous || '无'}  · ipb_pass_hash：${cookies.ipb_pass_hash || '无'}`));
  };
  const refreshStatus = async (event) => {
    const button = event.currentTarget;
    const checkedSettings = settings;
    button.disabled = true;
    button.textContent = '检测中…';
    try {
      const status = await api('/admin/status', { withSite: false });
      if (statusBox.isConnected && version === routeVersion && checkedSettings === settings) {
        siteStatus = status;
        renderStatus();
      }
    } catch (error) {
      if (version === routeVersion && checkedSettings === settings) toast('检测失败：' + error.message);
    } finally {
      button.disabled = false;
      button.textContent = '检测站点';
    }
  };
  const myTags = myTagsPanel(() => Boolean(settings.cookies.ipb_member_id && settings.cookies.ipb_pass_hash));
  const dictionary = dictionaryPanel(() => { gcache.clear(); void searchTokens.refresh(); myTags.reload(); });
  const resetStatus = () => { siteStatus = null; renderStatus(); myTags.reload(); };

  const accountActions = h('div', { class: 'row' },
    h('button', { type: 'button', onclick: refreshStatus }, '检测站点'),
    h('button', { type: 'button', onclick: async () => {
      try {
        const r = await api('/admin/refresh-ex', { method: 'POST', body: {}, withSite: false });
        settings = r.settings;
        toast(r.ex.ok ? '已获取 ExHentai 权限 (igneous)' : 'ExHentai：' + r.ex.reason);
        resetStatus();
      } catch (e) { toast(e.message); }
    } }, '刷新 EX Cookie'),
    h('button', { type: 'button', onclick: async () => {
      if (!await m3Confirm('确定退出 EH 账号？已保存的 Cookie 会被清除。', { title: '退出 EH 账号', confirmText: '退出', danger: true })) return;
      const r = await api('/admin/logout', { method: 'POST', body: {}, withSite: false });
      settings = r.settings;
      toast('已退出');
      resetStatus();
    } }, '退出 EH 账号'));

  // --- login tabs
  const tabPw = h('button', { type: 'button', role: 'tab', 'aria-selected': 'true', 'aria-controls': 'panel-pw', tabindex: 0, id: 'tab-pw' }, '账号密码登录');
  const tabCk = h('button', { type: 'button', role: 'tab', 'aria-selected': 'false', 'aria-controls': 'panel-ck', tabindex: -1, id: 'tab-ck' }, 'Cookie 登录');
  const loginMsg = h('p', { role: 'status' });
  const webLogin = desktopWebLogin && h('button', { type: 'button', onclick: async (event) => {
    const button = event.currentTarget;
    button.disabled = true;
    try {
      const saved = await api('/admin/settings', { withSite: false });
      if (appAuthed && version === routeVersion) window.ipc.postMessage('open-web-login:' + saved.proxy);
    } catch (error) {
      toast('无法打开 Web 登录：' + error.message);
    } finally {
      button.disabled = false;
    }
  } }, 'Web 登录');

  const user = h('input', { id: 'ehUser', autocomplete: 'username', required: true });
  const pass = h('input', { id: 'ehPass', type: 'password', autocomplete: 'current-password', required: true });
  const pwForm = h('form', { class: 'form', id: 'panel-pw', role: 'tabpanel', 'aria-labelledby': 'tab-pw', tabindex: 0 },
    h('label', { for: 'ehUser' }, 'E-Hentai 用户名', user),
    h('label', { for: 'ehPass' }, '密码', pass),
    h('p', { class: 'muted' }, desktopWebLogin
      ? '通过 forums.e-hentai.org 登录。如遇验证码，可使用 Web 登录。'
      : '通过 forums.e-hentai.org 登录。如遇验证码，请改用 Cookie 登录。'),
    h('div', { class: 'row' }, h('button', { class: 'primary', type: 'submit' }, '登录')));
  pwForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    loginMsg.textContent = '登录中…';
    loginMsg.className = '';
    try {
      const r = await api('/admin/login', { method: 'POST', body: { username: user.value, password: pass.value }, withSite: false });
      settings = r.settings;
      pass.value = '';
      loginMsg.textContent = '登录成功。' + (r.ex.ok ? '已获取 ExHentai 权限。' : 'ExHentai：' + (r.ex.reason || '无权限'));
      resetStatus();
    } catch (e) { loginMsg.textContent = '登录失败：' + e.message; loginMsg.className = 'error'; }
  });

  const ck = {};
  const ckFields = ['ipb_member_id', 'ipb_pass_hash', 'igneous', 'sk'].map((k) => {
    ck[k] = h('input', { id: 'ck_' + k, autocomplete: 'off', spellcheck: 'false', required: k === 'ipb_member_id' || k === 'ipb_pass_hash' });
    return h('label', { for: 'ck_' + k }, k + (k === 'igneous' ? '（可选，留空自动获取）' : k === 'sk' ? '（可选）' : ''), ck[k]);
  });
  const ckForm = h('form', { class: 'form', id: 'panel-ck', role: 'tabpanel', 'aria-labelledby': 'tab-ck', tabindex: 0, hidden: true },
    h('p', { class: 'muted' }, '在浏览器登录 e-hentai.org 后，从开发者工具 → Application → Cookies 中复制以下值。'),
    ...ckFields,
    h('div', { class: 'row' }, h('button', { class: 'primary', type: 'submit' }, '保存 Cookie')));
  ckForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const body = {};
    for (const [k, el] of Object.entries(ck)) body[k] = el.value.trim();
    try {
      const r = await saveAccountCookies(body);
      settings = r.settings;
      Object.values(ck).forEach((el) => { el.value = ''; });
      loginMsg.textContent = 'Cookie 已保存。' + (r.ex ? (r.ex.ok ? '已获取 ExHentai 权限。' : 'ExHentai：' + r.ex.reason) : '');
      loginMsg.className = '';
      resetStatus();
    } catch (e) { loginMsg.textContent = '保存失败：' + e.message; loginMsg.className = 'error'; }
  });
  const selectTab = (pw) => {
    const changed = tabPw.getAttribute('aria-selected') !== String(pw);
    tabPw.setAttribute('aria-selected', String(pw));
    tabCk.setAttribute('aria-selected', String(!pw));
    tabPw.tabIndex = pw ? 0 : -1;
    tabCk.tabIndex = pw ? -1 : 0;
    pwForm.hidden = !pw;
    ckForm.hidden = pw;
    if (changed) {
      window.fadeThroughTabPanel?.(pw ? pwForm : ckForm);
      const activeTab = pw ? tabPw : tabCk;
      window.animateConnectedButtonGroup?.(activeTab.closest('.tabs'), activeTab);
    }
  };
  tabPw.addEventListener('click', () => selectTab(true));
  tabCk.addEventListener('click', () => selectTab(false));

  // --- nHentai account tab
  const nhStatusBox = h('div', {});
  const nhLogoutBtn = h('button', { type: 'button', disabled: !settings.nh?.loggedIn, onclick: async () => {
    if (!await m3Confirm('确定退出 Nhentai 账号？已保存的 API Key 会被清除。', { title: '退出 Nhentai', confirmText: '退出', danger: true })) return;
    try {
      const r = await api('/admin/nh/logout', { method: 'POST', body: {}, withSite: false });
      settings = r.settings;
      nhSiteStatus = null;
      nhLoginMsg.textContent = '';
      nhLoginMsg.className = '';
      renderNhStatus();
      toast('已退出 Nhentai');
    } catch (e) { toast(e.message); }
  } }, '退出 Nhentai');
  const renderNhStatus = (st = nhSiteStatus) => {
    const nh = settings.nh || {};
    nhLogoutBtn.disabled = !nh.loggedIn;
    nhStatusBox.replaceChildren(
      h('p', {}, nh.loggedIn
        ? `已登录：${nh.username || 'Nhentai 用户'}${nh.userId ? ` · ID ${nh.userId}` : ''}`
        : '未登录 Nhentai 账号（登录后可查看和管理 Nhentai 收藏，并提升搜索限频）'),
      h('div', { class: 'status-row' }, statusLine('Nhentai', st)),
      h('p', { class: 'muted' }, `API Key：${nh.apiKey || '无'}`));
  };
  const refreshNhStatus = async (event) => {
    const button = event.currentTarget;
    const checkedSettings = settings;
    button.disabled = true;
    button.textContent = '检测中…';
    try {
      const status = await api('/admin/nh/status', { withSite: false });
      if (nhStatusBox.isConnected && version === routeVersion && checkedSettings === settings) {
        nhSiteStatus = status;
        renderNhStatus();
      }
    } catch (error) {
      if (version === routeVersion && checkedSettings === settings) toast('检测失败：' + error.message);
    } finally {
      button.disabled = false;
      button.textContent = '检测站点';
    }
  };
  const nhActions = h('div', { class: 'row' },
    h('button', { type: 'button', onclick: refreshNhStatus }, '检测站点'),
    nhLogoutBtn);

  const nhKey = h('input', { id: 'nhApiKey', type: 'password', autocomplete: 'off', spellcheck: 'false', required: true });
  const nhLoginMsg = h('p', { role: 'status' });
  const nhSubmitBtn = h('button', { class: 'primary', type: 'submit' }, '登录 Nhentai');
  const nhForm = h('form', { class: 'form' },
    h('label', { for: 'nhApiKey' }, 'API Key', nhKey),
    h('p', { class: 'muted' }, '在 nHentai 账号设置生成 API Key 后粘贴到此处：',
      h('a', { href: 'https://nhentai.net/user/settings#apikeys', target: '_blank', rel: 'noopener noreferrer' }, '前往 Nhentai 账号设置生成 API Key')),
    h('div', { class: 'row' }, nhSubmitBtn));
  nhForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    nhSubmitBtn.disabled = true;
    nhLoginMsg.textContent = '登录中…';
    nhLoginMsg.className = '';
    try {
      const r = await api('/admin/nh/login', { method: 'POST', body: { apiKey: nhKey.value.trim() }, withSite: false });
      settings = r.settings;
      nhKey.value = '';
      nhSiteStatus = { ok: true };
      renderNhStatus();
      nhLoginMsg.textContent = '登录成功。';
      toast('Nhentai 登录成功');
    } catch (e) {
      nhLoginMsg.textContent = '登录失败：' + e.message;
      nhLoginMsg.className = 'error';
    } finally {
      nhSubmitBtn.disabled = false;
    }
  });

  // --- JM account, API line & image CDN tab
  const jmStatusBox = h('div', {});
  const jmLogoutBtn = h('button', { type: 'button', disabled: !settings.jm?.loggedIn, onclick: async () => {
    if (!await m3Confirm('确定退出 18comic 账号？已保存的登录会话将被清除。', { title: '退出 18comic', confirmText: '退出', danger: true })) return;
    try {
      const r = await api('/admin/jm/logout', { method: 'POST', body: {}, withSite: false });
      settings = r.settings;
      jmSiteStatus = null;
      jmLoginMsg.textContent = '';
      jmLoginMsg.className = '';
      renderJmStatus();
      toast('已退出 18comic');
    } catch (e) { toast(e.message); }
  } }, '退出 18comic');
  const formatJmCdnLabel = (cdnVal, st) => {
    if (cdnVal === 'main') return '主线路直连（不使用 CDN）';
    if (cdnVal) return `${cdnVal}（手动指定）`;
    return st?.imgHost ? `自动（当前：${st.imgHost}）` : '自动（服务器推荐图床）';
  };
  const renderJmStatus = (st = jmSiteStatus) => {
    const jm = settings.jm || {};
    jmLogoutBtn.disabled = !jm.loggedIn;
    const keepInfo = jm.keepAlive || {};
    const keepText = jm.autoKeepAlive
      ? (keepInfo.lastMessage
        ? `自动保活：已开启（${keepInfo.lastMessage}）`
        : '自动保活：已开启（:10 测速选优并检活 / :40 检活 / 00:10 刷新线路）')
      : '自动保活：未开启';
    const credWarn = jm.autoKeepAlive && !jm.hasSavedPassword
      ? h('p', { class: 'muted' }, '提示：请重新输入账号密码登录一次，以保存自动重登凭据')
      : null;
    jmStatusBox.replaceChildren(
      h('p', {}, jm.loggedIn
        ? `已登录：${jm.username || '18comic 用户'}${jm.uid ? ` · UID ${jm.uid}` : ''}`
        : '未登录 18comic 账号（登录后可同步收藏夹与云端浏览历史）'),
      h('div', { class: 'status-row' }, statusLine('18comic 站点', st)),
      h('p', { class: 'muted' }, `API 线路：${jm.apiDomain || 'www.cdnutc.club'}${keepInfo.bestApiMs ? ` (${keepInfo.bestApiMs} ms)` : ''}`),
      h('p', { class: 'muted' }, `图片 CDN：${formatJmCdnLabel(jm.imgCdn || '', st)}${keepInfo.bestCdnMs ? ` (${keepInfo.bestCdnMs} ms)` : ''}`),
      h('p', { class: 'muted' }, keepText),
      credWarn);
  };
  const refreshJmStatus = async (event) => {
    const button = event.currentTarget;
    const checkedSettings = settings;
    button.disabled = true;
    button.textContent = '检测中…';
    try {
      const status = await api('/admin/jm/status', { withSite: false });
      if (jmStatusBox.isConnected && version === routeVersion && checkedSettings === settings) {
        jmSiteStatus = status;
        renderJmStatus();
      }
    } catch (error) {
      if (version === routeVersion && checkedSettings === settings) toast('检测失败：' + error.message);
    } finally {
      button.disabled = false;
      button.textContent = '检测站点';
    }
  };
  const jmActions = h('div', { class: 'row' },
    h('button', { type: 'button', onclick: refreshJmStatus }, '检测站点'),
    jmLogoutBtn);
  const jmUser = h('input', { id: 'jmUser', autocomplete: 'username', required: true });
  const jmPass = h('input', { id: 'jmPass', type: 'password', autocomplete: 'current-password', required: true });
  const jmLoginMsg = h('p', { role: 'status' });
  const jmSubmitBtn = h('button', { class: 'primary', type: 'submit' }, '登录 18comic');
  const jmForm = h('form', { class: 'form' },
    h('label', { for: 'jmUser' }, '18comic 用户名', jmUser),
    h('label', { for: 'jmPass' }, '密码', jmPass),
    h('div', { class: 'row' }, jmSubmitBtn));
  jmForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    jmSubmitBtn.disabled = true;
    jmLoginMsg.textContent = '登录中…';
    jmLoginMsg.className = '';
    try {
      const r = await api('/admin/jm/login', { method: 'POST', body: { username: jmUser.value.trim(), password: jmPass.value }, withSite: false });
      settings = r.settings;
      jmPass.value = '';
      jmSiteStatus = { ok: true };
      renderJmStatus();
      jmLoginMsg.textContent = '登录成功，已同步收藏与历史权限。';
      toast('18comic 登录成功');
    } catch (e) {
      jmLoginMsg.textContent = '登录失败：' + e.message;
      jmLoginMsg.className = 'error';
    } finally {
      jmSubmitBtn.disabled = false;
    }
  });

  const jmApiSelect = h('select', { id: 'jmApiSelect' });
  const jmApiCustom = h('input', { id: 'jmApiCustom', placeholder: 'www.cdnutc.club', spellcheck: 'false' });
  const jmApiCustomRow = h('div', { hidden: true }, h('label', { for: 'jmApiCustom' }, '自定义 API 域名', jmApiCustom));
  const jmCdnSelect = h('select', { id: 'jmCdnSelect' });
  const jmCdnCustom = h('input', { id: 'jmCdnCustom', placeholder: 'cdn-msp3.jmapiproxy3.cc', spellcheck: 'false' });
  const jmCdnCustomRow = h('div', { hidden: true }, h('label', { for: 'jmCdnCustom' }, '自定义图片 CDN 域名', jmCdnCustom));

  const syncJmLineSelectors = (apiLines, imgCdns, curApi, curCdn) => {
    const apiList = Array.isArray(apiLines) ? apiLines : [];
    const cdnList = Array.isArray(imgCdns) ? imgCdns : [];
    const apiOpts = apiList.map((item) => h('option', { value: item.domain }, item.label ? `${item.label} · ${item.domain}` : item.domain));
    apiOpts.push(h('option', { value: '__custom__' }, '自定义 API 域名…'));
    jmApiSelect.replaceChildren(...apiOpts);
    const hasApi = Boolean(curApi && apiList.some((x) => x.domain === curApi));
    if (hasApi) {
      jmApiSelect.value = curApi;
      jmApiCustom.value = curApi;
      jmApiCustomRow.hidden = true;
    } else if (curApi) {
      jmApiSelect.value = '__custom__';
      jmApiCustom.value = curApi;
      jmApiCustomRow.hidden = false;
    } else if (apiList.length) {
      jmApiSelect.value = apiList[0].domain;
      jmApiCustom.value = '';
      jmApiCustomRow.hidden = true;
    }

    const cdnOpts = [
      h('option', { value: '' }, '自动（服务器推荐图床）'),
      h('option', { value: 'main' }, '主线路直连（不使用 CDN）'),
      ...cdnList.map((item) => h('option', { value: item.domain }, item.label ? `${item.label} · ${item.domain}` : item.domain)),
      h('option', { value: '__custom__' }, '自定义 CDN 域名…'),
    ];
    jmCdnSelect.replaceChildren(...cdnOpts);
    if (!curCdn || curCdn === 'main' || cdnList.some((x) => x.domain === curCdn)) {
      jmCdnSelect.value = curCdn || '';
      jmCdnCustom.value = curCdn && curCdn !== 'main' ? curCdn : '';
      jmCdnCustomRow.hidden = true;
    } else {
      jmCdnSelect.value = '__custom__';
      jmCdnCustom.value = curCdn;
      jmCdnCustomRow.hidden = false;
    }
  };
  syncJmLineSelectors(settings.jm?.apiLines, settings.jm?.imgCdns, settings.jm?.apiDomain || '', settings.jm?.imgCdn || '');

  jmApiSelect.addEventListener('change', () => {
    const isCustom = jmApiSelect.value === '__custom__';
    jmApiCustomRow.hidden = !isCustom;
    if (isCustom && !jmApiCustom.value) jmApiCustom.value = settings.jm?.apiDomain || '';
  });
  jmCdnSelect.addEventListener('change', () => {
    const isCustom = jmCdnSelect.value === '__custom__';
    jmCdnCustomRow.hidden = !isCustom;
  });

  const jmRefreshLinesBtn = h('button', { type: 'button' }, '刷新官方线路');
  jmRefreshLinesBtn.addEventListener('click', async () => {
    jmRefreshLinesBtn.disabled = true;
    jmRefreshLinesBtn.textContent = '刷新中…';
    try {
      const r = await api('/admin/jm/lines?refresh=1', { withSite: false });
      const selectedApi = jmApiSelect.value === '__custom__' ? jmApiCustom.value.trim() : jmApiSelect.value;
      const selectedCdn = jmCdnSelect.value === '__custom__' ? jmCdnCustom.value.trim() : jmCdnSelect.value;
      settings.jm = { ...(settings.jm || {}), apiLines: r.apiLines, imgCdns: r.imgCdns };
      syncJmLineSelectors(r.apiLines, r.imgCdns, selectedApi, selectedCdn);
      if (r.refreshed) toast(`已获取 ${(r.apiLines || []).length} 条 API 线路`);
      else toast(r.error ? `已保留内置线路（${r.error}）` : '已使用当前线路列表');
    } catch (e) {
      toast('刷新失败：' + e.message);
    } finally {
      jmRefreshLinesBtn.disabled = false;
      jmRefreshLinesBtn.textContent = '刷新官方线路';
    }
  });

  const jmAutoKeepAlive = h('input', { id: 'jmAutoKeepAlive', type: 'checkbox', checked: Boolean(settings.jm?.autoKeepAlive) });
  jmAutoKeepAlive.addEventListener('change', async () => {
    const nextVal = jmAutoKeepAlive.checked;
    jmAutoKeepAlive.disabled = true;
    try {
      const r = await api('/admin/jm/settings', { method: 'POST', body: { autoKeepAlive: nextVal }, withSite: false });
      settings = r.settings;
      jmAutoKeepAlive.checked = Boolean(settings.jm?.autoKeepAlive);
      renderJmStatus();
      toast(nextVal ? '已开启 18comic 自动保持连接' : '已关闭 18comic 自动保持连接');
    } catch (e) {
      jmAutoKeepAlive.checked = !nextVal;
      toast('更新失败：' + e.message);
    } finally {
      jmAutoKeepAlive.disabled = false;
    }
  });

  const jmTcpingBtn = h('button', { type: 'button' }, '立即测速优选');
  jmTcpingBtn.addEventListener('click', async () => {
    jmTcpingBtn.disabled = true;
    jmTcpingBtn.textContent = '测速中…';
    try {
      const r = await api('/admin/jm/tcping', { method: 'POST', body: {}, withSite: false });
      if (r.settings) settings = r.settings;
      syncJmLineSelectors(settings.jm?.apiLines, settings.jm?.imgCdns, settings.jm?.apiDomain || '', settings.jm?.imgCdn || '');
      jmSiteStatus = { ok: Boolean(r.ok) };
      renderJmStatus();
      const apiText = r.bestApi ? `${r.bestApi} (${r.bestApiMs}ms)` : '未切换';
      const cdnText = r.bestCdn ? `${r.bestCdn} (${r.bestCdnMs}ms)` : '未切换';
      toast(`测速完成 · API ${apiText} · CDN ${cdnText} · ${r.loginStatus || ''}`);
    } catch (e) {
      toast('测速失败：' + e.message);
    } finally {
      jmTcpingBtn.disabled = false;
      jmTcpingBtn.textContent = '立即测速优选';
    }
  });

  const jmDomainSaveBtn = h('button', { type: 'submit', class: 'primary' }, '保存线路与 CDN');
  const jmDomainForm = h('form', { class: 'form' },
    h('label', { for: 'jmApiSelect' }, 'API 线路', jmApiSelect),
    jmApiCustomRow,
    h('label', { for: 'jmCdnSelect' }, '图片 CDN', jmCdnSelect),
    jmCdnCustomRow,
    h('label', { class: 'checkbox-label' }, jmAutoKeepAlive, '自动保持连接'),
    h('p', { class: 'muted' }, '开启后：每小时 :10 分 TCPing 优选节点并检活，:40 分自动检查/重登账号，每天 00:10 刷新官方线路与 CDN 列表。'),
    h('div', { class: 'row' }, jmDomainSaveBtn, jmRefreshLinesBtn, jmTcpingBtn));
  jmDomainForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    jmDomainSaveBtn.disabled = true;
    const chosenApi = jmApiSelect.value === '__custom__' ? jmApiCustom.value.trim() : jmApiSelect.value;
    const chosenCdn = jmCdnSelect.value === '__custom__' ? jmCdnCustom.value.trim() : jmCdnSelect.value;
    try {
      const r = await api('/admin/jm/settings', { method: 'POST', body: { apiDomain: chosenApi, imgCdn: chosenCdn, autoKeepAlive: jmAutoKeepAlive.checked }, withSite: false });
      settings = r.settings;
      jmAutoKeepAlive.checked = Boolean(settings.jm?.autoKeepAlive);
      syncJmLineSelectors(settings.jm?.apiLines, settings.jm?.imgCdns, settings.jm?.apiDomain || '', settings.jm?.imgCdn || '');
      jmSiteStatus = null;
      renderJmStatus();
      toast('18comic 线路与 CDN 设置已保存');
    } catch (e) {
      toast('保存失败：' + e.message);
    } finally {
      jmDomainSaveBtn.disabled = false;
    }
  });

  const loginTablist = h('div', { class: 'tabs', role: 'tablist', 'aria-label': '登录方式' }, tabPw, tabCk);
  window.wireTablist?.(loginTablist, [tabPw, tabCk], (i) => selectTab(i === 0));

  const ehPane = h('div', { id: 'panel-site-eh', role: 'tabpanel', 'aria-labelledby': 'tab-site-eh', tabindex: 0, hidden: siteTab !== 'eh' },
    statusBox, accountActions,
    h('hr', { class: 'panel-divider' }),
    h('h3', { class: 'panel-subhead' }, '登录 E-Hentai / ExHentai'),
    h('div', { class: 'tab-group login-tab-group' },
      h('div', { class: 'tab-strip-bar login-controls' }, loginTablist, webLogin),
      h('div', { class: 'tab-surface login-tab-surface' }, pwForm, ckForm, loginMsg)));
  const nhPane = h('div', { id: 'panel-site-nh', role: 'tabpanel', 'aria-labelledby': 'tab-site-nh', tabindex: 0, hidden: siteTab !== 'nh' },
    nhStatusBox, nhActions,
    h('hr', { class: 'panel-divider' }),
    h('h3', { class: 'panel-subhead' }, '登录 Nhentai'),
    nhForm, nhLoginMsg);
  const jmPane = h('div', { id: 'panel-site-jm', role: 'tabpanel', 'aria-labelledby': 'tab-site-jm', tabindex: 0, hidden: siteTab !== 'jm' },
    jmStatusBox, jmActions,
    h('hr', { class: 'panel-divider' }),
    h('h3', { class: 'panel-subhead' }, '登录 18comic (JM)'),
    jmForm, jmLoginMsg,
    h('hr', { class: 'panel-divider' }),
    h('h3', { class: 'panel-subhead' }, '线路与 CDN 设置'),
    jmDomainForm);

  const selectSiteTab = (target) => {
    const changed = siteTab !== target;
    siteTab = target;
    tabSiteEh.setAttribute('aria-selected', String(target === 'eh'));
    tabSiteNh.setAttribute('aria-selected', String(target === 'nh'));
    tabSiteJm.setAttribute('aria-selected', String(target === 'jm'));
    tabSiteEh.tabIndex = target === 'eh' ? 0 : -1;
    tabSiteNh.tabIndex = target === 'nh' ? 0 : -1;
    tabSiteJm.tabIndex = target === 'jm' ? 0 : -1;
    ehPane.hidden = target !== 'eh';
    nhPane.hidden = target !== 'nh';
    jmPane.hidden = target !== 'jm';
    if (changed) {
      const activePane = target === 'jm' ? jmPane : target === 'eh' ? ehPane : nhPane;
      window.fadeThroughTabPanel?.(activePane);
      const activeTab = target === 'jm' ? tabSiteJm : target === 'eh' ? tabSiteEh : tabSiteNh;
      window.animateConnectedButtonGroup?.(activeTab.closest('.tabs'), activeTab);
    }
  };
  tabSiteEh.addEventListener('click', () => selectSiteTab('eh'));
  tabSiteNh.addEventListener('click', () => selectSiteTab('nh'));
  tabSiteJm.addEventListener('click', () => selectSiteTab('jm'));

  const siteTablist = h('div', { class: 'tabs', role: 'tablist', 'aria-label': '站点账号切换' }, tabSiteEh, tabSiteNh, tabSiteJm);
  window.wireTablist?.(siteTablist, [tabSiteEh, tabSiteNh, tabSiteJm], (i) => selectSiteTab(['eh', 'nh', 'jm'][i]));

  const accountPanel = h('section', { class: 'panel', id: 'accountSettings' },
    h('h2', {}, '站点账号'),
    h('div', { class: 'tab-group account-tab-group' },
      h('div', { class: 'account-card-tabs tab-strip-bar' }, siteTablist),
      h('div', { class: 'tab-surface account-tab-surface' }, ehPane, nhPane, jmPane)));

  // --- site settings (default site)
  const defSite = h('select', { id: 'defSite' },
    h('option', { value: 'eh', selected: settings.defaultSite === 'eh' }, 'E-Hentai'),
    h('option', { value: 'ex', selected: settings.defaultSite === 'ex' }, 'ExHentai'),
    h('option', { value: 'nh', selected: settings.defaultSite === 'nh' }, 'nhentai'),
    h('option', { value: 'jm', selected: settings.defaultSite === 'jm' }, '18comic (JM)'),
    h('option', { value: 'ht', selected: settings.defaultSite === 'ht' }, 'Hitomi.la'));
  const siteForm = h('form', { class: 'form' },
    h('label', { for: 'defSite' }, '默认站点', defSite),
    h('div', { class: 'row' }, h('button', { class: 'primary', type: 'submit' }, '保存设置')));
  siteForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    try {
      settings = await api('/admin/settings', { method: 'POST', body: { defaultSite: defSite.value }, withSite: false });
      toast('设置已保存');
      serverDefaultSite = settings.defaultSite;
      updateSiteButtons(serverDefaultSite);
    } catch (e) { toast('保存失败：' + e.message); }
  });
  const siteSettingsPanel = h('section', { class: 'panel', id: 'siteSettings' }, h('h2', {}, '站点设置'), siteForm);

  // --- network settings (HTTP proxy)
  const proxy = h('input', { id: 'proxy', value: settings.proxy, placeholder: 'http://127.0.0.1:10808' });
  const networkForm = h('form', { class: 'form' },
    h('label', { for: 'proxy' }, 'HTTP 代理（留空为直连）', proxy),
    h('div', { class: 'row' }, h('button', { class: 'primary', type: 'submit' }, '保存设置')));
  networkForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    try {
      settings = await api('/admin/settings', { method: 'POST', body: { proxy: proxy.value }, withSite: false });
      toast('设置已保存');
      resetStatus();
    } catch (e) { toast('保存失败：' + e.message); }
  });
  const networkSettingsPanel = h('section', { class: 'panel', id: 'networkSettings' }, h('h2', {}, '网络设置'), networkForm);

  const categories = [
    {
      id: 'general',
      label: '常规',
      icon: 'tune',
      items: [
        { label: '外观', icon: 'palette', panel: appearanceSettingsPanel() },
        { label: '界面语言', icon: 'translate', panel: languageSettingsPanel() },
        { label: '窗口与托盘', icon: 'desktop_windows', panel: desktopWindowPanel(settings) },
      ],
    },
    {
      id: 'site',
      label: '站点',
      icon: 'public',
      items: [
        { label: '站点账号', icon: 'badge', panel: accountPanel },
        { label: '站点设置', icon: 'language', panel: siteSettingsPanel },
        { label: '阅读设置', icon: 'menu_book', panel: readerSettingsPanel() },
        { label: '历史设置', icon: 'history', panel: historySettingsPanel() },
        { label: '我的标签', icon: 'label', panel: myTags.element },
        { label: '标签词库', icon: 'library_books', panel: dictionary },
      ],
    },
    {
      id: 'network',
      label: '网络与存储',
      icon: 'hub',
      items: [
        { label: '图片缓存', icon: 'storage', panel: cacheSettingsPanel() },
        { label: '网络设置', icon: 'lan', panel: networkSettingsPanel },
        { label: '下载设置', icon: 'download', panel: downloadSettingsPanel() },
        { label: '远程访问', icon: 'devices', panel: remoteAccessPanel() },
        { label: 'SSL 设置', icon: 'lock', panel: sslSettingsPanel() },
      ],
    },
    {
      id: 'security',
      label: '账号与安全',
      icon: 'admin_panel_settings',
      items: [
        { label: '修改密码', icon: 'password', panel: accountPasswordPanel(true, settings.adminUsername) },
        { label: '登录会话', icon: 'key', panel: sessionsPanel() },
        { label: '用户管理', icon: 'group', panel: userManagementPanel() },
      ],
    },
  ];

  const deepLinkMap = {
    downloads: { category: 'network', panelId: 'downloadSettings' },
    tags: { category: 'site', panelId: 'myTagsSettings' },
    ssl: { category: 'network', panelId: 'sslSettings' },
  };
  const initialCategory = deepLinkMap[section]?.category
    || (categories.some((c) => c.id === section) ? section : null);

  const hubView = h('section', { class: 'admin-hub', hidden: Boolean(initialCategory) },
    h('h1', { class: 'admin-hub-title' }, '设置'));
  const hubGrid = h('div', { class: 'admin-hub-grid' });
  hubView.append(hubGrid);

  const detailContainer = h('div', { class: 'admin-detail-host', hidden: !initialCategory });
  const panes = new Map();
  const collapsibles = new Map();

  const showHub = ({ animate = true } = {}) => {
    detailContainer.hidden = true;
    panes.forEach((pane) => { pane.hidden = true; });
    hubView.hidden = false;
    if (animate) window.fadeThroughTabPanel?.(hubView);
    window.scrollTo({ top: 0, behavior: 'instant' });
  };

  const openCategory = (id, { animate = true } = {}) => {
    const pane = panes.get(id);
    if (!pane) return;
    hubView.hidden = true;
    detailContainer.hidden = false;
    panes.forEach((el, key) => { el.hidden = key !== id; });
    collapsibles.get(id)?.expandAll();
    if (animate) window.fadeThroughTabPanel?.(pane);
    window.scrollTo({ top: 0, behavior: 'instant' });
  };

  for (const cat of categories) {
    const activeItems = cat.items.filter((item) => Boolean(item.panel));
    const itemIcons = {};
    const panels = activeItems.map((item) => {
      item.panel.dataset.icon = item.icon;
      if (item.panel.id) itemIcons[item.panel.id] = item.icon;
      return item.panel;
    });

    const hubCard = h('button', {
      type: 'button',
      class: 'admin-hub-card',
      onclick: () => openCategory(cat.id),
    },
    h('div', { class: 'admin-hub-card-head' },
      h('span', { class: 'admin-hub-icon-wrap', 'aria-hidden': 'true' },
        h('span', {
          class: 'admin-hub-icon',
          style: `--item-icon: url('icons/${cat.icon}.svg')`,
        })),
      h('span', { class: 'admin-hub-card-title' }, cat.label),
      h('span', { class: 'admin-hub-arrow', 'aria-hidden': 'true' })));
    hubGrid.append(hubCard);

    const toolbarActions = h('div', { class: 'admin-detail-actions' });
    const backBtn = h('button', {
      type: 'button',
      class: 'm3-text-btn admin-back-btn',
      onclick: () => showHub(),
    },
    h('span', {
      class: 'admin-back-icon',
      style: `--item-icon: url('icons/arrow_back.svg')`,
      'aria-hidden': 'true',
    }),
    h('span', {}, '返回设置'));

    const detailHead = h('div', { class: 'admin-detail-bar' },
      backBtn,
      h('div', { class: 'admin-detail-title-wrap' },
        h('span', {
          class: 'admin-detail-cat-icon',
          style: `--item-icon: url('icons/${cat.icon}.svg')`,
          'aria-hidden': 'true',
        }),
        h('h1', { class: 'admin-category-heading' }, cat.label)),
      toolbarActions);

    const pane = h('div', {
      class: 'admin-category-pane',
      id: `admin-pane-${cat.id}`,
      hidden: cat.id !== initialCategory,
    }, detailHead, ...panels);

    collapsibles.set(cat.id, enhanceAdminCollapsibleCards(pane, {
      defaultCollapsed: false,
      icons: itemIcons,
      toolbarSlot: toolbarActions,
    }));
    panes.set(cat.id, pane);
    detailContainer.append(pane);
  }

  const adminContent = h('div', { class: 'admin-content' }, hubView, detailContainer);
  $main.replaceChildren(adminContent);

  if (initialCategory) {
    openCategory(initialCategory, { animate: false });
    if (deepLinkMap[section]?.panelId) {
      const targetId = deepLinkMap[section].panelId;
      collapsibles.get(initialCategory)?.expandById(targetId);
      document.getElementById(targetId)?.scrollIntoView();
    }
  }
  renderStatus();
  renderNhStatus();
  renderJmStatus();
}

// ---------- router ----------

let serverDefaultSite = 'eh';

async function openApp(session, beforeEnter) {
  const version = routeVersion;
  const settings = await api('/preferences', { withSite: false });
  if (version !== routeVersion) return;
  appAdmin = session.admin === true;
  appUsername = settings.username || session.username || (appAdmin ? 'admin' : '');
  allowedSites = Array.isArray(settings.allowedSites) && settings.allowedSites.length
    ? settings.allowedSites
    : ['eh', 'ex', 'nh', 'jm', 'ht'];
  serverDefaultSite = allowedSites.includes(settings.defaultSite) ? settings.defaultSite : allowedSites[0];
  if (state.site && !allowedSites.includes(state.site)) {
    state.site = null;
    localStorage.removeItem('site');
  }
  appearance.setPreference(settings.theme, true);
  if (settings.language) i18n.setLanguage(settings.language, true);
  if (appAdmin && settings.setupStep && settings.setupStep !== 'done') {
    return showSetup(settings.setupStep, await api('/admin/settings', { withSite: false }));
  }
  if (beforeEnter) {
    await beforeEnter();
    if (version !== routeVersion) return;
  }
  appAuthed = true;
  document.querySelector('[data-nav="downloads"]').hidden = !appAdmin;
  document.querySelector('[data-nav="admin"]').textContent = appAdmin ? '管理' : '账号';
  document.getElementById('topbar').hidden = false;
  syncTopbarOffset();
  updateSiteButtons(serverDefaultSite);
  void migrateHistory().catch(() => {});
  void api('/tags/dictionary', { withSite: false }).then(() => {
    void searchTokens.refresh();
    if (document.activeElement === searchInput) refreshSearchSuggestions();
  }).catch(() => {});
}

async function viewRandom(opts = {}) {
  if (currentSite() !== 'nh') return viewList(new URLSearchParams({ type: 'home' }));
  setDrawer(false);
  closeReaderLayer(false);
  closeGalleryLayer(true);
  const created = createViewLayer('gallery', Boolean(opts.noEnterAnim));
  $layerHost.append(created.el);
  galleryLayer = {
    ...created,
    site: 'nh',
    gid: '',
    token: '',
    hash: '#/random',
    p: 0,
    openedFromBase: Boolean(baseRoute),
    updateProgress: null,
  };
  syncOverlayBodyState();
  const version = ++galleryVersion;
  const targetLayer = galleryLayer;
  const backHash = baseRoute?.hash || galleryOrigin?.hash || '#/list?type=home';
  const back = backIcon(backHash, '返回', (event) => {
    if (event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    if (targetLayer.openedFromBase && baseRoute && history.length > 1) {
      event.preventDefault();
      history.back();
    }
  });
  targetLayer.bar.replaceChildren(back);
  targetLayer.contentEl.replaceChildren(loading());
  try {
    const data = await api('/random');
    if (version !== galleryVersion || galleryLayer !== targetLayer) return;
    location.replace(`#/g/${data.gid}/${data.token}`);
  } catch (e) {
    if (version === galleryVersion && galleryLayer === targetLayer) {
      targetLayer.contentEl.replaceChildren(errorBox(e, () => viewRandom({ noEnterAnim: true })));
    }
  }
}

function normalizeHash(raw) {
  if (!raw || raw === '#' || raw === '#/') return '#/list?type=home';
  const body = raw.startsWith('#') ? raw.slice(1) : raw;
  const [path, qs] = body.split('?');
  if (!qs) return '#' + path;
  const sp = new URLSearchParams(qs);
  sp.sort();
  const canonical = sp.toString();
  return canonical ? `#${path}?${canonical}` : '#' + path;
}

function navKeyFor(parts, params) {
  return parts[0] === 'random' ? 'watched'
    : parts[0] === 'list' ? (params.get('type') || 'home') : parts[0] === 'tags' ? 'admin' : parts[0] || 'home';
}

function setActiveNav(navKey, animate = true) {
  document.querySelectorAll('[data-nav]').forEach((a) => a.classList.toggle('active', a.dataset.nav === navKey));
  document.querySelector('.topbar .brand')?.classList.toggle('is-home', navKey === 'home' || navKey === 'tag');
  syncNavIndicator(animate);
}

async function route(opts = {}) {
  if (!appAuthed) return;
  closeSearchSuggestions();
  closeActiveM3Menu(false);
  const noEnter = Boolean(opts.noEnterAnim || suppressNextEnterAnim);
  suppressNextEnterAnim = false;
  const { path, params } = parseHash();
  const parts = path.split('/').filter(Boolean);
  const site = currentSite();
  const destHash = normalizeHash(location.hash);
  if (!appAdmin && (['downloads', 'tags'].includes(parts[0])
    || (parts[0] === 'list' && params.get('type') === 'watched' && ['eh', 'ex'].includes(site)))) {
    return go('/list?type=home');
  }

  if (parts[0] === 'local-read' && parts.length >= 2) {
    if (!appAdmin) return go('/list?type=home');
    setActiveNav(baseRoute?.navKey || 'downloads', false);
    return viewReader(parts[1], params.get('chapter') || 'local', params, {
      fromGallery: /^#\/local\//.test(opts.previousHash || ''),
      noEnterAnim: noEnter,
      isLocalRoute: true,
    });
  }

  if (parts[0] === 'local' && parts.length >= 2) {
    if (!appAdmin) return go('/list?type=home');
    closeReaderLayer(false);
    setActiveNav(baseRoute?.navKey || 'downloads', false);
    if (document.activeElement === searchInput) searchInput.blur();
    if (!opts.forceBase && galleryLayer && galleryLayer.site === 'local' && galleryLayer.gid === parts[1]) {
      syncOverlayBodyState();
      galleryLayer.scrollEl.focus({ preventScroll: true });
      return;
    }
    return viewLocalGallery(parts[1], {
      fromBase: !galleryRoute.test(opts.previousHash || ''),
      noEnterAnim: noEnter,
    });
  }

  if (parts[0] === 'read' && parts.length >= 3) {
    setActiveNav(baseRoute?.navKey || '', false);
    return viewReader(parts[1], parts[2], params, {
      fromGallery: /^#\/g\//.test(opts.previousHash || ''),
      noEnterAnim: noEnter,
    });
  }

  if (parts[0] === 'random' && site === 'nh') {
    setActiveNav('watched', false);
    if (document.activeElement === searchInput) searchInput.blur();
    return viewRandom({ noEnterAnim: noEnter });
  }

  if (parts[0] === 'g' && parts.length >= 3) {
    closeReaderLayer(false);
    setActiveNav(baseRoute?.navKey || '', false);
    if (document.activeElement === searchInput) searchInput.blur();
    const p = Math.max(0, Number(params.get('p')) || 0);
    if (!opts.forceBase && galleryLayer && galleryLayer.site === site && galleryLayer.gid === parts[1] && galleryLayer.token === parts[2] && galleryLayer.p === p) {
      syncOverlayBodyState();
      galleryLayer.scrollEl.focus({ preventScroll: true });
      return;
    }
    const fromBase = !galleryRoute.test(opts.previousHash || '')
      || Boolean(opts.previousHash === '#/random' && baseRoute);
    return viewGallery(parts[1], parts[2], params, {
      fromBase,
      noEnterAnim: noEnter || opts.previousHash === '#/random',
    });
  }

  if (!opts.forceBase && baseRoute && baseRoute.site === site && baseRoute.hash === destHash) {
    if (galleryLayer || readerLayer) {
      closeReaderLayer(false);
      closeGalleryLayer(false);
      setActiveNav(baseRoute.navKey, true);
      if (openFiltersOnList) {
        const panel = document.getElementById('searchFilters');
        if (panel) setSearchFiltersOpen(true);
        openFiltersOnList = false;
      }
      if (!document.body.classList.contains('mobile-nav-open')) $main.focus({ preventScroll: true });
    }
    return;
  }

  clearListObserver();
  clearOverlayStack(true);
  ++routeVersion;
  $main.classList.toggle('no-enter-anim', noEnter);
  setSearchFiltersOpen(false);
  filterToggle.removeAttribute('aria-controls');
  filterToggle.removeAttribute('data-active');
  const navKey = navKeyFor(parts, params);
  setActiveNav(navKey, true);
  baseRoute = { hash: destHash, site, navKey };
  window.scrollTo(0, 0);

  if (parts[0] === 'random') return viewRandom();
  if (parts[0] === 'list') return viewList(params);
  if (parts[0] === 'paste') {
    const entries = pasteEntries(destHash);
    return entries ? viewPaste(entries) : go('/list?type=home');
  }
  if (parts[0] === 'history') return viewHistory();
  if (parts[0] === 'downloads') return viewDownloads();
  if (parts[0] === 'tags') return viewAdmin(routeVersion, 'tags', opts);
  if (parts[0] === 'search-guide') return viewSearchGuide();
  if (parts[0] === 'about') return viewAbout();
  if (parts[0] === 'admin') {
    return appAdmin ? viewAdmin(routeVersion, params.get('section'), opts) : viewUserAccount();
  }
  return viewList(new URLSearchParams({ type: 'home' }));
}

document.getElementById('searchForm').addEventListener('submit', (ev) => {
  ev.preventDefault();
  const q = searchTokens.value().trim();
  if (q) saveSearchHistory(q);
  closeSearchSuggestions();
  if (searchForm.contains(document.activeElement)) document.activeElement.blur();
  window.syncEhSearchUi?.();
  const current = parseHash();
  const query = new URLSearchParams({ type: 'home' });
  let filterSource = current.path === '/list' ? current.params : null;
  if (!filterSource && baseRoute?.hash.startsWith('#/list?')) {
    filterSource = new URLSearchParams(baseRoute.hash.split('?')[1] || '');
  }
  if (filterSource) {
    for (const key of FILTER_KEYS) if (filterSource.has(key)) query.set(key, filterSource.get(key));
  }
  if (currentSite() === 'ht' && q) {
    const extracted = extractHtLanguageTokens(q);
    if (extracted.lang) {
      query.set('lang', extracted.lang);
      if (extracted.cleaned) query.set('search', extracted.cleaned);
      searchTokens.set(extracted.cleaned);
    } else {
      if (extracted.hasExplicitLangOp) query.delete('lang');
      query.set('search', q);
    }
  } else if (q) {
    query.set('search', q);
  }
  const destination = '/list?' + query;
  const destFull = '#' + destination;
  if (location.hash === destFull) {
    if (searchDirty || galleryLayer || readerLayer) route({ forceBase: true });
    return;
  }
  searchNavigation = destFull;
  go(destination);
});

const searchInput = document.getElementById('searchInput');
const searchTokens = bindSearchTokens(searchInput, document.getElementById('searchTokens'), () => currentSite());
const { close: closeSearchSuggestions, refresh: refreshSearchSuggestions } = attachTagSuggestions(
  searchInput,
  document.getElementById('searchSuggestions'),
  'search',
  searchTokens.select,
  {
    isEmpty: () => !searchTokens.value().trim(),
    getSite: () => currentSite(),
    beforeHistoryFetch: () => pendingSearchSave,
    onHistorySelect: (query) => {
      if (pasteEntries(query)) return openPaste(query);
      searchTokens.set(query);
      searchDirty = true;
      window.syncEhSearchUi?.();
      document.getElementById('searchForm').requestSubmit();
    },
  },
);
searchInput.addEventListener('input', () => { searchDirty = true; });
window.clearEhSearch = () => {
  searchDirty = true;
  searchTokens.set('');
  window.syncEhSearchUi?.();
  searchInput.focus({ preventScroll: true });
  refreshSearchSuggestions();
};
window.refreshEhSearchSuggestions = () => refreshSearchSuggestions();

const mobileLayout = matchMedia('(max-width: 640px)');
const navToggle = document.getElementById('navToggle');
const navBackdrop = document.getElementById('navBackdrop');
const navArea = document.getElementById('primaryNavigation');
const searchForm = document.getElementById('searchForm');
const layoutToggle = document.getElementById('layoutToggle');

function syncLayout() {
  const isList = state.galleryLayout === 'list';
  document.getElementById('galleryResults')?.classList.toggle('as-list', isList);
  layoutToggle.dataset.layout = state.galleryLayout;
  layoutToggle.title = isList ? '当前为列表，切换到卡片' : '当前为卡片，切换到列表';
  layoutToggle.setAttribute('aria-label', layoutToggle.title);
}

function placeLayoutToggle() {
  if (mobileLayout.matches) document.getElementById('navControls').append(layoutToggle);
  else searchForm.insertBefore(layoutToggle, document.getElementById('searchSuggestions'));
}

layoutToggle.addEventListener('click', () => {
  state.galleryLayout = state.galleryLayout === 'list' ? 'cards' : 'list';
  localStorage.setItem('galleryLayout', state.galleryLayout);
  syncLayout();
});
syncLayout();
placeLayoutToggle();
const filterToggle = document.getElementById('filterToggle');
let openFiltersOnList = false;

function setSearchFiltersOpen(open) {
  const panel = document.getElementById('searchFilters');
  if (panel) panel.hidden = !open;
  filterToggle.setAttribute('aria-expanded', String(open && !!panel));
}

filterToggle.addEventListener('click', () => {
  closeSearchSuggestions();
  const panel = document.getElementById('searchFilters');
  if ((galleryLayer || readerLayer) && baseRoute && panel) {
    openFiltersOnList = true;
    go(baseRoute.hash.slice(1));
    return;
  }
  if (panel) {
    setSearchFiltersOpen(panel.hidden);
    return;
  }
  const query = new URLSearchParams({ type: 'home' });
  const search = searchTokens.value().trim();
  if (search) query.set('search', search);
  openFiltersOnList = true;
  go('/list?' + query);
});

function setDrawer(open, focus = false) {
  const expanded = open && mobileLayout.matches;
  const restoreFocus = !expanded && focus && mobileLayout.matches;
  if (restoreFocus) navToggle.focus({ preventScroll: true });
  navToggle.setAttribute('aria-expanded', String(expanded));
  navToggle.setAttribute('aria-label', expanded ? '折叠导航' : '展开导航');
  document.body.classList.toggle('mobile-nav-open', expanded);
  navArea.inert = mobileLayout.matches && !expanded;
  searchForm.inert = expanded;
  syncLayerInert();
  if (expanded) requestAnimationFrame(() => syncNavIndicator(false));
  if (expanded && focus) (navArea.querySelector('.active') || navArea.querySelector('a')).focus({ preventScroll: true });
}

navToggle.addEventListener('click', () => setDrawer(navToggle.getAttribute('aria-expanded') !== 'true', true));
navBackdrop.addEventListener('click', () => setDrawer(false, true));
navArea.addEventListener('click', (event) => {
  if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.button !== 0) return;
  const link = event.target.closest('a[data-nav]');
  if (!link) return;
  const navKey = link.dataset.nav;
  const site = currentSite();
  if (navKey === 'watched' && site === 'nh' && location.hash === '#/random') {
    event.preventDefault();
    if (mobileLayout.matches) setDrawer(false, false);
    void viewRandom();
    return;
  }
  const isSameActiveBase = !galleryLayer && !readerLayer
    && baseRoute && baseRoute.site === site && baseRoute.navKey === navKey;
  if (isSameActiveBase) {
    const destHash = normalizeHash(link.getAttribute('href') || '');
    const keepCurrentHome = navKey === 'home' && baseRoute.hash === destHash;
    const keepCurrentTab = navKey !== 'home' && !(navKey === 'watched' && site === 'nh');
    if (keepCurrentHome || keepCurrentTab) {
      event.preventDefault();
      if (mobileLayout.matches) setDrawer(false, false);
      return;
    }
  }
  if (mobileLayout.matches) setDrawer(false, false);
});
document.addEventListener('keydown', (event) => {
  if (event.key === 'Escape' && navToggle.getAttribute('aria-expanded') === 'true') setDrawer(false, true);
});
mobileLayout.addEventListener('change', () => { setDrawer(false); placeLayoutToggle(); });
setDrawer(false);

async function checkSession() {
  if (!appAuthed || document.hidden) return;
  try {
    const res = await fetch('/api/session', { cache: 'no-store' });
    if (res.ok && !(await res.json()).authed && appAuthed) showGate();
  } catch { /* A disconnected device can retry when it comes back online. */ }
}
setInterval(checkSession, 15_000);
document.addEventListener('visibilitychange', checkSession);

document.querySelectorAll('.site-switch button').forEach((b) => b.addEventListener('click', async () => {
  const prev = currentSite();
  const next = b.dataset.site;
  if (prev === next || !allowedSites.includes(next)) return;
  const seq = ++siteSwitchSeq;
  const group = b.closest('.site-switch');
  const existingFilters = document.getElementById('searchFilters');
  const wasFiltersOpen = Boolean(existingFilters && !existingFilters.hidden);
  const { path, params } = parseHash();
  const baseParsed = baseRoute ? (() => {
    const [bp, bqs] = baseRoute.hash.slice(1).split('?');
    return { path: bp, params: new URLSearchParams(bqs || '') };
  })() : null;
  const rawSearch = searchTokens.value().trim()
    || params.get('search') || params.get('tag')
    || baseParsed?.params.get('search') || baseParsed?.params.get('tag') || '';
  const rawCountries = prev === 'nh'
    ? (() => {
      const fromUrl = params.get('countries') || baseParsed?.params.get('countries') || '';
      if (fromUrl) return fromUrl;
      if (existingFilters) {
        const pressed = NH_COUNTRIES.map(([k]) => k)
          .filter((k) => existingFilters.querySelector(`.country-chip.l-${k}[aria-pressed="true"]`));
        if (pressed.length && pressed.length < NH_COUNTRIES.length) return pressed.join(',');
      }
      return '';
    })()
    : prev === 'ht'
      ? ({ chinese: 'cn', japanese: 'jp', english: 'us' })[params.get('lang') || baseParsed?.params.get('lang') || ''] || ''
      : '';
  const sameEhFamily = (prev === 'eh' || prev === 'ex') && (next === 'eh' || next === 'ex');

  let mappedSearch = rawSearch;
  let mappedCountries = '';
  let mappedLang = '';
  let mapNotice = '';
  if (!sameEhFamily && (rawSearch || rawCountries)) {
    try {
      const qs = new URLSearchParams({ from: prev, site: next, q: rawSearch });
      if (rawCountries) qs.set('countries', rawCountries);
      const res = await api('/tags/map?' + qs, { withSite: false });
      mappedSearch = (res.query || '').trim();
      mappedCountries = (res.countries || '').trim();
      mappedLang = (res.lang || '').trim();
      if (res.dropped?.length) mapNotice = '已自动映射搜索标签，并忽略不兼容条件';
      else if (res.mapped) mapNotice = '已自动映射搜索标签';
    } catch { /* fall back to rawSearch */ }
  }
  if (seq !== siteSwitchSeq) return;

  const applySwitch = () => {
    state.site = next;
    localStorage.setItem('site', state.site);
    updateSiteButtons(serverDefaultSite);
    window.animateConnectedButtonGroup?.(group, b);
    const cur = parseHash();
    const crossEngine = (prev === 'nh') !== (next === 'nh')
      || (prev === 'jm') !== (next === 'jm')
      || (prev === 'ht') !== (next === 'ht');
    const syncListFilters = (keep) => {
      const curFilters = document.getElementById('searchFilters');
      if (curFilters) {
        const fresh = searchFilters(keep);
        fresh.hidden = !wasFiltersOpen;
        curFilters.replaceWith(fresh);
        filterToggle.setAttribute('aria-controls', fresh.id);
        filterToggle.setAttribute('aria-expanded', String(wasFiltersOpen));
        filterToggle.toggleAttribute('data-active', FILTER_KEYS.some((k) => keep.has(k)));
      }
    };
    const resolveListType = (origType) => (
      ((next === 'nh' || next === 'ht') && origType === 'watched')
      || ((mappedSearch || mappedCountries || mappedLang) && (origType === 'popular' || (next === 'jm' && origType === 'watched')))
    ) ? 'home' : origType;
    if (crossEngine && (cur.path.startsWith('/g/') || cur.path.startsWith('/read/') || cur.path === '/random')) {
      clearOverlayStack(true);
      baseRoute = null;
      const origType = baseParsed?.path === '/list' ? (baseParsed.params.get('type') || 'home') : 'home';
      const targetType = resolveListType(origType);
      const keep = new URLSearchParams({ type: targetType });
      if (mappedSearch) keep.set('search', mappedSearch);
      if (next === 'nh' && mappedCountries) keep.set('countries', mappedCountries);
      if (next === 'ht' && mappedLang) keep.set('lang', mappedLang);
      if (mapNotice) toast(mapNotice);
      const dest = '/list?' + keep;
      suppressNextEnterAnim = true;
      if (location.hash !== '#' + dest) go(dest);
      else route({ forceBase: true, noEnterAnim: true });
      return;
    }
    if (cur.path === '/list' || cur.path === '/') {
      const origType = cur.params.get('type') || 'home';
      const targetType = resolveListType(origType);
      const keep = new URLSearchParams({ type: targetType });
      if (!crossEngine) {
        for (const key of FILTER_KEYS) if (cur.params.has(key)) keep.set(key, cur.params.get(key));
      }
      if (mappedSearch) keep.set('search', mappedSearch);
      if (next === 'nh' && mappedCountries) keep.set('countries', mappedCountries);
      if (next === 'ht' && mappedLang) keep.set('lang', mappedLang);
      syncListFilters(keep);
      openFiltersOnList = wasFiltersOpen;
      if (mapNotice) toast(mapNotice);
      const dest = '/list?' + keep;
      suppressNextEnterAnim = true;
      if (location.hash !== '#' + dest) {
        baseRoute = null;
        go(dest);
      } else {
        route({ forceBase: true, noEnterAnim: true });
      }
      return;
    }
    if (!crossEngine && (cur.path.startsWith('/g/') || cur.path.startsWith('/read/'))) {
      const prevBaseHash = baseRoute?.hash;
      baseRoute = null;
      if (prevBaseHash) galleryOrigin = { hash: prevBaseHash, y: 0 };
      if (rawSearch || rawCountries) searchTokens.set(mappedSearch);
      if (mapNotice) toast(mapNotice);
      suppressNextEnterAnim = true;
      route({ forceBase: true, noEnterAnim: true });
      return;
    }
    if (rawSearch || rawCountries) searchTokens.set(mappedSearch);
    if (mapNotice) toast(mapNotice);
    openFiltersOnList = wasFiltersOpen;
    const currentNormalized = normalizeHash(location.hash);
    const sameBaseMounted = Boolean(!galleryLayer && !readerLayer && baseRoute && baseRoute.hash === currentNormalized);
    if (sameBaseMounted && (cur.path === '/admin' || cur.path === '/tags') && $main.querySelector('.admin-content')) {
      baseRoute.site = next;
      const targetTabId = next === 'jm' ? 'tab-site-jm' : next === 'nh' ? 'tab-site-nh' : 'tab-site-eh';
      const targetTab = document.getElementById(targetTabId);
      if (targetTab && targetTab.getAttribute('aria-selected') !== 'true') targetTab.click();
      return;
    }
    if (sameBaseMounted && ['/downloads', '/history', '/about', '/search-guide'].includes(cur.path)) {
      baseRoute.site = next;
      return;
    }
    suppressNextEnterAnim = true;
    route({ forceBase: true, noEnterAnim: true, keepContent: true });
  };
  void appearance.transitionTheme(b, applySwitch, () => clearSiteCache(prev));
}));

window.addEventListener('hashchange', async (event) => {
  if (!appAuthed) return;
  const previous = event.oldURL ? new URL(event.oldURL).hash : '';
  const destination = location.hash || '#/';
  if (galleryRoute.test(destination)) {
    const prevOrigin = previous && previous !== '#/random' ? previous : (baseRoute?.hash || '#/');
    galleryOrigin = history.state?.ehGalleryOrigin || (galleryRoute.test(previous) ? galleryOrigin : { hash: prevOrigin, y: window.scrollY });
    if (galleryOrigin && !history.state?.ehGalleryOrigin) history.replaceState({ ...history.state, ehGalleryOrigin: galleryOrigin }, '');
  } else galleryOrigin = undefined;
  const scroll = returnScroll?.hash === destination ? returnScroll.y : 0;
  returnScroll = undefined;
  const continueSearch = searchNavigation === destination && document.activeElement === searchInput;
  const revealedBase = Boolean(baseRoute && baseRoute.site === currentSite() && baseRoute.hash === normalizeHash(destination) && (galleryLayer || readerLayer));
  const rendered = route({ previousHash: previous });
  if (continueSearch) refreshSearchSuggestions();
  else if (!revealedBase && !galleryLayer && !readerLayer && !document.body.classList.contains('mobile-nav-open')) $main.focus({ preventScroll: true });
  await rendered;
  if (!revealedBase && scroll && location.hash === destination) window.scrollTo(0, scroll);
});

function showVersionWarning(lastVersion) {
  return new Promise((resolve) => {
    const dlg = document.createElement('dialog');
    dlg.className = 'panel m3-dialog version-warning-dialog';
    dlg.setAttribute('aria-modal', 'true');

    const title = h('h2', { class: 'm3-dialog-title' }, '版本兼容性警告');
    const body = h('p', { class: 'm3-dialog-body' },
      `该数据库曾通过 ${lastVersion} 版本的 Eh web 打开，强制继续可能会导致功能缺失或数据库错误，建议您下载最新版本`);
    const exitBtn = h('button', { type: 'button', class: 'primary version-exit-btn' }, '退出软件');
    const continueBtn = h('button', { type: 'button', class: 'version-continue-btn' }, '无视风险，继续访问');
    const actions = h('div', { class: 'version-warning-actions' }, exitBtn, continueBtn);
    dlg.append(title, body, actions);

    dlg.addEventListener('cancel', (ev) => ev.preventDefault());
    exitBtn.addEventListener('click', () => {
      if (typeof window.ipc?.postMessage === 'function') {
        window.ipc.postMessage('exit-app');
      } else {
        window.close();
        body.textContent = '请关闭当前浏览器标签页或停止本地服务以退出软件。';
        exitBtn.disabled = true;
      }
    });
    continueBtn.addEventListener('click', async () => {
      continueBtn.disabled = true;
      try { await api('/session/version-ack', { method: 'POST', body: {}, withSite: false }); } catch { /* ignore */ }
      if (dlg.open) dlg.close();
      dlg.remove();
      resolve();
    });

    document.body.append(dlg);
    dlg.showModal();
    exitBtn.focus();
  });
}

(async function init() {
  watchWebRevision();
  if (/^\/[0-9a-f]{32}$/.test(location.pathname)) {
    return viewSharedGallery(location.pathname.slice(1));
  }
  try {
    const session = await api('/session', { withSite: false });
    if (session.versionWarning) {
      await showVersionWarning(session.versionWarning);
    }
    if (!session.authed) return showGate();
    await openApp(session);
    route();
  } catch (e) {
    if (!routeVersion) $main.replaceChildren(errorBox(e, init));
  }
})();
