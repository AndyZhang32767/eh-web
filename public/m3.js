'use strict';
/* Material Design 3 Expressive Motion & Interactive Primitives
 * Adapted from gdutnic-duty-scheduling (docs/motion.md):
 * 1. AppMotion: analytic M3 Expressive spring solver -> CSS linear() & WAAPI channels
 * 2. Ripple state machine: 150ms touch intent delay, 10px move cancel, keyboard ripple, 450ms growth, 225ms min hold
 * 3. Sliding Topbar Navigation Indicator (A -> B spring motion)
 * 4. M3 Select Menu: top-layer Popover + clipPath spring reveal + visible-row stagger
 * 5. M3 Basic Confirm Dialog (native <dialog> with discrete top-layer exit)
 * 6. Password visibility toggle with diagonal clip-path eye transition
 * 7. Search bar trailing clear button & Auth gate ambient background
 */

/* ============================================================================
 * 1. M3 Expressive Spring Physics Engine (AppMotion)
 * ============================================================================ */
(() => {
  function spring(stiffness, damping, samples = 80) {
    const w = Math.sqrt(stiffness);
    const wd = w * Math.sqrt(Math.max(0, 1 - damping * damping));
    const value = (t) => damping === 1
      ? 1 - (1 + w * t) * Math.exp(-w * t)
      : 1 - Math.exp(-damping * w * t) * (Math.cos(wd * t) + (damping * w / wd) * Math.sin(wd * t));
    let seconds = 0.1;
    while (
      seconds < 2
      && (Math.abs(1 - value(seconds)) > 0.001 || Math.abs(value(seconds + 0.001) - value(seconds)) > 0.0001)
    ) {
      seconds += 0.01;
    }
    const values = Array.from({ length: samples + 1 }, (_, i) => (i === samples ? 1 : value(seconds * i / samples)));
    return {
      duration: Math.round(seconds * 1000),
      easing: `linear(${values.map((v) => v.toFixed(5)).join(',')})`,
    };
  }

  const root = document.documentElement;
  const running = new Set();
  const channels = new WeakMap();
  const profiles = {};

  for (const [name, stiffness, damping] of [
    ['spatial-expressive', 620, 0.50],
    ['spatial-fast', 800, 0.6],
    ['spatial', 380, 0.8],
    ['spatial-slow', 200, 0.8],
    ['effects-fast', 3800, 1],
    ['effects', 1600, 1],
    ['effects-slow', 800, 1],
  ]) {
    const spec = spring(stiffness, damping);
    const supported = CSS.supports('animation-timing-function', spec.easing);
    profiles[name] = {
      ...spec,
      easing: supported ? spec.easing : 'cubic-bezier(.2,0,0,1)',
    };
    if (supported) root.style.setProperty(`--motion-${name}`, spec.easing);
    root.style.setProperty(`--motion-${name}-duration`, `${spec.duration}ms`);
  }

  const full = () => root.dataset.motion === 'full';

  function play(element, frames, options = {}) {
    const { channel = 'default', ...timing } = options;
    let active = channels.get(element);
    if (!active) {
      active = new Map();
      channels.set(element, active);
    }
    const previous = active.get(channel);
    // Retarget smoothly from currently rendered frame before cancelling.
    if (previous?.playState === 'running' && Array.isArray(frames) && frames.length) {
      const current = getComputedStyle(element);
      const first = { ...frames[0] };
      for (const property of Object.keys(first)) {
        if (!['offset', 'easing', 'composite'].includes(property) && current[property]) {
          first[property] = current[property];
        }
      }
      frames = [first, ...frames.slice(1)];
    }
    previous?.cancel();
    if (!full() || document.hidden || !element.animate) return null;
    const animation = element.animate(frames, { ...profiles.effects, ...timing });
    active.set(channel, animation);
    running.add(animation);
    animation.finished.catch(() => {}).finally(() => {
      running.delete(animation);
      if (active.get(channel) === animation) active.delete(channel);
    });
    return animation;
  }

  function menu(surface, opening, upwards) {
    // Measure visible rows before writes; reveal/shrink via clip-path without scaling text.
    const bounds = surface.getBoundingClientRect();
    const items = [...surface.querySelectorAll('.m3-list-item:not([hidden]), :scope > li > button:not([hidden]):not(.suggestion-remove)')].filter((item) => {
      const rect = item.getBoundingClientRect();
      return rect.bottom > bounds.top && rect.top < bounds.bottom;
    });
    if (upwards) items.reverse();
    const collapsed = upwards ? 'inset(100% 0 0 0 round 12px)' : 'inset(0 0 100% 0 round 12px)';
    const openClip = 'inset(0 round 12px)';
    const animation = play(
      surface,
      opening ? [{ clipPath: collapsed }, { clipPath: openClip }] : [{ clipPath: openClip }, { clipPath: collapsed }],
      { ...profiles[opening ? 'spatial' : 'spatial-fast'], channel: 'geometry' },
    );
    play(
      surface,
      opening ? [{ opacity: 0 }, { opacity: 1 }] : [{ opacity: 1 }, { opacity: 0 }],
      { ...profiles[opening ? 'effects' : 'effects-fast'], channel: 'effects' },
    );
    items.forEach((item, i) => play(
      item,
      opening ? [{ opacity: 0, transform: upwards ? 'translateY(6px)' : 'translateY(-6px)' }, { opacity: 1, transform: 'translateY(0)' }]
        : [{ opacity: 1 }, { opacity: 0 }],
      { ...profiles['effects-fast'], delay: opening ? Math.min(i * 20, 120) : 0, fill: 'both' },
    ));
    return animation;
  }

  window.animateConnectedButtonGroup = (group, selectedBtn) => {
    if (!group || !selectedBtn || !full()) return;
    if (group.classList.contains('tabs') && window.matchMedia('(min-width: 641px)').matches) return;
    const buttons = [...group.querySelectorAll(':scope > button')];
    const index = buttons.indexOf(selectedBtn);
    if (index < 0) return;
    const springSpec = profiles['spatial-expressive'] || profiles['spatial-fast'];
    play(selectedBtn, [
      { transform: 'scale(0.9, 0.94)' },
      { transform: 'scale(1, 1)' },
    ], { ...springSpec, channel: 'group-pop' });
    const prevBtn = buttons[index - 1];
    const nextBtn = buttons[index + 1];
    if (prevBtn) {
      play(prevBtn, [
        { transform: 'translateX(-4px) scaleX(0.96)' },
        { transform: 'translateX(0) scaleX(1)' },
      ], { ...profiles['spatial-fast'], channel: 'group-nudge' });
    }
    if (nextBtn) {
      play(nextBtn, [
        { transform: 'translateX(4px) scaleX(0.96)' },
        { transform: 'translateX(0) scaleX(1)' },
      ], { ...profiles['spatial-fast'], channel: 'group-nudge' });
    }
  };

  window.fadeThroughTabPanel = (panel) => {
    if (!panel || !full()) return;
    play(panel, [
      { opacity: 0, transform: 'scale(0.97)' },
      { opacity: 1, transform: 'scale(1)' },
    ], {
      duration: 220,
      easing: 'cubic-bezier(0.05, 0.7, 0.1, 1)',
      channel: 'tab-fade-through',
    });
  };

  window.wireTablist = (tablist, tabs, onSelect) => {
    if (!tablist || !tabs.length) return;
    tablist.addEventListener('keydown', (event) => {
      const current = tabs.findIndex((tab) => tab.getAttribute('aria-selected') === 'true');
      const activeIndex = current >= 0 ? current : 0;
      let nextIndex;
      if (event.key === 'ArrowLeft') nextIndex = (activeIndex - 1 + tabs.length) % tabs.length;
      else if (event.key === 'ArrowRight') nextIndex = (activeIndex + 1) % tabs.length;
      else if (event.key === 'Home') nextIndex = 0;
      else if (event.key === 'End') nextIndex = tabs.length - 1;
      else return;
      event.preventDefault();
      onSelect(nextIndex);
      tabs[nextIndex].focus();
    });
  };

  window.AppMotion = { full, play, menu, profiles };

  new MutationObserver(() => {
    if (!full()) {
      for (const animation of document.getAnimations()) animation.cancel();
      for (const animation of running) animation.cancel();
    }
  }).observe(root, { attributes: true, attributeFilter: ['data-motion'] });
})();

