'use strict';

async function copyShareLinks(value) {
  const text = Promise.resolve(value);
  if (navigator.clipboard?.write && typeof ClipboardItem === 'function') {
    try {
      await navigator.clipboard.write([new ClipboardItem({
        'text/plain': text.then((url) => new Blob([url], { type: 'text/plain' })),
      })]);
      toast('分享链接已复制');
      return;
    } catch { /* Try the text API or offer manual copying. */ }
  }
  const urls = await text;
  try {
    await navigator.clipboard.writeText(urls);
    toast('分享链接已复制');
  } catch {
    const input = h('textarea', { rows: 5, readonly: true, 'aria-label': '分享链接' }, urls);
    const dialog = h('dialog', { class: 'panel m3-dialog', 'aria-label': '复制分享链接' },
      h('form', { method: 'dialog', class: 'form' },
        h('label', {}, '请手动复制分享链接', input),
        h('button', { class: 'primary' }, '关闭')));
    dialog.addEventListener('close', () => dialog.remove(), { once: true });
    document.body.append(dialog);
    dialog.showModal();
    input.focus();
    input.select();
    if (document.execCommand('copy')) {
      dialog.close();
      toast('分享链接已复制');
    }
  }
}

function watchWebRevision() {
  let revision;
  let checking = false;
  let navigating = false;
  async function check() {
    if (checking || navigating) return;
    checking = true;
    try {
      const response = await fetch('/api/web-revision', { cache: 'no-store' });
      if (!response.ok) return;
      const next = await response.json();
      if (next.retired) {
        if (next.origin && new URL(next.origin).origin !== location.origin) {
          navigating = true;
          location.replace(next.origin + location.pathname + location.search + location.hash);
        } else if (!next.origin) {
          navigating = true;
          location.reload();
        }
      } else if (revision !== undefined && next.revision !== revision) {
        navigating = true;
        location.reload();
      }
      revision = next.revision;
    } catch { /* Retry when the listener comes back. */ }
    finally { checking = false; }
  }
  void check();
  setInterval(check, 2500);
  document.addEventListener('visibilitychange', () => { if (!document.hidden) void check(); });
  window.addEventListener('pageshow', check);
}

function shareManagement() {
  let links = [];
  const selected = new Set();
  const all = h('input', { type: 'checkbox' });
  const status = h('p', { class: 'muted', role: 'status' });
  const list = h('div', { class: 'share-links' });
  const copy = h('button', { type: 'button', disabled: true }, '复制链接');
  const reset = h('button', { type: 'button', disabled: true }, '重置链接');
  const remove = h('button', { type: 'button', class: 'm3-danger-btn', disabled: true }, '删除');
  let busy = false;
  const sync = () => {
    const count = selected.size;
    all.checked = links.length > 0 && count === links.length;
    all.indeterminate = count > 0 && !all.checked;
    all.disabled = busy || !links.length;
    copy.disabled = reset.disabled = remove.disabled = busy || !count;
    list.querySelectorAll('input').forEach((input) => { input.disabled = busy; });
  };
  const render = () => {
    list.replaceChildren(...links.map((link) => {
      const check = h('input', { type: 'checkbox', checked: selected.has(link.id) });
      check.addEventListener('change', () => {
        if (check.checked) selected.add(link.id);
        else selected.delete(link.id);
        sync();
      });
      return h('label', { class: 'share-link-row' }, check,
        h('span', {}, h('strong', { 'data-no-i18n': 'true' }, link.title),
          h('small', { class: 'muted', 'data-no-i18n': 'true' }, link.url)));
    }));
    if (!links.length) list.append(h('p', { class: 'muted' }, '暂无分享链接'));
    sync();
  };
  all.addEventListener('change', () => {
    selected.clear();
    if (all.checked) links.forEach((link) => selected.add(link.id));
    render();
  });
  copy.addEventListener('click', () => {
    void copyShareLinks(links.filter((link) => selected.has(link.id)).map((link) => link.url).join('\n'))
      .catch((error) => { status.textContent = error.message; });
  });
  async function manage(action) {
    const label = action === 'reset' ? '重置' : '删除';
    if (!window.confirm(`确定${label}这 ${selected.size} 个分享链接？旧链接将立即失效。`)) return;
    busy = true;
    sync();
    try {
      links = await api('/admin/shares', { method: 'POST', body: { action, ids: [...selected] }, withSite: false });
      selected.clear();
      render();
      status.textContent = `分享链接已${label}`;
    } catch (error) {
      status.textContent = error.message;
    } finally {
      busy = false;
      sync();
    }
  }
  reset.addEventListener('click', () => void manage('reset'));
  remove.addEventListener('click', () => void manage('delete'));
  const details = h('details', {},
    h('summary', {}, '分享链接管理'),
    h('div', { class: 'row' }, h('label', { class: 'checkbox-label' }, all, '全选'), copy, reset, remove),
    list, status);
  all.disabled = true;
  details.addEventListener('toggle', async () => {
    if (!details.open || busy) return;
    busy = true;
    status.textContent = '正在加载分享链接…';
    sync();
    try {
      links = await api('/admin/shares', { withSite: false });
      selected.clear();
      render();
      status.textContent = '';
    } catch (error) {
      status.textContent = error.message;
    } finally {
      busy = false;
      sync();
    }
  });
  return details;
}

