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
      const response = await fetch('/api/web-revision', { cache: 'no-store', redirect: 'manual' });
      if (response.type === 'opaqueredirect') {
        navigating = true;
        location.reload();
        return;
      }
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

function certificateField(label, input) {
  const name = h('span', {}, '未选择文件');
  input.addEventListener('change', () => {
    const file = input.files[0];
    name.toggleAttribute('data-no-i18n', Boolean(file));
    name.textContent = file?.name || '未选择文件';
  });
  input.setAttribute('aria-label', label);
  return h('label', {}, label, h('span', { class: 'certificate-picker' },
    input, h('span', {}, '请选择文件'), name));
}

function sslSettingsPanel(onSave) {
  const enabled = h('input', { type: 'checkbox' });
  const nginx = h('input', { type: 'checkbox' });
  const redirect = h('input', { type: 'checkbox' });
  const networks = h('textarea', { name: 'httpNetworks', rows: 3, spellcheck: 'false',
    autocapitalize: 'off', autocomplete: 'off', placeholder: '192.168.1.0/24',
    'aria-describedby': 'httpNetworksHelp' });
  const networkField = h('div', { class: 'http-networks', hidden: true },
    h('label', {}, '允许 HTTP 访问的网段', networks),
    h('p', { class: 'muted', id: 'httpNetworksHelp' },
      '每行一个 IPv4 网段，例如 192.168.1.0/24。仅填写可信网段，HTTP 传输未加密。留空则全部跳转到 HTTPS。'));
  const redirectHelp = h('p', { class: 'muted' });
  let httpPort;
  let lastPort;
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
    h('label', { class: 'checkbox-label' }, redirect, 'HTTP 自动跳转到 HTTPS'),
    networkField, redirectHelp,
    h('label', { class: 'checkbox-label' }, nginx, '通过同机 Nginx 反向代理'),
    nginxSettings,
    filesHelp,
    certificateField('站点证书（PEM）', certificate),
    certificateField('私钥（PEM）', key),
    certificateField('中间证书链（可选）', chain),
    h('div', { class: 'row' }, apply));
  const form = h('form', { class: 'form' }, fieldset, status);
  const shares = h('div', { hidden: true });
  const sync = () => {
    origin.required = enabled.checked;
    redirect.disabled = !enabled.checked;
    networkField.hidden = redirectHelp.hidden = !enabled.checked || !redirect.checked;
    redirectHelp.textContent = `启用后自动监听远程访问的 HTTP 端口 ${httpPort}，跳转至外部访问地址。请在地址中填写实际对外的 HTTPS 端口。`;
    certificate.disabled = key.disabled = chain.disabled = !enabled.checked;
    nginxSettings.hidden = !nginx.checked;
    proxy.textContent = `proxy_pass https://127.0.0.1:${port.value};\nproxy_set_header X-Real-IP $remote_addr;`;
  };
  enabled.addEventListener('change', sync);
  redirect.addEventListener('change', sync);
  const panel = h('section', { class: 'panel', id: 'sslSettings' }, h('h2', {}, 'SSL 设置'), form, shares);
  panel.addEventListener('eh:remote-port', (event) => {
    httpPort = event.detail;
    sync();
  });
  nginx.addEventListener('change', sync);
  port.addEventListener('input', () => {
    const nextPort = Number(port.value);
    if (Number.isInteger(nextPort) && nextPort >= 1 && nextPort <= 65535) {
      if (!nginx.checked && origin.value.trim()) {
        try {
          const raw = origin.value.trim().replace(/\/+$/, '');
          const parsed = new URL(raw);
          if (parsed.protocol === 'https:' && parsed.hostname) {
            const explicitMatch = raw.match(/:(\d+)$/);
            const currentPort = explicitMatch ? Number(explicitMatch[1]) : null;
            if (currentPort === null || currentPort === lastPort) {
              origin.value = `https://${parsed.hostname}:${nextPort}`;
            }
          }
        } catch { /* Ignore incomplete URL while user is typing. */ }
      }
      lastPort = nextPort;
    }
    sync();
  });
  api('/admin/ssl', { withSite: false }).then((settings) => {
    enabled.checked = settings.enabled;
    nginx.checked = settings.nginx;
    redirect.checked = settings.redirect;
    networks.value = settings.httpNetworks || '';
    httpPort = settings.httpPort;
    origin.value = settings.origin;
    port.value = settings.port;
    lastPort = Number(settings.port);
    filesHelp.textContent = settings.hasCertificate
      ? '已保存证书和私钥。留空可继续使用现有证书。'
      : '启用时上传站点证书和私钥，可附加一个中间证书链文件。';
    status.textContent = settings.error || (settings.canManage ? '' : '请在服务所在电脑的本机页面修改 SSL 设置。');
    panel.dataset.ready = 'true';
    fieldset.disabled = !settings.canManage;
    shares.hidden = !settings.running;
    if (!onSave && settings.running) shares.replaceChildren(shareManagement());
    sync();
  }).catch((error) => { status.textContent = error.message; });
  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    apply.disabled = true;
    status.textContent = '正在应用 SSL 设置…';
    try {
      const files = [certificate.files[0], key.files[0], chain.files[0]];
      const body = { enabled: enabled.checked, nginx: nginx.checked, origin: origin.value.trim(), port: Number(port.value) };
      body.redirect = body.enabled && redirect.checked;
      if (body.redirect) body.httpNetworks = networks.value;
      if (body.enabled && files.some(Boolean)) {
        if (!files[0] || !files[1]) throw new Error('请同时上传站点证书和私钥。');
        if (files.reduce((size, file) => size + (file?.size || 0), 0) > 384 * 1024) {
          throw new Error('证书和私钥文件合计最多 384 KiB。');
        }
        const [certText, keyText, chainText] = await Promise.all(files.map((file) => file?.text() || ''));
        body.files = { certificate: certText, key: keyText, chain: chainText };
      }
      await api('/admin/ssl', { method: 'POST', body, withSite: false });
      if (onSave) return await onSave();
      const target = new URL(location.href);
      target.hash = '/admin?section=ssl';
      history.replaceState(history.state, '', target);
      location.reload();
    } catch (error) {
      status.textContent = error.message;
      const invalid = /^第 (\d+) 行不是有效的 IPv4 网段/.exec(error.message);
      if (invalid && !networkField.hidden) {
        const lines = networks.value.split('\n');
        const index = Number(invalid[1]) - 1;
        const start = lines.slice(0, index).reduce((total, line) => total + line.length + 1, 0);
        networks.focus();
        networks.setSelectionRange(start, start + lines[index].length);
        networks.setCustomValidity(i18n.t(error.message));
        networks.reportValidity();
        networks.setCustomValidity('');
      } else if (onSave) status.scrollIntoView({ block: 'nearest' });
      apply.disabled = false;
    }
  });
  return panel;
}