/* ============================================================================
 * 2. M3 Basic Confirm Dialog (native <dialog> with discrete CSS transitions)
 * ============================================================================ */
function m3Confirm(message, { title = '确认操作', confirmText = '确定', cancelText = '取消', danger = false } = {}) {
  return new Promise((resolve) => {
    let settled = false;
    const dlg = document.createElement('dialog');
    dlg.className = 'panel m3-dialog';
    dlg.setAttribute('aria-modal', 'true');

    const heading = document.createElement('h2');
    heading.className = 'm3-dialog-title';
    heading.textContent = title;

    const body = document.createElement('p');
    body.className = 'm3-dialog-body';
    body.textContent = message;

    const cancelBtn = document.createElement('button');
    cancelBtn.type = 'button';
    cancelBtn.className = 'm3-text-btn';
    cancelBtn.textContent = cancelText;

    const okBtn = document.createElement('button');
    okBtn.type = 'button';
    okBtn.className = danger ? 'primary m3-danger-btn' : 'primary';
    okBtn.textContent = confirmText;

    const actions = document.createElement('div');
    actions.className = 'm3-dialog-actions';
    actions.append(cancelBtn, okBtn);
    dlg.append(heading, body, actions);

    const finish = (value) => {
      if (settled) return;
      settled = true;
      if (dlg.open) dlg.close();
      const remove = () => { dlg.remove(); resolve(value); };
      if (!window.AppMotion?.full()) remove();
      else setTimeout(remove, 260);
    };

    cancelBtn.addEventListener('click', () => finish(false));
    okBtn.addEventListener('click', () => finish(true));
    dlg.addEventListener('cancel', (ev) => {
      ev.preventDefault();
      finish(false);
    });
    dlg.addEventListener('click', (ev) => {
      if (ev.target === dlg) finish(false);
    });

    document.body.append(dlg);
    dlg.showModal();
    okBtn.focus();
  });
}

