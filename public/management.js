'use strict';

function numericSelect(values, label) {
  return h('select', {}, values.map((value) => h('option', { value }, label(value))));
}

function resolutionSelect() {
  return numericSelect([0, 780, 1280, 1600, 2400], (value) => value ? `${value} 像素宽` : '自动（站点分辨率）');
}

let appearanceWrite = Promise.resolve();
let appearanceRevision = 0;

function appearanceSettingsPanel() {
  const status = h('p', { class: 'appearance-status muted', role: 'status' });
  const alternate = [
    ['system', '跟随系统', '现代浅色 / 现代深色', ['modern-light', 'modern-dark']],
    ['site', '跟随站点', 'EH / EX / NH / JM 经典', ['eh-classic', 'ex-classic', 'nh-classic', 'jm-classic']],
  ];
  const options = [...alternate, ...appearance.themes.map(([id, label, detail]) => [id, label, detail, [id]])];
  const choices = {};
  const field = h('fieldset', { class: 'theme-options' }, h('legend', { class: 'sr-only' }, '选择主题'));
  for (const [id, label, detail, previews] of options) {
    const radio = h('input', { type: 'radio', name: 'appearance-theme', value: id, checked: appearance.preference === id });
    choices[id] = radio;
    const artwork = h('span', { class: 'theme-preview', 'data-mode': id, 'aria-hidden': 'true' },
      previews.map((theme) => h('span', { class: 'theme-swatch', 'data-theme': theme },
        h('span', { class: 'theme-swatch-card' }, h('span', { class: 'theme-swatch-accent' })))));
    field.append(h('label', { class: 'theme-option' }, radio, artwork,
      h('span', { class: 'theme-option-label' }, h('strong', {}, label), h('small', {}, detail))));
    radio.addEventListener('change', () => {
      if (!radio.checked) return;
      const revision = ++appearanceRevision;
      void appearance.transitionTheme(radio.closest('label'), () => appearance.setPreference(id), () => {
        /* Release previous theme snapshot overlay after circular reveal finishes. */
      });
      status.classList.remove('error');
      status.textContent = '正在保存主题…';
      appearanceWrite = appearanceWrite.then(async () => {
        if (revision !== appearanceRevision) return;
        try {
          const settings = await api('/admin/settings', { method: 'POST', body: { theme: id }, withSite: false });
          appearance.confirm(settings.theme);
          if (revision === appearanceRevision) status.textContent = '主题已保存。';
        } catch (error) {
          if (revision !== appearanceRevision) return;
          appearance.setPreference(appearance.saved);
          choices[appearance.saved].checked = true;
          status.classList.add('error');
          status.textContent = '主题保存失败：' + error.message;
        }
      });
    });
  }
  return h('section', { class: 'panel', id: 'appearanceSettings' }, h('h2', {}, '外观'), field, status);
}

function readerSettingsPanel() {
  const preload = h('input', { type: 'number', min: 0, max: 100, step: 1, inputmode: 'numeric', required: true });
  const resolution = resolutionSelect();
  const save = h('button', { type: 'submit', class: 'primary', disabled: true }, '保存阅读设置');
  const status = h('p', { role: 'status', class: 'muted' });
  const form = h('form', { class: 'form' }, h('label', {}, '预加载图片（0–100 页，0 为关闭）', preload),
    h('label', {}, '阅读图片解析度', resolution), status, save);
  api('/reader-settings', { withSite: false }).then((data) => {
    preload.value = data.preload;
    resolution.value = data.resolution;
    save.disabled = false;
  }, (e) => { status.textContent = e.message; });
  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    save.disabled = true;
    try {
      await api('/admin/reader-settings', { method: 'POST', body: { preload: Number(preload.value), resolution: Number(resolution.value) }, withSite: false });
      status.textContent = '阅读设置已保存。';
    } catch (e) { status.textContent = e.message; }
    finally { save.disabled = false; }
  });
  return h('section', { class: 'panel' }, h('h2', {}, '阅读设置'), form);
}

