'use strict';
/* Unified Discovery (For You + Progressive Streaming Search) Frontend Module:
 * - Default Home (`#/` / `#/for-you`) shows personalized Recommendations with 2-tab switch (推荐 / 搜索)
 * - Progressive Streaming Search via SSE (`/api/search/stream/:id`) + automatic polling fallback
 * - 3-Zone Position Stability: visible & scrolled-past cards NEVER jump on background updates;
 *   merges & metadata updates apply in-place; higher-ranked arrivals trigger a non-intrusive pill
 * - Unified 6-Field Work Card (Thumbnail, Title, Source icon+name, UCM Category pill, Rating, Pages)
 *   for both desktop grid and compact list layout, zero debug/score jargon
 * - Original EH-style category color pills (`.cat.c-*` + `.m3-filter-chip`) for unified UCM filtering
 * - Recommendation Schedule, User Preferences, and Search/Ranking Settings panels for Management UI
 */

const UCM_CATEGORIES = [
  { id: 'doujinshi', label: 'Doujinshi', zhLabel: '同人志', cssClass: 'c-doujinshi' },
  { id: 'manga', label: 'Manga', zhLabel: '漫画', cssClass: 'c-manga' },
  { id: 'artist_cg', label: 'Artist CG', zhLabel: '画师 CG', cssClass: 'c-artistcg' },
  { id: 'game_cg', label: 'Game CG', zhLabel: '游戏 CG', cssClass: 'c-gamecg' },
  { id: 'western', label: 'Western', zhLabel: '欧美', cssClass: 'c-western' },
  { id: 'non_h', label: 'Non-H', zhLabel: '全年龄', cssClass: 'c-nonh' },
  { id: 'image_set', label: 'Image Set', zhLabel: '图片集', cssClass: 'c-imageset' },
  { id: 'cosplay', label: 'Cosplay', zhLabel: 'Cosplay', cssClass: 'c-cosplay' },
  { id: 'asian_porn', label: 'Asian Porn', zhLabel: '亚洲成人', cssClass: 'c-asianporn' },
  { id: 'misc', label: 'Misc', zhLabel: '其他', cssClass: 'c-misc' },
];

const UCM_CAT_BY_ID = new Map(UCM_CATEGORIES.map((c) => [c.id, c]));

const SEARCH_SORT_MODES = [
  { value: 'balanced', label: '综合排序' },
  { value: 'relevance', label: '相关性优先' },
  { value: 'latest', label: '最新发布' },
  { value: 'quality', label: '质量优先' },
  { value: 'explore', label: '探索模式' },
];

const discoveryState = {
  activeTab: 'for-you', // 'for-you' | 'search'
  // Progressive search state
  activeSessionId: null,
  activeEventSource: null,
  pollTimer: null,
  lastSeq: 0,
  lastQuery: '',
  lastSortMode: 'balanced',
  lastProviders: null,
  lastCategoryStates: null, // Map<id, 'any'|'include'|'exclude'>
  lastUnknownPolicy: 'exclude',
  metricDisplay: localStorage.getItem('workMetricDisplay') || 'rating', // 'rating' | 'favorites'
  confirmed: [],
  possible: [],
  providerStatuses: new Map(),
  hasMore: false,
  searchStatus: 'idle', // 'idle' | 'running' | 'completed' | 'cancelled'
  searchMetrics: null,
  roundsLoaded: 0,
  lastRoundStartIndex: 0,
  loadingMore: false,
  searchObserver: null,
  pendingHigherItems: [],
  scrollY: 0,
  // Recommendation state
  recSnapshot: null,
  recPendingSnapshot: null,
  recPollTimer: null,
  settings: null,
};

async function loadFssSettings(force = false) {
  if (!force && discoveryState.settings) return discoveryState.settings;
  try {
    discoveryState.settings = await api('/search/settings', { withSite: false });
  } catch {
    discoveryState.settings = {
      mode: 'federated',
      defaultExcludedCategories: ['cosplay', 'misc', 'image_set'],
      unknownCategoryPolicy: 'exclude',
      rankingWeights: {
        targetTagFit: 0.30, coverVisualStyle: 0.15, otherTagCombo: 0.10,
        authorPreference: 0.10, bayesianQuality: 0.25, languageReadingCost: 0.10,
      },
      recommendationWeights: {
        coverVisualStyle: 0.15, tagComboPreference: 0.35, authorPreference: 0.15,
        bayesianQuality: 0.25, languageReadingCost: 0.10, explorationValue: 0,
      },
      exploration: { highRelevance: 0.99, recent: 0.005, longTail: 0.005 },
      personalizationEnabled: true,
      decayAlpha: 0.35,
      decayTauDays: 30,
      maxConcurrency: 3,
    };
  }
  return discoveryState.settings;
}

function defaultCategoryStateMap(settings) {
  const excluded = new Set(Array.isArray(settings?.defaultExcludedCategories)
    ? settings.defaultExcludedCategories
    : ['cosplay', 'misc', 'image_set']);
  const map = new Map();
  for (const cat of UCM_CATEGORIES) {
    map.set(cat.id, excluded.has(cat.id) ? 'off' : 'on');
  }
  return map;
}

function stopActiveSearchStream(cancelRemote = false) {
  if (discoveryState.searchObserver) {
    try { discoveryState.searchObserver.disconnect(); } catch { /* ignore */ }
    discoveryState.searchObserver = null;
  }
  discoveryState.loadingMore = false;
  if (discoveryState.activeEventSource) {
    try { discoveryState.activeEventSource.close(); } catch { /* ignore */ }
    discoveryState.activeEventSource = null;
  }
  if (discoveryState.pollTimer) {
    clearTimeout(discoveryState.pollTimer);
    discoveryState.pollTimer = null;
  }
  if (cancelRemote && discoveryState.activeSessionId && discoveryState.searchStatus === 'running') {
    const sid = discoveryState.activeSessionId;
    void api(`/search/sessions/${encodeURIComponent(sid)}/cancel`, { method: 'POST', body: {}, withSite: false }).catch(() => {});
  }
}

function stopRecBackgroundWatch() {
  if (discoveryState.recPollTimer) {
    clearTimeout(discoveryState.recPollTimer);
    discoveryState.recPollTimer = null;
  }
}

function resolveCanonicalCategoryInfo(cluster) {
  const rep = cluster?.representative || {};
  const pid = String(rep.providerId || 'eh').toLowerCase();
  const caps = window.ProviderRegistry?.caps?.(pid);
  const catStd = caps?.catalog?.categoryStandard || 'eh';

  // `norm` providers maintain their own category system and display their own native category & color
  if (catStd === 'norm') {
    const rawCat = String(rep.category || '').trim();
    const declared = Array.isArray(caps?.catalog?.categories) ? caps.catalog.categories : [];
    if (rawCat) {
      const low = rawCat.toLowerCase();
      const matched = declared.find((c) =>
        String(c.id || '').toLowerCase() === low || String(c.label || '').toLowerCase() === low,
      );
      if (matched) {
        return {
          label: matched.label || rawCat,
          cssClass: matched.cssClass || catClass(matched.id || rawCat),
        };
      }
      return { label: rawCat, cssClass: catClass(rawCat) };
    }
    return { label: '未分类', cssClass: 'c-misc' };
  }

  // `eh` standard providers use unified UCM category mapping & EH legacy colors
  const firstEd = (cluster?.editions || [])[0];
  const firstGal = firstEd?.galleries?.find((g) => g.providerId === rep.providerId && g.nativeId === rep.gid)
    || firstEd?.galleries?.[0];
  const canonId = firstGal?.canonicalCategories?.[0] || '';
  if (canonId && UCM_CAT_BY_ID.has(canonId)) {
    const c = UCM_CAT_BY_ID.get(canonId);
    return { label: c.zhLabel, cssClass: c.cssClass };
  }
  if (rep.category) {
    const raw = String(rep.category).trim().toLowerCase().replace(/[\s_-]+/g, '');
    const map = {
      doujinshi: 'doujinshi', doujin: 'doujinshi', manga: 'manga', artistcg: 'artist_cg',
      gamecg: 'game_cg', western: 'western', nonh: 'non_h', imageset: 'image_set',
      cosplay: 'cosplay', asianporn: 'asian_porn', misc: 'misc',
    };
    const matched = UCM_CAT_BY_ID.get(map[raw]);
    if (matched) return { label: matched.zhLabel, cssClass: matched.cssClass };
    return { label: rep.category, cssClass: catClass(rep.category) };
  }
  return { label: '未知分类', cssClass: 'c-misc' };
}

function resolveProviderBadgeInfo(providerId) {
  const id = String(providerId || 'eh').toLowerCase();
  const meta = window.ProviderRegistry?.meta?.(id);
  return {
    id,
    name: meta?.shortName || meta?.name || id.toUpperCase(),
    fullName: meta?.name || id.toUpperCase(),
    icon: meta?.icon || meta?.favicon || 'app.ico',
  };
}

function openWorkEditionsDialog(ranked, onSplit) {
  const cl = ranked.cluster;
  const workTitle = cl.canonicalTitle || cl.representative?.title || '作品来源';
  const editions = (cl.editions || []).filter((ed) => ed.galleries?.length);
  const galleries = editions.flatMap((ed) => ed.galleries);
  const sourceCount = new Set(galleries.map((g) => resolveProviderBadgeInfo(g.providerId).id)).size;
  const preferred = galleries.find((g) =>
    String(g.providerId).toLowerCase() === String(cl.representative?.providerId).toLowerCase()
      && String(g.nativeId) === String(cl.representative?.gid)) || galleries[0];
  let selected = preferred;
  const dialog = h('dialog', { class: 'panel m3-dialog fss-editions-dialog', 'aria-label': '作品版本' });
  const close = () => {
    if (!dialog.open) return;
    dialog.close();
    if (window.AppMotion?.full()) setTimeout(() => dialog.remove(), 240);
    else dialog.remove();
  };
  const openSelected = () => {
    if (!selected) return;
    const g = selected;
    const path = `/g/${encodeURIComponent(g.nativeId)}/${encodeURIComponent(g.token || g.nativeId)}?source=${encodeURIComponent(g.providerId)}`;
    close();
    go(path);
  };
  const languageLabel = (language) => {
    const raw = String(language || '').trim();
    // CN/chinese do not distinguish writing systems in UGI; don't invent one.
    const labels = {
      cn: '中文', zh: '中文', chinese: '中文', 'zh-cn': '简体中文', 'zh-tw': '繁体中文',
      us: '英语', en: '英语', eng: '英语', english: '英语', jp: '日语', ja: '日语', japanese: '日语',
      kr: '韩语', ko: '韩语', korean: '韩语', unknown: '未知语言',
    };
    return labels[raw.toLowerCase()] || raw || '未知语言';
  };
  const editionNodes = editions.map((ed) => {
    const rows = ed.galleries.map((g) => {
      const pInfo = resolveProviderBadgeInfo(g.providerId);
      const title = g.title || workTitle;
      const radio = h('input', {
        type: 'radio', name: 'fss-edition-choice', class: 'fss-edition-radio',
        checked: g === preferred, 'aria-label': `${title} · ${pInfo.fullName}`, 'data-no-i18n': 'true',
        onchange: () => { if (radio.checked) selected = g; },
      });
      const cover = h('span', { class: 'fss-edition-cover', 'aria-hidden': 'true' });
      const fallback = () => cover.replaceChildren(h('span', { class: 'fss-edition-cover-fallback', 'data-no-i18n': 'true' }, pInfo.name));
      if (g.thumb) {
        const thumbnail = h('img', { src: img(g.thumb, 0, 'cover'), alt: '', loading: 'lazy', decoding: 'async' });
        thumbnail.addEventListener('error', fallback, { once: true });
        cover.append(thumbnail);
      } else {
        fallback();
      }
      const providerIcon = h('img', { class: 'work-source-icon', src: pInfo.icon, width: 14, height: 14, alt: '' });
      providerIcon.addEventListener('error', () => {
        if (!providerIcon.src.endsWith('/app.ico')) providerIcon.src = 'app.ico';
        else providerIcon.hidden = true;
      });
      const rating = typeof g.rating === 'number' && Number.isFinite(g.rating) && g.rating > 0
        ? `★ ${g.rating.toFixed(2)}` : '暂无评分';

      const details = h('div', { class: 'fss-edition-details', hidden: true },
        h('div', { class: 'fss-edition-original-title', 'data-no-i18n': 'true' }, title));
      if (g.categoryNative) details.append(h('span', { class: 'muted', 'data-no-i18n': 'true' }, g.categoryNative));
      if (appAdmin && galleries.length > 1) {
        details.append(h('button', {
          type: 'button', class: 'm3-text-btn',
          onclick: async () => {
            if (!await m3Confirm(`将「${title}」(${pInfo.name}) 拆分为独立作品？拆分后系统不再自动合并。`, {
              title: '拆分错误合并', confirmText: '拆分', danger: true,
            })) return;
            try {
              await api('/ugi/split', {
                method: 'POST',
                body: { providerId: g.providerId, nativeId: g.nativeId },
                withSite: false,
              });
              toast('已拆分为独立作品');
              close();
              onSplit?.();
            } catch (e) {
              toast('拆分失败：' + e.message);
            }
          },
        }, '拆分'));
      }
      const more = h('button', {
        type: 'button', class: 'm3-text-btn fss-edition-more', 'aria-label': '更多操作',
        title: '更多操作', 'aria-expanded': 'false',
        onclick: () => {
          details.hidden = !details.hidden;
          more.setAttribute('aria-expanded', String(!details.hidden));
        },
      }, '⋮');
      const pageLabel = h('span', {}, Number.isFinite(g.pages) && g.pages > 0 ? `${g.pages} 页` : '页数 —');
      if (providerSupportsLazyPages(g.providerId)) bindLazyPageCount(pageLabel, g.providerId, g.nativeId, g.pages);
      return h('div', { class: 'fss-edition-gallery-row' },
        h('label', { class: 'fss-edition-choice' },
          cover,
          h('div', { class: 'fss-edition-gallery-info' },
            h('strong', { class: 'fss-edition-title', 'data-no-i18n': 'true', title }, title),
            h('span', { class: 'fss-edition-source', 'data-no-i18n': 'true' }, providerIcon, pInfo.fullName),
            h('span', { class: 'fss-edition-meta muted' },
              pageLabel,
              h('span', { 'aria-hidden': 'true' }, '·'),
              h('span', {}, rating))),
          radio),
        more,
        details);
    });
    return h('section', { class: 'fss-edition-group' },
      h('h3', { class: 'fss-edition-group-head' },
        h('span', { class: 'fss-edition-language' }, languageLabel(ed.language)),
        ed.releaseType ? h('span', { class: 'fss-edition-release', 'data-no-i18n': 'true' }, ed.releaseType) : null,
        ed.translator ? h('span', { class: 'fss-edition-translator muted', 'data-no-i18n': 'true' }, ed.translator) : null),
      ...rows);
  });
  dialog.addEventListener('cancel', (ev) => { ev.preventDefault(); close(); });
  dialog.append(
    h('header', { class: 'fss-editions-header' },
      h('div', { class: 'fss-editions-heading' },
        h('h2', { 'data-no-i18n': 'true' }, workTitle),
        cl.authors?.length ? h('p', { class: 'fss-editions-author muted' },
          h('span', {}, '作者：'), h('span', { 'data-no-i18n': 'true' }, cl.authors.join(', '))) : null,
        h('p', { class: 'fss-editions-count muted' }, `${editions.length} 个版本 · ${sourceCount} 个站点`)),
      h('button', { type: 'button', class: 'm3-text-btn fss-editions-close', 'aria-label': '关闭', onclick: close }, '✕')),
    h('div', { class: 'fss-editions-body' }, editionNodes.length ? editionNodes : h('p', { class: 'muted' }, '暂无可用版本')),
    h('footer', { class: 'm3-dialog-actions fss-editions-actions' },
      h('button', { type: 'button', class: 'm3-text-btn', onclick: close }, '取消'),
      h('button', { type: 'button', class: 'primary', disabled: !selected, onclick: openSelected },
        '打开阅读', h('span', { 'aria-hidden': 'true' }, '→'))));
  document.body.append(dialog);
  dialog.showModal();
}

