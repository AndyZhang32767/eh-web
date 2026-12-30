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
        version: '2.0.0-pre9', homepage: 'https://e-hentai.org',
        theme: { defaultTheme: 'eh-classic', accentColor: '#8c3b3b', classicTheme: 'eh-classic' },
        nav: { home: '首页', popular: '热门', watched: '订阅', favorites: '收藏', watchedHref: '#/list?type=watched' },
        searchBucket: 'eh', searchPlaceholder: '标题或中文标签',
      },
      capabilities: {
        catalog: {
          home: true, popular: true, watched: true, random: false, subToolbars: false,
          categoryStandard: 'eh',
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
          languageFilterMode: 'tag',
          languages: [], sorts: [], splitPopularSort: false, popularRanges: [],
          minRating: true, pageRange: true, filtersOnPopular: false, searchGuide: true,
          panelTitle: '分类与筛选',
          tagSearch: { type: 'specified', source: 'eh' },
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
        version: '2.0.0-pre9', homepage: 'https://exhentai.org',
        theme: { defaultTheme: 'ex-classic', accentColor: '#9090b8', classicTheme: 'ex-classic' },
        nav: { home: '首页', popular: '热门', watched: '订阅', favorites: '收藏', watchedHref: '#/list?type=watched' },
        searchBucket: 'eh', searchPlaceholder: '标题或中文标签',
      },
      capabilities: null, // inherits EH shape when fallback is initialized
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

  function reorder(orderIds) {
    if (!Array.isArray(orderIds) || !orderIds.length) return providers;
    const rank = new Map(orderIds.map((id, idx) => [id, idx]));
    providers = [...providers].sort((a, b) => {
      const ra = rank.has(a.id) ? rank.get(a.id) : 9999;
      const rb = rank.has(b.id) ? rank.get(b.id) : 9999;
      return ra - rb;
    });
    byId = new Map(providers.map((p) => [p.id, p]));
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

  return Object.freeze({
    hydrate,
    reorder,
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
  });
})();