function historySettingsPanel() {
  const limit = h('input', { type: 'number', min: 0, max: 2000, step: 1, inputmode: 'numeric', required: true });
  const searchLimit = h('input', { type: 'number', min: 1, max: 10, step: 1, inputmode: 'numeric', required: true });
  const save = h('button', { type: 'submit', class: 'primary', disabled: true }, '保存历史设置');
  const clearSearchBtn = h('button', { type: 'button' }, '清除搜索记录');
  const status = h('p', { class: 'muted', role: 'status' });
  const form = h('form', { class: 'form' },
    h('label', {}, '浏览记录（0–2000，0 为关闭并清空）', limit),
    h('label', {}, '搜索记录（1–10 条）', searchLimit),
    status,
    h('div', { class: 'row' }, save, clearSearchBtn));
  let savedLimit;
  let savedSearchLimit;
  api('/admin/history-settings', { withSite: false }).then(data => {
    savedLimit = limit.value = data.limit;
    savedSearchLimit = searchLimit.value = data.searchLimit ?? 10;
    save.disabled = false;
  }, error => { status.textContent = error.message; });
  clearSearchBtn.addEventListener('click', async () => {
    if (!await m3Confirm('确定清除 EH/EX 与 Nhentai 的全部搜索记录？', { title: '清除搜索记录', confirmText: '清除', danger: true })) return;
    clearSearchBtn.disabled = true;
    try {
      await api('/search-history/clear', { method: 'POST', body: {}, withSite: false });
      status.textContent = '已清除全部搜索记录。';
      toast('已清除全部搜索记录');
    } catch (error) {
      status.textContent = '清除失败：' + error.message;
    } finally {
      clearSearchBtn.disabled = false;
    }
  });
  form.addEventListener('submit', async event => {
    event.preventDefault();
    const next = Number(limit.value);
    const nextSearch = Number(searchLimit.value);
    if ((next < savedLimit || nextSearch < savedSearchLimit)
        && !await m3Confirm('减少保留条数会删除超出上限的旧记录。确定保存？', { title: '修改历史上限', confirmText: '保存', danger: true })) return;
    save.disabled = true;
    try {
      const data = await api('/admin/history-settings', { method: 'POST', body: { limit: next, searchLimit: nextSearch }, withSite: false });
      savedLimit = limit.value = data.limit;
      savedSearchLimit = searchLimit.value = data.searchLimit ?? nextSearch;
      status.textContent = '历史设置已保存。';
    } catch (error) { status.textContent = '保存失败：' + error.message; }
    finally { save.disabled = false; }
  });
  return h('section', { class: 'panel' }, h('h2', {}, '历史设置'), form);
}

function sessionsPanel() {
  const body = h('div', {}, loading());
  const status = h('p', { class: 'error', role: 'alert' });
  const refresh = h('button', { type: 'button', onclick: load }, '刷新会话');
  async function load() {
    refresh.disabled = true;
    status.textContent = '';
    try {
      const sessions = await api('/admin/sessions', { withSite: false });
      body.replaceChildren(h('ul', { class: 'download-list' }, sessions.map((session) => h('li', { class: 'download-job' },
        h('div', { class: 'history-info' }, h('strong', {}, session.current ? '当前会话' : session.ip || '其他会话'),
          h('span', { class: 'muted' }, session.agent || '未知浏览器'),
          h('span', { class: 'muted' }, `最近活动 ${new Date(session.lastSeen).toLocaleString()}`)),
        h('button', { type: 'button', onclick: (event) => revoke(session, event.currentTarget) }, session.current ? '退出当前会话' : '踢除')))));
    } catch (e) { status.textContent = e.message; }
    finally { refresh.disabled = false; }
  }
  async function revoke(session, button) {
    if (!await m3Confirm(session.current ? '退出当前会话？' : '踢除所选会话？', { title: session.current ? '退出当前会话' : '踢除会话', confirmText: session.current ? '退出' : '踢除', danger: true })) return;
    button.disabled = true;
    try {
      const result = await api(`/admin/sessions/${session.id}`, { method: 'POST', body: {}, withSite: false });
      if (result.current) showGate(); else await load();
    } catch (e) { status.textContent = e.message; }
    finally { button.disabled = false; }
  }
  void load();
  return h('section', { class: 'panel' }, h('h2', {}, '登录会话'), refresh, status, body);
}