/* ============================================================================
 * 3. M3 Select List Menu (top-layer Popover + AppMotion.menu clipPath reveal)
 * ============================================================================ */
const m3SelectRegistry = new WeakMap();
let activeM3Menu = null;

function closeActiveM3Menu(restoreFocus = false) {
  if (!activeM3Menu) return;
  const current = activeM3Menu;
  activeM3Menu = null;
  current.close(restoreFocus);
}

function enhanceM3Select(select) {
  if (!(select instanceof HTMLSelectElement) || m3SelectRegistry.has(select)) return;
  if (!select.parentNode) return;

  const wrapper = document.createElement('div');
  wrapper.className = 'm3-select';

  const trigger = document.createElement('button');
  trigger.type = 'button';
  trigger.className = 'm3-select-trigger';
  trigger.setAttribute('aria-haspopup', 'listbox');
  trigger.setAttribute('aria-expanded', 'false');

  const labelSpan = document.createElement('span');
  labelSpan.className = 'm3-select-label';

  const chevron = document.createElement('span');
  chevron.className = 'm3-select-chevron';
  chevron.setAttribute('aria-hidden', 'true');

  trigger.append(labelSpan, chevron);
  wrapper.append(trigger);

  select.classList.add('m3-native-select');
  select.tabIndex = -1;
  select.setAttribute('aria-hidden', 'true');
  select.parentNode.insertBefore(wrapper, select.nextSibling);

  let menu = null;
  let openUp = false;
  let focusedIndex = -1;
  let motionGen = 0;

  function sync() {
    wrapper.hidden = select.hidden;
    trigger.disabled = select.disabled;
    const ariaLabel = select.getAttribute('aria-label');
    if (ariaLabel) trigger.setAttribute('aria-label', ariaLabel);
    const selected = select.options[select.selectedIndex];
    labelSpan.textContent = selected ? selected.textContent : '';
    trigger.title = labelSpan.textContent;
    if (menu) renderOptions();
  }

  function renderOptions() {
    if (!menu) return [];
    menu.replaceChildren();
    const items = [];
    for (let i = 0; i < select.options.length; i++) {
      const opt = select.options[i];
      const item = document.createElement('button');
      item.type = 'button';
      item.role = 'option';
      item.className = 'm3-list-item';
      item.disabled = opt.disabled;
      const isSelected = i === select.selectedIndex;
      item.setAttribute('aria-selected', String(isSelected));
      const text = document.createElement('span');
      text.className = 'm3-list-item-text';
      text.textContent = opt.textContent;
      item.append(text);
      if (isSelected) {
        const check = document.createElement('span');
        check.className = 'm3-list-item-check';
        check.setAttribute('aria-hidden', 'true');
        check.textContent = '✓';
        item.append(check);
      }
      item.addEventListener('click', () => {
        if (opt.disabled) return;
        const changed = select.selectedIndex !== i;
        select.selectedIndex = i;
        sync();
        closeActiveM3Menu(true);
        if (changed) select.dispatchEvent(new Event('change', { bubbles: true }));
      });
      items.push(item);
      menu.append(item);
    }
    return items;
  }

  function positionMenu() {
    if (!menu) return;
    const rect = trigger.getBoundingClientRect();
    const minW = Math.max(rect.width, 148);
    const maxW = Math.min(window.innerWidth - 16, Math.max(minW, 320));
    menu.style.minWidth = `${minW}px`;
    menu.style.maxWidth = `${maxW}px`;
    const menuRect = menu.getBoundingClientRect();
    const spaceBelow = window.innerHeight - rect.bottom - 12;
    const spaceAbove = rect.top - 12;
    openUp = spaceBelow < Math.min(menuRect.height, 260) && spaceAbove > spaceBelow;
    const maxH = Math.max(120, Math.min(320, openUp ? spaceAbove : spaceBelow));
    menu.style.maxHeight = `${maxH}px`;
    const left = Math.min(Math.max(8, rect.left), window.innerWidth - Math.max(minW, menuRect.width) - 8);
    menu.style.left = `${left}px`;
    if (openUp) {
      menu.style.top = 'auto';
      menu.style.bottom = `${window.innerHeight - rect.top + 6}px`;
      menu.dataset.placement = 'top';
    } else {
      menu.style.bottom = 'auto';
      menu.style.top = `${rect.bottom + 6}px`;
      menu.dataset.placement = 'bottom';
    }
  }

  function close(restoreFocus = false) {
    if (!menu) return;
    const closingMenu = menu;
    const wasUp = openUp;
    menu = null;
    closingMenu.inert = true;
    trigger.setAttribute('aria-expanded', 'false');
    wrapper.classList.remove('open');
    const gen = ++motionGen;
    const animation = window.AppMotion?.menu(closingMenu, false, wasUp);
    if (restoreFocus && trigger.isConnected) trigger.focus({ preventScroll: true });
    const remove = () => {
      if (gen !== motionGen) return;
      if (typeof closingMenu.hidePopover === 'function' && closingMenu.matches(':popover-open')) {
        try { closingMenu.hidePopover(); } catch { /* ignore */ }
      }
      closingMenu.remove();
    };
    if (animation) animation.finished.catch(() => {}).then(remove);
    else remove();
  }

  function focusItem(index) {
    if (!menu) return;
    const items = [...menu.querySelectorAll('.m3-list-item:not(:disabled)')];
    if (!items.length) return;
    focusedIndex = ((index % items.length) + items.length) % items.length;
    items[focusedIndex].focus({ preventScroll: true });
    items[focusedIndex].scrollIntoView({ block: 'nearest' });
  }

  function open() {
    if (trigger.disabled || !select.options.length) return;
    closeActiveM3Menu(false);
    menu = document.createElement('div');
    menu.className = 'm3-menu m3-list';
    menu.setAttribute('role', 'listbox');
    const usePopover = typeof menu.showPopover === 'function';
    if (usePopover) menu.popover = 'manual';
    const ariaLabel = select.getAttribute('aria-label');
    if (ariaLabel) menu.setAttribute('aria-label', ariaLabel);

    menu.addEventListener('keydown', (ev) => {
      const items = [...menu.querySelectorAll('.m3-list-item:not(:disabled)')];
      const idx = items.indexOf(document.activeElement);
      if (ev.key === 'ArrowDown') { ev.preventDefault(); focusItem(idx + 1); }
      else if (ev.key === 'ArrowUp') { ev.preventDefault(); focusItem(idx - 1); }
      else if (ev.key === 'Home') { ev.preventDefault(); focusItem(0); }
      else if (ev.key === 'End') { ev.preventDefault(); focusItem(items.length - 1); }
      else if (ev.key === 'Escape' || ev.key === 'Tab') {
        ev.preventDefault();
        ev.stopPropagation();
        closeActiveM3Menu(true);
      }
    });

    const items = renderOptions();
    (select.closest('dialog') || document.body).append(menu);
    if (usePopover) {
      try { menu.showPopover(); } catch { /* fallback to fixed z-index */ }
    }
    positionMenu();
    trigger.setAttribute('aria-expanded', 'true');
    wrapper.classList.add('open');
    activeM3Menu = { close, trigger, menu, select };

    const gen = ++motionGen;
    requestAnimationFrame(() => {
      if (gen !== motionGen || !menu) return;
      window.AppMotion?.menu(menu, true, openUp);
    });

    const selectedBtn = items[select.selectedIndex];
    if (selectedBtn && !selectedBtn.disabled) {
      selectedBtn.focus({ preventScroll: true });
      selectedBtn.scrollIntoView({ block: 'nearest' });
    } else {
      focusItem(0);
    }
  }

  trigger.addEventListener('click', (ev) => {
    ev.preventDefault();
    ev.stopPropagation();
    if (menu) closeActiveM3Menu(true);
    else open();
  });

  trigger.addEventListener('keydown', (ev) => {
    if (ev.key === 'ArrowDown' || ev.key === 'ArrowUp' || ev.key === 'Enter' || ev.key === ' ') {
      ev.preventDefault();
      open();
    }
  });

  const proto = HTMLSelectElement.prototype;
  for (const prop of ['value', 'selectedIndex', 'disabled']) {
    const desc = Object.getOwnPropertyDescriptor(proto, prop);
    if (desc?.set) {
      Object.defineProperty(select, prop, {
        configurable: true,
        get() { return desc.get.call(this); },
        set(v) { desc.set.call(this, v); sync(); },
      });
    }
  }
  const hiddenDesc = Object.getOwnPropertyDescriptor(HTMLElement.prototype, 'hidden');
  if (hiddenDesc?.set) {
    Object.defineProperty(select, 'hidden', {
      configurable: true,
      get() { return hiddenDesc.get.call(this); },
      set(v) { hiddenDesc.set.call(this, v); sync(); },
    });
  }

  const mo = new MutationObserver(sync);
  mo.observe(select, { childList: true, subtree: true, attributes: true, attributeFilter: ['disabled', 'hidden', 'aria-label'] });
  select.addEventListener('change', sync);

  const parentLabel = select.closest('label');
  if (parentLabel) {
    parentLabel.addEventListener('click', (ev) => {
      if (ev.target === parentLabel) {
        ev.preventDefault();
        trigger.click();
      }
    });
  }

  const handle = {
    wrapper,
    sync,
    destroy() {
      mo.disconnect();
      if (activeM3Menu?.select === select) closeActiveM3Menu(false);
      wrapper.remove();
    },
  };
  m3SelectRegistry.set(select, handle);
  sync();
}

