'use strict';

const DOWNLOAD_STATUS = {
  queued: '待下载', downloading: '下载中', pausing: '正在暂停', paused: '已暂停', error: '下载失败', completed: '已完成',
};
const SITE_SOURCE = {
  jm: { icon: 'jm-icon.jpg', label: '18comic' },
  nh: { icon: 'nh-favicon.png', label: 'Nhentai' },
  ex: { icon: 'eh-favicon.ico', label: 'ExHentai' },
  eh: { icon: 'eh-favicon.ico', label: 'E-Hentai' },
};

function downloadButton(gid, token, title) {
  if (!appAdmin) return null;
  const site = currentSite();
  let invalidJobId = '';
  const button = h('button', { type: 'button', onclick: async () => {
    button.disabled = true;
    try {
      if (invalidJobId) {
        let job;
        try {
          job = await api(`/downloads/${encodeURIComponent(invalidJobId)}`, { method: 'POST', body: { action: 'restart' }, withSite: false });
        } catch {
          job = await api(`/downloads?site=${site}`, { method: 'POST', body: { gid, token, title, overwrite: true }, withSite: false });
        }
        invalidJobId = '';
        button.classList.remove('btn-download-invalid', 'has-btn-icon');
        button.textContent = '下载';
        toast(`已重新开始下载（覆盖原文件）：${DOWNLOAD_STATUS[job.status]}`);
      } else {
        const job = await api(`/downloads?site=${site}`, { method: 'POST', body: { gid, token, title }, withSite: false });
        toast(`下载任务：${DOWNLOAD_STATUS[job.status]}`);
      }
    } catch (e) { toast(e.message, 4500); }
    finally { button.disabled = false; }
  } }, '下载');
  button.markInvalid = (jobId) => {
    invalidJobId = jobId || '';
    button.classList.add('btn-download-invalid', 'has-btn-icon');
    button.replaceChildren(h('span', { class: 'btn-icon icon-error', 'aria-hidden': 'true' }), '下载失效');
  };
  return button;
}

function downloadSettingsPanel(onSave) {
  const message = h('p', { role: 'status', class: 'muted' }, '正在读取设置…');
  const input = h('input', { name: 'directory', spellcheck: 'false', placeholder: '例如 D:\\EH Downloads' });
  const enabled = h('input', { type: 'checkbox' });
  const ascending = h('input', { type: 'checkbox' });
  const concurrency = h('input', { type: 'number', min: 1, max: 50, step: 1, inputmode: 'numeric', required: true });
  const resolution = resolutionSelect();
  const submit = h('button', { type: 'submit', class: 'primary' }, '保存下载设置');
  const choose = h('button', { type: 'button', hidden: !window.ipc?.postMessage, onclick: () => window.ipc.postMessage('pick-download-directory') }, '选择文件夹');
  const form = h('form', { class: 'form', hidden: true },
    h('label', { class: 'checkbox-label' }, enabled, '启用下载'), h('label', {}, '下载位置', input),
    h('label', {}, '并发下载数量（1–50 张）', concurrency), h('label', {}, '下载图片解析度', resolution),
    h('label', { class: 'checkbox-label' }, ascending, '以升序下载'), h('div', { class: 'row' }, choose, submit));
  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    submit.disabled = true;
    try {
      const result = await api('/admin/downloads', { method: 'POST', body: {
        directory: input.value.trim(), enabled: enabled.checked, concurrency: Number(concurrency.value),
        resolution: Number(resolution.value), ascending: ascending.checked,
      }, withSite: false });
      input.value = result.directory;
      message.textContent = '下载设置已保存。';
      onSave?.();
    } catch (e) { message.textContent = e.message; }
    finally { submit.disabled = false; }
  });
  api('/admin/downloads', { withSite: false }).then((data) => {
    form.hidden = !data.canManage;
    input.value = data.directory || '';
    enabled.checked = data.enabled;
    ascending.checked = data.ascending;
    resolution.value = data.resolution;
    concurrency.value = data.concurrency;
    message.textContent = data.canManage ? '每个画廊会保存为独立文件夹，页码从 1 开始。' : '请在运行服务的电脑上设置下载位置。';
  }, (e) => { message.textContent = e.message; });
  return h('section', { id: 'downloadSettings', class: 'panel' }, h('h2', {}, '下载设置'), message, form);
}

// Called by the desktop folder picker on the currently open settings page.
function setDownloadDirectory(directory) {
  const field = document.querySelector('#downloadSettings input[name="directory"]');
  if (field) { field.value = directory; field.focus(); }
}