/**
 * Unified 6-Field Work Card (Section 31):
 * 1. Thumbnail (actual cover, lazy load, graceful fallback)
 * 2. Title (full title of current edition)
 * 3. Source (real provider icon + name from ProviderRegistry; extra sources badge if multi-source)
 * 4. Category (UCM canonical category with original `.cat.c-*` color pill)
 * 5. Rating (star + value + voter count when present; "暂无评分" when absent — never fabricated)
 * 6. Pages (actual pages of current edition; "—" when absent — never fabricated)
 */
let _prefetchHoverTimer = null;

function scheduleDetailPrefetch(providerId, gid, token) {
  if (!gid || !providerId || typeof gcache === 'undefined') return;
  const tok = token || gid;
  const key = `${providerId}:${gid}:${tok}`;
  const existing = gcache.get(key);
  if (existing?.fetched?.has(0)) return;
  clearTimeout(_prefetchHoverTimer);
  _prefetchHoverTimer = setTimeout(() => {
    const cur = gcache.get(key);
    if (cur?.fetched?.has(0)) return;
    if (gcache.size > 64) {
      const oldest = gcache.keys().next().value;
      if (oldest) gcache.delete(oldest);
    }
    const entry = cur || { perPage: 0, ptokens: new Map(), fetched: new Map() };
    gcache.set(key, entry);
    const pr = api(`/gallery/${encodeURIComponent(gid)}/${encodeURIComponent(tok)}?p=0&site=${encodeURIComponent(providerId)}`, { withSite: false })
      .then((info) => {
        if (window.ProviderRegistry?.caps?.(info?.site)?.reader?.chapters && info.pages === 0) {
          entry.fetched.delete(0);
        }
        if (info && !entry.perPage && (info.detailPageCount === 1 || info.detailPageCount > 1)) {
          entry.perPage = Math.max(info.thumbs?.length || 0, 1);
        }
        info?.thumbs?.forEach?.((t) => entry.ptokens.set(t.page, t.ptoken));
        return info;
      });
    pr.catch(() => entry.fetched.delete(0));
    entry.fetched.set(0, pr);
  }, 140);
}

function buildUnifiedWorkCard(ranked, onSplit, opts = {}) {
  const cl = ranked.cluster || {};
  const rep = cl.representative || {};
  const pInfo = resolveProviderBadgeInfo(rep.providerId);
  const catInfo = resolveCanonicalCategoryInfo(cl);
  const sources = Array.isArray(cl.sources) && cl.sources.length ? cl.sources : [pInfo.id];
  const extraSourcesCount = Math.max(0, sources.length - 1);
  const totalGalleries = (cl.editions || []).reduce((acc, ed) => acc + (ed.galleries?.length || 0), 0);
  const primaryHref = `#/g/${encodeURIComponent(rep.gid || '')}/${encodeURIComponent(rep.token || rep.gid || '')}?source=${encodeURIComponent(pInfo.id)}`;

  const coverWrap = h('a', {
    class: 'thumb work-card-thumb',
    href: primaryHref,
    onclick: () => { discoveryState.scrollY = window.scrollY; },
  });
  if (rep.thumb) {
    const thumbImg = h('img', {
      src: img(rep.thumb, 0, 'cover'),
      alt: '',
      loading: opts.eager ? 'eager' : 'lazy',
      fetchpriority: opts.eager ? 'high' : undefined,
      decoding: 'async',
    });
    thumbImg.addEventListener('error', () => {
      thumbImg.replaceWith(h('div', { class: 'work-cover-fallback', 'data-no-i18n': 'true' }, pInfo.name));
    }, { once: true });
    coverWrap.append(thumbImg);
  } else {
    coverWrap.append(h('div', { class: 'work-cover-fallback', 'data-no-i18n': 'true' }, pInfo.name));
  }
  if (ranked.hasLocalDownload) {
    coverWrap.append(h('span', { class: 'work-status-pill is-downloaded' }, '已下载'));
  } else if (ranked.isRead) {
    coverWrap.append(h('span', { class: 'work-status-pill is-read' }, '已读'));
  }

  // 3. Source (real icon + name + multi-source trigger)
  const sourceBadge = h('span', { class: 'work-source-chip', 'data-no-i18n': 'true', title: pInfo.fullName },
    h('img', { class: 'work-source-icon', src: pInfo.icon, width: 14, height: 14, alt: '' }),
    h('span', {}, pInfo.name));

  const multiSourceBtn = (extraSourcesCount > 0 || totalGalleries > 1)
    ? h('button', {
      type: 'button',
      class: 'work-more-sources-btn',
      title: '查看所有可用来源与版本',
      onclick: (ev) => {
        ev.preventDefault();
        ev.stopPropagation();
        openWorkEditionsDialog(ranked, onSplit);
      },
    }, extraSourcesCount > 0 ? `+${extraSourcesCount} 来源` : `${totalGalleries} 版本`)
    : null;

  // 4. Category (legacy distinct colored rounded-rectangle `.badge.cat.c-*`)
  const categoryPill = h('span', { class: `badge cat ${catInfo.cssClass} work-cat-badge` }, catInfo.label);

  // 5. Rating or Favorites (switchable; falls back cleanly without ever fabricating values)
  const hasRating = typeof rep.rating === 'number' && Number.isFinite(rep.rating) && rep.rating > 0;
  const voterCount = typeof rep.ratingCount === 'number' && rep.ratingCount > 0 ? rep.ratingCount : null;
  const provCaps = window.ProviderRegistry?.caps?.(rep.providerId);
  const usesLikes = Boolean(provCaps?.community?.likes);
  const metricLabel = usesLikes ? '点赞数' : '收藏数';
  const rawFav = usesLikes ? (rep.likes ?? rep.favorites) : (rep.favorites ?? rep.likes);
  const parsedFav = typeof rawFav === 'number'
    ? rawFav
    : (typeof rawFav === 'string' && rawFav.trim() !== '' ? Number(rawFav.replace(/,/g, '')) : NaN);
  const favCount = Number.isFinite(parsedFav) && parsedFav >= 0 ? Math.trunc(parsedFav) : null;
  const fmtFavs = (n) => (n >= 1000 ? `${(n / 1000).toFixed(1)}k` : String(n));
  const preferFavs = discoveryState.metricDisplay === 'favorites';

  let metricNode;
  const policy = provCaps?.community?.popularity;
  const count = policy && rep[policy.field];
  if (Number.isFinite(count) && (preferFavs || !hasRating)) {
    metricNode = h('span', { class: 'work-metric work-favorites', title: policy.labels?.[window.i18n?.current] || policy.label },
      '♥ ' + (policy.estimated ? '≈' : '') + fmtFavs(count));
  } else if (preferFavs && favCount !== null) {
    metricNode = h('span', { class: 'work-metric work-favorites', 'data-no-i18n': 'true', title: hasRating ? `评分 ★ ${rep.rating.toFixed(2)}` : metricLabel },
      `♥ ${fmtFavs(favCount)}`);
  } else if (hasRating) {
    metricNode = h('span', { class: 'work-metric work-rating', 'data-no-i18n': 'true', title: favCount !== null ? `${metricLabel} ♥ ${fmtFavs(favCount)}` : undefined },
      `★ ${rep.rating.toFixed(2)}`,
      voterCount ? h('small', { class: 'muted' }, ` (${voterCount})`) : null);
  } else if (favCount !== null) {
    metricNode = h('span', { class: 'work-metric work-favorites', 'data-no-i18n': 'true', title: metricLabel },
      `♥ ${fmtFavs(favCount)}`);
  } else {
    metricNode = h('span', { class: 'work-metric work-rating is-empty muted' }, usesLikes ? '暂无点赞数据' : preferFavs ? '暂无收藏' : '暂无评分');
  }

  // 6. Pages (actual pages of current edition; "—" if missing)
  const hasPages = typeof rep.pages === 'number' && Number.isFinite(rep.pages) && rep.pages > 0;
  const pagesNode = h('span', { class: 'work-pages muted', 'data-no-i18n': hasPages ? 'true' : undefined },
    hasPages ? `${rep.pages} 页` : '—');
  if (providerSupportsLazyPages(rep.providerId)) bindLazyPageCount(pagesNode, rep.providerId, rep.gid, rep.pages);

  // 2. Title (full title of current edition)
  const fullTitle = rep.title || cl.canonicalTitle || '(无标题)';
  const titleLink = h('a', {
    class: 'title work-card-title',
    href: primaryHref,
    title: fullTitle,
    'data-no-i18n': 'true',
    onclick: () => { discoveryState.scrollY = window.scrollY; },
  }, fullTitle);

  const sourceRow = h('div', { class: 'work-source-row' }, sourceBadge, multiSourceBtn);
  const catRow = h('div', { class: 'work-cat-row' }, categoryPill);
  const rightStack = h('div', { class: 'work-right-stack' }, pagesNode, metricNode);

  const openPrimary = (ev) => {
    if (ev.target?.closest?.('a, button')) return;
    if (window.getSelection?.()?.toString().trim()) return;
    discoveryState.scrollY = window.scrollY;
    if (ev.ctrlKey || ev.metaKey || ev.shiftKey || ev.button === 1) {
      window.open(primaryHref, '_blank', 'noopener');
      return;
    }
    if (ev.button === 0 || ev.type === 'click') {
      location.hash = primaryHref;
    }
  };

  return h('article', {
    class: 'card work-card',
    'data-work-id': cl.workId || '',
    onpointerenter: () => scheduleDetailPrefetch(pInfo.id, rep.gid, rep.token),
    onpointerleave: () => clearTimeout(_prefetchHoverTimer),
    onclick: openPrimary,
    onauxclick: (ev) => {
      if (ev.button === 1) {
        ev.preventDefault();
        openPrimary(ev);
      }
    },
  },
  coverWrap,
  h('div', { class: 'body work-card-body' },
    titleLink,
    sourceRow,
    catRow,
    rightStack));
}

/**
 * Updates an already-rendered Work card IN-PLACE (Zone 1 & Zone 2 stability):
 * replaces only inner content without moving its DOM index or disturbing scroll position.
 */
function patchWorkCardInPlace(gridEl, ranked, onSplit) {
  const wid = ranked?.cluster?.workId;
  if (!wid || !gridEl) return false;
  const existing = gridEl.querySelector(`article.work-card[data-work-id="${CSS.escape(wid)}"]`);
  if (!existing) return false;
  // Never replace if user is actively hovering/focusing a button inside this card
  if (existing.contains(document.activeElement)) return true;
  const fresh = buildUnifiedWorkCard(ranked, onSplit);
  existing.replaceWith(fresh);
  return true;
}

/**
 * Unified Advanced Search Filter Drawer (original EH-style `.cat.c-*` color chips +
 * 3-state include/exclude toggle + multi-provider selection + sort mode).
 */
