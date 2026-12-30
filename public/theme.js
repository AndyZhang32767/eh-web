'use strict';

const appearance = (() => {
  const themes = Object.freeze([
    ['eh-classic', 'E-Hentai Classic', '经典浅色'],
    ['ex-classic', 'ExHentai Classic', '经典深色'],
    ['nh-classic', 'nhentai Classic', 'NH 经典'],
    ['jm-classic', '18comic Classic', 'JM 经典'],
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
    : fallback;
  let saved = preference;

  const providerThemes = new Map([
    ['eh', 'eh-classic'],
    ['ex', 'ex-classic'],
    ['nh', 'nh-classic'],
    ['jm', 'jm-classic'],
    ['ht', 'modern-dark'],
  ]);

  function syncProviders(list) {
    if (!Array.isArray(list)) return;
    for (const item of list) {
      const id = item?.id;
      const defaultTheme = item?.metadata?.theme?.defaultTheme;
      if (id && defaultTheme) providerThemes.set(id, defaultTheme);
    }
    apply();
  }

  function normalizeSite(site) {
    if (site && (providerThemes.has(site) || window.ProviderRegistry?.has(site))) return site;
    return 'eh';
  }

  function resolve(mode, site) {
    if (mode === 'system') return systemDark.matches ? 'modern-dark' : 'modern-light';
    if (mode === 'site') {
      return window.ProviderRegistry?.themeFor(site) || providerThemes.get(site) || 'modern-dark';
    }
    return mode;
  }

  const themeMetaColors = Object.freeze({
    'modern-light': '#f8fafd',
    'modern-dark': '#131314',
    'oled-black': '#000000',
    'eh-classic': '#e3e0d1',
    'ex-classic': '#2d2f36',
    'nh-classic': '#0d0d10',
    'jm-classic': '#323232',
  });

  function syncThemeColorMeta(themeId) {
    const color = themeMetaColors[themeId];
    if (!color) return;
    const meta = document.querySelector('meta[name="theme-color"]');
    if (meta) meta.setAttribute('content', color);
  }

  function apply(site = root.dataset.site) {
    const current = normalizeSite(site);
    root.dataset.site = current;
    const resolved = resolve(preference, current);
    root.dataset.theme = resolved;
    syncThemeColorMeta(resolved);
    // Only the main desktop WebView publishes the rendered colors to its tray WebView.
    if (window.ehDesktopWebLogin) {
      remember('ehDesktopAppearance', JSON.stringify({ theme: resolved, site: current }));
    }
  }

  function setPreference(mode, persist = false) {
    preference = options.includes(mode) ? mode : fallback;
    if (persist) confirm(preference);
    apply();
  }

  function confirm(mode) {
    saved = mode;
  }

  function updateSite(current, serverDefault) {
    const defaultSite = normalizeSite(serverDefault);
    remember('ehThemeDefaultSite', defaultSite);
    apply(current);
  }

  /* Dual-layer snapshot overlay circular reveal (renders old & new UI simultaneously;
   * releases old snapshot DOM and optional cache callback only after reveal completes).
   */
  let activeTransition = null;
  let snapshotSeq = 0;

  function stopTransition(runComplete = true) {
    if (!activeTransition) return;
    const current = activeTransition;
    activeTransition = null;
    current.cleanup(runComplete);
  }

  function sanitizeClone(origRoot, cloneRoot, seq) {
    const origInputs = origRoot.querySelectorAll('input, textarea, select');
    const cloneInputs = cloneRoot.querySelectorAll('input, textarea, select');
    for (let i = 0; i < cloneInputs.length; i++) {
      const orig = origInputs[i];
      const clone = cloneInputs[i];
      if (!orig || !clone) continue;
      if (clone instanceof HTMLInputElement) {
        if (clone.type === 'radio' || clone.type === 'checkbox') {
          if (clone.type === 'radio' && clone.name) {
            clone.name = `snap-${seq}-${clone.name}`;
          }
          clone.checked = orig.checked;
          if (orig.checked) clone.setAttribute('checked', '');
          else clone.removeAttribute('checked');
        } else {
          clone.value = orig.value;
        }
      } else if (clone instanceof HTMLTextAreaElement) {
        clone.value = orig.value;
      } else if (clone instanceof HTMLSelectElement && orig instanceof HTMLSelectElement) {
        clone.selectedIndex = orig.selectedIndex;
        clone.value = orig.value;
      }
    }
    cloneRoot.removeAttribute('id');
    cloneRoot.inert = false;
    cloneRoot.querySelectorAll('[id]').forEach((el) => el.removeAttribute('id'));
    cloneRoot.querySelectorAll('[inert]').forEach((el) => { el.inert = false; });
    cloneRoot.querySelectorAll('.m3-ripple-surface').forEach((el) => el.remove());
  }

  function buildTransitionSnapshot(oldTheme, oldSite) {
    const vw = document.documentElement.clientWidth || innerWidth;
    const vh = innerHeight;
    const scrollY = window.scrollY || document.documentElement.scrollTop || 0;
    const seq = ++snapshotSeq;

    const overlay = document.createElement('div');
    overlay.className = 'ui-transition-snapshot';
    overlay.setAttribute('aria-hidden', 'true');
    overlay.dataset.theme = oldTheme;
    overlay.dataset.site = oldSite;
    overlay.style.width = `${vw}px`;
    overlay.style.height = `${vh}px`;

    const topbar = document.getElementById('topbar');
    const topbarVisible = Boolean(topbar && !topbar.hidden && !document.body.classList.contains('reading'));
    const topbarHeight = topbarVisible ? Math.ceil(topbar.getBoundingClientRect().bottom) : 0;

    const mainEl = document.getElementById('main');
    if (mainEl) {
      const bodyWrap = document.createElement('div');
      bodyWrap.className = 'ui-transition-snapshot-body';
      bodyWrap.style.setProperty('--snapshot-top', `${topbarHeight}px`);
      bodyWrap.style.setProperty('--snapshot-scroll-y', `${-scrollY}px`);
      const mainClone = mainEl.cloneNode(true);
      sanitizeClone(mainEl, mainClone, seq);
      bodyWrap.append(mainClone);
      overlay.append(bodyWrap);
    }

    const layerScrollPairs = [];
    const layerHost = document.getElementById('layerHost');
    if (layerHost && layerHost.childElementCount > 0) {
      const layerClone = layerHost.cloneNode(true);
      sanitizeClone(layerHost, layerClone, seq);
      const origScrollers = layerHost.querySelectorAll('.view-layer-scroll');
      const cloneScrollers = layerClone.querySelectorAll('.view-layer-scroll');
      for (let i = 0; i < cloneScrollers.length; i++) {
        if (origScrollers[i]) {
          layerScrollPairs.push([cloneScrollers[i], origScrollers[i].scrollTop, origScrollers[i].scrollLeft]);
        }
      }
      overlay.append(layerClone);
    }

    if (topbarVisible) {
      const topbarClone = topbar.cloneNode(true);
      sanitizeClone(topbar, topbarClone, seq);
      topbarClone.classList.add('ui-transition-snapshot-topbar');
      overlay.append(topbarClone);
    }

    return { overlay, vw, vh, layerScrollPairs };
  }

  function transitionTheme(originEl, updateFn, onComplete) {
    const finishImmediate = () => {
      stopTransition(true);
      updateFn();
      onComplete?.();
    };
    if (root.dataset.motion !== 'full' || document.hidden) {
      finishImmediate();
      return Promise.resolve();
    }

    stopTransition(true);

    const oldTheme = root.dataset.theme || 'modern-dark';
    const oldSite = root.dataset.site || 'eh';
    const { overlay, vw, vh, layerScrollPairs } = buildTransitionSnapshot(oldTheme, oldSite);

    const rect = originEl?.getBoundingClientRect?.();
    const x = rect
      ? Math.max(0, Math.min(vw, rect.left + rect.width / 2))
      : vw / 2;
    const y = rect
      ? Math.max(0, Math.min(vh, rect.top + rect.height / 2))
      : vh / 2;
    const radius = Math.ceil(Math.hypot(Math.max(x, vw - x), Math.max(y, vh - y))) + 4;

    overlay.style.setProperty('--reveal-x', `${x}px`);
    overlay.style.setProperty('--reveal-y', `${y}px`);
    overlay.style.setProperty('--reveal-r', '0px');
    document.body.append(overlay);
    for (const [el, top, left] of layerScrollPairs) {
      el.scrollTop = top;
      el.scrollLeft = left;
    }

    // Apply live state update immediately so both old overlay and new UI render simultaneously
    try {
      updateFn();
    } catch (err) {
      overlay.remove();
      onComplete?.();
      throw err;
    }

    const profile = window.AppMotion?.profiles?.['effects-slow'];
    const duration = Math.max(460, profile?.duration || 500);
    const easing = profile?.easing || 'cubic-bezier(0.2, 0, 0, 1)';
    const supportsCssProperty = typeof CSS?.registerProperty === 'function' && typeof overlay.animate === 'function';

    return new Promise((resolve) => {
      let cleaned = false;
      let anim = null;
      let rafStart = 0;
      let rafStep = 0;

      const cleanup = (runComplete = true) => {
        if (cleaned) return;
        cleaned = true;
        if (rafStart) cancelAnimationFrame(rafStart);
        if (rafStep) cancelAnimationFrame(rafStep);
        try { anim?.cancel(); } catch { /* ignore */ }
        overlay.remove();
        if (activeTransition?.cleanup === cleanup) activeTransition = null;
        if (runComplete) onComplete?.();
        resolve();
      };

      activeTransition = { cleanup };

      rafStart = requestAnimationFrame(() => {
        rafStart = 0;
        if (cleaned || root.dataset.motion !== 'full' || document.hidden) {
          cleanup(true);
          return;
        }
        if (supportsCssProperty) {
          anim = overlay.animate(
            [
              { '--reveal-r': '0px' },
              { '--reveal-r': `${radius}px` },
            ],
            { duration, easing, fill: 'forwards' },
          );
          anim.onfinish = () => cleanup(true);
          anim.oncancel = () => cleanup(true);
        } else {
          const t0 = performance.now();
          const tick = (nowTs) => {
            if (cleaned) return;
            const raw = Math.min(1, (nowTs - t0) / duration);
            const eased = 1 - Math.pow(1 - raw, 3);
            overlay.style.setProperty('--reveal-r', `${(eased * radius).toFixed(1)}px`);
            if (raw < 1) {
              rafStep = requestAnimationFrame(tick);
            } else {
              cleanup(true);
            }
          };
          rafStep = requestAnimationFrame(tick);
        }
      });
    });
  }

  new MutationObserver(() => {
    if (root.dataset.motion !== 'full') stopTransition(true);
  }).observe(root, { attributes: true, attributeFilter: ['data-motion'] });
  window.addEventListener('resize', () => stopTransition(true));
  document.addEventListener('visibilitychange', () => { if (document.hidden) stopTransition(true); });

  // Apply the server-validated cookie before CSS paints.
  apply(cached('site') || root.dataset.defaultSite || cached('ehThemeDefaultSite'));
  systemDark.addEventListener('change', () => apply());

  return {
    themes, setPreference, confirm, updateSite, syncProviders, transitionTheme,
    get preference() { return preference; },
    get saved() { return saved; },
  };
})();