/* ============================================================================
 * 4. M3 Outlined Text Fields for Admin / Settings Forms
 *    Reference: https://m3.material.io/components/text-fields/specs
 * ============================================================================ */
const m3OtfRegistry = new WeakSet();
let m3OtfSeq = 0;

function extractLabelText(label) {
  let text = '';
  for (const node of label.childNodes) {
    if (node.nodeType === 3) text += node.nodeValue;
  }
  return text.trim();
}

function buildOtfOutline(labelText) {
  const fieldset = document.createElement('fieldset');
  fieldset.className = 'm3-otf-outline';
  fieldset.setAttribute('aria-hidden', 'true');
  const legend = document.createElement('legend');
  legend.className = 'm3-otf-notch';
  const span = document.createElement('span');
  span.textContent = labelText;
  legend.append(span);
  fieldset.append(legend);
  return fieldset;
}

function enhanceOutlinedField(control) {
  if (!control || m3OtfRegistry.has(control) || !control.parentNode) return;
  if (!control.closest('.admin-content, #downloadSettings, .setup-content')) return;

  if (control instanceof HTMLInputElement) {
    const skip = ['checkbox', 'radio', 'file', 'hidden', 'submit', 'button', 'range', 'color'];
    if (skip.includes(control.type)) return;
  } else if (!(control instanceof HTMLTextAreaElement)) {
    return;
  }

  let sourceLabel = control.closest('label');
  if (sourceLabel && (sourceLabel.classList.contains('checkbox-label') || sourceLabel.classList.contains('theme-option'))) return;

  let externalLabel = null;
  if (!sourceLabel && control.id) {
    const scope = control.closest('form, section') || document;
    externalLabel = scope.querySelector(`label[for="${CSS.escape(control.id)}"]`);
  }
  const labelNode = sourceLabel || externalLabel;
  if (!labelNode) return;
  const labelText = extractLabelText(labelNode);
  if (!labelText) return;

  m3OtfRegistry.add(control);

  const otf = document.createElement('div');
  otf.className = 'm3-otf';

  if (!control.id) control.id = `m3-otf-${++m3OtfSeq}`;
  const rawPh = control.getAttribute('placeholder');
  if (rawPh && rawPh.trim() !== '') {
    control.dataset.hasPlaceholder = 'true';
  } else {
    control.setAttribute('placeholder', ' ');
  }

  const labelEl = document.createElement('label');
  labelEl.className = 'm3-otf-label';
  labelEl.setAttribute('for', control.id);
  labelEl.textContent = labelText;

  if (sourceLabel) {
    sourceLabel.parentNode.insertBefore(otf, sourceLabel);
    otf.append(control, labelEl, buildOtfOutline(labelText));
    sourceLabel.remove();
  } else {
    control.parentNode.insertBefore(otf, control);
    otf.append(control, labelEl, buildOtfOutline(labelText));
    externalLabel.remove();
  }
}