function buildUnifiedFilterDrawer(opts) {
  const {
    enabledProviders,
    selectedProviders,
    catStates,
    getUnknownPolicy,
    setUnknownPolicy,
    getSortMode,
    setSortMode,
    fssSettings,
    onApply,
  } = opts;

  const sortSelect = h('select', { class: 'unified-sort-select', 'aria-label': '排序方式' },
    ...SEARCH_SORT_MODES.map((m) => h('option', { value: m.value, selected: getSortMode() === m.value }, m.label)));
  sortSelect.addEventListener('change', () => setSortMode(sortSelect.value));

  const unknownSelect = h('select', { class: 'unified-unknown-select', 'aria-label': '未知分类策略' },
    h('option', { value: 'exclude', selected: getUnknownPolicy() === 'exclude' }, '未知分类：排除（严格）'),
    h('option', { value: 'separate', selected: getUnknownPolicy() === 'separate' }, '未知分类：移至待核验区'),
    h('option', { value: 'include', selected: getUnknownPolicy() === 'include' }, '未知分类：允许展示'));
  unknownSelect.addEventListener('change', () => setUnknownPolicy(unknownSelect.value));

  const metricSelect = h('select', { class: 'unified-metric-select', 'aria-label': '评价栏显示' },
    h('option', { value: 'rating', selected: discoveryState.metricDisplay !== 'favorites' }, '优先显示评价（无评价时显示收藏数）'),
    h('option', { value: 'favorites', selected: discoveryState.metricDisplay === 'favorites' }, '优先显示收藏数'));
  metricSelect.addEventListener('change', () => {
    discoveryState.metricDisplay = metricSelect.value;
    localStorage.setItem('workMetricDisplay', metricSelect.value);
    opts.onMetricChange?.();
  });

  const providerChips = enabledProviders.map((p) => {
    const pInfo = resolveProviderBadgeInfo(p.id);
    const chip = h('button', {
      type: 'button',
      class: 'm3-filter-chip',
      'aria-pressed': String(selectedProviders.has(p.id)),
      onclick() {
        if (selectedProviders.has(p.id)) {
          if (selectedProviders.size <= 1) return toast('请至少保留一个来源站点');
          selectedProviders.delete(p.id);
        } else {
          selectedProviders.add(p.id);
        }
        chip.setAttribute('aria-pressed', String(selectedProviders.has(p.id)));
      },
    },
    h('span', { class: 'm3-chip-check', 'aria-hidden': 'true' }),
    h('img', { class: 'work-source-icon', src: pInfo.icon, width: 14, height: 14, alt: '' }),
    h('span', { class: 'm3-chip-label', 'data-no-i18n': 'true' }, pInfo.name));
    return chip;
  });

  // 2-state (ON / OFF) colored rounded-rectangle category chips (`.m3-filter-chip.cat.c-*`)
  const catButtons = new Map();
  const syncCatBtn = (cat) => {
    const btn = catButtons.get(cat.id);
    if (!btn) return;
    const raw = catStates.get(cat.id);
    const isOn = raw !== 'off' && raw !== 'exclude';
    catStates.set(cat.id, isOn ? 'on' : 'off');
    btn.dataset.ucmState = isOn ? 'on' : 'off';
    btn.setAttribute('aria-pressed', String(isOn));
    const labelEl = btn.querySelector('.m3-chip-label');
    if (labelEl) {
      labelEl.textContent = cat.zhLabel;
    }
  };
  const catChips = UCM_CATEGORIES.map((cat) => {
    const btn = h('button', {
      type: 'button',
      class: `m3-filter-chip cat ${cat.cssClass} ucm-orig-chip`,
      'data-cat': cat.id,
      title: '单击切换开 / 关',
      onclick() {
        const cur = catStates.get(cat.id);
        const isOn = cur !== 'off' && cur !== 'exclude';
        catStates.set(cat.id, isOn ? 'off' : 'on');
        syncCatBtn(cat);
      },
    },
    h('span', { class: 'm3-chip-check', 'aria-hidden': 'true' }),
    h('span', { class: 'm3-chip-label' }, cat.zhLabel));
    catButtons.set(cat.id, btn);
    syncCatBtn(cat);
    return btn;
  });

  const resetBtn = h('button', {
    type: 'button',
    class: 'm3-text-btn',
    onclick() {
      const def = defaultCategoryStateMap(fssSettings);
      for (const cat of UCM_CATEGORIES) {
        catStates.set(cat.id, def.get(cat.id) || 'on');
        syncCatBtn(cat);
      }
      setUnknownPolicy(fssSettings.unknownCategoryPolicy || 'exclude');
      unknownSelect.value = getUnknownPolicy();
    },
  }, '恢复默认分类');

  const applyBtn = h('button', {
    type: 'button',
    class: 'primary',
    onclick: () => {
      panel.hidden = true;
      document.getElementById('filterToggle')?.setAttribute('aria-expanded', 'false');
      onApply?.();
    },
  }, '应用筛选并搜索');

  const panel = h('section', { class: 'search-filters panel unified-filters', id: 'searchFilters', hidden: true },
    h('div', { class: 'search-filters-inner' },
      h('div', { class: 'filter-section' },
        h('span', { class: 'filter-heading' }, '分类筛选（适用于 EH 标准站点，单击切换开 / 关；独立分类站点保留原站分类）'),
        h('div', { class: 'filters' }, ...catChips)),
      h('div', { class: 'filter-section' },
        h('span', { class: 'filter-heading' }, '来源站点'),
        h('div', { class: 'filters' }, ...providerChips)),
      h('div', { class: 'filter-section filter-values' },
        h('label', {}, '排序方式', sortSelect),
        h('label', {}, '未知分类处理', unknownSelect),
        h('label', {}, '列表/卡片指标显示', metricSelect)),
      h('div', { class: 'row filter-actions' }, resetBtn, applyBtn)));

  return panel;
}

/**
 * Skippable Cold-Start Preference Card (Section 28.3) — never asks to import third-party history.
 */
function buildColdStartCard(onSaved) {
  const tagInput = h('input', {
    type: 'text',
    placeholder: '喜欢的标签（逗号分隔，如：纯爱, 兽耳, 校园）',
  });
  const langSelect = h('select', {},
    h('option', { value: 'chinese' }, '优先中文'),
    h('option', { value: 'japanese' }, '优先日语'),
    h('option', { value: 'english' }, '优先英语'));
  const saveBtn = h('button', { type: 'submit', class: 'primary' }, '保存偏好并更新推荐');
  const skipBtn = h('button', {
    type: 'button',
    class: 'm3-text-btn',
    onclick: async () => {
      try {
        const res = await api('/preferences/profile', { withSite: false });
        const prof = res.profile || {};
        prof.onboardingCompleted = true;
        await api('/preferences/profile', { method: 'POST', body: prof, withSite: false });
      } catch { /* ignore */ }
      card.remove();
    },
  }, '跳过');

  const form = h('form', { class: 'cold-start-form' },
    tagInput,
    langSelect,
    h('div', { class: 'row' }, saveBtn, skipBtn));

  form.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    saveBtn.disabled = true;
    try {
      const res = await api('/preferences/profile', { withSite: false });
      const prof = res.profile || {};
      const tags = tagInput.value.split(/[,，\n]/).map((s) => s.trim()).filter(Boolean);
      prof.preferredTags = tags;
      prof.preferredLanguages = [langSelect.value];
      prof.onboardingCompleted = true;
      await api('/preferences/profile', { method: 'POST', body: prof, withSite: false });
      toast('偏好已保存，正在为你更新推荐');
      card.remove();
      onSaved?.();
    } catch (e) {
      toast('保存失败：' + e.message);
      saveBtn.disabled = false;
    }
  });

  const card = h('section', { class: 'panel cold-start-card' },
    h('div', { class: 'cold-start-head' },
      h('strong', {}, '定制你的专属推荐（可随时跳过）'),
      h('span', { class: 'muted' }, '选择常看标签与首选语言，系统将为你混合展示高质量与多元候选。')),
    form);
  return card;
}

/**
 * Main Unified Discovery Home (`#/` / `#/for-you` / `#/search`).
 * Defaults to 推荐 (For You), with clean 2-tab switch to 搜索 (Search).
 */
