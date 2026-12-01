'use strict';

const appearance = (() => {
  const themes = Object.freeze([
    ['eh-classic', 'E-Hentai Classic', '经典浅色'],
    ['ex-classic', 'ExHentai Classic', '经典深色'],
    ['nh-classic', 'nhentai Classic', 'NH 经典'],
    ['modern-light', 'Modern Light', '现代浅色'],
    ['modern-dark', 'Modern Dark', '现代深色'],
    ['oled-black', 'OLED Black', '纯黑'],
  ]);
  const options = ['system', 'site', ...themes.map(([id]) => id)];
  const root = document.documentElement;
  const systemDark = matchMedia('(prefers-color-scheme: dark)');
  const fallback = 'modern-dark';

  function cached(key) {
    try { return localStorage.getItem(key); } catch { return null; }
  }

  function remember(key, value) {
    try { localStorage.setItem(key, value); } catch { /* The server still persists the preference. */ }
  }

  let preference = options.includes(root.dataset.savedTheme) ? root.dataset.savedTheme
    : options.includes(cached('ehTheme')) ? cached('ehTheme') : fallback;
  let saved = preference;

  function normalizeSite(site) {
    return site === 'ex' || site === 'nh' ? site : 'eh';
  }

  function resolve(mode, site) {
    if (mode === 'system') return systemDark.matches ? 'modern-dark' : 'modern-light';
    if (mode === 'site') return site === 'nh' ? 'nh-classic' : site === 'ex' ? 'ex-classic' : 'eh-classic';
    return mode;
  }

  function apply(site = root.dataset.site) {
    const current = normalizeSite(site);
    root.dataset.site = current;
    root.dataset.theme = resolve(preference, current);
  }

  function setPreference(mode, persist = false) {
    preference = options.includes(mode) ? mode : fallback;
    if (persist) confirm(preference);
    apply();
  }

  function confirm(mode) {
    saved = mode;
    remember('ehTheme', mode);
  }

  function updateSite(current, serverDefault) {
    const defaultSite = normalizeSite(serverDefault);
    remember('ehThemeDefaultSite', defaultSite);
    apply(current);
  }

  // Run in the head before CSS paints. A signed-in response supplies the saved setting
  // and the local copy preserves the theme on the login screen.
  apply(cached('site') || root.dataset.defaultSite || cached('ehThemeDefaultSite'));
  if (options.includes(root.dataset.savedTheme)) remember('ehTheme', preference);
  systemDark.addEventListener('change', () => apply());

  return {
    themes, setPreference, confirm, updateSite,
    get preference() { return preference; },
    get saved() { return saved; },
  };
})();
