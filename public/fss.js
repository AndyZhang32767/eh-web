'use strict';
/* Federated Search System (FSS) Frontend Module:
 * - Unified multi-provider search view (`#/fss`) with Legacy Search live switch
 * - Universal Category Mapping (UCM) 3-state chips (any / include / exclude)
 * - Work-level deduplicated cards + Editions/Galleries modal + manual UGI split
 * - Separate Confirmed vs Possible Matches & Provider Coverage/Optimization status
 * - Session cache restoration (scroll + loaded pages + filters) & display-only exposure reporting
 * - Admin FSS / Ranking / Exploration / Exposure settings panel
 */

const UCM_CATEGORIES = [
  { id: 'doujinshi', label: '同人志' },
  { id: 'manga', label: '漫画' },
  { id: 'artist_cg', label: '画师 CG' },
  { id: 'game_cg', label: '游戏 CG' },
  { id: 'western', label: '欧美' },
  { id: 'non_h', label: '全年龄' },
  { id: 'image_set', label: '图片集' },
  { id: 'cosplay', label: 'Cosplay' },
  { id: 'asian_porn', label: '亚洲成人' },
  { id: 'misc', label: '其他' },
];

const FSS_SORT_MODES = [
  { value: 'balanced', label: '综合排序' },
  { value: 'relevance', label: '相关性优先' },
  { value: 'latest', label: '最新发布' },
  { value: 'quality', label: '质量优先' },
  { value: 'explore', label: '探索模式' },
];

const fssClientState = {
  lastSessionId: null,
  lastQuery: '',
  lastSortMode: 'balanced',
  lastProviders: null,
  lastCategoryStates: null, // Map<id, 'any'|'include'|'exclude'>
  lastUnknownPolicy: 'exclude',
  lastResponse: null,
  allConfirmed: [],
  allPossible: [],
  scrollY: 0,
  settings: null,
};

async function loadFssSettings(force = false) {
  if (!force && fssClientState.settings) return fssClientState.settings;
  try {
    fssClientState.settings = await api('/search/settings', { withSite: false });
  } catch {
    fssClientState.settings = {
      mode: 'federated',
      defaultExcludedCategories: ['cosplay', 'misc', 'image_set'],
      unknownCategoryPolicy: 'exclude',
      rankingWeights: { tagRelevance: 0.65, quality: 0.10, recency: 0.10, popularity: 0.05, exposureFreshness: 0.10 },
      exploration: { highRelevance: 0.60, recent: 0.20, longTail: 0.20 },
      personalizationEnabled: true,
      decayAlpha: 0.35,
      decayTauDays: 30,
      maxConcurrency: 3,
    };
  }
  return fssClientState.settings;
}

function defaultCategoryStateMap(settings) {
  const excluded = new Set(Array.isArray(settings?.defaultExcludedCategories)
    ? settings.defaultExcludedCategories
    : ['cosplay', 'misc', 'image_set']);
  const map = new Map();
  for (const cat of UCM_CATEGORIES) {
    map.set(cat.id, excluded.has(cat.id) ? 'exclude' : 'any');
  }
  return map;
}