async function viewDiscoveryHome(initialTab = 'for-you', params = new URLSearchParams()) {
  const version = routeVersion;
  stopRecBackgroundWatch();
  const fssSettings = await loadFssSettings();
  if (version !== routeVersion) return;

  const urlQuery = params.get('q');
  const activeTab = (initialTab === 'search' || (urlQuery && urlQuery.trim())) ? 'search' : 'for-you';
  discoveryState.activeTab = activeTab;

  const enabledProviders = (window.ProviderRegistry?.enabled() || []).filter((p) => allowedSites.includes(p.id));
  const allEnabledIds = enabledProviders.map((p) => p.id);

  let selectedProviders = new Set(
    Array.isArray(discoveryState.lastProviders) && discoveryState.lastProviders.length
      ? discoveryState.lastProviders.filter((id) => allEnabledIds.includes(id))
      : allEnabledIds,
  );
  if (!selectedProviders.size) selectedProviders = new Set(allEnabledIds);

  const catStates = discoveryState.lastCategoryStates
    ? new Map(discoveryState.lastCategoryStates)
    : defaultCategoryStateMap(fssSettings);
  let unknownPolicy = discoveryState.lastUnknownPolicy || fssSettings.unknownCategoryPolicy || 'exclude';
  let sortMode = discoveryState.lastSortMode || 'balanced';

  const personalizedBadge = h('span', {
    class: 'rec-personalized-badge',
    hidden: true,
    title: '当前已启用用户偏好画像推荐',
    'aria-label': '偏好推荐已激活',
  },
  h('span', { class: 'rec-personalized-icon', 'aria-hidden': 'true' }),
  h('span', { class: 'rec-personalized-text' }, '偏好推荐'));

  const recRefreshBtn = h('button', {
    type: 'button',
    class: 'm3-text-btn',
    hidden: activeTab !== 'for-you',
  }, '刷新推荐');

  const topTabsBar = h('div', { class: 'discovery-header-bar', hidden: activeTab !== 'for-you' },
    h('div', { class: 'discovery-header-spacer' }),
    h('div', { class: 'discovery-header-actions' }, personalizedBadge, recRefreshBtn));

  const filterDrawer = buildUnifiedFilterDrawer({
    enabledProviders,
    selectedProviders,
    catStates,
    getUnknownPolicy: () => unknownPolicy,
    setUnknownPolicy: (v) => { unknownPolicy = v; },
    getSortMode: () => sortMode,
    setSortMode: (v) => { sortMode = v; },
    fssSettings,
    onMetricChange: () => {
      if (activeTab === 'for-you' && discoveryState.recSnapshot?.items?.length) {
        resultsGrid.replaceChildren(...discoveryState.recSnapshot.items.map((it) => buildUnifiedWorkCard(it)));
      } else if (activeTab === 'search' && discoveryState.confirmed.length) {
        resultsGrid.replaceChildren(...discoveryState.confirmed.map((it) => buildUnifiedWorkCard(it)));
      }
    },
    onApply: () => {
      const q = (typeof searchTokens !== 'undefined' ? searchTokens.value() : '').trim() || discoveryState.lastQuery || '';
      discoveryState.lastCategoryStates = new Map(catStates);
      discoveryState.lastUnknownPolicy = unknownPolicy;
      discoveryState.lastSortMode = sortMode;
      discoveryState.lastProviders = [...selectedProviders];
      if (activeTab !== 'search') {
        go(q ? `/search?q=${encodeURIComponent(q)}&run=1` : '/search?run=1');
      } else {
        void startProgressiveSearch(q, true);
      }
    },
  });

  const filterBtn = document.getElementById('filterToggle');
  if (filterBtn) {
    filterBtn.setAttribute('aria-controls', filterDrawer.id);
    if (typeof openFiltersOnList !== 'undefined' && openFiltersOnList) {
      filterDrawer.hidden = false;
      filterBtn.setAttribute('aria-expanded', 'true');
      openFiltersOnList = false;
    } else {
      filterBtn.setAttribute('aria-expanded', 'false');
    }
  }

  const updateBanner = h('div', { class: 'discovery-update-pill', hidden: true });
  const statusLine = h('div', { class: 'discovery-status-bar' });
  const providerPills = h('div', { class: 'fss-provider-status-row', hidden: activeTab !== 'search' });
  const coldStartSlot = h('div', {});
  const resultsGrid = h('div', {
    class: `grid unified-work-grid${state.galleryLayout === 'list' ? ' as-list' : ''}`,
    id: 'galleryResults',
  });
  const possibleWrap = h('section', { class: 'fss-results-section', hidden: true });
  const moreStatusLine = h('div', { class: 'row fss-more-row muted', hidden: true });
  const sentinel = h('div', { class: 'discovery-sentinel', 'aria-hidden': 'true' });

  const shell = h('div', { class: 'discovery-shell' },
    topTabsBar,
    filterDrawer,
    coldStartSlot,
    updateBanner,
    statusLine,
    providerPills,
    resultsGrid,
    possibleWrap,
    moreStatusLine,
    sentinel);
  $main.replaceChildren(shell);

  // =========================================================================
  // TAB 1: 推荐 (For You) — with Valid Interaction & IntersectionObserver CTR Telemetry
  // =========================================================================
  if (activeTab === 'for-you') {
    stopActiveSearchStream(false);
    const recSessionId = `home_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 7)}`;
    let validInteraction = false;
    const qualifiedImpressions = new Map(); // workId -> TelemetryWorkRef
    const sentImpressionIds = new Set();
    const sentClickIds = new Set();
    const cardTimers = new Map();
    let recIo = null;

    const flushTelemetry = (extraClicks = []) => {
      if (!validInteraction) return;
      if (!appAdmin && appPermissions?.dynamicProfile === false) return;
      const newImps = [];
      for (const [wid, ref] of qualifiedImpressions.entries()) {
        if (!sentImpressionIds.has(wid)) {
          sentImpressionIds.add(wid);
          newImps.push(ref);
        }
      }
      const newClicks = [];
      for (const c of extraClicks) {
        if (c?.workId && !sentClickIds.has(c.workId)) {
          sentClickIds.add(c.workId);
          newClicks.push(c);
        }
      }
      if (!newImps.length && !newClicks.length) return;
      void api('/recommendations/telemetry', {
        method: 'POST',
        body: {
          sessionId: recSessionId,
          validInteraction: true,
          impressions: newImps,
          clicks: newClicks,
        },
        withSite: false,
      }).catch(() => {});
    };

    const onHomeScroll = () => {
      if (!validInteraction && window.scrollY > 40) {
        validInteraction = true;
        flushTelemetry();
      }
    };
    window.addEventListener('scroll', onHomeScroll, { passive: true });

    const setupRecTelemetryObserver = (items) => {
      recIo?.disconnect();
      for (const tid of cardTimers.values()) clearTimeout(tid);
      cardTimers.clear();
      const itemMap = new Map(items.map((it) => [it.cluster?.workId || '', it]));
      recIo = new IntersectionObserver((entries) => {
        for (const en of entries) {
          const wid = en.target.getAttribute('data-work-id') || '';
          if (!wid) continue;
          if (en.isIntersecting && !document.hidden) {
            if (!qualifiedImpressions.has(wid) && !cardTimers.has(wid)) {
              const tid = setTimeout(() => {
                cardTimers.delete(wid);
                if (document.hidden) return;
                const it = itemMap.get(wid);
                qualifiedImpressions.set(wid, {
                  workId: wid,
                  visualMatched: Boolean(it?.score?.visualStyle > 0.55),
                  tagMatched: Boolean(it?.score?.tagRelevance > 0.55),
                });
                if (validInteraction) flushTelemetry();
              }, 1000);
              cardTimers.set(wid, tid);
            }
          } else if (cardTimers.has(wid)) {
            clearTimeout(cardTimers.get(wid));
            cardTimers.delete(wid);
          }
        }
      }, { threshold: 0.5 });

      resultsGrid.querySelectorAll('article.work-card[data-work-id]').forEach((card) => {
        recIo.observe(card);
        card.addEventListener('click', (ev) => {
          if (ev.target?.closest?.('button')) return;
          const wid = card.getAttribute('data-work-id') || '';
          if (!wid) return;
          validInteraction = true;
          const it = itemMap.get(wid);
          flushTelemetry([{
            workId: wid,
            visualMatched: Boolean(it?.score?.visualStyle > 0.55),
            tagMatched: Boolean(it?.score?.tagRelevance > 0.55),
          }]);
        });
      });
    };

    listCleanup = () => {
      recIo?.disconnect();
      recIo = null;
      for (const tid of cardTimers.values()) clearTimeout(tid);
      cardTimers.clear();
      window.removeEventListener('scroll', onHomeScroll);
      stopRecBackgroundWatch();
    };

    const syncPersonalizedBadge = (active, profileStatus) => {
      personalizedBadge.hidden = !active;
      if (active && profileStatus) {
        const pct = Math.round((profileStatus.personalizationBlend ?? 1) * 100);
        personalizedBadge.title = `当前已启用用户偏好画像推荐（融合度 ${pct}%，有效样本 ${profileStatus.validSampleCount ?? 0} 部）`;
      }
    };

    const renderRecSnapshot = (snap, statusObj, isColdStart, onboardingDone, extraMeta = null) => {
      if (version !== routeVersion) return;
      discoveryState.recSnapshot = snap;
      if (extraMeta && typeof extraMeta.personalizationActive === 'boolean') {
        syncPersonalizedBadge(extraMeta.personalizationActive, extraMeta.profileStatus);
      }
      const items = snap?.items || [];
      coldStartSlot.replaceChildren();
      if (isColdStart && !onboardingDone) {
        coldStartSlot.append(buildColdStartCard(() => void triggerRecRefresh()));
      }
      if (!items.length) {
        if (statusObj?.state === 'running') {
          statusLine.replaceChildren(h('span', { class: 'muted' }, '正在后台为你准备个性化推荐，请稍候…'));
          resultsGrid.replaceChildren(loading());
        } else {
          statusLine.replaceChildren(h('span', { class: 'muted' }, '暂无推荐内容，可点击右上角「刷新推荐」或直接搜索。'));
          resultsGrid.replaceChildren();
        }
        return;
      }
      const updatedStr = snap?.generatedAt ? new Date(snap.generatedAt).toLocaleTimeString() : '';
      statusLine.replaceChildren(
        h('span', { class: 'muted' }, `为你推荐 ${items.length} 部作品${updatedStr ? ` · 更新于 ${updatedStr}` : ''}`));
      const onSplit = () => void triggerRecRefresh();
      resultsGrid.replaceChildren(...items.map((item, idx) => buildUnifiedWorkCard(item, onSplit, { eager: idx < 8 })));
      setupRecTelemetryObserver(items);
    };

    const triggerRecRefresh = async () => {
      recRefreshBtn.disabled = true;
      recRefreshBtn.textContent = '刷新中…';
      try {
        const res = await api('/recommendations/refresh?wait=1', { method: 'POST', body: { wait: true }, withSite: false });
        if (version !== routeVersion) return;
        if (typeof res.personalizationActive === 'boolean') {
          syncPersonalizedBadge(res.personalizationActive, res.profileStatus);
        }
        if (res.snapshot) {
          const curGen = discoveryState.recSnapshot?.generatedAt || 0;
          if (curGen > 0 && window.scrollY > 240 && res.snapshot.generatedAt !== curGen) {
            discoveryState.recPendingSnapshot = res.snapshot;
            showRecUpdateBanner(res.snapshot, res.status, res);
          } else {
            renderRecSnapshot(res.snapshot, res.status, res.snapshot.isColdStart, true, res);
            toast('推荐内容已更新');
          }
        }
      } catch (e) {
        toast('刷新失败：' + e.message);
      } finally {
        recRefreshBtn.disabled = false;
        recRefreshBtn.textContent = '刷新推荐';
      }
    };

    const showRecUpdateBanner = (nextSnap, nextStatus, extraMeta = null) => {
      updateBanner.hidden = false;
      updateBanner.replaceChildren(
        h('span', {}, '有新的推荐内容'),
        h('button', {
          type: 'button',
          class: 'm3-text-btn',
          onclick: () => {
            updateBanner.hidden = true;
            discoveryState.recPendingSnapshot = null;
            renderRecSnapshot(nextSnap, nextStatus, nextSnap.isColdStart, true, extraMeta);
            window.scrollTo({ top: 0, behavior: 'smooth' });
          },
        }, '点击更新'));
    };

    recRefreshBtn.onclick = () => void triggerRecRefresh();

    try {
      const data = await api('/recommendations', { withSite: false });
      if (version !== routeVersion) return;
      renderRecSnapshot(data.snapshot, data.status, data.isColdStart, data.onboardingCompleted, data);

      const pollRec = async () => {
        if (version !== routeVersion) return;
        const nextDelay = (st) => (st?.state === 'running' ? 3500 : 15000);
        if (document.hidden) {
          discoveryState.recPollTimer = setTimeout(pollRec, 15000);
          return;
        }
        try {
          const prevGen = discoveryState.recSnapshot?.generatedAt || 0;
          const qs = prevGen > 0 ? `?since=${prevGen}` : '';
          const fresh = await api(`/recommendations${qs}`, { withSite: false });
          if (version !== routeVersion) return;
          if (typeof fresh.personalizationActive === 'boolean') {
            syncPersonalizedBadge(fresh.personalizationActive, fresh.profileStatus);
          }
          if (!fresh.unchanged) {
            const nextGen = fresh.snapshot?.generatedAt || 0;
            if (!prevGen && nextGen > 0) {
              renderRecSnapshot(fresh.snapshot, fresh.status, fresh.isColdStart, fresh.onboardingCompleted, fresh);
            } else if (prevGen > 0 && nextGen > prevGen) {
              discoveryState.recPendingSnapshot = fresh.snapshot;
              showRecUpdateBanner(fresh.snapshot, fresh.status, fresh);
            }
          }
          discoveryState.recPollTimer = setTimeout(pollRec, nextDelay(fresh.status));
        } catch {
          discoveryState.recPollTimer = setTimeout(pollRec, 15000);
        }
      };
      discoveryState.recPollTimer = setTimeout(pollRec, data.status?.state === 'running' ? 3000 : 15000);
    } catch (e) {
      if (version === routeVersion) {
        statusLine.replaceChildren(h('p', { class: 'error' }, `加载推荐失败：${e.message}`));
      }
    }
    return;
  }

  // =========================================================================
  // TAB 2: 搜索 (Progressive Streaming Search with 3-Zone Position Stability)
  // =========================================================================
  const onSplit = () => void startProgressiveSearch(discoveryState.lastQuery, true);

  function renderProviderBadges() {
    const list = [...discoveryState.providerStatuses.values()];
    providerPills.hidden = list.length === 0;
    providerPills.replaceChildren(...list.map((ps) => {
      const pInfo = resolveProviderBadgeInfo(ps.providerId);
      const cls = ps.pending ? 'provider-badge' : (ps.ok ? 'provider-badge is-ok' : 'provider-badge is-err');
      const text = ps.pending
        ? `${pInfo.name}：检索中…`
        : (ps.ok ? `${pInfo.name}：本轮召回 ${ps.recalled} 部 (${ps.latencyMs}ms)` : `${pInfo.name}：失败`);
      return h('span', { class: cls, 'data-no-i18n': 'true', title: ps.error?.message || '' }, text);
    }));
  }

  function renderPossibleSection() {
    possibleWrap.hidden = discoveryState.possible.length === 0;
    if (possibleWrap.hidden) return;
    possibleWrap.replaceChildren(
      h('h3', { class: 'fss-section-heading' }, `可能相关 / 待核验 (${discoveryState.possible.length})`),
      h('p', { class: 'muted' }, '以下作品缺少完整标签或分类信息，未混入正式匹配结果。'),
      h('div', { class: `grid unified-work-grid${state.galleryLayout === 'list' ? ' as-list' : ''}` },
        ...discoveryState.possible.map((item) => buildUnifiedWorkCard(item, onSplit))));
  }

  function updateSearchStatusLine() {
    const c = discoveryState.confirmed.length;
    const p = discoveryState.possible.length;
    const m = discoveryState.searchMetrics;
    const stateLabel = discoveryState.searchStatus === 'running'
      ? '正在持续获取更多来源…'
      : discoveryState.searchStatus === 'cancelled'
        ? '已取消'
        : '搜索完成';
    const tier = ['', ' · 已放宽至第二档', ' · 已放宽至第三档'][m?.admissionTier] || '';
    const timing = m?.firstScreenMs != null ? ` · 首屏 ${m.firstScreenMs}ms` : '';
    statusLine.replaceChildren(
      h('span', { class: 'muted' }, `已确认 ${c} 部${p ? ` · 待核验 ${p} 部` : ''} · ${stateLabel}${tier}${timing}`));
    if (discoveryState.loadingMore || (discoveryState.searchStatus === 'running' && c > 0)) {
      moreStatusLine.hidden = false;
      moreStatusLine.replaceChildren(h('span', { class: 'muted' }, '正在自动加载下一轮结果…'));
    } else if (!discoveryState.hasMore && c > 0 && discoveryState.searchStatus === 'completed') {
      moreStatusLine.hidden = false;
      moreStatusLine.replaceChildren(h('span', { class: 'muted' }, '已显示全部结果'));
    } else {
      moreStatusLine.hidden = true;
      moreStatusLine.replaceChildren();
    }
  }

  function observeLastRound() {
    if (discoveryState.searchObserver) {
      try { discoveryState.searchObserver.disconnect(); } catch { /* ignore */ }
      discoveryState.searchObserver = null;
    }
    if (version !== routeVersion || !discoveryState.hasMore) return;
    if (typeof IntersectionObserver !== 'function') return;
    const io = new IntersectionObserver((entries) => {
      if (version !== routeVersion) {
        io.disconnect();
        return;
      }
      if (!entries.some((e) => e.isIntersecting)) return;
      if (
        discoveryState.roundsLoaded >= 2
        && discoveryState.hasMore
        && discoveryState.searchStatus !== 'running'
        && !discoveryState.loadingMore
      ) {
        void loadNextRound();
      }
    }, { rootMargin: '240px 0px' });
    const cards = resultsGrid.children;
    const startIdx = Math.min(Math.max(0, discoveryState.lastRoundStartIndex), Math.max(0, cards.length - 1));
    if (cards.length > 0 && cards[startIdx]) {
      io.observe(cards[startIdx]);
    }
    io.observe(sentinel);
    discoveryState.searchObserver = io;
  }

  function showHigherRankedPill() {
    updateBanner.hidden = false;
    updateBanner.replaceChildren(
      h('span', {}, '有新的相关结果'),
      h('button', {
        type: 'button',
        class: 'm3-text-btn',
        onclick: () => {
          updateBanner.hidden = true;
          // User explicitly requested top re-sort -> sort confirmed list by score descending
          discoveryState.confirmed.sort((a, b) => (b.score?.total || 0) - (a.score?.total || 0));
          resultsGrid.replaceChildren(...discoveryState.confirmed.map((it) => buildUnifiedWorkCard(it, onSplit)));
          window.scrollTo({ top: 0, behavior: 'smooth' });
        },
      }, '刷新排序到顶部'));
  }

  /**
   * Processes one sequenced stream event with strict `seq` deduplication & 3-Zone Stability:
   * - Zone 1 (scrolled past) & Zone 2 (in viewport): NEVER reordered; only in-place updates!
   * - Zone 3 (new arrivals appended below viewport): smoothly appended without moving visible cards.
   */
  function applyStreamEvent(ev) {
    if (!ev || ev.sessionId !== discoveryState.activeSessionId) return;
    if (typeof ev.seq === 'number' && ev.seq <= discoveryState.lastSeq) return;
    discoveryState.lastSeq = ev.seq || discoveryState.lastSeq;
    const p = ev.payload || {};

    switch (ev.event) {
      case 'provider_started':
        if (p.providerId) {
          discoveryState.providerStatuses.set(p.providerId, { providerId: p.providerId, pending: true, ok: true });
          renderProviderBadges();
        }
        break;
      case 'provider_completed':
      case 'provider_failed':
        if (p.providerId) {
          discoveryState.providerStatuses.set(p.providerId, { ...p, pending: false });
          renderProviderBadges();
        }
        break;
      case 'initial_results': {
        const items = p.confirmed || [];
        const poss = p.possibleMatches || [];
        discoveryState.confirmed = [...items];
        discoveryState.possible = [...poss];
        if (!discoveryState.searchMetrics) discoveryState.searchMetrics = {};
        if (p.firstScreenMs != null) discoveryState.searchMetrics.firstScreenMs = p.firstScreenMs;
        resultsGrid.replaceChildren(...items.map((it, idx) => buildUnifiedWorkCard(it, onSplit, { eager: idx < 8 })));
        renderPossibleSection();
        updateSearchStatusLine();
        const wids = items.map((x) => x.cluster?.workId).filter(Boolean);
        if (wids.length) {
          void api('/search/exposure', { method: 'POST', body: { workIds: wids }, withSite: false }).catch(() => {});
        }
        break;
      }
      case 'batch_results': {
        const existingIds = new Set(discoveryState.confirmed.map((x) => x.cluster?.workId));
        const newConfirmed = (p.confirmed || []).filter((it) => it?.cluster?.workId && !existingIds.has(it.cluster.workId));
        if (newConfirmed.length) {
          // Append strictly to Zone 3 (bottom of grid) so Zone 1 & Zone 2 card positions NEVER shift!
          const frag = document.createDocumentFragment();
          for (const it of newConfirmed) {
            discoveryState.confirmed.push(it);
            frag.append(buildUnifiedWorkCard(it, onSplit));
          }
          resultsGrid.append(frag);
          if (p.hasHigherRanked && resultsGrid.children.length > 6) {
            showHigherRankedPill();
          }
          const wids = newConfirmed.map((x) => x.cluster?.workId).filter(Boolean);
          if (wids.length) {
            void api('/search/exposure', { method: 'POST', body: { workIds: wids }, withSite: false }).catch(() => {});
          }
        }
        const existingPoss = new Set(discoveryState.possible.map((x) => x.cluster?.workId));
        let possChanged = false;
        for (const it of p.possibleMatches || []) {
          if (it?.cluster?.workId && !existingPoss.has(it.cluster.workId)) {
            discoveryState.possible.push(it);
            possChanged = true;
          }
        }
        if (possChanged) renderPossibleSection();
        updateSearchStatusLine();
        break;
      }
      case 'work_merged':
      case 'item_updated': {
        if (p.item && p.workId) {
          const idx = discoveryState.confirmed.findIndex((x) => x.cluster?.workId === p.workId);
          if (idx >= 0) discoveryState.confirmed[idx] = p.item;
          patchWorkCardInPlace(resultsGrid, p.item, onSplit);
        }
        break;
      }
      case 'search_completed':
        discoveryState.searchStatus = 'completed';
        discoveryState.loadingMore = false;
        discoveryState.hasMore = Boolean(p.hasMore);
        discoveryState.roundsLoaded = (discoveryState.roundsLoaded || 0) + 1;
        if (p.metrics) discoveryState.searchMetrics = p.metrics;
        stopActiveSearchStream(false);
        if (!discoveryState.hasMore && !discoveryState.confirmed.length && !discoveryState.possible.length) {
          resultsGrid.replaceChildren(h('p', { class: 'muted' }, '当前条件下暂无匹配结果，可尝试放宽分类或更换关键词。'));
        }
        updateSearchStatusLine();
        if (discoveryState.roundsLoaded < 2 && discoveryState.hasMore) {
          void loadNextRound();
        } else {
          observeLastRound();
        }
        break;
      case 'search_cancelled':
        discoveryState.searchStatus = 'cancelled';
        stopActiveSearchStream(false);
        updateSearchStatusLine();
        break;
      default:
        break;
    }
  }

  function startPollingFallback(sid) {
    if (discoveryState.pollTimer) clearTimeout(discoveryState.pollTimer);
    const tick = async () => {
      if (version !== routeVersion || discoveryState.activeSessionId !== sid) return;
      try {
        const res = await api(`/search/sessions/${encodeURIComponent(sid)}/events?after=${discoveryState.lastSeq}`, { withSite: false });
        if (version !== routeVersion || discoveryState.activeSessionId !== sid) return;
        for (const ev of res.events || []) applyStreamEvent(ev);
        discoveryState.hasMore = Boolean(res.hasMore);
        if (res.status === 'running') {
          discoveryState.pollTimer = setTimeout(tick, 350);
        }
      } catch {
        if (version === routeVersion && discoveryState.activeSessionId === sid && discoveryState.searchStatus === 'running') {
          discoveryState.pollTimer = setTimeout(tick, 800);
        }
      }
    };
    discoveryState.pollTimer = setTimeout(tick, 200);
  }

  function connectSessionStream(sid) {
    stopActiveSearchStream(false);
    if (typeof EventSource === 'function') {
      const es = new EventSource(`/api/search/stream/${encodeURIComponent(sid)}?after=${discoveryState.lastSeq}`);
      discoveryState.activeEventSource = es;
      const eventNames = [
        'session_created', 'provider_started', 'initial_results', 'batch_results',
        'item_updated', 'work_merged', 'provider_completed', 'provider_failed',
        'search_completed', 'search_cancelled',
      ];
      for (const name of eventNames) {
        es.addEventListener(name, (msg) => {
          if (version !== routeVersion || discoveryState.activeSessionId !== sid) {
            es.close();
            return;
          }
          try { applyStreamEvent(JSON.parse(msg.data)); } catch { /* ignore malformed frame */ }
        });
      }
      es.onerror = () => {
        if (discoveryState.activeEventSource === es) {
          es.close();
          discoveryState.activeEventSource = null;
        }
        if (version === routeVersion && discoveryState.activeSessionId === sid && discoveryState.searchStatus === 'running') {
          startPollingFallback(sid);
        }
      };
    } else {
      startPollingFallback(sid);
    }
  }

  async function startProgressiveSearch(queryStr, forceNew = true) {
    stopActiveSearchStream(true);
    const onCats = [];
    const offCats = [];
    for (const cat of UCM_CATEGORIES) {
      const st = catStates.get(cat.id);
      if (st === 'off' || st === 'exclude') offCats.push(cat.id);
      else onCats.push(cat.id);
    }
    const include = offCats.length > 0 ? onCats : [];
    const exclude = offCats;
    const qClean = String(queryStr || '').trim();
    const providers = [...selectedProviders];
    discoveryState.lastQuery = qClean;
    discoveryState.lastSortMode = sortMode;
    discoveryState.lastProviders = providers;
    discoveryState.lastCategoryStates = new Map(catStates);
    discoveryState.lastUnknownPolicy = unknownPolicy;
    discoveryState.confirmed = [];
    discoveryState.possible = [];
    discoveryState.providerStatuses.clear();
    discoveryState.lastSeq = 0;
    discoveryState.searchStatus = 'running';
    discoveryState.hasMore = false;
    discoveryState.searchMetrics = null;
    discoveryState.roundsLoaded = 0;
    discoveryState.lastRoundStartIndex = 0;
    discoveryState.loadingMore = false;
    updateBanner.hidden = true;
    possibleWrap.hidden = true;
    resultsGrid.replaceChildren(loading());
    updateSearchStatusLine();

    try {
      const started = await api('/search/sessions', {
        method: 'POST',
        body: {
          query: qClean,
          providers,
          categories: { include, exclude, unknownPolicy },
          sortMode,
          pageSize: 24,
          forceRefresh: forceNew,
        },
        withSite: false,
      });
      if (version !== routeVersion) return;
      discoveryState.activeSessionId = started.sessionId;
      connectSessionStream(started.sessionId);
    } catch (e) {
      if (version !== routeVersion) return;
      discoveryState.searchStatus = 'completed';
      resultsGrid.replaceChildren(errorBox(e, () => void startProgressiveSearch(qClean, true)));
      updateSearchStatusLine();
    }
  }

  async function loadNextRound() {
    const sid = discoveryState.activeSessionId;
    if (!sid || version !== routeVersion) return;
    if (discoveryState.loadingMore || discoveryState.searchStatus === 'running' || !discoveryState.hasMore) return;
    discoveryState.loadingMore = true;
    discoveryState.lastRoundStartIndex = discoveryState.confirmed.length;
    updateSearchStatusLine();
    try {
      const res = await api(`/search/sessions/${encodeURIComponent(sid)}/more`, { method: 'POST', body: {}, withSite: false });
      if (version !== routeVersion || discoveryState.activeSessionId !== sid) return;
      discoveryState.hasMore = Boolean(res.hasMore);
      if (res.fetching) {
        discoveryState.searchStatus = 'running';
        updateSearchStatusLine();
        connectSessionStream(sid);
        return;
      }
      if (res.delivered > 0) {
        const evRes = await api(`/search/sessions/${encodeURIComponent(sid)}/events?after=${discoveryState.lastSeq}`, { withSite: false });
        if (version !== routeVersion || discoveryState.activeSessionId !== sid) return;
        for (const ev of evRes.events || []) applyStreamEvent(ev);
        discoveryState.hasMore = Boolean(evRes.hasMore);
      }
      discoveryState.loadingMore = false;
      discoveryState.roundsLoaded = (discoveryState.roundsLoaded || 0) + 1;
      updateSearchStatusLine();
      if (discoveryState.roundsLoaded < 2 && discoveryState.hasMore) {
        void loadNextRound();
      } else {
        observeLastRound();
      }
    } catch (e) {
      discoveryState.loadingMore = false;
      toast('自动加载下一轮失败：' + e.message);
      updateSearchStatusLine();
    }
  }

  // Restore previous search session cleanly without re-running queries!
  const forceRun = params.get('run') === '1';
  if (!forceRun && discoveryState.activeSessionId && (urlQuery === null || urlQuery.trim() === discoveryState.lastQuery) && discoveryState.confirmed.length) {
    resultsGrid.replaceChildren(...discoveryState.confirmed.map((it) => buildUnifiedWorkCard(it, onSplit)));
    renderProviderBadges();
    renderPossibleSection();
    updateSearchStatusLine();
    if (discoveryState.searchStatus === 'running') {
      connectSessionStream(discoveryState.activeSessionId);
    } else if (discoveryState.roundsLoaded < 2 && discoveryState.hasMore) {
      void loadNextRound();
    } else {
      observeLastRound();
    }
    requestAnimationFrame(() => window.scrollTo(0, discoveryState.scrollY || 0));
  } else if (urlQuery !== null || forceRun) {
    if (typeof searchTokens !== 'undefined' && urlQuery !== null) {
      searchTokens.set(urlQuery);
      window.syncEhSearchUi?.();
    }
    void startProgressiveSearch(urlQuery || '', true);
  } else {
    statusLine.replaceChildren(h('span', { class: 'muted' }, '在上方搜索框输入关键词、作者或标签即可开始跨站搜索。'));
  }
}

