'use strict';

const DOWNLOAD_STATUS = {
  queued: '待下载', downloading: '下载中', pausing: '正在暂停', paused: '已暂停', error: '下载失败', completed: '已完成',
};
const SITE_SOURCE = {
  jm: { icon: 'jm-icon.jpg', label: '18comic' },
  nh: { icon: 'nh-favicon.png', label: 'Nhentai' },
  ht: { icon: 'hitomi-icon.png', label: 'Hitomi.la' },
  ex: { icon: 'eh-favicon.ico', label: 'ExHentai' },
  eh: { icon: 'eh-favicon.ico', label: 'E-Hentai' },
};

function downloadButton(gid, token, title, onStarted) {
  if (sharedGallery) return h('button', { disabled: true }, '下载');
  if (!appAdmin) return null;
  const site = currentSite();
  let invalidJobId = '';
  const button = h('button', { type: 'button', class: 'has-btn-icon' });
  const renderState = (state) => {
    button.classList.remove('btn-download-done', 'btn-download-active', 'btn-download-invalid');
    button.classList.add('has-btn-icon');
    if (state === 'invalid') {
      button.classList.add('btn-download-invalid');
      button.replaceChildren(h('span', { class: 'btn-icon icon-error', 'aria-hidden': 'true' }), '下载失效');
    } else if (state === 'done') {
      button.classList.add('btn-download-done');
      button.replaceChildren(h('span', { class: 'btn-icon icon-download-done', 'aria-hidden': 'true' }), '已下载');
    } else if (state === 'downloading') {
      button.classList.add('btn-download-active');
      button.replaceChildren(h('span', { class: 'btn-icon icon-download', 'aria-hidden': 'true' }), '下载中');
    } else {
      button.replaceChildren(h('span', { class: 'btn-icon icon-download', 'aria-hidden': 'true' }), '下载');
    }
  };
  renderState('idle');
  button.onclick = async () => {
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
        renderState(['queued', 'downloading', 'pausing'].includes(job?.status) ? 'downloading' : 'idle');
        onStarted?.(job);
        toast(`已重新开始下载（覆盖原文件）：${DOWNLOAD_STATUS[job.status]}`);
      } else {
        const job = await api(`/downloads?site=${site}`, { method: 'POST', body: { gid, token, title }, withSite: false });
        if (['queued', 'downloading', 'pausing'].includes(job?.status)) renderState('downloading');
        else if (job?.status === 'completed') renderState('done');
        onStarted?.(job);
        toast(`下载任务：${DOWNLOAD_STATUS[job.status]}`);
      }
    } catch (e) { toast(e.message, 4500); }
    finally { button.disabled = false; }
  };
  button.markIdle = () => {
    invalidJobId = '';
    renderState('idle');
  };
  button.markDownloading = () => {
    invalidJobId = '';
    renderState('downloading');
  };
  button.markDone = () => {
    invalidJobId = '';
    renderState('done');
  };
  button.markInvalid = (jobId) => {
    invalidJobId = jobId || '';
    renderState('invalid');
  };
  return button;
}