function openWorkEditionsDialog(ranked, onSplit) {
  const cl = ranked.cluster;
  const dialog = h('dialog', { class: 'panel m3-dialog fss-editions-dialog', 'aria-label': cl.canonicalTitle || '作品版本' });
  const close = () => {
    if (!dialog.open) return;
    dialog.close();
    if (window.AppMotion?.full()) setTimeout(() => dialog.remove(), 240);
    else dialog.remove();
  };

  const totalGalleries = (cl.editions || []).reduce((acc, ed) => acc + (ed.galleries?.length || 0), 0);
  const editionNodes = (cl.editions || []).map((ed, idx) => {
    const edTitle = [
      `版本 ${idx + 1}`,
      ed.language ? ed.language.toUpperCase() : null,
      ed.translator || null,
      ed.releaseType || null,
    ].filter(Boolean).join(' · ');

    const rows = (ed.galleries || []).map((g) => {
      const openHref = `#/g/${encodeURIComponent(g.nativeId)}/${encodeURIComponent(g.token || g.nativeId)}?source=${encodeURIComponent(g.providerId)}`;
      const meta = [
        g.providerId.toUpperCase(),
        g.pages ? `${g.pages} 页` : null,
        g.categoryNative || null,
        g.rating ? `★ ${Number(g.rating).toFixed(2)}` : null,
      ].filter(Boolean).join(' · ');

      const splitBtn = (appAdmin && totalGalleries > 1)
        ? h('button', {
          type: 'button',
          class: 'm3-text-btn',
          onclick: async () => {
            if (!await m3Confirm(`将「${g.title}」(${g.providerId.toUpperCase()}) 拆分为独立作品？拆分后系统不再将其与同组画廊自动合并。`, {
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
        }, '拆分')
        : null;

      return h('div', { class: 'fss-edition-gallery-row' },
        h('div', { class: 'fss-edition-gallery-info' },
          h('strong', { 'data-no-i18n': 'true' }, g.title),
          h('span', { class: 'muted', 'data-no-i18n': 'true' }, meta)),
        h('div', { class: 'fss-edition-gallery-actions' },
          h('a', {
            class: 'primary fss-open-btn',
            href: openHref,
            onclick: () => close(),
          }, '打开阅读'),
          splitBtn));
    });

    return h('div', { class: 'fss-edition-group' },
      h('h3', { class: 'panel-subhead', 'data-no-i18n': 'true' }, edTitle),
      ...rows);
  });

  dialog.addEventListener('cancel', (ev) => { ev.preventDefault(); close(); });
  dialog.append(
    h('div', { class: 'auth-dialog-header' },
      h('div', {},
        h('h2', { 'data-no-i18n': 'true' }, cl.canonicalTitle || cl.representative?.title || '作品详情'),
        cl.authors?.length ? h('p', { class: 'auth-dialog-sub', 'data-no-i18n': 'true' }, `作者：${cl.authors.join(', ')}`) : null),
      h('button', { type: 'button', class: 'm3-text-btn auth-close-btn', 'aria-label': '关闭', onclick: close }, '✕')),
    ...editionNodes,
    h('div', { class: 'm3-dialog-actions' },
      h('button', { type: 'button', class: 'm3-text-btn', onclick: close }, '关闭')));
  document.body.append(dialog);
  dialog.showModal();
}

function buildWorkCard(ranked, onSplit) {
  const cl = ranked.cluster;
  const rep = cl.representative || {};
  const sc = ranked.score || {};
  const editionsCount = (cl.editions || []).length;
  const galleriesCount = (cl.editions || []).reduce((acc, ed) => acc + (ed.galleries?.length || 0), 0);
  const primaryHref = `#/g/${encodeURIComponent(rep.gid || '')}/${encodeURIComponent(rep.token || rep.gid || '')}?source=${encodeURIComponent(rep.providerId || 'eh')}`;
  const thumbSrc = rep.thumb ? `/api/image?url=${encodeURIComponent(rep.thumb)}&site=${encodeURIComponent(rep.providerId || 'eh')}&cover=1` : '';

  const badges = [
    ...(cl.sources || []).map((sid) => h('span', { class: 'fss-badge fss-badge-source', 'data-no-i18n': 'true' }, sid.toUpperCase())),
    ...(cl.languages || []).slice(0, 3).map((lg) => h('span', { class: 'fss-badge', 'data-no-i18n': 'true' }, lg)),
    editionsCount > 1 || galleriesCount > 1
      ? h('span', { class: 'fss-badge fss-badge-editions' }, `${galleriesCount} 版本`)
      : null,
    ranked.hasLocalDownload ? h('span', { class: 'fss-badge fss-badge-ok' }, '已下载') : null,
    ranked.isRead ? h('span', { class: 'fss-badge fss-badge-read' }, '已读') : null,
    ranked.tagMatchStatus === 'possible'
      ? h('span', { class: 'fss-badge fss-badge-warn' }, '可能相关')
      : h('span', { class: 'fss-badge fss-badge-ok' }, '已确认'),
  ].filter(Boolean);

  const scoreTip = `综合 ${(Number(sc.total || 0) * 100).toFixed(0)} · 相关 ${(Number(sc.tagRelevance || 0) * 100).toFixed(0)}% · 质量 ${(Number(sc.quality || 0) * 100).toFixed(0)}% · 池 ${sc.pool || '-'}`;

  const cover = h('a', {
    class: 'fss-work-cover',
    href: primaryHref,
    onclick: () => { fssClientState.scrollY = window.scrollY; },
  },
  thumbSrc
    ? h('img', { src: thumbSrc, alt: '', loading: 'lazy', decoding: 'async' })
    : h('div', { class: 'fss-cover-placeholder' }, (rep.providerId || 'EH').toUpperCase()));

  const editionsBtn = h('button', {
    type: 'button',
    class: 'm3-text-btn fss-versions-btn',
    onclick: () => openWorkEditionsDialog(ranked, onSplit),
  }, galleriesCount > 1 ? `查看全部 ${galleriesCount} 个来源` : '来源详情');

  return h('article', { class: 'fss-work-card', 'data-work-id': cl.workId, title: scoreTip },
    cover,
    h('div', { class: 'fss-work-body' },
      h('a', {
        class: 'fss-work-title',
        href: primaryHref,
        'data-no-i18n': 'true',
        onclick: () => { fssClientState.scrollY = window.scrollY; },
      }, cl.canonicalTitle || rep.title || '(无标题)'),
      cl.authors?.length
        ? h('p', { class: 'fss-work-author muted', 'data-no-i18n': 'true' }, cl.authors.join(' / '))
        : null,
      h('div', { class: 'fss-work-badges' }, ...badges),
      h('div', { class: 'fss-work-foot' },
        h('span', { class: 'muted fss-work-meta', 'data-no-i18n': 'true' }, [
          rep.pages ? `${rep.pages}P` : null,
          rep.rating ? `★${Number(rep.rating).toFixed(2)}` : null,
        ].filter(Boolean).join(' · ')),
        editionsBtn)));
}

async function viewFederatedSearch(params = new URLSearchParams()) {
  const version = routeVersion;
  const fssSettings = await loadFssSettings();
  if (version !== routeVersion) return;

  const urlQuery = params.get('q');
  const urlSid = params.get('sid');
  const enabledProviders = (window.ProviderRegistry?.enabled() || []).filter((p) => allowedSites.includes(p.id));
  const allEnabledIds = enabledProviders.map((p) => p.id);

  let selectedProviders = new Set(
    Array.isArray(fssClientState.lastProviders) && fssClientState.lastProviders.length
      ? fssClientState.lastProviders.filter((id) => allEnabledIds.includes(id))
      : allEnabledIds,
  );
  if (!selectedProviders.size) selectedProviders = new Set(allEnabledIds);

  const catStates = fssClientState.lastCategoryStates
    ? new Map(fssClientState.lastCategoryStates)
    : defaultCategoryStateMap(fssSettings);
  let unknownPolicy = fssClientState.lastUnknownPolicy || fssSettings.unknownCategoryPolicy || 'exclude';
  let sortMode = fssClientState.lastSortMode || 'balanced';

  const queryInput = h('input', {
    type: 'search',
    class: 'fss-query-input',
    placeholder: '跨站统一搜索（支持中文/繁中/日文/英文标签、AND/OR/-排除）',
    value: urlQuery !== null ? urlQuery : (fssClientState.lastQuery || ''),
  });
  const sortSelect = h('select', { class: 'fss-sort-select', 'aria-label': '排序方式' },
    ...FSS_SORT_MODES.map((m) => h('option', { value: m.value, selected: sortMode === m.value }, m.label)));
  sortSelect.addEventListener('change', () => { sortMode = sortSelect.value; });

  const unknownSelect = h('select', { class: 'fss-unknown-select', 'aria-label': '未知分类策略' },
    h('option', { value: 'exclude', selected: unknownPolicy === 'exclude' }, '未知分类：排除（严格）'),
    h('option', { value: 'separate', selected: unknownPolicy === 'separate' }, '未知分类：移至待核验区'),
    h('option', { value: 'include', selected: unknownPolicy === 'include' }, '未知分类：允许展示'));
  unknownSelect.addEventListener('change', () => { unknownPolicy = unknownSelect.value; });

  const modeSwitchBtn = h('button', {
    type: 'button',
    class: 'm3-text-btn',
    onclick: async () => {
      const q = queryInput.value.trim();
      const dest = q ? `/list?type=home&mode=legacy&search=${encodeURIComponent(q)}` : '/list?type=home&mode=legacy';
      toast('已切换至单站旧版搜索模式（保留当前搜索条件）');
      go(dest);
    },
  }, '切换为旧版单站搜索');

  const searchBtn = h('button', { type: 'submit', class: 'primary' }, '联邦搜索');
  const refreshBtn = h('button', { type: 'button', onclick: () => void runSearch(1, true) }, '刷新');

  // Provider multi-select chips
  const providerChips = enabledProviders.map((p) => {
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
    h('span', { class: 'm3-chip-label', 'data-no-i18n': 'true' }, `${p.metadata?.shortName || p.id.toUpperCase()} · ${p.metadata?.name || p.id}`));
    return chip;
  });

  // 3-state UCM category chips: any -> include -> exclude -> any
  const ucmChipEls = new Map();
  const syncUcmChip = (id) => {
    const el = ucmChipEls.get(id);
    if (!el) return;
    const st = catStates.get(id) || 'any';
    el.dataset.state = st;
    const prefix = st === 'include' ? '+ ' : st === 'exclude' ? '− ' : '';
    const base = UCM_CATEGORIES.find((c) => c.id === id)?.label || id;
    el.textContent = `${prefix}${base}`;
  };
  const ucmChips = UCM_CATEGORIES.map((c) => {
    const btn = h('button', {
      type: 'button',
      class: 'ucm-chip',
      'data-cat': c.id,
      onclick() {
        const cur = catStates.get(c.id) || 'any';
        const next = cur === 'any' ? 'include' : cur === 'include' ? 'exclude' : 'any';
        catStates.set(c.id, next);
        syncUcmChip(c.id);
      },
    });
    ucmChipEls.set(c.id, btn);
    syncUcmChip(c.id);
    return btn;
  });

  const resetCatsBtn = h('button', {
    type: 'button',
    class: 'm3-text-btn',
    onclick() {
      const def = defaultCategoryStateMap(fssSettings);
      for (const [k, v] of def.entries()) {
        catStates.set(k, v);
        syncUcmChip(k);
      }
      unknownPolicy = fssSettings.unknownCategoryPolicy || 'exclude';
      unknownSelect.value = unknownPolicy;
    },
  }, '恢复默认分类');

  const statusBar = h('div', { class: 'fss-status-bar' });
  const providerSummary = h('div', { class: 'fss-provider-status-row' });
  const confirmedSection = h('section', { class: 'fss-results-section' });
  const possibleSection = h('section', { class: 'fss-results-section', hidden: true });
  const loadMoreBtn = h('button', { type: 'button', class: 'primary', hidden: true }, '加载下一页');

  function renderResults(resp, append = false) {
    if (!append) {
      fssClientState.allConfirmed = [...(resp.confirmed || [])];
      fssClientState.allPossible = [...(resp.possibleMatches || [])];
    } else {
      const seenC = new Set(fssClientState.allConfirmed.map((x) => x.cluster.workId));
      for (const item of resp.confirmed || []) {
        if (!seenC.has(item.cluster.workId)) fssClientState.allConfirmed.push(item);
      }
      const seenP = new Set(fssClientState.allPossible.map((x) => x.cluster.workId));
      for (const item of resp.possibleMatches || []) {
        if (!seenP.has(item.cluster.workId)) fssClientState.allPossible.push(item);
      }
    }

    fssClientState.lastResponse = resp;
    fssClientState.lastSessionId = resp.sessionId;

    const cacheTag = resp.fromCache ? ' · 会话缓存恢复' : '';
    const utdTag = resp.utdVersion ? ` · UTD v${resp.utdVersion}` : '';
    statusBar.replaceChildren(
      h('span', { class: 'muted' },
        `已确认 ${fssClientState.allConfirmed.length} 部 · 可能相关 ${fssClientState.allPossible.length} 部 · 耗时 ${resp.latencyMs} ms${utdTag}${cacheTag}`));

    providerSummary.replaceChildren(...(resp.providers || []).map((ps) => {
      const cls = ps.ok ? 'provider-badge is-ok' : 'provider-badge is-err';
      const optNote = ps.optimization?.strategy && ps.optimization.strategy !== 'native_single_query'
        ? ` [${ps.optimization.strategy}]`
        : '';
      const text = ps.ok
        ? `${ps.providerId.toUpperCase()}：召回 ${ps.recalled} / 确认 ${ps.admitted}${ps.possible ? ` / 待核验 ${ps.possible}` : ''} (${ps.latencyMs}ms)${optNote}`
        : `${ps.providerId.toUpperCase()}：失败 (${ps.error?.message || '超时'})`;
      const title = (ps.limitations || []).join('\n');
      return h('span', { class: cls, title: title || undefined, 'data-no-i18n': 'true' }, text);
    }));

    const onSplit = () => void runSearch(1, true);
    confirmedSection.replaceChildren(
      h('h3', { class: 'fss-section-heading' }, `已确认匹配 (${fssClientState.allConfirmed.length})`),
      fssClientState.allConfirmed.length
        ? h('div', { class: 'fss-work-grid' }, ...fssClientState.allConfirmed.map((item) => buildWorkCard(item, onSplit)))
        : h('p', { class: 'muted' }, '当前条件下暂无已确认匹配的作品。'));

    possibleSection.hidden = fssClientState.allPossible.length === 0;
    if (!possibleSection.hidden) {
      possibleSection.replaceChildren(
        h('h3', { class: 'fss-section-heading' }, `可能相关 / 待核验 (${fssClientState.allPossible.length})`),
        h('p', { class: 'muted' }, '以下作品缺少完整标签或分类元数据，未混入正式匹配结果。'),
        h('div', { class: 'fss-work-grid' }, ...fssClientState.allPossible.map((item) => buildWorkCard(item, onSplit))));
    }

    loadMoreBtn.hidden = !resp.hasMore;
    loadMoreBtn.onclick = () => void runSearch((resp.page || 1) + 1, false, true);

    // Record display impressions ONLY for actually rendered Work cards!
    const displayedIds = (resp.confirmed || []).map((x) => x.cluster?.workId).filter(Boolean);
    if (displayedIds.length && !resp.fromCache) {
      void api('/search/exposure', { method: 'POST', body: { workIds: displayedIds }, withSite: false }).catch(() => {});
    }
  }

  async function runSearch(page = 1, forceRefresh = false, append = false) {
    const include = [];
    const exclude = [];
    for (const [id, st] of catStates.entries()) {
      if (st === 'include') include.push(id);
      else if (st === 'exclude') exclude.push(id);
    }
    const query = queryInput.value.trim();
    const providers = [...selectedProviders];
    fssClientState.lastQuery = query;
    fssClientState.lastSortMode = sortMode;
    fssClientState.lastProviders = providers;
    fssClientState.lastCategoryStates = new Map(catStates);
    fssClientState.lastUnknownPolicy = unknownPolicy;

    searchBtn.disabled = true;
    loadMoreBtn.disabled = true;
    if (!append) statusBar.replaceChildren(h('span', { class: 'muted' }, '正在执行跨站联邦搜索与 UGI 聚合…'));

    try {
      const resp = await api('/search/fss', {
        method: 'POST',
        body: {
          query,
          providers,
          categories: { include, exclude, unknownPolicy },
          sortMode,
          sessionId: append ? fssClientState.lastSessionId : (forceRefresh ? null : fssClientState.lastSessionId),
          page,
          pageSize: 24,
          forceRefresh,
        },
        withSite: false,
      });
      if (version !== routeVersion) return;
      renderResults(resp, append);
    } catch (e) {
      if (version !== routeVersion) return;
      statusBar.replaceChildren(h('p', { class: 'error' }, `联邦搜索失败：${e.message}（可点击上方切换为旧版单站搜索）`));
    } finally {
      searchBtn.disabled = false;
      loadMoreBtn.disabled = false;
    }
  }

  const form = h('form', { class: 'panel fss-search-panel' },
    h('div', { class: 'fss-header-row' },
      h('h2', {}, '联邦搜索 (FSS)'),
      modeSwitchBtn),
    h('div', { class: 'fss-query-row' }, queryInput, sortSelect, searchBtn, refreshBtn),
    h('div', { class: 'fss-filter-group' },
      h('span', { class: 'fss-filter-label' }, '来源站点'),
      h('div', { class: 'filters' }, ...providerChips)),
    h('div', { class: 'fss-filter-group' },
      h('span', { class: 'fss-filter-label' }, '统一分类（单击循环：不限 / +包含 / −排除）'),
      h('div', { class: 'filters' }, ...ucmChips, resetCatsBtn)),
    h('div', { class: 'fss-filter-group fss-inline-row' }, unknownSelect));

  form.addEventListener('submit', (ev) => {
    ev.preventDefault();
    void runSearch(1, true);
  });

  const shell = h('div', { class: 'fss-shell' },
    form,
    statusBar,
    providerSummary,
    confirmedSection,
    possibleSection,
    h('div', { class: 'row fss-more-row' }, loadMoreBtn));
  $main.replaceChildren(shell);

  // Restore existing cached session cleanly without re-firing provider requests!
  if (urlSid) {
    try {
      const restored = await api(`/search/fss/${encodeURIComponent(urlSid)}`, { withSite: false });
      if (version === routeVersion) {
        renderResults(restored, false);
        requestAnimationFrame(() => window.scrollTo(0, fssClientState.scrollY || 0));
        return;
      }
    } catch { /* fall through */ }
  }
  if (fssClientState.lastResponse && (urlQuery === null || urlQuery === fssClientState.lastQuery)) {
    renderResults(fssClientState.lastResponse, false);
    requestAnimationFrame(() => window.scrollTo(0, fssClientState.scrollY || 0));
  } else if (urlQuery) {
    void runSearch(1, true);
  }
}

function fssSettingsPanel() {
  const modeSel = h('select', { id: 'fssModeSelect' },
    h('option', { value: 'federated' }, '联邦搜索 (FSS · 默认)'),
    h('option', { value: 'legacy' }, '旧版单站搜索 (Legacy)'));
  const unknownSel = h('select', { id: 'fssUnknownPolicy' },
    h('option', { value: 'exclude' }, '排除未知分类（严格）'),
    h('option', { value: 'separate' }, '移入待核验区'),
    h('option', { value: 'include' }, '允许未知分类'));
  const persCheck = h('input', { type: 'checkbox' });
  const alphaInput = h('input', { type: 'number', min: 0, max: 0.75, step: 0.05 });
  const tauInput = h('input', { type: 'number', min: 1, max: 365, step: 1 });
  const concInput = h('input', { type: 'number', min: 1, max: 8, step: 1 });
  const exclBoxes = new Map();
  const exclGroup = h('div', { class: 'user-sites-grid' },
    ...UCM_CATEGORIES.map((c) => {
      const cb = h('input', { type: 'checkbox', value: c.id });
      exclBoxes.set(c.id, cb);
      return h('label', { class: 'checkbox-label user-site-option' }, cb, h('span', {}, c.label));
    }));

  const saveBtn = h('button', { type: 'submit', class: 'primary', disabled: true }, '保存搜索设置');
  const clearExpBtn = h('button', { type: 'button' }, '清理个性化曝光记录');
  const status = h('p', { class: 'muted', role: 'status' });

  const form = h('form', { class: 'form' },
    h('label', { for: 'fssModeSelect' }, '默认搜索机制', modeSel),
    h('label', { for: 'fssUnknownPolicy' }, '未知分类处理策略', unknownSel),
    h('fieldset', { class: 'user-sites-fieldset' },
      h('legend', {}, '全局默认排除分类（单次搜索可覆盖）'),
      exclGroup),
    h('label', { class: 'checkbox-label' }, persCheck, '启用经典作品动态降权与个性化曝光衰减'),
    h('div', { class: 'filter-values' },
      h('label', {}, '衰减强度 α (0–0.75)', alphaInput),
      h('label', {}, '恢复周期 τ（天）', tauInput),
      h('label', {}, '最大搜索并发数 (1–8)', concInput)),
    status,
    h('div', { class: 'row' }, saveBtn, clearExpBtn));

  void loadFssSettings(true).then((s) => {
    modeSel.value = s.mode || 'federated';
    unknownSel.value = s.unknownCategoryPolicy || 'exclude';
    persCheck.checked = s.personalizationEnabled !== false;
    alphaInput.value = s.decayAlpha ?? 0.35;
    tauInput.value = s.decayTauDays ?? 30;
    concInput.value = s.maxConcurrency ?? 3;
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
          mode: modeSel.value,
          unknownCategoryPolicy: unknownSel.value,
          defaultExcludedCategories,
          personalizationEnabled: persCheck.checked,
          decayAlpha: Number(alphaInput.value),
          decayTauDays: Number(tauInput.value),
          maxConcurrency: Number(concInput.value),
        },
        withSite: false,
      });
      fssClientState.settings = saved;
      status.textContent = '联邦搜索与排序设置已保存。';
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
      toast('已清理个性化曝光记录');
    } catch (e) {
      toast('清理失败：' + e.message);
    } finally {
      clearExpBtn.disabled = false;
    }
  });

  return h('section', { class: 'panel', id: 'fssSettings' },
    h('h2', {}, '联邦搜索与排序设置'),
    h('p', { class: 'muted' }, '配置默认搜索模式（联邦 / 旧版）、UCM 全局默认排除分类、曝光衰减参数与搜索并发数。'),
    form);
}