/* ============================================================================
 * 5. Password Visibility Toggle with Diagonal Clip-Path Eye Animation
 *    Reference: gdutnic-duty-scheduling/web/password-visibility.js
 * ============================================================================ */
const m3PasswordRegistry = new WeakSet();

function enhancePasswordInput(input) {
  if (!(input instanceof HTMLInputElement) || input.type !== 'password' || m3PasswordRegistry.has(input)) return;
  if (!input.parentNode) return;
  m3PasswordRegistry.add(input);

  const otfHost = input.closest('.m3-otf');
  let host = otfHost;
  if (otfHost) {
    otfHost.classList.add('has-trailing');
  } else {
    const wrap = document.createElement('div');
    wrap.className = 'm3-password-wrap';
    input.parentNode.insertBefore(wrap, input);
    wrap.append(input);
    host = wrap;
  }

  const toggle = document.createElement('button');
  toggle.type = 'button';
  toggle.className = 'password-visibility';
  if (input.id) toggle.setAttribute('aria-controls', input.id);

  const makeIcon = (off) => {
    const span = document.createElement('span');
    span.className = `password-visibility-icon ${off ? 'is-off' : 'is-on'}`;
    span.setAttribute('aria-hidden', 'true');
    return span;
  };

  const top = [
    'polygon(0 0,0 0,0 0,0 0,0 0)',
    'polygon(0 0,100% 0,100% 0,0 100%,0 100%)',
    'polygon(0 0,100% 0,100% 100%,100% 100%,0 100%)',
  ];
  const bottom = [
    'polygon(100% 100%,100% 100%,100% 100%,100% 100%,100% 100%)',
    'polygon(100% 100%,100% 0,100% 0,0 100%,0 100%)',
    'polygon(100% 100%,100% 0,0 0,0 0,0 100%)',
  ];

  let activeIcon = null;
  let animations = [];
  let generation = 0;

  function stop() {
    generation++;
    animations.forEach((a) => a.cancel());
    animations = [];
  }

  function render(visible, animate = false) {
    stop();
    const token = generation;
    const start = input.selectionStart;
    const end = input.selectionEnd;
    const direction = input.selectionDirection;
    const scroll = input.scrollLeft;
    input.type = visible ? 'text' : 'password';
    try { if (start !== null) input.setSelectionRange(start, end, direction); } catch { /* ignore */ }
    input.scrollLeft = scroll;

    const label = input.hasAttribute('data-api-key')
      ? (visible ? '隐藏 API Key' : '显示 API Key')
      : (visible ? '隐藏密码' : '显示密码');
    toggle.title = label;
    toggle.setAttribute('aria-label', label);
    toggle.setAttribute('aria-pressed', String(visible));

    const old = activeIcon;
    const incoming = makeIcon(visible);
    toggle.replaceChildren(...(old ? [old] : []), incoming);
    activeIcon = incoming;

    const finish = () => {
      if (generation === token) {
        toggle.replaceChildren(incoming);
        animations.forEach((a) => a.cancel());
        animations = [];
      }
    };
    if (!animate || !old || !window.AppMotion?.full() || !incoming.animate) {
      finish();
      return;
    }
    const profile = window.AppMotion.profiles.effects;
    const options = {
      duration: Math.max(250, profile?.duration || 300),
      easing: profile?.easing || 'cubic-bezier(.2,0,0,1)',
      fill: 'both',
    };
    const entering = visible ? top : bottom;
    const leaving = [...(visible ? bottom : top)].reverse();
    animations = [
      incoming.animate(entering.map((clipPath) => ({ clipPath })), options),
      old.animate(leaving.map((clipPath) => ({ clipPath })), options),
    ];
    Promise.all(animations.map((a) => a.finished.catch(() => {}))).then(finish);
  }

  render(false);
  toggle.addEventListener('mousedown', (ev) => ev.preventDefault());
  toggle.addEventListener('click', (ev) => {
    ev.preventDefault();
    render(input.type === 'password', true);
  });
  input.form?.addEventListener('reset', () => render(false));
  host.append(toggle);
}