function sslSettingsPanel() {
  const enabled = h('input', { type: 'checkbox' });
  const nginx = h('input', { type: 'checkbox' });
  const origin = h('input', { type: 'url', placeholder: 'https://gallery.example.com:443', autocomplete: 'off' });
  const port = h('input', { type: 'number', min: 1, max: 65535, step: 1, required: true });
  const certificate = h('input', { type: 'file', accept: '.pem,.crt,.cer' });
  const key = h('input', { type: 'file', accept: '.pem,.key' });
  const chain = h('input', { type: 'file', accept: '.pem,.crt,.cer' });
  const filesHelp = h('p', { class: 'muted' });
  const nginxHelp = h('p', { class: 'muted' }, '将同机 Nginx 的 HTTPS 反代指向下方地址，并用实际客户端 IP 覆盖 X-Real-IP。');
  const proxy = h('code', { class: 'ssl-nginx-config', 'data-no-i18n': 'true' });
  const nginxSettings = h('div', { hidden: true }, nginxHelp, proxy);
  const status = h('p', { role: 'status', class: 'muted' });
  const apply = h('button', { type: 'submit', class: 'primary' }, '应用 SSL 设置');
  const fieldset = h('fieldset', { class: 'form ssl-form-fields', disabled: true },
    h('label', { class: 'checkbox-label' }, enabled, '启用 SSL'),
    h('label', {}, '外部访问地址', origin),
    h('label', {}, 'EH Web HTTPS 监听端口', port),
    h('label', { class: 'checkbox-label' }, nginx, '通过同机 Nginx 反向代理'),
    nginxSettings,
    filesHelp,
    h('label', {}, '站点证书（PEM）', certificate),
    h('label', {}, '私钥（PEM）', key),
    h('label', {}, '中间证书链（可选）', chain),
    h('div', { class: 'row' }, apply));
  const form = h('form', { class: 'form' }, fieldset, status);
  const shares = h('div', { hidden: true });
  const sync = () => {
    origin.required = enabled.checked;
    certificate.disabled = key.disabled = chain.disabled = !enabled.checked;
    nginxSettings.hidden = !nginx.checked;
    proxy.textContent = `proxy_pass https://127.0.0.1:${port.value};\nproxy_set_header X-Real-IP $remote_addr;`;
  };
  enabled.addEventListener('change', sync);
  nginx.addEventListener('change', sync);
  port.addEventListener('input', sync);
  api('/admin/ssl', { withSite: false }).then((settings) => {
    enabled.checked = settings.enabled;
    nginx.checked = settings.nginx;
    origin.value = settings.origin;
    port.value = settings.port;
    filesHelp.textContent = settings.hasCertificate
      ? '已保存证书和私钥。留空可继续使用现有证书。'
      : '启用时上传站点证书和私钥，可附加一个中间证书链文件。';
    status.textContent = settings.error || (settings.canManage ? '' : '请在服务所在电脑的本机页面修改 SSL 设置。');
    fieldset.disabled = !settings.canManage;
    shares.hidden = !settings.running;
    if (settings.running) shares.replaceChildren(shareManagement());
    sync();
  }).catch((error) => { status.textContent = error.message; });
  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    apply.disabled = true;
    status.textContent = '正在应用 SSL 设置…';
    try {
      const files = [certificate.files[0], key.files[0], chain.files[0]];
      const body = { enabled: enabled.checked, nginx: nginx.checked, origin: origin.value.trim(), port: Number(port.value) };
      if (body.enabled && files.some(Boolean)) {
        if (!files[0] || !files[1]) throw new Error('请同时上传站点证书和私钥。');
        if (files.reduce((size, file) => size + (file?.size || 0), 0) > 384 * 1024) {
          throw new Error('证书和私钥文件合计最多 384 KiB。');
        }
        const [certText, keyText, chainText] = await Promise.all(files.map((file) => file?.text() || ''));
        body.files = { certificate: certText, key: keyText, chain: chainText };
      }
      await api('/admin/ssl', { method: 'POST', body, withSite: false });
      const target = new URL(location.href);
      target.hash = '/admin?section=ssl';
      history.replaceState(history.state, '', target);
      location.reload();
    } catch (error) {
      status.textContent = error.message;
      apply.disabled = false;
    }
  });
  return h('section', { class: 'panel', id: 'sslSettings' }, h('h2', {}, 'SSL设置'), form, shares);
}