// Keep alias for backward compatibility with `#/fss` bookmarks
async function viewFederatedSearch(params = new URLSearchParams()) {
  return viewDiscoveryHome('search', params);
}

/**
 * Search & Sorting Settings panel for Management UI (no technical FSS jargon).
 */
function fssSettingsPanel() {
  const unknownSel = h('select', { id: 'fssUnknownPolicy' },
    h('option', { value: 'exclude' }, '排除未知分类（严格）'),
    h('option', { value: 'separate' }, '移入待核验区'),
    h('option', { value: 'include' }, '允许未知分类'));
  const persCheck = h('input', { type: 'checkbox' });
  const alphaInput = h('input', { type: 'number', min: 0, max: 0.75, step: 0.05 });
  const tauInput = h('input', { type: 'number', min: 1, max: 365, step: 1 });
  const concInput = h('input', { type: 'number', min: 1, max: 8, step: 1 });
  const lang = window.i18n?.current;
  const labels = lang === 'en'
    ? ['EH stars', 'EX stars', 'Quality weight (%)', 'Exploration (%)', 'Minimum color covers (%)', 'RGB difference', 'Color pixels (%)', 'Check cover color']
    : lang === 'zh-TW'
      ? ['EH 最低星級', 'EX 最低星級', '品質權重 (%)', '探索比例 (%)', '最低彩色封面比例 (%)', 'RGB 色差', '彩色像素比例 (%)', '偵測彩色封面']
      : ['EH 最低星级', 'EX 最低星级', '质量权重 (%)', '探索比例 (%)', '最低彩色封面比例 (%)', 'RGB 色差', '彩色像素比例 (%)', '检测彩色封面'];
  const fields = { eh: 4, ex: 4, quality: 25, rate: 1, minimum: 90, chroma: 15, ratio: 10 };
  const controls = {};
  const color = h('input', { type: 'checkbox' });
  let weights = {};
  const statsBox = h('p', { class: 'muted' });
  const statsLabels = lang === 'en'
    ? ['Candidates', 'Below threshold', 'Missing quality', 'Color', 'Gray', 'Unknown', 'Cache hits %', 'Color output %', 'Exploration %', 'Filter ms (total)', 'First screen ms (last)']
    : lang === 'zh-TW'
      ? ['候選', '未達標', '缺少品質資料', '彩色', '灰階', '未知', '快取命中 %', '彩色輸出 %', '探索 %', '累積篩選 ms', '最近首屏 ms']
      : ['候选', '未达标', '缺少质量数据', '彩色', '灰度', '未知', '缓存命中 %', '彩色输出 %', '探索 %', '累计筛选 ms', '最近首屏 ms'];
  const policyFields = Object.keys(fields).map((key, i) => {
    controls[key] = h('input', { type: 'number', required: true, min: key === 'rate' ? 1 : 0,
      max: [5, 5, 100, 5, 100, 255, 100][i], step: key === 'chroma' ? 1 : 0.1 });
    return h('label', {}, labels[i], controls[key]);
  });
  const thresholds = new Map();
  let savedThresholds = {};
  for (const provider of window.ProviderRegistry?.all() || []) {
    const spec = provider.capabilities?.community?.popularity;
    if (!spec) continue;
    const input = h('input', { type: 'number', required: true, min: 0, max: 1e12, step: 1, value: spec.minimum });
    thresholds.set(provider.id, input);
    const name = provider.metadata?.shortName || provider.id;
    policyFields.push(h('label', {}, name + ' · ' + (spec.labels?.[lang] || spec.label), input));
  }
  const coverMatchInput = h('input', { type: 'number', min: 50, max: 99, step: 1 });
  const exclBoxes = new Map();
  const exclGroup = h('div', { class: 'user-sites-grid' },
    ...UCM_CATEGORIES.map((c) => {
      const cb = h('input', { type: 'checkbox', value: c.id });
      exclBoxes.set(c.id, cb);
      return h('label', { class: 'checkbox-label user-site-option' }, cb, h('span', {}, c.zhLabel));
    }));

  const saveBtn = h('button', { type: 'submit', class: 'primary', disabled: true }, '保存搜索设置');
  const clearExpBtn = h('button', { type: 'button' }, '清理曝光记录');
  const status = h('p', { class: 'muted', role: 'status' });

  const form = h('form', { class: 'form' },
    h('label', { for: 'fssUnknownPolicy' }, '未知分类处理策略', unknownSel),
    h('fieldset', { class: 'user-sites-fieldset' },
      h('legend', {}, '全局默认排除分类（单次搜索可覆盖）'),
      exclGroup),
    h('label', { class: 'checkbox-label' }, persCheck, '启用经典作品动态降权与个性化曝光衰减'),
    h('div', { class: 'filter-values' },
      h('label', {}, '衰减强度 α (0–0.75)', alphaInput),
      h('label', {}, '恢复周期 τ（天）', tauInput),
      h('label', {}, '最大并发数 (1–8)', concInput),
      h('label', {}, '封面图像匹配阈值（%，默认 75）', coverMatchInput)),
    h('div', { class: 'filter-values' }, ...policyFields),
    h('label', { class: 'checkbox-label' }, color, labels[7]), statsBox,
    status,
    h('div', { class: 'row' }, saveBtn, clearExpBtn));

  void loadFssSettings(true).then((s) => {
    unknownSel.value = s.unknownCategoryPolicy || 'exclude';
    persCheck.checked = s.personalizationEnabled !== false;
    alphaInput.value = s.decayAlpha ?? 0.35;
    tauInput.value = s.decayTauDays ?? 30;
    concInput.value = s.maxConcurrency ?? 3;
    statsBox.textContent = ['recalled', 'below', 'missing', 'color', 'gray', 'unknown', 'hitPct', 'colorPct', 'explorePct', 'filterMs', 'firstMs']
      .map((key, i) => statsLabels[i] + ' ' + (s.admissionStats?.[key]?.toFixed(key.endsWith('Pct') ? 1 : 0) ?? '—')).join(' · ');
    weights = s.rankingWeights || {};
    color.checked = s.admission?.color !== false;
    savedThresholds = s.admission?.providers || {};
    for (const [id, input] of thresholds) {
      if (savedThresholds[id] != null) input.value = savedThresholds[id];
    }
    for (const [key, fallback] of Object.entries(fields)) {
      const value = key === 'quality' ? weights.bayesianQuality : s.admission?.[key];
      controls[key].value = value == null ? fallback : Math.round(value * (['quality', 'rate', 'minimum', 'ratio'].includes(key) ? 100 : 1) * 10) / 10;
    }
    coverMatchInput.value = Math.round((s.coverMatchThreshold ?? 0.75) * 100);
    const ex = new Set(s.defaultExcludedCategories || []);
    for (const [id, cb] of exclBoxes.entries()) cb.checked = ex.has(id);
    saveBtn.disabled = false;
  });

  form.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    saveBtn.disabled = true;
    status.textContent = '';
    const defaultExcludedCategories = [...exclBoxes.entries()]
      .filter(([, cb]) => cb.checked)
      .map(([id]) => id);
    try {
      const saved = await api('/search/settings', {
        method: 'POST',
        body: {
          mode: 'federated',
          unknownCategoryPolicy: unknownSel.value,
          defaultExcludedCategories,
          personalizationEnabled: persCheck.checked,
          decayAlpha: Number(alphaInput.value),
          decayTauDays: Number(tauInput.value),
          maxConcurrency: Number(concInput.value),
          admission: {
            ...Object.fromEntries(Object.entries(controls).filter(([key]) => key !== 'quality').map(([key, input]) =>
              [key, Number(input.value) / (['rate', 'minimum', 'ratio'].includes(key) ? 100 : 1)])),
            providers: { ...savedThresholds, ...Object.fromEntries(
              [...thresholds].map(([id, input]) => [id, Number(input.value)])) },
            color: color.checked,
          },
          rankingWeights: { ...weights, bayesianQuality: Number(controls.quality.value) / 100 },
          coverMatchThreshold: Math.min(0.99, Math.max(0.50, Number(coverMatchInput.value) / 100)),
        },
        withSite: false,
      });
      discoveryState.settings = saved;
      status.textContent = '搜索与排序设置已保存。';
      toast('搜索设置已保存');
    } catch (e) {
      status.textContent = e.message;
    } finally {
      saveBtn.disabled = false;
    }
  });

  clearExpBtn.addEventListener('click', async () => {
    if (!await m3Confirm('确定清理个性化曝光记录？不会删除阅读历史、收藏或下载。', { title: '清理曝光记录', confirmText: '清理', danger: true })) return;
    clearExpBtn.disabled = true;
    try {
      await api('/search/exposure/clear', { method: 'POST', body: { all: true }, withSite: false });
      toast('已清理曝光记录');
    } catch (e) {
      toast('清理失败：' + e.message);
    } finally {
      clearExpBtn.disabled = false;
    }
  });

  return h('section', { class: 'panel', id: 'fssSettings' },
    h('h2', {}, '搜索与排序设置'),
    h('p', { class: 'muted' }, '调整搜索并发、默认屏蔽分类和推荐去重周期。'),
    form);
}