function viewDownloads() {
  const version = routeVersion;
  const contents = h('div', {}, loading());
  const availability = h('p', { class: 'warning', hidden: true }, '下载功能已停用。');
  const options = h('details', { class: 'download-options', hidden: true }, h('summary', {}, '下载设置'));
  const message = h('p', { class: 'error', role: 'alert' });
  const clear = h('button', { type: 'button', disabled: true, onclick: clearRecords }, '清除下载记录');
  const canRemove = (job) => ['completed', 'paused', 'error'].includes(job.status);
  const busy = new Set();
  let clearing = false;
  let snapshot;
  let request = 0;
  let timer;
  const panel = h('section', { class: 'panel feature-panel' },
    h('div', { class: 'tag-actions' }, h('h1', {}, '下载'), clear),
    options, availability, message, contents);
  $main.replaceChildren(panel);

  async function refresh() {
    if (version !== routeVersion) return;
    clearTimeout(timer);
    const serial = ++request;
    try {
      const [jobs, settings] = await Promise.all([api('/downloads', { withSite: false }), api('/admin/downloads', { withSite: false })]);
      if (version !== routeVersion || request !== serial) return;
      if (settings.canManage && options.hidden) {
        options.append(downloadSettingsPanel(refresh));
        options.hidden = false;
      }
      availability.hidden = settings.enabled;
      clear.disabled = clearing || !jobs.some(canRemove);
      const next = JSON.stringify([jobs, settings.enabled]);
      if (next !== snapshot) {
        contents.replaceChildren(jobs.length
          ? h('div', { id: 'galleryResults', class: `grid download-grid${state.galleryLayout === 'list' ? ' as-list' : ''}` },
            jobs.map((job) => renderJob(job, settings.enabled)))
          : h('p', { class: 'muted' }, '暂无下载任务。'));
        snapshot = next;
      }
    } catch (e) {
      if (version === routeVersion && request === serial) { contents.replaceChildren(errorBox(e)); clear.disabled = true; snapshot = undefined; }
    } finally {
      if (version === routeVersion && request === serial) timer = setTimeout(refresh, 1500);
    }
  }

  async function clearRecords() {
    if (clearing || !await m3Confirm('清除已完成、已暂停和失败的下载记录？已下载的图片会保留。', { title: '清除下载记录', confirmText: '清除', danger: true })) return;
    clearing = true;
    clear.disabled = true;
    message.textContent = '';
    try {
      const { removed } = await api('/downloads/clear', { method: 'POST', body: {}, withSite: false });
      toast(`已清除 ${removed} 条下载记录`);
    } catch (e) { message.textContent = e.message; }
    finally { clearing = false; void refresh(); }
  }

  async function change(job, action, button) {
    if (busy.has(job.id)) return;
    if (action === 'restart' && !await m3Confirm(`重新下载「${job.title}」？此操作会清空此任务的文件夹。`, { title: '重新下载', confirmText: '重新下载', danger: true })) return;
    if (action === 'remove' && !await m3Confirm(`删除「${job.title}」的下载记录？已下载的图片会保留。`, { title: '删除记录', confirmText: '删除', danger: true })) return;
    busy.add(job.id);
    button.disabled = true;
    message.textContent = '';
    try { await api(`/downloads/${job.id}`, { method: 'POST', body: { action }, withSite: false }); }
    catch (e) { message.textContent = e.message; }
    finally { busy.delete(job.id); button.disabled = false; void refresh(); }
  }

  function renderJob(job, enabled) {
    const action = (name, label) => h('button', { type: 'button', disabled: !enabled && ['resume', 'restart'].includes(name), onclick: (event) => {
      event.preventDefault();
      event.stopPropagation();
      void change(job, name, event.currentTarget);
    } }, label);
    const actions = ['queued', 'downloading'].includes(job.status) ? [action('pause', '暂停')]
      : ['paused', 'error'].includes(job.status) ? [action('resume', '继续下载'), action('restart', '重新下载')] : [];
    if (canRemove(job)) actions.push(action('remove', '删除记录'));
    const hasPreview = job.completed > 0 || job.status === 'completed';
    const previewImg = hasPreview
      ? h('img', { src: `/api/downloads/local/${encodeURIComponent(job.id)}/1`, alt: '', loading: 'lazy' })
      : null;
    const activeProgress = job.status !== 'completed' && job.total
      ? h('progress', { class: 'download-card-progress', max: job.total, value: job.completed, 'aria-label': '下载进度' })
      : null;
    return h('article', { class: 'card download-card' },
      h('a', { class: 'download-card-main', href: `#/local/${encodeURIComponent(job.id)}` },
        h('div', { class: 'thumb' }, previewImg),
        h('div', { class: 'body' },
          h('div', { class: 'title', title: job.title }, job.title),
          activeProgress,
          job.error ? h('span', { class: 'error download-card-error' }, job.error) : null)),
      actions.length ? h('div', { class: 'download-card-actions' }, actions) : null);
  }

  void refresh();
}