async function viewSharedGallery(id) {
  const prefix = `/share/${id}`;
  let version = 0;
  async function show(detailPage = 0, chapter = '', openThumbs = false) {
    const current = ++version;
    const query = new URLSearchParams({ p: detailPage, chapter });
    $main.replaceChildren(loading());
    try {
      const gallery = await api(`${prefix}/gallery?${query}`, { withSite: false });
      if (current !== version) return;
      document.title = gallery.title || 'EH Web';
      const pages = gallery.thumbs.map((thumb) => thumb.page);
      const details = h('div', { class: 'panel' },
        h('div', { class: 'gallery-head' },
          gallery.cover ? h('img', { class: 'cover', src: gallery.cover, alt: '封面' }) : null,
          h('div', { class: 'info' }, h('h1', {}, gallery.title), gallery.titleJpn ? h('h2', {}, gallery.titleJpn) : null,
            h('p', { class: 'muted' }, [gallery.category, gallery.pages ? `${gallery.pages} 页` : ''].filter(Boolean).join(' · ')),
            pages.length ? h('button', { type: 'button', class: 'primary', onclick: () => read(pages[0]) }, '开始阅读') : null)));
      if (gallery.chapters?.length > 1) {
        const chapters = h('select', {}, gallery.chapters.map((entry) =>
          h('option', { value: entry.id, selected: entry.id === gallery.activeChapter }, entry.name)));
        chapters.addEventListener('change', () => void show(0, chapters.value, openThumbs));
        details.append(h('label', {}, '章节', chapters));
      }
      details.append(galleryTabs(galleryComments(gallery.comments), (panel) => {
        panel.append(h('div', { class: 'thumbs' }, gallery.thumbs.map((thumb) =>
          h('button', { type: 'button', 'aria-label': `第 ${thumb.page} 页`, onclick: () => read(thumb.page) },
            sprite(thumb.sprite), h('span', {}, thumb.page)))));
        if (gallery.detailPageCount > 1) {
          panel.append(h('nav', { class: 'pager', 'aria-label': '缩略图分页' },
            h('button', { disabled: detailPage <= 0, onclick: () => show(detailPage - 1, chapter, true) }, '‹ 上一页'),
            h('span', {}, `${detailPage + 1} / ${gallery.detailPageCount}`),
            h('button', { disabled: detailPage + 1 >= gallery.detailPageCount, onclick: () => show(detailPage + 1, chapter, true) }, '下一页 ›')));
        }
      }, openThumbs));
      $main.replaceChildren(details);
      const first = pages[0];
      const last = pages.at(-1);
      async function read(page, p = detailPage, rangeStart = first, rangeEnd = last) {
        const reading = ++version;
        const nav = h('nav', { class: 'row', 'aria-label': '页面导航' },
          h('button', { type: 'button', onclick: () => show(p, chapter, true) }, '返回画廊'),
          h('button', { type: 'button', disabled: page <= 1, onclick: () => read(page - 1, page === rangeStart ? p - 1 : p) }, '‹ 上一页'),
          h('span', {}, `${page} / ${gallery.pages}`),
          h('button', { type: 'button', disabled: page >= gallery.pages, onclick: () => read(page + 1, page === rangeEnd ? p + 1 : p) }, '下一页 ›'));
        const content = h('div', {}, loading());
        $main.replaceChildren(h('article', { class: 'shared-reader' }, nav, content));
        window.scrollTo(0, 0);
        try {
          const args = new URLSearchParams({ p, chapter, page });
          const result = await api(`${prefix}/page?${args}`, { withSite: false });
          if (reading === version) {
            rangeStart = result.first;
            rangeEnd = result.last;
            content.replaceChildren(h('img', { src: result.src, alt: `第 ${page} 页` }));
          }
        } catch (error) {
          if (reading === version) content.replaceChildren(errorBox(error, () => read(page, p)));
        }
      }
    } catch (error) {
      if (current === version) $main.replaceChildren(errorBox(error, () => show(detailPage, chapter, openThumbs)));
    }
  }
  await show();
}