/**
 * Panel 1 of 「偏好推荐」: Local DINOv2 Small 8-bit Visual Model & ONNX Runtime Management.
 */
function visualModelSettingsPanel(sharedRecSettingsPromise = null) {
  const enableCheck = h('input', { type: 'checkbox' });
  const visualSchedCheck = h('input', { type: 'checkbox' });
  const visualTimeInput = h('input', { type: 'text', value: '03:00', placeholder: '03:00, 12:00, 21:00' });
  const saveVisualSchedBtn = h('button', { type: 'button', class: 'primary' }, '保存视觉计算计划');
  const computeNowBtn = h('button', { type: 'button' }, '立即计算视觉偏好');
  const visualSchedInfo = h('p', { class: 'muted' });
  const infoBox = h('div', { class: 'profile-metrics-grid' });
  const downloadBtn = h('button', { type: 'button', class: 'primary' }, '下载视觉模型');
  const unloadBtn = h('button', { type: 'button' }, '释放模型内存');
  const deleteBtn = h('button', { type: 'button', class: 'm3-danger-btn' }, '删除视觉模型');
  const status = h('p', { class: 'muted', role: 'status' });

  const fmtSize = (b) => (typeof formatBytes === 'function' ? formatBytes(b) : `${Number(b) || 0} B`);

  const renderVisualSchedule = (recSettings, visualStatus) => {
    if (recSettings) {
      enableCheck.checked = Boolean(recSettings.visualEnabled);
      visualSchedCheck.checked = recSettings.visualScheduleEnabled !== false;
      visualTimeInput.value = recSettings.visualScheduleTimes?.join(', ') || recSettings.visualScheduleTime || '03:00';
    }
    const vs = visualStatus || {};
    const stateMap = { idle: '空闲', running: '后台计算中', failed: '上次计算失败' };
    const lastStr = vs.lastComputedAt ? new Date(vs.lastComputedAt).toLocaleString() : '尚未计算';
    const nextStr = vs.nextScheduledAt ? new Date(vs.nextScheduledAt).toLocaleString() : '未启用';
    visualSchedInfo.textContent = `视觉偏好定时计算：${stateMap[vs.state] || vs.state || '空闲'} · 上次计算：${lastStr} · 下次预计：${nextStr}`;
  };

  const renderModel = (m, recSettings, visualStatus) => {
    renderVisualSchedule(recSettings, visualStatus);
    const stateLabel = m.downloading
      ? '下载中…'
      : m.ready
        ? (m.loaded ? '已就绪（运行中）' : '已就绪（按需加载）')
        : '未下载';
    infoBox.replaceChildren(
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '模型规格'),
        h('strong', { 'data-no-i18n': 'true' }, 'DINOv2 Small 8-bit · 224×224 → 384d (FP16 768 B)')),
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '状态与设备'),
        h('strong', {}, `${stateLabel} · ${m.device || 'CPU'} (${m.threads || 2} 线程 / 并发 ${m.concurrency || 1})`)),
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '模型与运行库大小'),
        h('strong', { 'data-no-i18n': 'true' },
          `模型 ${fmtSize(m.modelBytes)} · 运行库 ${fmtSize(m.runtimeBytes)} · Apache-2.0`)),
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '推理统计'),
        h('strong', { 'data-no-i18n': 'true' },
          `加载 ${m.lastLoadMs ? `${m.lastLoadMs} ms` : '—'} · 累计 ${m.totalInferences ?? 0} 次 · 均值 ${m.avgInferenceMs ?? 0} ms`)));
    downloadBtn.disabled = Boolean(m.downloading);
    downloadBtn.textContent = m.ready ? '校验 / 重新下载模型' : '下载视觉模型（约 24.4 MB）';
    unloadBtn.disabled = !m.loaded;
    deleteBtn.disabled = !m.modelDownloaded;
    computeNowBtn.disabled = !m.ready || !enableCheck.checked;
  };

  const refresh = async () => {
    try {
      const [m, rec] = await Promise.all([
        api('/visual/model', { withSite: false }),
        sharedRecSettingsPromise || api('/recommendations/settings', { withSite: false }),
      ]);
      renderModel(m, rec.settings, rec.visualStatus);
    } catch (e) {
      status.textContent = e.message;
    }
  };
  void refresh();

  const saveVisualConfig = async (msg) => {
    saveVisualSchedBtn.disabled = true;
    status.textContent = msg || '正在保存视觉计算设置…';
    try {
      const updated = await api('/recommendations/settings', {
        method: 'POST',
        body: {
          visualEnabled: enableCheck.checked,
          visualScheduleEnabled: visualSchedCheck.checked,
          visualScheduleTimes: visualTimeInput.value.split(/[,，\s]+/).filter(Boolean),
        },
        withSite: false,
      });
      renderVisualSchedule(updated.settings, updated.visualStatus);
      computeNowBtn.disabled = !enableCheck.checked;
      status.textContent = enableCheck.checked
        ? `已保存视觉推荐与每日定时计算计划（${visualTimeInput.value}）。`
        : '已关闭视觉推荐（自动使用标签/作者/质量综合推荐）。';
      toast('视觉偏好设置已保存');
    } catch (e) {
      status.textContent = e.message;
    } finally {
      saveVisualSchedBtn.disabled = false;
    }
  };

  enableCheck.addEventListener('change', () => void saveVisualConfig('正在保存视觉推荐开关…'));
  saveVisualSchedBtn.addEventListener('click', () => void saveVisualConfig('正在保存视觉偏好定时计算计划…'));

  computeNowBtn.addEventListener('click', async () => {
    computeNowBtn.disabled = true;
    status.textContent = '正在后台批量计算视觉偏好向量并更新画像…';
    try {
      const res = await api('/visual/compute-now?wait=1', { method: 'POST', body: { wait: true }, withSite: false });
      renderVisualSchedule(null, res.visualStatus);
      status.textContent = `视觉偏好计算完成：处理 ${res.visualStatus?.lastProcessedUsers ?? 0} 个账号，新提取 ${res.visualStatus?.lastEmbeddingsComputed ?? 0} 个向量。`;
      toast('视觉偏好计算完成');
      void document.getElementById('visualProfileMap')?.refreshProfileMap?.();
    } catch (e) {
      status.textContent = '计算失败：' + e.message;
    } finally {
      computeNowBtn.disabled = !enableCheck.checked;
    }
  });

  downloadBtn.addEventListener('click', async () => {
    downloadBtn.disabled = true;
    status.textContent = '正在下载 DINOv2 Small 8-bit 模型与 ONNX Runtime 并校验 SHA256，请稍候…';
    try {
      const res = await api('/visual/model/download', { method: 'POST', body: {}, withSite: false });
      renderModel(res.model, null, null);
      status.textContent = '视觉模型下载与完整性校验完成。';
      toast('视觉模型已就绪');
    } catch (e) {
      status.textContent = '下载失败：' + e.message;
      downloadBtn.disabled = false;
    }
  });

  unloadBtn.addEventListener('click', async () => {
    try {
      const res = await api('/visual/model/unload', { method: 'POST', body: {}, withSite: false });
      renderModel(res.model, null, null);
      status.textContent = '已释放 ONNX 模型内存（模型文件仍保留在本地）。';
    } catch (e) {
      status.textContent = e.message;
    }
  });

  deleteBtn.addEventListener('click', async () => {
    if (!await m3Confirm('确定删除本地 DINOv2 视觉模型文件？不会删除个人画像、历史记录或收藏。', { title: '删除视觉模型', confirmText: '删除', danger: true })) return;
    try {
      const res = await api('/visual/model/delete', { method: 'POST', body: {}, withSite: false });
      renderModel(res.model, null, null);
      status.textContent = '已删除本地视觉模型文件。';
      toast('已删除视觉模型');
    } catch (e) {
      status.textContent = e.message;
    }
  });

  return h('section', { class: 'panel', id: 'visualModelSettings' },
    h('h2', {}, '视觉模型与向量'),
    h('p', { class: 'muted' }, '使用本地视觉模型分析画风偏好，按设定的时间定时整理，不影响日常浏览速度。'),
    h('div', { class: 'form' },
      h('label', { class: 'checkbox-label' }, enableCheck, '启用本地视觉推荐（关闭后推荐系统仍可正常运作）'),
      h('label', { class: 'checkbox-label' }, visualSchedCheck, '每日定时计算视觉偏好'),
      h('div', { class: 'filter-values' },
        h('label', {}, '每日计算时刻（本地时区，HH:MM，逗号分隔，最多 12 个）', visualTimeInput)),
      h('p', { class: 'muted' }, '首次会整理已有历史，之后只处理新增或重读的作品。'),
      visualSchedInfo,
      h('div', { class: 'row' }, saveVisualSchedBtn, computeNowBtn),
      infoBox,
      status,
      h('div', { class: 'row' }, downloadBtn, unloadBtn, deleteBtn),
      h('p', { class: 'muted' }, '手动触发增量整理、刷新画像图或重新生成偏好画像。'),
      h('div', { class: 'row', style: { flexWrap: 'wrap', gap: '8px' } },
        h('button', {
          id: 'modelHistoryImport', type: 'button', class: 'primary',
          onclick: () => void document.getElementById('visualProfileMap')?.startHistoryImport?.(),
        }, '从阅读历史生成向量'),
        h('button', {
          id: 'modelRepairTags', type: 'button',
          onclick: () => void document.getElementById('visualProfileMap')?.repairProfileTags?.(),
        }, '修复标签数据'),
        h('button', {
          id: 'modelRefreshMap', type: 'button',
          onclick: () => void document.getElementById('visualProfileMap')?.refreshProfileMap?.(),
        }, '刷新画像图'),
        h('button', {
          id: 'modelRebuildProfile', type: 'button',
          onclick: () => void document.getElementById('visualProfileMap')?.rebuildUserProfile?.(),
        }, '重建用户画像')),
      h('p', { id: 'modelHistoryStatus', class: 'muted', role: 'status' })));
}

/**
 * Panel 2 of 「偏好推荐」: Per-User Dynamic Profile Status, CTR Calibration, Drift Vector & Export/Reset.
 */
function userProfileCalibrationPanel() {
  const toggleCheck = h('input', { type: 'checkbox' });
  const metricsBox = h('div', { class: 'profile-metrics-grid' });
  const driftBox = h('div', { class: 'profile-drift-row' });
  const saveBtn = h('button', { type: 'button', class: 'primary', disabled: true }, '保存设置');
  const recalBtn = h('button', { type: 'button' }, '手动重新校准画像');
  const exportBtn = h('button', { type: 'button' }, '导出个人画像');
  const resetBtn = h('button', { type: 'button', class: 'm3-danger-btn' }, '重置个人画像');
  const status = h('p', { class: 'muted', role: 'status' });
  let lastQueueState = {};

  const modeLabels = {
    GENERAL: '综合推荐 (GENERAL)',
    PERSONALIZED: '画像推荐 (PERSONALIZED)',
    RECOVERY: '恢复学习 (RECOVERY)',
  };

  const renderProfile = (data) => {
    const p = data?.profile || {};
    if (data?.queueState) lastQueueState = data.queueState;
    const qs = data?.queueState || lastQueueState || {};
    toggleCheck.checked = p.personalizationEnabled !== false;
    saveBtn.disabled = false;
    const matPct = Math.round((p.maturityProgress || 0) * 100);
    const ctrText = typeof p.recentCtr === 'number'
      ? `${(p.recentCtr * 100).toFixed(2)}%`
      : '暂无结算窗口';
    const progressSamples = p.mode === 'RECOVERY' ? (p.recoveryValidSamples ?? 0) : (p.validSampleCount ?? 0);

    metricsBox.replaceChildren(
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '当前推荐模式'),
        h('strong', {}, modeLabels[p.mode] || p.mode || 'GENERAL')),
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '画像成熟进度'),
        h('strong', { 'data-no-i18n': 'true' }, `${progressSamples} / ${p.maturityTarget ?? 20} (${matPct}%)`)),
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '有效阅读样本 / 视觉中心'),
        h('strong', { 'data-no-i18n': 'true' },
          `有效样本 ${p.validSampleCount ?? 0} · 正向 ${p.positiveCenterCount ?? 0} / 短期 ${p.shortCenterCount ?? 0} / 负向 ${p.negativeCenterCount ?? 0}`)),
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '最近有效 CTR / 窗口进度'),
        h('strong', { 'data-no-i18n': 'true' },
          `${ctrText}（当前窗口 ${p.pendingWindowClicks ?? 0} / ${p.pendingWindowImpressions ?? 0}，目标 ${p.ctrMinImpressions ?? 100}）`)),
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '推荐队列累计状态'),
        h('strong', { 'data-no-i18n': 'true' },
          `已发布 ${qs.totalBatches ?? 0} 批 · 待发布累计 ${qs.pendingHits ?? 0} · 队尾 POP ${qs.totalPopped ?? 0}`)));

    const d = p.driftCounters || {};
    const dims = [
      ['整体', d.overall ?? 0],
      ['视觉', d.visual ?? 0],
      ['标签', d.tags ?? 0],
      ['作者', d.authors ?? 0],
      ['语言', d.language ?? 0],
      ['页数', d.reading_cost ?? 0],
    ];
    driftBox.replaceChildren(
      h('span', { class: 'muted' }, `偏移计数向量（回退阈值 ${p.driftRollbackThreshold ?? 3}）：`),
      ...dims.map(([k, v]) => h('span', {
        class: `profile-drift-chip${v > 0 ? ' is-warn' : ''}`,
        'data-no-i18n': 'true',
      }, `${k} ${v}`)));
  };

  const refresh = async () => {
    try {
      const data = await api('/profile/status', { withSite: false });
      renderProfile(data);
    } catch (e) {
      status.textContent = e.message;
      saveBtn.disabled = false;
    }
  };
  void refresh();

  saveBtn.addEventListener('click', async () => {
    saveBtn.disabled = true;
    status.textContent = '';
    try {
      const res = await api('/profile/toggle', { method: 'POST', body: { enabled: toggleCheck.checked }, withSite: false });
      renderProfile({ profile: res.profile });
      status.textContent = toggleCheck.checked ? '已保存：已开启个性化学习。' : '已保存：已暂停个性化学习。';
      toast(toggleCheck.checked ? '已开启个性化学习' : '已暂停个性化学习');
    } catch (e) {
      status.textContent = e.message;
    } finally {
      saveBtn.disabled = false;
    }
  });

  recalBtn.addEventListener('click', async () => {
    recalBtn.disabled = true;
    try {
      const res = await api('/profile/recalibrate', { method: 'POST', body: { deep: true }, withSite: false });
      renderProfile({ profile: res.profile });
      status.textContent = '已完成深度画像重新校准。';
      toast('画像重新校准完成');
    } catch (e) {
      status.textContent = e.message;
    } finally {
      recalBtn.disabled = false;
    }
  });

  exportBtn.addEventListener('click', async () => {
    try {
      const res = await api('/profile/export', { withSite: false });
      const blob = new Blob([JSON.stringify(res.profile, null, 2)], { type: 'application/json' });
      const url = URL.createObjectURL(blob);
      const a = document.createElement('a');
      a.href = url;
      a.download = res.filename || 'eh-web-profile.json';
      a.click();
      setTimeout(() => URL.revokeObjectURL(url), 1000);
      toast('已导出个人画像文件');
    } catch (e) {
      status.textContent = '导出失败：' + e.message;
    }
  });

  resetBtn.addEventListener('click', async () => {
    if (!await m3Confirm('确定重置当前用户的动态学习画像与反馈统计？不会删除阅读历史、收藏或下载文件。', { title: '重置个人画像', confirmText: '重置', danger: true })) return;
    try {
      const res = await api('/profile/reset', { method: 'POST', body: {}, withSite: false });
      renderProfile({ profile: res.profile });
      status.textContent = '已重置个人画像（阅读历史、收藏与下载保留不变）。';
      toast('已重置个人画像');
    } catch (e) {
      status.textContent = e.message;
    }
  });

  return h('section', { class: 'panel', id: 'userProfileCalibration' },
    h('h2', {}, '动态画像与校准'),
    h('p', { class: 'muted' }, '每个账号独立保存各自的兴趣画像，不受清理缓存影响。'),
    h('div', { class: 'form' },
      h('label', { class: 'checkbox-label' }, toggleCheck, '启用个性化学习（关闭后仅使用综合推荐，不删除历史记录）'),
      metricsBox,
      driftBox,
      status,
      h('div', { class: 'row' }, saveBtn, recalBtn, exportBtn, resetBtn)));
}