function downloadSettingsPanel(onSave) {
  const message = h('p', { role: 'status', class: 'muted' }, '正在读取设置…');
  const nativePicker = typeof window.ipc?.postMessage === 'function';
  const input = nativePicker
    ? h('output', { class: 'download-directory', 'data-no-i18n': 'true' })
    : h('input', { name: 'directory', spellcheck: 'false', placeholder: '例如 D:\\EH Downloads' });
  const enabled = h('input', { type: 'checkbox' });
  const ascending = h('input', { type: 'checkbox' });
  const concurrency = h('input', { type: 'number', min: 1, max: 50, step: 1, inputmode: 'numeric', required: true });
  const resolution = resolutionSelect();
  const submit = h('button', { type: 'submit', class: 'primary' }, '保存下载设置');
  const locationField = nativePicker
    ? h('div', { class: 'download-location' },
        h('button', { type: 'button', onclick: () => window.ipc.postMessage('pick-download-directory') }, '选择文件夹'), input)
    : h('label', {}, '下载位置', input);
  const form = h('form', { class: 'form', hidden: true },
    h('label', { class: 'checkbox-label' }, enabled, '启用下载'), locationField,
    h('label', {}, '并发下载数量（1–50 张）', concurrency), h('label', {}, '下载图片解析度', resolution),
    h('label', { class: 'checkbox-label' }, ascending, '以升序下载'), submit);
  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    submit.disabled = true;
    try {
      const result = await api('/admin/downloads', { method: 'POST', body: {
        directory: input.value.trim(), enabled: enabled.checked, concurrency: Number(concurrency.value),
        resolution: Number(resolution.value), ascending: ascending.checked,
      }, withSite: false });
      input.value = result.directory || '';
      message.textContent = '下载设置已保存。';
      await onSave?.();
    } catch (e) {
      message.textContent = e.message;
      if (onSave) message.scrollIntoView({ block: 'nearest' });
    } finally { submit.disabled = false; }
  });
  api('/admin/downloads', { withSite: false }).then((data) => {
    form.closest('section').dataset.ready = 'true';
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
  const picker = document.querySelector('#downloadSettings .download-location');
  if (!picker) return;
  picker.querySelector('output').value = directory;
  picker.querySelector('button').focus();
}

function viewDownloads() {
  const version = routeVersion;
  const contents = h('div', {}, loading());
  const availability = h('p', { class: 'warning', hidden: true }, '下载功能已停用。');
  const message = h('p', { class: 'error', role: 'alert', hidden: true });
  const canRemove = (job) => ['completed', 'paused', 'error'].includes(job.status);
  const busy = new Set();
  let snapshot;
  let request = 0;
  let timer;
  $main.replaceChildren(h('h1', { class: 'sr-only' }, '下载'), availability, message, contents);

  async function refresh() {
    if (version !== routeVersion) return;
    clearTimeout(timer);
    const serial = ++request;
    try {
      const [jobs, settings] = await Promise.all([api('/downloads', { withSite: false }), api('/admin/downloads', { withSite: false })]);
      if (version !== routeVersion || request !== serial) return;
      availability.hidden = settings.enabled;
      const next = JSON.stringify([jobs, settings.enabled]);
      if (next !== snapshot) {
        contents.replaceChildren(jobs.length
          ? h('div', { id: 'galleryResults', class: `grid download-grid${state.galleryLayout === 'list' ? ' as-list' : ''}` },
            jobs.map((job) => renderJob(job, settings.enabled)))
          : h('p', { class: 'muted' }, '暂无下载任务。'));
        snapshot = next;
      }
    } catch (e) {
      if (version === routeVersion && request === serial) { contents.replaceChildren(errorBox(e)); snapshot = undefined; }
    } finally {
      if (version === routeVersion && request === serial) timer = setTimeout(refresh, 1500);
    }
  }

  async function change(job, action, button) {
    if (busy.has(job.id)) return;
    const label = job.displayTitle || job.title;
    if (action === 'restart' && !await m3Confirm(`重新下载「${label}」？此操作会清空此任务的文件夹。`, { title: '重新下载', confirmText: '重新下载', danger: true })) return;
    if (action === 'remove' && !await m3Confirm(`删除「${label}」的下载记录？已下载的图片会保留。`, { title: '删除记录', confirmText: '删除', danger: true })) return;
    busy.add(job.id);
    button.disabled = true;
    message.textContent = '';
    message.hidden = true;
    try { await api(`/downloads/${job.id}`, { method: 'POST', body: { action }, withSite: false }); }
    catch (e) { message.textContent = e.message; message.hidden = false; }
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
          h('div', { class: 'title', title: job.displayTitle || job.title }, job.displayTitle || job.title),
          activeProgress,
          job.error ? h('span', { class: 'error download-card-error' }, job.error) : null)),
      actions.length ? h('div', { class: 'download-card-actions' }, actions) : null);
  }

  void refresh();
}