/* ============================================================================
 * 6. Search Bar Clear Button & Animated Placeholder
 * ============================================================================ */
function initSearchClearButton() {
  const box = document.querySelector('.search-query');
  const input = document.getElementById('searchInput');
  const tokens = document.getElementById('searchTokens');
  if (!box || !input || box.querySelector('.search-clear')) return;

  const placeholderText = input.getAttribute('placeholder') || '标题或中文标签';
  const placeholderEl = document.createElement('span');
  placeholderEl.className = 'search-placeholder';
  placeholderEl.setAttribute('aria-hidden', 'true');
  placeholderEl.textContent = placeholderText;
  box.append(placeholderEl);

  const button = document.createElement('button');
  button.type = 'button';
  button.className = 'search-clear';
  button.setAttribute('aria-label', '清除搜索');
  button.title = '清除搜索';
  button.tabIndex = -1;
  button.setAttribute('aria-hidden', 'true');

  const submitBtn = box.querySelector('.search-submit');
  if (submitBtn) {
    submitBtn.tabIndex = -1;
    submitBtn.setAttribute('aria-hidden', 'true');
  }

  const sync = (focusedOverride) => {
    const hasTokens = Boolean(tokens && tokens.querySelector('.search-token, .search-token-text'));
    const hasContent = Boolean(input.value.length > 0 || hasTokens);
    const isFocused = typeof focusedOverride === 'boolean' ? focusedOverride : box.contains(document.activeElement);
    const showClear = hasContent && isFocused;

    box.classList.toggle('has-value', hasContent);
    box.classList.toggle('is-focused', isFocused);

    button.classList.toggle('is-visible', showClear);
    button.tabIndex = showClear ? 0 : -1;
    button.setAttribute('aria-hidden', String(!showClear));

    if (submitBtn) {
      submitBtn.classList.toggle('is-visible', isFocused);
      submitBtn.tabIndex = isFocused ? 0 : -1;
      submitBtn.setAttribute('aria-hidden', String(!isFocused));
    }
  };

  window.syncEhSearchUi = () => sync();

  box.addEventListener('click', (ev) => {
    if (ev.target === box || ev.target === tokens || ev.target.classList.contains('search-leading-icon')) {
      const wasFocused = document.activeElement === input;
      input.focus();
      if (wasFocused) window.refreshEhSearchSuggestions?.();
    }
  });
  box.addEventListener('focusin', () => sync(true));
  box.addEventListener('focusout', (ev) => {
    if (tokens?.dataset.reordering === '1') return;
    sync(Boolean(ev.relatedTarget && box.contains(ev.relatedTarget)));
  });
  if (submitBtn) submitBtn.addEventListener('mousedown', (ev) => ev.preventDefault());

  button.addEventListener('mousedown', (ev) => ev.preventDefault());
  button.addEventListener('click', () => {
    if (typeof window.clearEhSearch === 'function') {
      window.clearEhSearch();
    } else {
      input.value = '';
      input.dispatchEvent(new Event('input', { bubbles: true }));
    }
    input.focus({ preventScroll: true });
    sync();
  });

  input.addEventListener('input', sync);
  input.addEventListener('compositionupdate', sync);
  input.addEventListener('compositionend', sync);
  if (tokens) {
    new MutationObserver(sync).observe(tokens, { childList: true, attributes: true, attributeFilter: ['hidden'] });
  }
  if (submitBtn) box.insertBefore(button, submitBtn);
  else box.append(button);
  sync();
}