/**
 * Panel 3 of 「偏好推荐」: Recommendation Schedule, Manual Next Batch & All 12 Section-13 Tuning Parameters.
 */
function recommendationSettingsPanel(sharedRecSettingsPromise = null) {
  const startupCheck = h('input', { type: 'checkbox' });
  const schedCheck = h('input', { type: 'checkbox' });
  const timesInput = h('input', { type: 'text', placeholder: '08:00, 12:00, 18:00, 22:00' });

  const mkNum = (min, max, step = 1) => h('input', { type: 'number', min, max, step });
  const batchSizeIn = mkNum(5, 60, 1);
  const queueLimitIn = mkNum(20, 1000, 10);
  const embedTargetIn = mkNum(5, 60, 1);
  const maturityIn = mkNum(1, 500, 1);
  const validReadIn = mkNum(21, 100, 1);
  const satPagesIn = mkNum(21, 300, 1);
  const ctrPosIn = mkNum(1, 50, 0.5);
  const ctrNegIn = mkNum(0.5, 25, 0.5);
  const ctrMinImpIn = mkNum(10, 2000, 10);
  const driftRollIn = mkNum(1, 20, 1);
  const lightCalIn = mkNum(5, 200, 5);
  const deepCalIn = mkNum(20, 2000, 10);

  const saveBtn = h('button', { type: 'submit', class: 'primary', disabled: true }, '保存推荐策略');
  const nextBatchBtn = h('button', { type: 'button' }, '手动获取下一批推荐');
  const infoText = h('p', { class: 'muted' }, '正在加载推荐状态…');
  const status = h('p', { class: 'muted', role: 'status' });

  const renderInfo = (data) => {
    const s = data?.settings || {};
    const t = s.tuning || {};
    const st = data?.status || {};
    startupCheck.checked = s.refreshOnStartup !== false;
    schedCheck.checked = s.scheduleEnabled !== false;
    timesInput.value = (s.scheduleTimes || ['08:00', '12:00', '18:00', '22:00']).join(', ');
    batchSizeIn.value = t.batchSize ?? 20;
    queueLimitIn.value = t.queueLimit ?? 200;
    embedTargetIn.value = t.embeddingHitTarget ?? 20;
    maturityIn.value = t.maturitySampleCount ?? 20;
    validReadIn.value = t.validReadPages ?? 21;
    satPagesIn.value = t.saturationPages ?? 40;
    ctrPosIn.value = +((t.ctrPositiveThreshold ?? 0.05) * 100).toFixed(2);
    ctrNegIn.value = +((t.ctrNegativeThreshold ?? 0.02) * 100).toFixed(2);
    ctrMinImpIn.value = t.ctrMinImpressions ?? 100;
    driftRollIn.value = t.driftRollbackThreshold ?? 3;
    lightCalIn.value = t.lightCalibrationInterval ?? 20;
    deepCalIn.value = t.deepCalibrationInterval ?? 200;

    const lastStr = st.lastSuccessAt ? new Date(st.lastSuccessAt).toLocaleString() : '尚未生成';
    const nextStr = st.nextScheduledAt ? new Date(st.nextScheduledAt).toLocaleString() : '已关闭';
    const stateMap = { idle: '空闲', running: '后台刷新中', failed: '上次刷新失败（保留旧快照）' };
    infoText.textContent = `任务状态：${stateMap[st.state] || st.state || '空闲'} · 上次成功：${lastStr} · 下次预计：${nextStr}`;
    saveBtn.disabled = false;
  };

  void (sharedRecSettingsPromise || api('/recommendations/settings', { withSite: false })).then(renderInfo).catch((e) => {
    infoText.textContent = e.message;
  });

  const form = h('form', { class: 'form' },
    infoText,
    h('label', { class: 'checkbox-label' }, startupCheck, '启动后端时自动检查历史引导画像并在后台刷新推荐'),
    h('label', { class: 'checkbox-label' }, schedCheck, '启用每日定时后台刷新（使用服务端本地时区）'),
    h('label', {}, '每日刷新时刻（HH:MM，逗号分隔，可设多个）', timesInput),
    h('div', { class: 'filter-values rec-tuning-grid' },
      h('label', {}, '每轮新增推荐', batchSizeIn),
      h('label', {}, '推荐队列上限', queueLimitIn),
      h('label', {}, 'Embedding 累计命中目标', embedTargetIn),
      h('label', {}, '画像成熟样本量', maturityIn),
      h('label', {}, '有效样本最低作品总页数', validReadIn),
      h('label', {}, '兴趣评分饱和页数', satPagesIn),
      h('label', {}, 'CTR 正反馈阈值 (%)', ctrPosIn),
      h('label', {}, 'CTR 负反馈阈值 (%)', ctrNegIn),
      h('label', {}, 'CTR 最小曝光窗口', ctrMinImpIn),
      h('label', {}, '画像偏移回退阈值', driftRollIn),
      h('label', {}, '轻量校准样本间隔', lightCalIn),
      h('label', {}, '深度校准样本间隔', deepCalIn)),
    status,
    h('div', { class: 'row' }, saveBtn, nextBatchBtn));

  form.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    saveBtn.disabled = true;
    status.textContent = '';
    const scheduleTimes = timesInput.value.split(/[,，\s]+/).map((s) => s.trim()).filter(Boolean);
    try {
      const updated = await api('/recommendations/settings', {
        method: 'POST',
        body: {
          refreshOnStartup: startupCheck.checked,
          scheduleEnabled: schedCheck.checked,
          scheduleTimes,
          tuning: {
            batchSize: Number(batchSizeIn.value) || 20,
            queueLimit: Number(queueLimitIn.value) || 200,
            embeddingHitTarget: Number(embedTargetIn.value) || 20,
            maturitySampleCount: Number(maturityIn.value) || 20,
            validReadPages: Number(validReadIn.value) || 21,
            saturationPages: Number(satPagesIn.value) || 40,
            ctrPositiveThreshold: (Number(ctrPosIn.value) || 5) / 100,
            ctrNegativeThreshold: (Number(ctrNegIn.value) || 2) / 100,
            ctrMinImpressions: Number(ctrMinImpIn.value) || 100,
            driftRollbackThreshold: Number(driftRollIn.value) || 3,
            lightCalibrationInterval: Number(lightCalIn.value) || 20,
            deepCalibrationInterval: Number(deepCalIn.value) || 200,
          },
        },
        withSite: false,
      });
      renderInfo(updated);
      status.textContent = '推荐刷新与策略参数已保存。';
      toast('推荐策略已保存');
    } catch (e) {
      status.textContent = e.message;
      saveBtn.disabled = false;
    }
  });

  nextBatchBtn.addEventListener('click', async () => {
    nextBatchBtn.disabled = true;
    status.textContent = '正在获取下一批推荐作品…';
    try {
      await api('/recommendations/refresh?wait=1', { method: 'POST', body: { wait: true }, withSite: false });
      const latest = await api('/recommendations/settings', { withSite: false });
      renderInfo(latest);
      status.textContent = '下一批推荐已加入队列队首。';
      toast('已获取下一批推荐');
    } catch (e) {
      status.textContent = '获取失败：' + e.message;
    } finally {
      nextBatchBtn.disabled = false;
    }
  });

  return h('section', { class: 'panel', id: 'recommendationSettings' },
    h('h2', {}, '推荐刷新与策略'),
    form);
}

/**
 * Panel 4 of 「偏好推荐」: Durable Personal Preferences & Hard Block Rules.
 */
function personalPreferencesPanel() {
  const prefTagsInput = h('input', { type: 'text', placeholder: '如：female:kemonomimi, 纯爱' });
  const blockTagsInput = h('input', { type: 'text', placeholder: '如：male:guro, scat' });
  const likedAuthorsInput = h('input', { type: 'text', placeholder: '喜欢的作者名（逗号分隔）' });
  const dislikedAuthorsInput = h('input', { type: 'text', placeholder: '屏蔽的作者名（逗号分隔）' });
  const lockLangCheck = h('input', { type: 'checkbox' });
  const lockLangSelect = h('select', { 'aria-label': '锁定推荐语言' },
    h('option', { value: 'chinese' }, '汉语'),
    h('option', { value: 'english' }, '英语'),
    h('option', { value: 'japanese' }, '日语'));
  const lockLangSelectWrap = h('label', { hidden: true }, '选择锁定语言', lockLangSelect);
  const syncLockLangUi = () => {
    lockLangSelectWrap.hidden = !lockLangCheck.checked;
  };
  lockLangCheck.addEventListener('change', syncLockLangUi);
  const idealMinInput = h('input', { type: 'number', min: 1, max: 2000, step: 1 });
  const idealMaxInput = h('input', { type: 'number', min: 1, max: 5000, step: 1 });
  const savePrefBtn = h('button', { type: 'submit', class: 'primary', disabled: true }, '保存个人偏好');
  const clearVisualBtn = h('button', { type: 'button' }, appAdmin ? '清除向量缓存' : '清除个人视觉偏好');
  const prefStatus = h('p', { class: 'muted', role: 'status' });

  // 2-state (ON / OFF) category selector for Recommendation search
  const recCatStates = new Map(
    UCM_CATEGORIES.map((c) => [c.id, ['cosplay', 'misc', 'image_set'].includes(c.id) ? 'off' : 'on']),
  );
  const recCatButtons = new Map();
  const syncRecCatBtn = (cat) => {
    const btn = recCatButtons.get(cat.id);
    if (!btn) return;
    const isOn = recCatStates.get(cat.id) !== 'off';
    btn.dataset.ucmState = isOn ? 'on' : 'off';
    btn.setAttribute('aria-pressed', String(isOn));
  };
  const recCatChips = UCM_CATEGORIES.map((cat) => {
    const btn = h('button', {
      type: 'button',
      class: `m3-filter-chip cat ${cat.cssClass} ucm-orig-chip`,
      'data-cat': cat.id,
      title: '单击切换开 / 关',
      onclick() {
        recCatStates.set(cat.id, recCatStates.get(cat.id) === 'off' ? 'on' : 'off');
        syncRecCatBtn(cat);
      },
    },
    h('span', { class: 'm3-chip-check', 'aria-hidden': 'true' }),
    h('span', { class: 'm3-chip-label' }, cat.zhLabel));
    recCatButtons.set(cat.id, btn);
    syncRecCatBtn(cat);
    return btn;
  });

  const recSelectAllBtn = h('button', {
    type: 'button',
    class: 'm3-text-btn',
    onclick() {
      for (const cat of UCM_CATEGORIES) {
        recCatStates.set(cat.id, 'on');
        syncRecCatBtn(cat);
      }
    },
  }, '全选');
  const recResetCatBtn = h('button', {
    type: 'button',
    class: 'm3-text-btn',
    onclick() {
      for (const cat of UCM_CATEGORIES) {
        recCatStates.set(cat.id, ['cosplay', 'misc', 'image_set'].includes(cat.id) ? 'off' : 'on');
        syncRecCatBtn(cat);
      }
    },
  }, '恢复默认分类');

  let loadedProfile = null;
  void api('/preferences/profile', { withSite: false }).then((res) => {
    loadedProfile = res.profile || {};
    prefTagsInput.value = (loadedProfile.preferredTags || []).join(', ');
    blockTagsInput.value = (loadedProfile.blockedTags || []).join(', ');
    likedAuthorsInput.value = (loadedProfile.likedAuthors || []).join(', ');
    dislikedAuthorsInput.value = (loadedProfile.dislikedAuthors || []).join(', ');
    lockLangCheck.checked = Boolean(loadedProfile.languageLockEnabled);
    lockLangSelect.value = ['chinese', 'english', 'japanese'].includes(loadedProfile.lockedLanguage)
      ? loadedProfile.lockedLanguage
      : 'chinese';
    lockLangSelect.dispatchEvent(new Event('change'));
    syncLockLangUi();
    idealMinInput.value = loadedProfile.idealPageMin ?? 16;
    idealMaxInput.value = loadedProfile.idealPageMax ?? 80;
    const inc = Array.isArray(loadedProfile.includedCategories) ? loadedProfile.includedCategories : [];
    if (inc.length > 0) {
      const incSet = new Set(inc.map((s) => String(s).toLowerCase()));
      for (const cat of UCM_CATEGORIES) {
        recCatStates.set(cat.id, incSet.has(cat.id) ? 'on' : 'off');
        syncRecCatBtn(cat);
      }
    } else {
      const exc = new Set((loadedProfile.excludedCategories || ['cosplay', 'misc', 'image_set']).map((s) => String(s).toLowerCase()));
      for (const cat of UCM_CATEGORIES) {
        recCatStates.set(cat.id, exc.has(cat.id) ? 'off' : 'on');
        syncRecCatBtn(cat);
      }
    }
    savePrefBtn.disabled = false;
  }).catch(() => { savePrefBtn.disabled = false; });

  const prefForm = h('form', { class: 'form' },
    h('div', { class: 'filter-section' },
      h('span', { class: 'filter-heading' }, '推荐搜索分类（单击切换开 / 关，仅在开启的分类中搜索推荐）'),
      h('div', { class: 'filters' }, ...recCatChips),
      h('div', { class: 'row' }, recSelectAllBtn, recResetCatBtn)),
    h('div', { class: 'filter-section' },
      h('label', { class: 'checkbox-label' }, lockLangCheck, '锁定语言（仅影响自动推荐算法，勾选后只推荐所选语言内容）'),
      lockLangSelectWrap),
    h('label', {}, '偏好标签（逗号分隔）', prefTagsInput),
    h('label', {}, '屏蔽标签（硬性规则，绝不进入推荐与探索）', blockTagsInput),
    h('label', {}, '喜欢的作者（逗号分隔）', likedAuthorsInput),
    h('label', {}, '屏蔽的作者（逗号分隔）', dislikedAuthorsInput),
    h('div', { class: 'filter-values' },
      h('label', {}, '理想页数下限', idealMinInput),
      h('label', {}, '理想页数上限', idealMaxInput)),
    prefStatus,
    h('div', { class: 'row' }, savePrefBtn, clearVisualBtn));

  prefForm.addEventListener('submit', async (ev) => {
    ev.preventDefault();
    const includedCategories = UCM_CATEGORIES.filter((c) => recCatStates.get(c.id) !== 'off').map((c) => c.id);
    const excludedCategories = UCM_CATEGORIES.filter((c) => recCatStates.get(c.id) === 'off').map((c) => c.id);
    if (includedCategories.length === 0) {
      prefStatus.textContent = '请至少开启一个推荐搜索分类。';
      toast('请至少开启一个推荐搜索分类');
      return;
    }
    savePrefBtn.disabled = true;
    const splitCsv = (v) => String(v || '').split(/[,，\n]/).map((s) => s.trim()).filter(Boolean);
    const next = {
      ...(loadedProfile || {}),
      includedCategories,
      excludedCategories,
      preferredTags: splitCsv(prefTagsInput.value),
      blockedTags: splitCsv(blockTagsInput.value),
      likedAuthors: splitCsv(likedAuthorsInput.value),
      dislikedAuthors: splitCsv(dislikedAuthorsInput.value),
      languageLockEnabled: lockLangCheck.checked,
      lockedLanguage: lockLangSelect.value || 'chinese',
      idealPageMin: Number(idealMinInput.value) || 16,
      idealPageMax: Number(idealMaxInput.value) || 80,
      onboardingCompleted: true,
    };
    try {
      const saved = await api('/preferences/profile', { method: 'POST', body: next, withSite: false });
      loadedProfile = saved.profile;
      prefStatus.textContent = '个人偏好与屏蔽规则已持久化保存（清理缓存不受影响）。';
      toast('个人偏好已保存');
    } catch (e) {
      prefStatus.textContent = e.message;
    } finally {
      savePrefBtn.disabled = false;
    }
  });

  clearVisualBtn.addEventListener('click', async () => {
    if (!await m3Confirm('清除临时封面 Embedding 向量缓存？已形成的个人画像、标签与作者偏好不受影响。', { title: '清除向量缓存', confirmText: '清除', danger: true })) return;
    try {
      await api('/preferences/visual/clear', { method: 'POST', body: {}, withSite: false });
      toast('已清除向量缓存');
    } catch (e) {
      toast('清除失败：' + e.message);
    }
  });

  return h('section', { class: 'panel', id: 'personalPreferences' },
    h('h2', {}, '个人偏好与屏蔽'),
    prefForm);
}

