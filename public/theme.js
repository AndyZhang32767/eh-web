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
  const reducedMotion = matchMedia('(prefers-reduced-motion: reduce)');
  const fallback = 'modern-dark';

  function syncMotionPolicy() {
    root.dataset.motion = reducedMotion.matches ? 'reduced' : 'full';
  }
  syncMotionPolicy();
  if (reducedMotion.addEventListener) reducedMotion.addEventListener('change', syncMotionPolicy);
  else reducedMotion.addListener?.(syncMotionPolicy);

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

  /* Same-document View Transition API circular reveal from trigger element center.
   * Reference: gdutnic-duty-scheduling/web/theme.js & docs/motion.md.
   */
  let activeTransition = null;
  let activeReveal = null;

  function stopTransition() {
    activeTransition?.skipTransition();
    activeReveal?.cancel();
  }

  async function transitionTheme(originEl, updateFn) {
    if (root.dataset.motion !== 'full' || !document.startViewTransition || document.hidden) {
      updateFn();
      return;
    }
    stopTransition();
    const rect = originEl?.getBoundingClientRect?.();
    const x = rect
      ? Math.max(0, Math.min(innerWidth, rect.left + rect.width / 2))
      : innerWidth / 2;
    const y = rect
      ? Math.max(0, Math.min(innerHeight, rect.top + rect.height / 2))
      : innerHeight / 2;
    const radius = Math.ceil(Math.hypot(Math.max(x, innerWidth - x), Math.max(y, innerHeight - y))) + 2;

    root.style.setProperty('--theme-reveal-x', `${x}px`);
    root.style.setProperty('--theme-reveal-y', `${y}px`);
    root.setAttribute('data-theme-transition', '');
    try {
      const transition = document.startViewTransition(() => {
        updateFn();
      });
      activeTransition = transition;
      const finished = transition.finished.catch(() => {});
      transition.updateCallbackDone.catch(() => {});
      try {
        await transition.ready;
        if (root.dataset.motion !== 'full' || document.hidden) {
          transition.skipTransition();
        } else {
          const profile = window.AppMotion?.profiles?.['effects-slow'];
          activeReveal = root.animate([
            { clipPath: `circle(0px at ${x}px ${y}px)` },
            { clipPath: `circle(${radius}px at ${x}px ${y}px)` },
          ], {
            duration: Math.max(450, profile?.duration || 500),
            easing: profile?.easing || 'cubic-bezier(.2,0,0,1)',
            pseudoElement: '::view-transition-new(root)',
            fill: 'forwards',
          });
          activeReveal.finished.catch(() => {});
        }
      } catch {
        transition.skipTransition();
      }
      await finished;
    } catch {
      updateFn();
    } finally {
      activeReveal?.cancel();
      activeReveal = null;
      activeTransition = null;
      root.removeAttribute('data-theme-transition');
      root.style.removeProperty('--theme-reveal-x');
      root.style.removeProperty('--theme-reveal-y');
    }
  }

  new MutationObserver(() => {
    if (root.dataset.motion !== 'full') stopTransition();
  }).observe(root, { attributes: true, attributeFilter: ['data-motion'] });
  window.addEventListener('resize', stopTransition);
  document.addEventListener('visibilitychange', () => { if (document.hidden) stopTransition(); });

  // Run in the head before CSS paints. A signed-in response supplies the saved setting
  // and the local copy preserves the theme on the login screen.
  apply(cached('site') || root.dataset.defaultSite || cached('ehThemeDefaultSite'));
  if (options.includes(root.dataset.savedTheme)) remember('ehTheme', preference);
  systemDark.addEventListener('change', () => apply());

  return {
    themes, setPreference, confirm, updateSite, transitionTheme,
    get preference() { return preference; },
    get saved() { return saved; },
  };
})();