/* ============================================================================
 * 6. Auth Gate Ambient Background (Reference: auth-background.js & auth.css)
 * ============================================================================ */
let authBackgroundEl = null;

function syncAuthBackground() {
  const gate = document.querySelector('#main .gate');
  if (gate && !authBackgroundEl) {
    authBackgroundEl = document.createElement('div');
    authBackgroundEl.className = 'auth-background';
    authBackgroundEl.setAttribute('aria-hidden', 'true');
    document.body.prepend(authBackgroundEl);
  }
  if (!authBackgroundEl) return;
  const active = Boolean(gate);
  authBackgroundEl.hidden = !active;
  authBackgroundEl.classList.toggle('is-paused', !active || document.hidden);
}

document.addEventListener('visibilitychange', syncAuthBackground);

/* ============================================================================
 * 7. DOM Scanner & Global Listeners
 * ============================================================================ */
function scanM3Controls(root = document.body) {
  if (!root) return;
  if (root instanceof HTMLSelectElement) enhanceM3Select(root);
  else root.querySelectorAll?.('select').forEach(enhanceM3Select);

  if (root instanceof HTMLInputElement || root instanceof HTMLTextAreaElement) {
    enhanceOutlinedField(root);
  } else {
    root.querySelectorAll?.('input, textarea').forEach(enhanceOutlinedField);
  }

  if (root instanceof HTMLInputElement && root.type === 'password') enhancePasswordInput(root);
  else root.querySelectorAll?.('input[type="password"]').forEach(enhancePasswordInput);

  syncAuthBackground();
}

document.addEventListener('pointerdown', (ev) => {
  if (!activeM3Menu) return;
  if (!activeM3Menu.menu.contains(ev.target) && !activeM3Menu.trigger.contains(ev.target)) {
    closeActiveM3Menu(false);
  }
});
window.addEventListener('resize', () => closeActiveM3Menu(false));
window.addEventListener('scroll', (ev) => {
  if (activeM3Menu && ev.target !== activeM3Menu.menu) closeActiveM3Menu(false);
}, true);

new MutationObserver((mutations) => {
  for (const m of mutations) {
    for (const node of m.addedNodes) {
      if (node.nodeType === 1) scanM3Controls(node);
    }
    for (const node of m.removedNodes) {
      if (node.nodeType !== 1) continue;
      if (node instanceof HTMLSelectElement) m3SelectRegistry.get(node)?.destroy();
      else node.querySelectorAll?.('select').forEach((s) => m3SelectRegistry.get(s)?.destroy());
    }
  }
  syncAuthBackground();
}).observe(document.documentElement, { childList: true, subtree: true });

if (document.readyState !== 'loading') {
  scanM3Controls();
  initSearchClearButton();
} else {
  document.addEventListener('DOMContentLoaded', () => {
    scanM3Controls();
    initSearchClearButton();
  });
}

/* ============================================================================
 * 8. Material Web-Grade Ripple State Machine (Reference: web/ripple.js)
 *    150ms touch intent delay, 10px move cancel, keyboard ripple, 450ms growth,
 *    225ms minimum hold, 150ms release fade, window blur cleanup.
 * ============================================================================ */