/**
 * Adapts a raw favorite gallery entry (from `/api/list?type=favorites` or `/api/favorites/unified`)
 * into the RankedWork shape expected by `buildUnifiedWorkCard`.
 */
function galleryToUnifiedFavRanked(g, fallbackSite = 'eh') {
  const pid = String(g?.providerId || g?.site || fallbackSite || 'eh');
  const gid = String(g?.gid || g?.nativeId || '');
  const token = String(g?.token || gid);
  const title = String(g?.title || '');
  const rep = {
    providerId: pid,
    gid,
    token,
    title,
    titleJpn: g?.titleJpn || null,
    thumb: g?.thumb || g?.cover || '',
    category: g?.category || '',
    pages: g?.pages ?? null,
    rating: g?.rating ?? null,
    ratingCount: g?.ratingCount ?? null,
    likes: g?.likes ?? null,
    favorites: g?.favorites ?? null,
    language: g?.language || null,
    uploader: g?.uploader || null,
    posted: g?.posted || null,
    favoriteName: g?.favoriteName || null,
    tags: Array.isArray(g?.tags) ? g.tags : [],
    extra: g?.extra && typeof g.extra === 'object' ? g.extra : {},
  };
  return {
    cluster: {
      workId: `${pid}:${gid}`,
      canonicalTitle: title,
      canonicalCategories: Array.isArray(g?.canonicalCategories) ? g.canonicalCategories : [],
      sources: [pid],
      languages: rep.language ? [rep.language] : [],
      representative: rep,
      editions: [{
        editionId: `${pid}:${gid}`,
        galleries: [{ providerId: pid, nativeId: gid, token, title }],
      }],
    },
    score: { total: 0, pool: 'favorites' },
  };
}

/**
 * New-UI Unified Favorites view (`#/favorites`), independent of legacy `#/list?type=favorites`:
 * - Admin (`appAdmin === true`): displays a source switcher bar to switch between each enabled
 *   provider's favorites (with optional EH/EX favcat sub-filter and cursor pagination).
 * - Ordinary user (`appAdmin === false`): displays a single unified favorites collection across
 *   all allowed sites without per-site separation.
 */
async function viewUnifiedFavorites(params = new URLSearchParams()) {
  const version = routeVersion;
  stopRecBackgroundWatch();

  const countBadge = h('span', { class: 'muted', 'data-no-i18n': 'true' }, '');
  const refreshBtn = h('button', { type: 'button', class: 'm3-text-btn' }, '刷新');
  const head = h('div', { class: 'fav-header' },
    h('div', { class: 'fav-header-left' },
      h('h1', {}, appAdmin ? '收藏夹' : '统一收藏夹'),
      countBadge),
    h('div', { class: 'row' }, refreshBtn));

  const sourceBar = h('div', { class: 'fav-source-bar', role: 'tablist', 'aria-label': '收藏夹来源', hidden: !appAdmin });
  const favCatBar = h('div', { class: 'fav-cat-bar', hidden: true });
  const contentHost = h('div', { class: 'fav-content-host' }, loading());
  const pagerHost = h('div', { class: 'fav-pagination', hidden: true });

  const page = h('section', { class: 'unified-fav-page' },
    head,
    sourceBar,
    favCatBar,
    contentHost,
    pagerHost);
  $main.replaceChildren(page);

  const renderGrid = (galleries, fallbackSite, emptyText) => {
    const list = Array.isArray(galleries) ? galleries : [];
    countBadge.textContent = list.length ? `${list.length} 部` : '';
    if (!list.length) {
      contentHost.replaceChildren(h('div', { class: 'panel fav-empty' },
        h('p', { class: 'muted' }, emptyText)));
      return;
    }
    const grid = h('div', {
      id: 'galleryResults',
      class: `grid unified-work-grid${state.galleryLayout === 'list' ? ' as-list' : ''}`,
    });
    const frag = document.createDocumentFragment();
    list.forEach((g, idx) => {
      const ranked = galleryToUnifiedFavRanked(g, fallbackSite);
      frag.append(buildUnifiedWorkCard(ranked, null, { eager: idx < 8 }));
    });
    grid.append(frag);
    contentHost.replaceChildren(grid);
  };

  if (!appAdmin) {
    const loadUnifiedUserFavorites = async () => {
      contentHost.replaceChildren(loading());
      refreshBtn.disabled = true;
      try {
        const res = await api('/favorites/unified', { withSite: false });
        if (version !== routeVersion) return;
        renderGrid(res.galleries, 'eh', '暂无收藏作品。在任意作品详情页点击收藏后，会统一汇总显示在这里。');
      } catch (e) {
        if (version !== routeVersion) return;
        contentHost.replaceChildren(errorBox(e, () => void loadUnifiedUserFavorites()));
      } finally {
        refreshBtn.disabled = false;
      }
    };
    refreshBtn.addEventListener('click', () => void loadUnifiedUserFavorites());
    await loadUnifiedUserFavorites();
    return;
  }

  // Admin: source switcher bar across all enabled providers that support favorites
  const favProviders = (window.ProviderRegistry?.enabled() || []).filter(
    (p) => allowedSites.includes(p.id) && p.capabilities?.favorites?.supported !== false,
  );
  if (!favProviders.length) {
    sourceBar.hidden = true;
    contentHost.replaceChildren(h('div', { class: 'panel fav-empty' },
      h('p', { class: 'muted' }, '当前没有启用支持收藏夹的来源站点。')));
    return;
  }

  const savedSource = localStorage.getItem('favSource') || '';
  const requestedSite = params.get('site') || '';
  let activeSite = favProviders.some((p) => p.id === requestedSite)
    ? requestedSite
    : (favProviders.some((p) => p.id === savedSource) ? savedSource : favProviders[0].id);
  let activeFavCat = params.get('favcat') || 'all';
  let activeCursor = { next: params.get('next') || '', prev: params.get('prev') || '' };
  let loadSeq = 0;

  const sourceButtons = new Map();
  const syncSourceButtons = () => {
    for (const [id, btn] of sourceButtons.entries()) {
      const on = id === activeSite;
      btn.classList.toggle('is-active', on);
      btn.setAttribute('aria-selected', String(on));
    }
  };

  for (const p of favProviders) {
    const iconUrl = p.metadata?.icon || '';
    const btn = h('button', {
      type: 'button',
      role: 'tab',
      class: 'fav-source-chip',
      'data-fav-source': p.id,
      onclick() {
        if (activeSite === p.id) return;
        activeSite = p.id;
        activeFavCat = 'all';
        activeCursor = { next: '', prev: '' };
        localStorage.setItem('favSource', activeSite);
        syncSourceButtons();
        const qs = new URLSearchParams({ site: activeSite });
        try { history.replaceState(null, '', `#/favorites?${qs}`); } catch { /* ignore */ }
        void loadAdminSourceFavorites();
      },
    },
    iconUrl ? h('img', { class: 'fav-source-icon', src: iconUrl, alt: '', loading: 'lazy' }) : null,
    h('span', { 'data-no-i18n': 'true' }, p.metadata?.name || p.id.toUpperCase()));
    sourceButtons.set(p.id, btn);
    sourceBar.append(btn);
  }
  syncSourceButtons();

  const loadAdminSourceFavorites = async () => {
    const seq = ++loadSeq;
    contentHost.replaceChildren(loading());
    favCatBar.hidden = true;
    pagerHost.hidden = true;
    refreshBtn.disabled = true;

    const qs = new URLSearchParams({ type: 'favorites', site: activeSite });
    if (activeFavCat && activeFavCat !== 'all') qs.set('favcat', activeFavCat);
    if (activeCursor.next) qs.set('next', activeCursor.next);
    else if (activeCursor.prev) qs.set('prev', activeCursor.prev);

    const providerMeta = favProviders.find((p) => p.id === activeSite)?.metadata;
    const providerName = providerMeta?.name || activeSite.toUpperCase();
    try {
      const data = await api('/list?' + qs, { withSite: false });
      if (version !== routeVersion || seq !== loadSeq) return;

      // Render optional provider favorite categories (e.g. EH / EX favcats)
      const favCats = Array.isArray(data.favCats) ? data.favCats : [];
      if (favCats.length) {
        const makeCatChip = (val, label) => h('button', {
          type: 'button',
          class: `m3-filter-chip${activeFavCat === val ? ' is-selected' : ''}`,
          onclick() {
            if (activeFavCat === val) return;
            activeFavCat = val;
            activeCursor = { next: '', prev: '' };
            void loadAdminSourceFavorites();
          },
        }, label);
        favCatBar.replaceChildren(
          makeCatChip('all', '全部收藏'),
          ...favCats.map((c) => makeCatChip(
            String(c.id ?? c.index ?? ''),
            `${c.name || `收藏夹 ${c.id ?? c.index}`}${typeof c.count === 'number' ? ` (${c.count})` : ''}`,
          )),
        );
        favCatBar.hidden = false;
      }

      renderGrid(data.galleries, activeSite, `${providerName} 收藏夹暂无内容。`);

      // Pagination controls
      const hasPrev = Boolean(data.prev);
      const hasNext = Boolean(data.next);
      if (hasPrev || hasNext) {
        pagerHost.replaceChildren(
          h('button', {
            type: 'button',
            disabled: !hasPrev,
            onclick() {
              activeCursor = { next: '', prev: String(data.prev || '') };
              void loadAdminSourceFavorites();
              window.scrollTo({ top: 0, behavior: 'smooth' });
            },
          }, '上一页'),
          h('button', {
            type: 'button',
            class: 'primary',
            disabled: !hasNext,
            onclick() {
              activeCursor = { next: String(data.next || ''), prev: '' };
              void loadAdminSourceFavorites();
              window.scrollTo({ top: 0, behavior: 'smooth' });
            },
          }, '下一页'),
        );
        pagerHost.hidden = false;
      }
    } catch (e) {
      if (version !== routeVersion || seq !== loadSeq) return;
      countBadge.textContent = '';
      const errPanel = h('div', { class: 'panel fav-empty' },
        h('p', { class: 'error' }, `${providerName} 收藏夹加载失败：${e.message}`),
        h('div', { class: 'row' },
          h('button', { type: 'button', class: 'primary', onclick: () => void loadAdminSourceFavorites() }, '重试'),
          h('a', { class: 'm3-text-btn', href: '#/admin?section=account' }, '前往配置账号')));
      contentHost.replaceChildren(errPanel);
    } finally {
      if (seq === loadSeq) refreshBtn.disabled = false;
    }
  };

  refreshBtn.addEventListener('click', () => void loadAdminSourceFavorites());
  await loadAdminSourceFavorites();
}
