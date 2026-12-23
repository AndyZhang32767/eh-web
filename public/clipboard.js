'use strict';

// Consume entire URLs so page numbers and query parameters never become JM IDs.
function pastedLinks(text) {
  const links = [];
  const parts = /(?:https?:\/\/|(?<![\w.-])(?:[a-z0-9-]+\.)+[a-z]{2,}\/)[^\s<>"'，。、；【】（）(),;]+|(?<![\w/])(?:jm([1-9]\d{0,9})|([1-9]\d{0,7}))(?!\w)/gi;
  for (const [part, jm, number] of text.matchAll(parts)) {
    if (jm || number) {
      links.push('jm-' + (jm || number));
      continue;
    }
    let url;
    try { url = new URL(/^https?:/i.test(part) ? part : 'https://' + part); }
    catch { continue; }
    const host = url.hostname.replace(/^www\./, '');
    const path = url.pathname;
    if (host === 'e-hentai.org' || host === 'exhentai.org') {
      const match = path.match(/^\/g\/([1-9]\d{0,15})\/([a-f0-9]{10})(?:\/|$)/i);
      if (match) links.push([host === 'exhentai.org' ? 'ex' : 'eh', match[1], match[2].toLowerCase()].join('-'));
    } else if (host === 'nhentai.net') {
      const match = path.match(/^\/g\/([1-9]\d{0,9})(?:\/|$)/);
      if (match) links.push('nh-' + match[1]);
    } else if (/(?:^|\.)(?:18comic|18jm|jm-?comic|jmtt|jm18|jm365|jm)[0-9]*\.[a-z]+$/.test(host)) {
      const match = path.match(/^\/(album|photo)\/([1-9]\d{0,9})(?:\/|$)/);
      if (match) links.push('jm-' + match[2] + (match[1] === 'photo' ? '-photo' : ''));
    }
  }
  return links;
}

function pasteEntries(hash) {
  if (!hash.startsWith('#/paste/') || hash.length > 16384) return null;
  const entries = hash.slice(8).split(',');
  const valid = /^(?:e[hx]-[1-9]\d{0,15}-[a-f0-9]{10}|nh-[1-9]\d{0,9}|jm-[1-9]\d{0,9}(?:-photo)?)$/;
  return entries.every(key => valid.test(key)) ? entries : null;
}

function openPaste(hash) {
  searchInput.blur();
  saveSearchHistory(hash);
  if (location.hash === hash) route({ forceBase: true });
  else location.hash = hash;
}

function recognizePaste(text) {
  const links = pastedLinks(text);
  if (!links.length) return toast('未识别到链接或车号');
  const hash = '#/paste/' + links.join(',');
  if (!pasteEntries(hash)) return toast('链接过多，请分批粘贴');
  openPaste(hash);
}

function manualPaste() {
  const input = h('textarea', { rows: 5, 'aria-label': '粘贴链接或车号', style: { width: '100%' } });
  const dlg = h('dialog', { class: 'panel m3-dialog', 'aria-label': '识别剪贴板' },
    h('form', { method: 'dialog' },
      h('h2', { class: 'm3-dialog-title' }, '粘贴链接或车号'), input,
      h('div', { class: 'm3-dialog-actions' },
        h('button', { value: 'cancel' }, '取消'),
        h('button', { class: 'primary', value: 'paste' }, '识别剪贴板'))));
  dlg.addEventListener('close', () => {
    dlg.remove();
    if (dlg.returnValue === 'paste') recognizePaste(input.value);
  });
  document.body.append(dlg);
  dlg.showModal();
  input.focus();
}

document.getElementById('pasteSearch').addEventListener('click', async () => {
  let text;
  try { text = await navigator.clipboard.readText(); }
  catch { return manualPaste(); }
  recognizePaste(text);
});

function viewPaste(entries) {
  searchTokens.set('');
  searchDirty = false;
  searchNavigation = undefined;
  openFiltersOnList = false;
  const grid = h('div', { id: 'galleryResults', class: 'grid' });
  $main.replaceChildren(h('h1', { class: 'sr-only' }, entries.length + '个粘贴链接'), grid);
  syncLayout();
  const controller = new AbortController();
  const { signal } = controller;
  listCleanup = () => controller.abort();
  const slots = entries.map(() => h('div', { class: 'paste-placeholder' }, loading()));
  grid.append(...slots);
  async function load(index) {
    const [site, gid, token] = entries[index].split('-');
    const slot = slots[index];
    try {
      const query = new URLSearchParams({ site });
      if (token === 'photo') query.set('photo', '1');
      else if (token) query.set('token', token);
      const card = await api('/preview/' + gid + '?' + query, { withSite: false, signal });
      if (!signal.aborted) slot.replaceWith(galleryCard(card, site));
    } catch (error) {
      if (signal.aborted) return;
      slot.replaceChildren(h('strong', {}, site.toUpperCase() + ' ' + gid), errorBox(error, () => {
        slot.replaceChildren(loading());
        void load(index);
      }));
    }
  }
  let next = 0;
  async function worker() {
    while (!signal.aborted && next < entries.length) await load(next++);
  }
  for (let i = 0; i < 3; i++) void worker();
}