(() => {
  const selector = [
    'button:not(:disabled)',
    '.card',
    '.topbar nav a',
    '.brand',
    '.tag',
    '.m3-list-item:not(:disabled)',
    '.theme-option',
    '.history-item',
    '.download-job',
    '.thumbs a',
  ].join(', ');

  const presses = new Map();
  let keyboard = null;

  function start(node, point) {
    if (node.disabled || node.getAttribute('aria-disabled') === 'true' || !window.AppMotion?.full()) return null;
    const rect = node.getBoundingClientRect();
    if (!rect.width || !rect.height) return null;
    if (getComputedStyle(node).position === 'static') node.classList.add('m3-ripple-rel');

    const x = point ? point.clientX - rect.left : rect.width / 2;
    const y = point ? point.clientY - rect.top : rect.height / 2;
    const radius = Math.hypot(Math.max(x, rect.width - x), Math.max(y, rect.height - y));

    const surface = document.createElement('span');
    const ink = document.createElement('span');
    surface.className = 'm3-ripple-surface';
    surface.setAttribute('aria-hidden', 'true');
    ink.className = 'm3-ripple-ink';
    Object.assign(ink.style, {
      width: `${radius * 2}px`,
      height: `${radius * 2}px`,
      left: `${x - radius}px`,
      top: `${y - radius}px`,
    });
    surface.append(ink);
    node.append(surface);

    window.AppMotion.play(
      ink,
      [{ transform: 'scale(.2)' }, { transform: 'scale(1)' }],
      { duration: 450, easing: 'cubic-bezier(.2,0,0,1)' },
    );

    const created = performance.now();
    let finished = false;
    const release = () => {
      if (finished) return;
      finished = true;
      const delay = Math.max(0, 225 - (performance.now() - created));
      const animation = window.AppMotion.play(
        surface,
        [{ opacity: 1 }, { opacity: 0 }],
        { duration: 150, delay, easing: 'linear', fill: 'forwards' },
      );
      if (animation) animation.finished.catch(() => {}).then(() => surface.remove());
      else surface.remove();
    };
    setTimeout(() => { release(); setTimeout(() => surface.remove(), 400); }, 5000);
    return release;
  }

  document.addEventListener('pointerdown', (event) => {
    if (event.button !== 0) return;
    const node = event.target instanceof Element ? event.target.closest(selector) : null;
    if (!node || node.disabled) return;
    const press = { node, event, release: null, timer: null };
    if (event.pointerType === 'touch') {
      press.timer = setTimeout(() => { press.release = start(node, event); }, 150);
    } else {
      press.release = start(node, event);
    }
    presses.set(event.pointerId, press);
  }, { passive: true });

  function end(event, cancel = false) {
    const press = presses.get(event.pointerId);
    if (!press) return;
    clearTimeout(press.timer);
    presses.delete(event.pointerId);
    if (!cancel && !press.release) press.release = start(press.node, press.event);
    press.release?.();
  }

  document.addEventListener('pointerup', (event) => end(event), { passive: true });
  document.addEventListener('pointercancel', (event) => end(event, true), { passive: true });
  document.addEventListener('pointermove', (event) => {
    const press = presses.get(event.pointerId);
    if (press && event.pointerType === 'touch'
        && Math.hypot(event.clientX - press.event.clientX, event.clientY - press.event.clientY) > 10) {
      end(event, true);
    }
  }, { passive: true });

  document.addEventListener('keydown', (event) => {
    if (event.repeat || !['Enter', ' '].includes(event.key)) return;
    const node = event.target instanceof Element ? event.target.closest(selector) : null;
    if (node) keyboard = start(node);
  });
  document.addEventListener('keyup', (event) => {
    if (['Enter', ' '].includes(event.key)) {
      keyboard?.();
      keyboard = null;
    }
  });
  window.addEventListener('blur', () => {
    for (const press of presses.values()) {
      clearTimeout(press.timer);
      press.release?.();
    }
    presses.clear();
    keyboard?.();
    keyboard = null;
  });
})();

/* ============================================================================
 * 9. Topbar Navigation Sliding Active Indicator (A -> B spring motion)
 *    Slides with fade-in from .brand (Home) -> tab, and slides with fade-out
 *    from tab -> .brand (Home) on desktop.
 * ============================================================================ */
let navIndicatorReady = false;
let navResizeObserver = null;

function ensureNavIndicator() {
  const nav = document.querySelector('.topbar nav');
  if (!nav) return null;
  let indicator = nav.querySelector(':scope > .nav-indicator');
  if (!indicator) {
    indicator = document.createElement('span');
    indicator.className = 'nav-indicator';
    indicator.setAttribute('aria-hidden', 'true');
    nav.prepend(indicator);
    nav.classList.add('has-indicator');
  }
  if (!navResizeObserver && typeof ResizeObserver === 'function') {
    navResizeObserver = new ResizeObserver(() => syncNavIndicator(false));
    navResizeObserver.observe(nav);
  }
  return { nav, indicator };
}

function positionSlidingIndicator(container, indicator, target, { animate = true, ready = false, visible = true } = {}) {
  if (!container || !indicator || !container.isConnected) return false;
  if (!target || target.offsetWidth <= 0 || target.offsetHeight <= 0) {
    indicator.classList.remove('visible');
    return false;
  }
  const containerRect = container.getBoundingClientRect();
  const itemRect = target.getBoundingClientRect();
  const x = itemRect.left - containerRect.left;
  const y = itemRect.top - containerRect.top;
  const shouldSlide = animate && ready && window.AppMotion?.full();
  if (!shouldSlide) indicator.classList.add('no-transition');
  indicator.style.transform = `translate3d(${x}px, ${y}px, 0)`;
  indicator.style.width = `${itemRect.width}px`;
  indicator.style.height = `${itemRect.height}px`;
  if (!shouldSlide) {
    void indicator.offsetWidth;
    indicator.classList.remove('no-transition');
  }
  indicator.classList.toggle('visible', visible);
  return true;
}
window.positionSlidingIndicator = positionSlidingIndicator;

function syncNavIndicator(animate = true) {
  const ctx = ensureNavIndicator();
  if (!ctx) return;
  const { nav, indicator } = ctx;
  if (window.matchMedia('(max-width: 640px)').matches) {
    indicator.classList.remove('visible');
    navIndicatorReady = false;
    return;
  }
  const active = nav.querySelector('a.active');
  const brand = document.querySelector('.topbar .brand');
  const activeVisible = Boolean(active && active.offsetWidth > 0 && active.offsetHeight > 0);
  const target = activeVisible ? active : brand;
  navIndicatorReady = positionSlidingIndicator(nav, indicator, target, {
    animate,
    ready: navIndicatorReady,
    visible: activeVisible,
  });
}

window.addEventListener('resize', () => syncNavIndicator(false));
