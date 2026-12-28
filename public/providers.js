'use strict';
/* Capability-driven Provider registry for EH Web frontend.
 * Hydrated from `GET /api/providers` on session start; ships a minimal fallback
 * descriptor list so pre-auth shells and public share links remain self-contained.
 */

window.ProviderRegistry = (() => {
  const FALLBACK_PROVIDERS = [
    {
      id: 'eh',
      enabled: true,
      allowed: true,
      searchWeight: 1.0,
      metadata: {
        id: 'eh', shortName: 'EH', name: 'E-Hentai', icon: 'app.ico', favicon: 'eh-favicon.ico',
        version: '1.5.0', homepage: 'https://e-hentai.org',
        theme: { defaultTheme: 'eh-classic', accentColor: '#8c3b3b', classicTheme: 'eh-classic' },
        nav: { home: '首页', popular: '热门', watched: '订阅', favorites: '收藏', watchedHref: '#/list?type=watched' },
        searchBucket: 'eh', searchPlaceholder: '标题或中文标签',
      },
      capabilities: {
        catalog: {
          home: true, popular: true, watched: true, random: false, subToolbars: false,
          categoryParam: 'cats', singleCategory: false, categoryLabel: '画廊分类',
          categories: [
            { id: 'doujinshi', label: 'Doujinshi', cssClass: 'c-doujinshi' },
            { id: 'manga', label: 'Manga', cssClass: 'c-manga' },
            { id: 'artistcg', label: 'Artist CG', cssClass: 'c-artistcg' },
            { id: 'gamecg', label: 'Game CG', cssClass: 'c-gamecg' },
            { id: 'western', label: 'Western', cssClass: 'c-western' },
            { id: 'nonh', label: 'Non-H', cssClass: 'c-nonh' },
            { id: 'imageset', label: 'Image Set', cssClass: 'c-imageset' },
            { id: 'cosplay', label: 'Cosplay', cssClass: 'c-cosplay' },
            { id: 'asianporn', label: 'Asian Porn', cssClass: 'c-asianporn' },
            { id: 'misc', label: 'Misc', cssClass: 'c-misc' },
          ],
        },
        search: {
          keyword: true, tags: true, multiTag: true, excludeTags: true, orTags: true,
          tagSuggest: true, tagMapping: true, syntaxMode: 'eh',
          languages: [], sorts: [], splitPopularSort: false, popularRanges: [],
          minRating: true, pageRange: true, filtersOnPopular: false, searchGuide: true,
          panelTitle: '分类与筛选',
          extraFlags: [
            { value: 'torrents', label: '仅有种子的画廊' },
            { value: 'expunged', label: '仅已撤下的画廊' },
            { value: 'ignoreLanguage', label: '忽略默认语言筛选' },
            { value: 'ignoreUploader', label: '忽略默认上传者筛选' },
            { value: 'ignoreTags', label: '忽略默认标签筛选' },
          ],
        },
        auth: { supported: true, required: false, kind: 'cookies_or_password', accountGroup: 'eh' },
        network: { supportsProxy: true, supportsNodes: false },
        reader: { chapters: false, resolutions: true, reloadToken: true, descrambledImages: false },
        favorites: { supported: true, cloudSync: true, categories: true, localOnly: false },
        subscription: { supported: true, authors: true, tags: true, adminOnly: true },
        community: { comments: true, commentsEndpoint: false, rating: true, likes: false },
        download: { supported: true, multiChapter: false, tokenIsChapterOrGid: false },
        linkParser: { supported: true, hosts: ['e-hentai.org'] },
      },
    },
    {
      id: 'ex',
      enabled: true,
      allowed: true,
      searchWeight: 1.0,
      metadata: {
        id: 'ex', shortName: 'EX', name: 'ExHentai', icon: 'app.ico', favicon: 'eh-favicon.ico',
        version: '1.5.0', homepage: 'https://exhentai.org',
        theme: { defaultTheme: 'ex-classic', accentColor: '#9090b8', classicTheme: 'ex-classic' },
        nav: { home: '首页', popular: '热门', watched: '订阅', favorites: '收藏', watchedHref: '#/list?type=watched' },
        searchBucket: 'eh', searchPlaceholder: '标题或中文标签',
      },
      capabilities: null, // inherits EH shape when fallback is initialized
    },
    {
      id: 'nh',
      enabled: true,
      allowed: true,
      searchWeight: 1.0,
      metadata: {
        id: 'nh', shortName: 'NH', name: 'Nhentai', icon: 'nh.svg', favicon: 'nh-favicon.png',
        version: '1.5.0', homepage: 'https://nhentai.net',
        theme: { defaultTheme: 'nh-classic', accentColor: '#ed2553', classicTheme: 'nh-classic' },
        nav: { home: '首页', popular: '热门', watched: '随机', favorites: '收藏', watchedHref: '#/random' },
        searchBucket: 'nh', searchPlaceholder: '标题或中文标签',
      },
      capabilities: {
        catalog: { home: true, popular: true, watched: false, random: true, subToolbars: false, categories: [] },
        search: {
          keyword: true, tags: true, multiTag: true, excludeTags: true, orTags: false,
          tagSuggest: true, tagMapping: true, syntaxMode: 'eh',
          languageParam: 'countries', languageUi: 'chips', languageLabel: '指定国家/地区',
          languages: [
            { value: 'cn', label: '中文', cssClass: 'country-chip l-cn' },
            { value: 'jp', label: '日本', cssClass: 'country-chip l-jp' },
            { value: 'us', label: '英语', cssClass: 'country-chip l-us' },
          ],
          sorts: [{ value: 'date', label: '最新上传' }, { value: 'popular', label: '按热门排序' }],
          splitPopularSort: true,
          popularRanges: [
            { value: 'popular', label: '全部时间' }, { value: 'popular-today', label: '今日' },
            { value: 'popular-week', label: '本周' }, { value: 'popular-month', label: '本月' },
          ],
          minRating: false, pageRange: false, extraFlags: [], filtersOnPopular: false,
          searchGuide: true, panelTitle: '国家/地区与排序',
        },
        auth: { supported: true, required: false, kind: 'api_key', accountGroup: 'nh' },
        network: { supportsProxy: true, supportsNodes: false },
        reader: { chapters: false, resolutions: false, reloadToken: false, descrambledImages: false },
        favorites: { supported: true, cloudSync: true, categories: false, localOnly: false },
        subscription: { supported: false, authors: false, tags: false, adminOnly: false },
        community: { comments: true, commentsEndpoint: true, rating: false, likes: false },
        download: { supported: true, multiChapter: false, tokenIsChapterOrGid: false },
        linkParser: { supported: true, hosts: ['nhentai.net'] },
      },
    },
    {
      id: 'jm',
      enabled: true,
      allowed: true,
      searchWeight: 1.0,
      metadata: {
        id: 'jm', shortName: 'JM', name: '18comic', icon: 'jm-icon.jpg', favicon: 'jm-icon.jpg',
        version: '1.5.0', homepage: 'https://18comic.vip',
        theme: { defaultTheme: 'jm-classic', accentColor: '#ff8c00', classicTheme: 'jm-classic' },
        nav: { home: '首页', popular: '每周', watched: '推荐', favorites: '收藏', watchedHref: '#/list?type=watched' },
        searchBucket: 'jm', searchPlaceholder: '标题或关键词（+并且 -排除）',
      },
      capabilities: {
        catalog: {
          home: true, popular: true, watched: true, random: false, subToolbars: true,
          categoryParam: 'cats', singleCategory: true, categoryLabel: '18comic 分类',
          categories: [
            { id: '0', label: '全部' }, { id: 'doujin', label: '同人' }, { id: 'single', label: '单本' },
            { id: 'short', label: '短篇' }, { id: 'another', label: '其他' }, { id: 'hanman', label: '韩漫' },
            { id: 'meiman', label: '美漫' }, { id: 'doujin_cosplay', label: 'Cosplay' }, { id: '3D', label: '3D' },
          ],
        },
        search: {
          keyword: true, tags: true, multiTag: true, excludeTags: true, orTags: true,
          tagSuggest: false, tagMapping: true, syntaxMode: 'jm',
          languages: [],
          sorts: [
            { value: 'mr', label: '最新上传' }, { value: 'mv', label: '最多浏览' },
            { value: 'mv_t', label: '今日热门' }, { value: 'mv_w', label: '本周热门' },
            { value: 'mv_m', label: '本月热门' }, { value: 'mp', label: '最多图片' }, { value: 'tf', label: '最多喜欢' },
          ],
          splitPopularSort: false, popularRanges: [], minRating: false, pageRange: false,
          extraFlags: [], filtersOnPopular: false, searchGuide: false, panelTitle: '分类与排序',
          hint: '多条件语法：+词条 = 并且（包含搜尋），-词条 = 排除搜尋，无符号 = 我都要搜尋（包含）',
        },
        auth: { supported: true, required: false, kind: 'username_password', accountGroup: 'jm' },
        network: { supportsProxy: true, supportsNodes: true },
        reader: { chapters: true, resolutions: false, reloadToken: false, descrambledImages: true },
        favorites: { supported: true, cloudSync: true, categories: false, localOnly: false },
        subscription: { supported: false, authors: false, tags: false, adminOnly: false },
        community: { comments: true, commentsEndpoint: true, rating: false, likes: true },
        download: { supported: true, multiChapter: true, tokenIsChapterOrGid: true },
        linkParser: { supported: true, hosts: ['18comic.vip', '18comic.org'] },
      },
    },
    {
      id: 'ht',
      enabled: true,
      allowed: true,
      searchWeight: 1.0,
      metadata: {
        id: 'ht', shortName: 'HT', name: 'Hitomi.la', icon: 'hitomi-icon.png', favicon: 'hitomi-icon.png',
        version: '1.5.0', homepage: 'https://hitomi.la',
        theme: { defaultTheme: 'modern-dark', accentColor: '#f2994a' },
        nav: { home: 'Recent', popular: '热门', watched: '', favorites: '收藏', watchedHref: '' },
        searchBucket: 'ht', searchPlaceholder: '标题或中文标签',
      },
      capabilities: {
        catalog: {
          home: true, popular: true, watched: false, random: false, subToolbars: false,
          categoryParam: 'types', singleCategory: false, categoryLabel: '分类 (Type)',
          categories: [
            { id: 'doujinshi', label: 'Doujinshi', cssClass: 'c-doujinshi' },
            { id: 'manga', label: 'Manga', cssClass: 'c-manga' },
            { id: 'artistcg', label: 'Artist CG', cssClass: 'c-artistcg' },
            { id: 'gamecg', label: 'Game CG', cssClass: 'c-gamecg' },
            { id: 'imageset', label: 'Image Set', cssClass: 'c-imageset' },
            { id: 'anime', label: 'Anime', cssClass: 'c-anime' },
          ],
        },
        search: {
          keyword: true, tags: true, multiTag: true, excludeTags: true, orTags: true,
          tagSuggest: true, tagMapping: true, syntaxMode: 'eh',
          languageParam: 'lang', languageUi: 'select', languageLabel: '语言',
          languages: [
            { value: 'all', label: '全部语言' }, { value: 'chinese', label: '中文' },
            { value: 'japanese', label: '日语' }, { value: 'english', label: '英语' }, { value: 'korean', label: '韩语' },
          ],
          sorts: [
            { value: 'date', label: '最新上传 (Recent)' }, { value: 'date-published', label: '按发布时间' },
            { value: 'popular-today', label: '今日热门' }, { value: 'popular-week', label: '本周热门' },
            { value: 'popular-month', label: '本月热门' }, { value: 'popular-year', label: '今年热门' },
          ],
          splitPopularSort: false, popularRanges: [], minRating: false, pageRange: true,
          extraFlags: [], filtersOnPopular: true, searchGuide: true, panelTitle: '分类与进阶搜索',
          hint: '支持多标签交集（空格分隔）、OR（~标签 或 OR）、排除（-标签）、中文标签联想及标题关键词搜索。',
        },
        auth: { supported: false, required: false, kind: 'none' },
        network: { supportsProxy: true, supportsNodes: false },
        reader: { chapters: false, resolutions: false, reloadToken: false, descrambledImages: false },
        favorites: { supported: true, cloudSync: false, categories: false, localOnly: true },
        subscription: { supported: false, authors: false, tags: false, adminOnly: false },
        community: { comments: false, commentsEndpoint: false, rating: false, likes: false },
        download: { supported: true, multiChapter: false, tokenIsChapterOrGid: true },
        linkParser: { supported: true, hosts: ['hitomi.la'] },
      },
    },
  ];
  FALLBACK_PROVIDERS[1].capabilities = structuredClone(FALLBACK_PROVIDERS[0].capabilities);
  FALLBACK_PROVIDERS[1].capabilities.auth.required = true;
  FALLBACK_PROVIDERS[1].capabilities.linkParser.hosts = ['exhentai.org'];

  let providers = FALLBACK_PROVIDERS.map((p) => structuredClone(p));
  let byId = new Map(providers.map((p) => [p.id, p]));

  function hydrate(payload) {
    const list = Array.isArray(payload?.providers) ? payload.providers : Array.isArray(payload) ? payload : null;
    if (!list || !list.length) return providers;
    providers = list;
    byId = new Map(providers.map((p) => [p.id, p]));
    window.appearance?.syncProviders?.(providers);
    return providers;
  }

  function all() { return providers; }
  function enabled() { return providers.filter((p) => p.enabled !== false); }
  function ids() { return providers.map((p) => p.id); }
  function has(id) { return byId.has(id); }
  function get(id) { return byId.get(id) || providers[0]; }
  function meta(id) { return get(id)?.metadata; }
  function caps(id) { return get(id)?.capabilities; }

  function themeFor(id) {
    return meta(id)?.theme?.defaultTheme || 'modern-dark';
  }

  function siteSource(id) {
    const m = byId.get(id)?.metadata;
    return m ? { icon: m.favicon || m.icon, label: m.name } : null;
  }

  function permissionOptions() {
    return providers.map((p) => [p.id, p.metadata.shortName, p.metadata.name]);
  }

  /**
   * Builds a capability-driven search & filter panel from a provider's declared
   * `capabilities.catalog` and `capabilities.search`.
   */
  function buildSearchFilters(siteId, params, hooks) {
    const { h, filterKeys, setOpen, onApply, extractLangTokens } = hooks;
    const cap = caps(siteId);
    if (!cap) return null;
    const catCap = cap.catalog || {};
    const searchCap = cap.search || {};
    const fieldsets = [];
    const validators = [];
    const collectors = [];

    // 1. Categories / Types chips
    const cats = Array.isArray(catCap.categories) ? catCap.categories : [];
    const catParam = catCap.categoryParam || 'cats';
    if (cats.length) {
      const keys = cats.map((c) => c.id);
      const legend = h('legend', {}, catCap.categoryLabel || '画廊分类');
      const fs = h('fieldset', {}, legend);
      if (catCap.singleCategory) {
        let activeCat = params.get(catParam) || keys[0];
        const btns = cats.map((c) => h('button', {
          type: 'button',
          class: `m3-filter-chip${c.cssClass ? ' cat ' + c.cssClass : ''}`,
          'aria-pressed': String(activeCat === c.id),
          onclick() {
            activeCat = c.id;
            btns.forEach((b, idx) => b.setAttribute('aria-pressed', String(cats[idx].id === activeCat)));
          },
        }, h('span', { class: 'm3-chip-check', 'aria-hidden': 'true' }), h('span', { class: 'm3-chip-label' }, c.label)));
        fs.append(h('div', { class: 'filters' }, btns));
        collectors.push((query) => {
          if (activeCat && activeCat !== keys[0]) query.set(catParam, activeCat);
        });
      } else {
        const selected = keys.filter((k) => (params.get(catParam) || '').split(',').includes(k));
        const enabledSet = new Set(selected.length ? selected : keys);
        const btns = cats.map((c) => h('button', {
          type: 'button',
          class: `m3-filter-chip${c.cssClass ? ' cat ' + c.cssClass : ''}`,
          'aria-pressed': String(enabledSet.has(c.id)),
          onclick(ev) {
            if (enabledSet.has(c.id)) enabledSet.delete(c.id); else enabledSet.add(c.id);
            ev.currentTarget.setAttribute('aria-pressed', String(enabledSet.has(c.id)));
          },
        }, h('span', { class: 'm3-chip-check', 'aria-hidden': 'true' }), h('span', { class: 'm3-chip-label' }, c.label)));
        fs.append(h('div', { class: 'filters' }, btns, h('button', {
          type: 'button',
          onclick() {
            keys.forEach((k) => enabledSet.add(k));
            btns.forEach((b) => b.setAttribute('aria-pressed', 'true'));
          },
        }, '全选')));
        validators.push(() => (!enabledSet.size ? '请至少选择一个分类。' : ''));
        collectors.push((query) => {
          if (enabledSet.size !== keys.length) {
            query.set(catParam, keys.filter((k) => enabledSet.has(k)).join(','));
          }
        });
      }
      fieldsets.push(fs);
    }

    // 2. Language / Country chips (NH-style)
    const langs = Array.isArray(searchCap.languages) ? searchCap.languages : [];
    const langParam = searchCap.languageParam || '';
    if (langs.length && searchCap.languageUi === 'chips' && langParam) {
      const keys = langs.map((l) => l.value);
      const selected = keys.filter((k) => (params.get(langParam) || '').split(',').includes(k));
      const enabledSet = new Set(selected.length ? selected : keys);
      const btns = langs.map((l) => h('button', {
        type: 'button',
        class: `m3-filter-chip${l.cssClass ? ' ' + l.cssClass : ''}`,
        'aria-pressed': String(enabledSet.has(l.value)),
        onclick(ev) {
          if (enabledSet.has(l.value)) enabledSet.delete(l.value); else enabledSet.add(l.value);
          ev.currentTarget.setAttribute('aria-pressed', String(enabledSet.has(l.value)));
        },
      }, h('span', { class: 'm3-chip-check', 'aria-hidden': 'true' }), h('span', { class: 'm3-chip-label' }, l.label)));
      const fs = h('fieldset', {},
        h('legend', {}, searchCap.languageLabel || '指定国家/地区'),
        h('div', { class: 'filters' }, btns, h('button', {
          type: 'button',
          onclick() {
            keys.forEach((k) => enabledSet.add(k));
            btns.forEach((b) => b.setAttribute('aria-pressed', 'true'));
          },
        }, '全选')));
      validators.push(() => (!enabledSet.size ? '请至少选择一个国家/地区。' : ''));
      collectors.push((query) => {
        if (enabledSet.size !== keys.length) {
          query.set(langParam, keys.filter((k) => enabledSet.has(k)).join(','));
        }
      });
      fieldsets.push(fs);
    }

    // 3. Advanced / Sort / Language Select / Rating / Page Range / Extra Flags
    const filterValues = [];
    if (langs.length && searchCap.languageUi === 'select' && langParam) {
      const extracted = extractLangTokens ? extractLangTokens(params.get('search') || '') : { lang: '' };
      const savedLang = params.get(langParam) || extracted.lang || langs[0].value;
      const sel = h('select', { name: langParam },
        langs.map((l) => h('option', { value: l.value, selected: savedLang === l.value }, l.label)));
      filterValues.push(h('label', {}, searchCap.languageLabel || '语言', sel));
      collectors.push((query, formData) => {
        const val = formData.get(langParam);
        if (val && val !== langs[0].value) query.set(langParam, String(val));
      });
    }

    const sorts = Array.isArray(searchCap.sorts) ? searchCap.sorts : [];
    if (sorts.length && searchCap.splitPopularSort) {
      const ranges = Array.isArray(searchCap.popularRanges) ? searchCap.popularRanges : [];
      const savedSort = params.get('sort') || sorts[0].value;
      const isPop = savedSort.startsWith('popular');
      const modeSel = h('select', { name: 'sortMode' },
        sorts.map((s) => h('option', { value: s.value, selected: (isPop ? 'popular' : sorts[0].value) === s.value }, s.label)));
      const rangeSel = h('select', { name: 'popularRange', disabled: !isPop },
        ranges.map((r) => h('option', { value: r.value, selected: (isPop ? savedSort : ranges[0]?.value) === r.value }, r.label)));
      modeSel.addEventListener('change', () => { rangeSel.disabled = modeSel.value !== 'popular'; });
      filterValues.push(h('label', {}, '排序方式', modeSel), h('label', {}, '热门时段', rangeSel));
      collectors.push((query) => {
        if (modeSel.value === 'popular') query.set('sort', rangeSel.value);
      });
    } else if (sorts.length) {
      const defaultSort = (params.get('type') === 'popular' && sorts.some((s) => s.value === 'popular-week'))
        ? 'popular-week'
        : sorts[0].value;
      const savedSort = params.get('sort') || defaultSort;
      const sortSel = h('select', { name: 'sort' },
        sorts.map((s) => h('option', { value: s.value, selected: savedSort === s.value }, s.label)));
      filterValues.push(h('label', {}, '排序方式', sortSel));
      collectors.push((query, formData) => {
        const val = formData.get('sort');
        if (val && val !== defaultSort) query.set('sort', String(val));
      });
    }

    if (searchCap.minRating) {
      const ratingSel = h('select', { name: 'minRating' },
        h('option', { value: '' }, '不限'),
        [2, 3, 4, 5].map((v) => h('option', { value: v, selected: params.get('minRating') === String(v) }, `${v} 星`)));
      filterValues.push(h('label', {}, '最低评分', ratingSel));
      collectors.push((query, formData) => {
        const val = formData.get('minRating');
        if (val) query.set('minRating', String(val));
      });
    }

    if (searchCap.pageRange) {
      const pageInput = (name) => h('input', {
        name, type: 'number', inputmode: 'numeric', min: 1, max: 99999, value: params.get(name) || '',
      });
      filterValues.push(
        h('label', {}, '最少页数', pageInput('minPages')),
        h('label', {}, '最多页数', pageInput('maxPages')),
      );
      validators.push((formData) => {
        const mn = formData.get('minPages');
        const mx = formData.get('maxPages');
        return mn && mx && Number(mn) > Number(mx) ? '最少页数不能大于最多页数。' : '';
      });
      collectors.push((query, formData) => {
        for (const name of ['minPages', 'maxPages']) {
          const val = formData.get(name);
          if (val) query.set(name, String(Number(val)));
        }
      });
    }

    const extraFlags = Array.isArray(searchCap.extraFlags) ? searchCap.extraFlags : [];
    const flagsEl = extraFlags.length
      ? h('div', { class: 'filter-flags' }, extraFlags.map((flag) => h('label', { class: 'checkbox-label' },
        h('input', { name: flag.value, type: 'checkbox', value: '1', checked: params.get(flag.value) === '1' }),
        flag.label)))
      : null;
    if (extraFlags.length) {
      collectors.push((query, formData) => {
        for (const flag of extraFlags) {
          if (formData.get(flag.value)) query.set(flag.value, '1');
        }
      });
    }

    let hintEl = null;
    if (searchCap.syntaxMode === 'jm') {
      hintEl = h('div', { class: 'jm-search-legend' },
        h('span', {}, '多条件语法：'),
        h('span', { class: 'jm-cond-badge jm-cond-and' }, '+词条 = 并且（包含搜尋）'),
        h('span', { class: 'jm-cond-badge jm-cond-not' }, '-词条 = 排除搜尋'),
        h('span', { class: 'jm-cond-badge jm-cond-or' }, '无符号 = 我都要搜尋（包含）'));
    } else if (searchCap.hint) {
      hintEl = h('p', { class: 'muted', style: { margin: '8px 0 0', fontSize: '12px' } }, searchCap.hint);
    }

    if (filterValues.length || flagsEl || hintEl) {
      const legendTitle = searchCap.syntaxMode === 'jm' ? '排序与搜索说明'
        : searchCap.splitPopularSort ? '进阶筛选' : '进阶搜索';
      fieldsets.push(h('fieldset', {},
        h('legend', {}, legendTitle),
        filterValues.length ? h('div', { class: 'filter-values' }, filterValues) : null,
        flagsEl,
        hintEl));
    }

    const errorEl = h('p', { class: 'error', role: 'alert', hidden: true });
    const actions = h('div', { class: 'row' },
      h('button', { type: 'submit', class: 'primary' }, '应用筛选'),
      h('button', { type: 'button', onclick: () => apply(null) }, '清除筛选'),
      searchCap.searchGuide ? h('a', { href: '#/search-guide' }, '搜索指引') : null);
    const form = h('form', { class: 'form' }, ...fieldsets, errorEl, actions);
    const panel = h('section', {
      class: 'panel search-filters',
      id: 'searchFilters',
      hidden: true,
      'aria-labelledby': 'searchFiltersHeading',
    }, h('h2', { id: 'searchFiltersHeading' }, searchCap.panelTitle || '分类与筛选'), form);

    function apply(formData) {
      const query = new URLSearchParams(params);
      for (const key of [...filterKeys, 'next', 'prev']) query.delete(key);
      if (langParam === 'lang' && extractLangTokens) {
        const rawSearch = query.get('search') || '';
        if (rawSearch) {
          const stripped = extractLangTokens(rawSearch);
          if (stripped.lang) {
            if (stripped.cleaned) query.set('search', stripped.cleaned);
            else query.delete('search');
          }
        }
      }
      if (formData) {
        for (const collect of collectors) collect(query, formData);
      }
      setOpen(false);
      onApply(query);
    }

    form.addEventListener('submit', (ev) => {
      ev.preventDefault();
      const formData = new FormData(form);
      let issue = '';
      for (const check of validators) {
        issue = check(formData);
        if (issue) break;
      }
      errorEl.textContent = issue;
      errorEl.hidden = !issue;
      if (issue) return;
      apply(formData);
    });
    return panel;
  }

  return Object.freeze({
    hydrate,
    all,
    enabled,
    ids,
    has,
    get,
    meta,
    caps,
    themeFor,
    siteSource,
    permissionOptions,
    buildSearchFilters,
  });
})();