async function viewSharedGallery(id) {
  const prefix = `/share/${id}`;
  $main.replaceChildren(loading());
  let gallery;
  try {
    gallery = await api(prefix + '/gallery?p=0', { withSite: false });
  } catch (error) {
    $main.replaceChildren(errorBox(error, () => viewSharedGallery(id)));
    return;
  }
  $main.replaceChildren();
  document.title = gallery.title || 'EH Web';
  const token = gallery.activeChapter || 'default';
  let initialGallery = gallery;
  sharedGallery = {
    prefix, site: gallery.site || 'eh', token,
    async detail(chapter, p) {
      if (initialGallery && p === 0 && chapter === token) {
        initialGallery = null;
        return gallery;
      }
      const query = new URLSearchParams({ p, chapter: chapter === 'default' ? '' : chapter });
      return api(prefix + '/gallery?' + query, { withSite: false });
    },
  };

  // Only allow navigation within the shared album, including on a reader reload.
  function navigate(event) {
    const { path, params } = parseHash();
    const [, kind, gid, chapter] = path.split('/');
    if (kind === 'read' && gid === id && (chapter === token ||
        gallery.chapters?.some(entry => String(entry.id) === chapter))) {
      return viewReader(id, chapter, params, {
        fromGallery: Boolean(event && !new URL(event.oldURL).hash.startsWith('#/read/')),
      });
    }
    closeReaderLayer(false);
    const p = Math.max(0, Number(params.get('p')) || 0);
    if (galleryLayer?.p === p) {
      galleryLayer.scrollEl.focus({ preventScroll: true });
      return;
    }
    return viewGallery(id, token, params);
  }
  window.addEventListener('hashchange', navigate);
  return navigate();
}
