'use strict';

// Parse complete URLs as single candidates so path numbers never become IDs.
async function pastedLinks(text) {
  const parts = /(?:https?:\/\/|(?<![\w.-])(?:[a-z0-9-]+\.)+[a-z]{2,}\/)[^\s<>"'，。、；【】（）(),;]+|(?<![\w/])[a-z]*[1-9]\d{0,15}(?!\w)/gi;
  const links = [];
  for (const [part] of text.matchAll(parts)) {
    const result = await api('/providers/parse-link', {
      method: 'POST', body: { text: part }, withSite: false,
    });
    if (result?.matched) links.push(result.pasteKey);
  }
  return links;
}

function parsePasteEntry(key) {
  const site = window.ProviderRegistry.ids().filter(id => key.startsWith(id + '-'))
    .sort((a, b) => b.length - a.length)[0];
  if (!site) return null;
  const match = /^([a-z0-9_]{1,64})(?:-([a-z0-9_]{1,128}))?$/i.exec(key.slice(site.length + 1));
  return match && [site, match[1], match[2]];
}

function pasteEntries(hash) {
  if (!hash.startsWith('#/paste/') || hash.length > 16384) return null;
  const entries = hash.slice(8).split(',');
  return entries.every(parsePasteEntry) ? entries : null;
}

function openPaste(hash) {
  searchInput.blur();
  saveSearchHistory(hash);
  if (location.hash === hash) route({ forceBase: true });
  else location.hash = hash;
}

async function recognizePaste(text) {
  if (text.length > 16384) return toast('链接过多，请分批粘贴');
  let links;
  try { links = await pastedLinks(text); }
  catch (err) { return toast(err.message); }
  if (!links.length) return;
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
    const [site, gid, token] = parsePasteEntry(entries[index]);
    const slot = slots[index];
    try {
      const query = new URLSearchParams({ site });
      if (token === 'photo') query.set('photo', '1');
      else if (token) query.set('token', token);
      const card = await api('/preview/' + gid + '?' + query, { withSite: false, signal });
      if (!signal.aborted) slot.replaceWith(galleryCard(card, site));
    } catch {
      if (!signal.aborted) slot.remove();
    }
  }
  let next = 0;
  async function worker() {
    while (!signal.aborted && next < entries.length) await load(next++);
  }
  for (let i = 0; i < 3; i++) void worker();
}
