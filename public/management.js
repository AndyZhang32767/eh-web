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
          const settings = await api('/preferences', { method: 'POST', body: { theme: id }, withSite: false });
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

let languageWrite = Promise.resolve();
let languageRevision = 0;

function languageSettingsPanel() {
  const status = h('p', { class: 'appearance-status muted', role: 'status' });
  const choices = {};
  const field = h('fieldset', { class: 'lang-options' }, h('legend', { class: 'sr-only' }, '选择语言'));
  for (const [code, label, sub] of i18n.languages) {
    const radio = h('input', { type: 'radio', name: 'interface-language', value: code, checked: i18n.current === code });
    choices[code] = radio;
    field.append(h('label', { class: 'theme-option lang-option', 'data-no-i18n': 'true' },
      radio,
      h('span', { class: 'theme-option-label' }, h('strong', {}, label), h('small', {}, sub))));
    radio.addEventListener('change', () => {
      if (!radio.checked) return;
      const revision = ++languageRevision;
      i18n.setLanguage(code);
      if (!appAdmin) {
        status.classList.remove('error');
        status.textContent = i18n.t('语言已保存。');
        return;
      }
      status.classList.remove('error');
      status.textContent = i18n.t('正在保存语言…');
      languageWrite = languageWrite.then(async () => {
        if (revision !== languageRevision) return;
        try {
          const settings = await api('/admin/settings', { method: 'POST', body: { language: code }, withSite: false });
          i18n.confirm(settings.language);
          if (revision !== languageRevision) return;
          if (settings.tagSource === 'ehpanda') {
            status.textContent = i18n.t('语言已保存，正在同步标签词库…');
            try {
              const summary = await api('/tags/dictionary/update', { method: 'POST', body: {}, withSite: false });
              if (revision === languageRevision) {
                window.dispatchEvent(new CustomEvent('eh:tag-dictionary-updated', { detail: summary }));
                status.textContent = i18n.t('语言已保存，标签词库已同步。');
              }
            } catch {
              if (revision === languageRevision) status.textContent = i18n.t('语言已保存，词库同步失败，可稍后手动更新。');
            }
          } else {
            status.textContent = i18n.t('语言已保存。');
          }
        } catch (error) {
          if (revision !== languageRevision) return;
          i18n.setLanguage(i18n.saved);
          choices[i18n.saved].checked = true;
          status.classList.add('error');
          status.textContent = i18n.t('出错了：' + error.message);
        }
      });
    });
  }
  return h('section', { class: 'panel', id: 'languageSettings' }, h('h2', {}, '界面语言'), field, status);
}

let closeActionWrite = Promise.resolve();
let closeActionRevision = 0;

function desktopWindowPanel(settings) {
  if (!settings?.desktop) return null;
  let savedAction = settings.closeAction === 'tray' ? 'tray' : 'exit';
  const status = h('p', { class: 'appearance-status muted', role: 'status' });
  const choices = {};
  const options = [
    ['exit', '退出程序', '关闭窗口时直接停止服务并退出'],
    ['tray', '最小化到托盘', '隐藏到系统托盘并自动锁定程序'],
  ];
  const field = h('fieldset', { class: 'lang-options' }, h('legend', { class: 'sr-only' }, '关闭窗口动作'));
  for (const [id, label, detail] of options) {
    const radio = h('input', { type: 'radio', name: 'desktop-close-action', value: id, checked: savedAction === id });
    choices[id] = radio;
    field.append(h('label', { class: 'theme-option lang-option' },
      radio,
      h('span', { class: 'theme-option-label' }, h('strong', {}, label), h('small', {}, detail))));
    radio.addEventListener('change', () => {
      if (!radio.checked) return;
      const revision = ++closeActionRevision;
      status.classList.remove('error');
      status.textContent = '正在保存设置…';
      closeActionWrite = closeActionWrite.then(async () => {
        if (revision !== closeActionRevision) return;
        try {
          const updated = await api('/admin/settings', { method: 'POST', body: { closeAction: id }, withSite: false });
          savedAction = updated.closeAction === 'tray' ? 'tray' : 'exit';
          settings.closeAction = savedAction;
          if (revision === closeActionRevision) status.textContent = '设置已保存。';
        } catch (error) {
          if (revision !== closeActionRevision) return;
          choices[savedAction].checked = true;
          status.classList.add('error');
          status.textContent = '保存失败：' + error.message;
        }
      });
    });
  }
  return h('section', { class: 'panel', id: 'desktopWindowSettings' },
    h('h2', {}, '窗口与托盘'),
    h('p', { class: 'muted' }, '选择关闭窗口时的动作。最小化到托盘后将自动锁定程序，重新打开需输入密码。'),
    field,
    status);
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
  return h('section', { class: 'panel', id: 'readerSettings' }, h('h2', {}, '阅读设置'), form);
}

function formatCacheBytes(bytes) {
  const n = Math.max(0, Number(bytes) || 0);
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / (1024 * 1024)).toFixed(1)} MB`;
  return `${(n / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function cacheSettingsPanel() {
  const maxMb = h('input', { type: 'number', min: 0, max: 65536, step: 1, inputmode: 'numeric', required: true });
  const save = h('button', { type: 'submit', class: 'primary', disabled: true }, '保存缓存设置');
  const clearBtn = h('button', { type: 'button', class: 'm3-danger-btn', disabled: true }, '清理全部可清理缓存');
  const clearUgiBtn = h('button', { type: 'button', disabled: true }, '清理 UGI 临时数据');
  const usageText = h('span', { class: 'cache-usage-value', 'data-no-i18n': 'true' }, '0 B / 768 MB');
  const segImage = h('div', { class: 'cache-meter-seg cache-seg-image' });
  const segCover = h('div', { class: 'cache-meter-seg cache-seg-cover' });
  const segPath = h('div', { class: 'cache-meter-seg cache-seg-path' });
  const segUgi = h('div', { class: 'cache-meter-seg cache-seg-ugi' });
  const segVisual = h('div', { class: 'cache-meter-seg cache-seg-visual' });
  const segSearch = h('div', { class: 'cache-meter-seg cache-seg-search' });
  const meter = h('div', { class: 'cache-meter', 'aria-hidden': 'true' },
    segImage, segCover, segPath, segUgi, segVisual, segSearch);
  const makeLegendRow = (cls, label) => {
    const val = h('span', { class: 'cache-legend-val', 'data-no-i18n': 'true' }, '0 B');
    const row = h('div', { class: 'cache-legend-item' },
      h('span', { class: `cache-dot ${cls}`, 'aria-hidden': 'true' }),
      h('span', { class: 'cache-legend-name' }, label),
      val);
    return { row, val };
  };
  const legImage = makeLegendRow('cache-seg-image', '图片缓存');
  const legCover = makeLegendRow('cache-seg-cover', '封面缓存');
  const legPath = makeLegendRow('cache-seg-path', '路径缓存');
  const legUgi = makeLegendRow('cache-seg-ugi', 'UGI 作品索引');
  const legVisual = makeLegendRow('cache-seg-visual', '视觉 Embedding 缓存');
  const legSearch = makeLegendRow('cache-seg-search', '搜索与推荐缓存');
  const legFree = makeLegendRow('cache-seg-free', '剩余空间');
  const legendGrid = h('div', { class: 'cache-legend-grid' },
    legImage.row, legCover.row, legPath.row, legUgi.row, legVisual.row, legSearch.row, legFree.row);
  const quotaDetails = h('details', { class: 'cache-quota-details' },
    h('summary', { class: 'muted' }, '查看各类别动态比例配额与独立队列统计'));
  const quotaList = h('div', { class: 'cache-quota-list' });
  quotaDetails.append(quotaList);
  const usageRow = h('div', { class: 'cache-usage-head' },
    h('span', { class: 'muted' }, '全局动态缓存占用（各类别按动态软比例共享全局空间）'),
    usageText);
  const schedulerLine = h('p', { class: 'muted cache-scheduler-meta' });
  const protectedLine = h('p', { class: 'muted cache-scheduler-meta' });
  const modelLine = h('p', { class: 'muted cache-scheduler-meta' });
  const ugiWarn = h('p', { class: 'error', hidden: true });
  const reclaimNote = h('p', { class: 'muted' });
  const status = h('p', { role: 'status', class: 'muted' });
  const form = h('form', { class: 'form' },
    h('div', { class: 'cache-usage-box' },
      usageRow, meter, legendGrid, quotaDetails, schedulerLine, protectedLine, modelLine, reclaimNote, ugiWarn),
    h('label', {}, '全局缓存空间上限（MB，默认 768，0 为关闭图片缓存）', maxMb),
    status,
    h('div', { class: 'row' }, save, clearUgiBtn, clearBtn));

  let inputDirty = false;
  maxMb.addEventListener('input', () => { inputDirty = true; });

  const renderStatus = (data, syncInput = false) => {
    const used = Number(data?.usedBytes) || 0;
    const imgBytes = Number(data?.imageBytes) || 0;
    const covBytes = Number(data?.coverBytes) || 0;
    const pathBytes = Number(data?.pathBytes) || 0;
    const ugiBytes = Number(data?.ugiBytes) || 0;
    const visBytes = Number(data?.visualEmbeddingBytes ?? data?.visualCacheBytes) || 0;
    const visCount = Number(data?.visualEmbeddingCount) || 0;
    const searchBytes = (Number(data?.searchCacheBytes) || 0) + (Number(data?.recSnapshotBytes) || 0);
    const reclaimBytes = Number(data?.reclaimableBytes) || 0;
    const protBytes = Number(data?.protectedBytes) || 0;
    const pinBytes = Number(data?.pinnedBytes) || 0;
    const resvBytes = Number(data?.reservedBytes) || 0;
    const modelBytes = Number(data?.modelWeightsBytes) || 0;
    const total = Number(data?.maxBytes) || 0;
    const freeBytes = Math.max(0, total > 0 ? (Number(data?.freeBytes) ?? (total - used)) : 0);
    const mb = Number(data?.maxMb);
    const totalLabel = Number.isFinite(mb)
      ? (mb >= 1024 && mb % 1024 === 0 ? `${mb / 1024} GB` : `${mb} MB`)
      : formatCacheBytes(total);
    usageText.textContent = `${formatCacheBytes(used)} / ${totalLabel}`;

    const setSeg = (el, bytes) => {
      if (total <= 0 || bytes <= 0) {
        el.style.width = '0%';
        el.style.minWidth = '0';
      } else {
        const pct = Math.min(100, (bytes / total) * 100);
        el.style.width = `${pct.toFixed(2)}%`;
        el.style.minWidth = '3px';
      }
    };
    setSeg(segImage, imgBytes);
    setSeg(segCover, covBytes);
    setSeg(segPath, pathBytes);
    setSeg(segUgi, ugiBytes);
    setSeg(segVisual, visBytes);
    setSeg(segSearch, searchBytes);

    const fmtDetail = (bytes, extra = '') => {
      const pct = total > 0 ? ` (${((bytes / total) * 100).toFixed(1)}%)` : '';
      return `${formatCacheBytes(bytes)}${pct}${extra}`;
    };
    const folders = Number(data?.folders) || 0;
    const covers = Number(data?.covers) || 0;
    const paths = Number(data?.paths) || 0;
    const ugiTotal = (Number(data?.ugiProtectedWorks) || 0) + (Number(data?.ugiTemporaryWorks) || 0);
    legImage.val.textContent = fmtDetail(imgBytes, folders ? ` · ${folders} 项` : '');
    legCover.val.textContent = fmtDetail(covBytes, covers ? ` · ${covers} 项` : '');
    legPath.val.textContent = fmtDetail(pathBytes, paths ? ` · ${paths} 项` : '');
    legUgi.val.textContent = fmtDetail(ugiBytes, ` · ${ugiTotal} 项`);
    legVisual.val.textContent = fmtDetail(visBytes, visCount ? ` · ${visCount} 项` : '');
    legSearch.val.textContent = fmtDetail(searchBytes);
    legFree.val.textContent = fmtDetail(freeBytes);

    const sched = data?.scheduler || {};
    const stateLabels = {
      normal: '正常（水位 85% / 95%）',
      above_high: '高水位整理中（≥95%）',
      protected_over_cap: '受保护数据超出上限',
      disabled: '图片缓存已关闭（0 MB）',
    };
    schedulerLine.textContent = `动态调度状态：${stateLabels[sched.state] || '正常'} · 试用队列 ${sched.probationCount ?? 0} / 高价值队列 ${sched.protectedCount ?? 0} · 累计淘汰 ${sched.totalEvictions ?? 0} 项`;
    protectedLine.textContent = `受保护空间：${formatCacheBytes(protBytes)}（含活跃任务 Pin ${formatCacheBytes(pinBytes)}） · 待写入预留：${formatCacheBytes(resvBytes)}`;
    modelLine.textContent = `模型权重独立占用：${formatCacheBytes(modelBytes)}（独立管理，不计入临时缓存上限）`;
    reclaimNote.textContent = `当前可释放空间：${formatCacheBytes(reclaimBytes)}（清理缓存不会删除阅读历史、收藏、下载文件、个人偏好及受保护的作品关联）`;

    const dotById = {
      image: 'cache-seg-image',
      cover: 'cache-seg-cover',
      path: 'cache-seg-path',
      ugi: 'cache-seg-ugi',
      visual_embedding: 'cache-seg-visual',
      search: 'cache-seg-search',
    };
    const perTypes = Array.isArray(sched.perType) ? sched.perType : [];
    quotaList.replaceChildren(...perTypes.map((pt) => {
      const actualPct = ((Number(pt.actualRatio) || 0) * 100).toFixed(1);
      const targetPct = ((Number(pt.targetRatio) || 0) * 100).toFixed(0);
      const cls = dotById[pt.id] || 'cache-seg-free';
      return h('div', { class: 'cache-quota-row' },
        h('div', { class: 'cache-quota-head' },
          h('span', { class: `cache-dot ${cls}`, 'aria-hidden': 'true' }),
          h('strong', {}, pt.label || pt.id),
          h('span', { class: 'cache-quota-nums', 'data-no-i18n': 'true' },
            `${formatCacheBytes(pt.bytes)} (${actualPct}% / 目标 ${targetPct}%)`)),
        h('div', { class: 'cache-quota-sub muted', 'data-no-i18n': 'true' },
          `对象 ${pt.count ?? 0} · 可释放 ${formatCacheBytes(pt.reclaimableBytes)} · 受保护 ${formatCacheBytes(pt.protectedBytes)} · 试用 ${pt.probationCount ?? 0} / 高价值 ${pt.protectedCount ?? 0} · 累计淘汰 ${pt.evictions ?? 0}`));
    }));

    const overCap = Boolean(data?.protectedOverGlobalCap);
    ugiWarn.hidden = !overCap;
    if (data?.protectedOverGlobalCap) {
      ugiWarn.textContent = '提示：受保护数据已超过当前全局缓存上限，系统不会删除历史/收藏/下载或活跃保护数据以满足上限。';
    }

    if (syncInput && Number.isFinite(mb)) {
      maxMb.value = mb;
      inputDirty = false;
    }
    save.disabled = false;
    clearBtn.disabled = false;
    clearUgiBtn.disabled = false;
  };

  const refresh = async (syncInput = false) => {
    try {
      const data = await api('/admin/cache', { withSite: false });
      renderStatus(data, syncInput || !inputDirty);
    } catch (e) {
      if (syncInput) status.textContent = e.message;
    }
  };

  void refresh(true);

  const panel = h('section', { class: 'panel', id: 'cacheSettings' }, h('h2', {}, '缓存管理'), form);
  const timer = setInterval(() => {
    if (!panel.isConnected) {
      clearInterval(timer);
      return;
    }
    if (!document.hidden) void refresh(false);
  }, 3000);

  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    save.disabled = clearBtn.disabled = clearUgiBtn.disabled = true;
    status.textContent = '';
    try {
      const data = await api('/admin/cache', { method: 'POST', body: { maxMb: Number(maxMb.value) }, withSite: false });
      renderStatus(data, true);
      status.textContent = '缓存设置已保存。';
    } catch (e) {
      status.textContent = e.message;
      save.disabled = clearBtn.disabled = clearUgiBtn.disabled = false;
    }
  });

  clearUgiBtn.addEventListener('click', async () => {
    if (!await m3Confirm('仅清理 UGI 临时索引与未确认匹配，保留历史/收藏/下载及人工确认的作品身份？', { title: '清理 UGI 临时数据', confirmText: '清理' })) return;
    save.disabled = clearBtn.disabled = clearUgiBtn.disabled = true;
    status.textContent = '';
    try {
      const data = await api('/admin/cache/clear-ugi', { method: 'POST', body: {}, withSite: false });
      renderStatus(data, false);
      status.textContent = '已清理 UGI 临时数据。';
      toast('已清理 UGI 临时数据');
    } catch (e) {
      status.textContent = e.message;
      save.disabled = clearBtn.disabled = clearUgiBtn.disabled = false;
    }
  });

  clearBtn.addEventListener('click', async () => {
    if (!await m3Confirm('确定清理全部可清理缓存（图片、封面、路径、搜索会话及 UGI 临时数据）？阅读历史、收藏、下载与受保护作品身份不受影响。', { title: '清理缓存', confirmText: '清理', danger: true })) return;
    save.disabled = clearBtn.disabled = clearUgiBtn.disabled = true;
    status.textContent = '';
    try {
      const data = await api('/admin/cache/clear', { method: 'POST', body: {}, withSite: false });
      renderStatus(data, false);
      status.textContent = '已清理全部可清理缓存。';
      toast('已清理全部可清理缓存');
    } catch (e) {
      status.textContent = e.message;
      save.disabled = clearBtn.disabled = clearUgiBtn.disabled = false;
    }
  });

  return panel;
}

function historySettingsPanel() {
  const limit = h('input', { type: 'number', min: 0, step: 1, inputmode: 'numeric', required: true });
  const searchLimit = h('input', { type: 'number', min: 1, step: 1, inputmode: 'numeric', required: true });
  const save = h('button', { type: 'submit', class: 'primary', disabled: true }, '保存历史设置');
  const clearSearchBtn = h('button', { type: 'button' }, '清除搜索记录');
  const status = h('p', { class: 'muted', role: 'status' });
  const form = h('form', { class: 'form' },
    h('label', {}, '浏览记录（0 为关闭并清空）', limit),
    h('label', {}, '搜索记录（至少 1 条）', searchLimit),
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
  return h('section', { class: 'panel', id: 'historySettings' }, h('h2', {}, '历史设置'), form);
}

function sessionsPanel() {
  const enabled = h('input', { type: 'checkbox', disabled: true });
  const minutes = h('input', { type: 'number', min: 1, max: 525600, step: 1, value: 60, required: true, disabled: true });
  const retainedDays = h('input', { type: 'number', min: 0, max: 3650, step: 1, value: 30, required: true, disabled: true });
  const save = h('button', { type: 'submit', class: 'primary', disabled: true }, '保存会话设置');
  const message = h('p', { role: 'status', class: 'muted' });
  const timeoutForm = h('form', { class: 'form' },
    h('label', { class: 'checkbox-label' }, enabled, '限制登录会话有效期'),
    h('label', {}, '有效期（分钟）', minutes),
    h('label', {}, '重置会话时间（日，0 表示关闭保留会话）', retainedDays),
    h('p', { class: 'muted' }, '有效会话到期后会从有效会话表移除，但仍在保留会话表中保留至重置会话时间，用户重新打开时可直接输入密码登录。'),
    h('div', { class: 'row' }, save), message);
  enabled.addEventListener('change', () => { minutes.disabled = !enabled.checked; });
  api('/admin/session-timeout', { withSite: false }).then((settings) => {
    enabled.checked = settings.minutes > 0;
    minutes.value = settings.minutes || 60;
    minutes.disabled = !enabled.checked;
    retainedDays.value = settings.retainedDays ?? 30;
    retainedDays.disabled = false;
    enabled.disabled = save.disabled = false;
  }).catch((error) => { message.textContent = error.message; });
  timeoutForm.addEventListener('submit', async (event) => {
    event.preventDefault();
    save.disabled = true;
    try {
      const saved = await api('/admin/session-timeout', {
        method: 'POST',
        withSite: false,
        body: {
          minutes: enabled.checked ? Number(minutes.value) : 0,
          retainedDays: Number(retainedDays.value),
        },
      });
      retainedDays.value = saved.retainedDays ?? Number(retainedDays.value);
      message.textContent = '会话设置已保存';
      await load();
    } catch (error) { message.textContent = error.message; }
    finally { save.disabled = false; }
  });
  const body = h('div', {}, loading());
  const status = h('p', { class: 'error', role: 'alert' });
  const refresh = h('button', { type: 'button', onclick: load }, '刷新会话');
  async function load() {
    refresh.disabled = true;
    status.textContent = '';
    try {
      const data = await api('/admin/sessions', { withSite: false });
      const active = Array.isArray(data) ? data : (data.active || []);
      const retained = Array.isArray(data) ? [] : (data.retained || []);
      const activeList = active.length
        ? h('ul', { class: 'download-list' }, active.map((session) => h('li', { class: 'download-job' },
          h('div', { class: 'history-info' },
            h('strong', {}, session.current ? `当前会话 (${session.username || 'admin'})` : (session.username || session.remark || session.ip || '其他会话')),
            h('span', { class: 'muted' }, session.agent || '未知浏览器'),
            h('span', { class: 'muted' }, `最近活动 ${new Date(session.lastSeen).toLocaleString()}`),
            h('span', { class: 'muted' }, session.expires ? `到期时间 ${new Date(session.expires).toLocaleString()}` : '未限制有效期')),
          h('button', { type: 'button', onclick: (event) => revoke(session, event.currentTarget) }, session.current ? '退出当前会话' : '踢除'))))
        : h('p', { class: 'muted' }, '暂无有效登录会话');

      const retainedList = retained.length
        ? h('ul', { class: 'download-list' }, retained.map((session) => h('li', { class: 'download-job' },
          h('div', { class: 'history-info' },
            h('strong', {}, `${session.username || 'admin'} · ${session.active ? '有效中' : '等待重新验证'}`),
            h('span', { class: 'muted' }, session.agent || '未知浏览器'),
            h('span', { class: 'muted' }, `保留至 ${new Date(session.expires).toLocaleString()}`)),
          h('button', { type: 'button', onclick: (event) => revokeRetained(session, event.currentTarget) }, '移除'))))
        : h('p', { class: 'muted' }, '暂无保留会话');

      body.replaceChildren(
        h('h3', { class: 'panel-subhead' }, '有效登录会话'),
        activeList,
        h('h3', { class: 'panel-subhead' }, '保留会话'),
        retainedList,
      );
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
  async function revokeRetained(session, button) {
    if (!await m3Confirm('移除此保留会话？下次打开该设备时需要重新输入用户名和密码。', { title: '移除保留会话', confirmText: '移除', danger: true })) return;
    button.disabled = true;
    try {
      await api(`/admin/retained-sessions/${session.id}`, { method: 'POST', body: {}, withSite: false });
      await load();
    } catch (e) { status.textContent = e.message; }
    finally { button.disabled = false; }
  }
  void load();
  return h('section', { class: 'panel', id: 'sessionsSettings' }, h('h2', {}, '登录会话'), timeoutForm, refresh, status, body);
}

function sitePermissionOptions() {
  return window.ProviderRegistry?.permissionOptions() || [
    ['eh', 'EH', 'E-Hentai'],
    ['ex', 'EX', 'ExHentai'],
  ];
}

function createPluginPanels(onPluginsChanged) {
  let currentChannel = 'stable';
  let busy = false;
  let lastData = null;

  const dirText = h('code', { class: 'plugin-dir-code', 'data-no-i18n': 'true' }, '...');
  const openDirBtn = window.ipc?.postMessage
    ? h('button', {
      type: 'button',
      onclick: () => window.ipc.postMessage('open-plugin-directory'),
    }, '打开插件目录')
    : null;
  const rescanBtn = h('button', { type: 'button', onclick: () => void rescan() }, '扫描本地插件');
  const installedStatus = h('p', { class: 'muted', role: 'status' });
  const installedList = h('div', { class: 'provider-mgmt-list plugin-mgmt-list' }, loading());

  const channelSelect = h('select', { 'aria-label': '插件来源分支' },
    h('option', { value: 'stable' }, '正式版 (GitHub main:/plugin)'),
    h('option', { value: 'beta' }, 'Beta (GitHub dev-v2:/plugin)'));
  const refreshBtn = h('button', { type: 'button', onclick: () => void load(true) }, '刷新云端列表');
  const cloudStatus = h('p', { class: 'muted', role: 'status' });
  const remoteWarn = h('p', { class: 'error', role: 'alert', hidden: true });
  const cloudList = h('div', { class: 'provider-mgmt-list plugin-mgmt-list' }, loading());

  const channelLabel = (ch) => ch === 'beta' ? 'Beta' : ch === 'stable' ? '正式版' : '本地';

  function setBusy(flag) {
    busy = flag;
    channelSelect.disabled = flag;
    refreshBtn.disabled = flag;
    rescanBtn.disabled = flag;
    if (openDirBtn) openDirBtn.disabled = flag;
    installedList.querySelectorAll('button, input').forEach((el) => { el.disabled = flag; });
    cloudList.querySelectorAll('button').forEach((el) => { el.disabled = flag; });
  }

  function renderInstalled(data) {
    const installed = Array.isArray(data.installed) ? data.installed : [];
    const catalogById = new Map((data.catalog || []).map((c) => [c.id, c]));
    dirText.textContent = data.dir || '';

    if (!installed.length) {
      installedList.replaceChildren(h('p', { class: 'muted' }, '尚未安装任何本地插件，可从下方「云端插件」下载，或将插件放入目录后点击「扫描本地插件」。'));
      return;
    }

    installedList.replaceChildren(...installed.map((item) => {
      const remote = catalogById.get(item.id);
      const isLoaded = Boolean(item.loaded);
      const isEnabled = item.enabled !== false && isLoaded;
      const hasUpdate = Boolean(remote?.updateAvailable);

      const iconEl = item.icon
        ? h('img', {
          class: 'provider-mgmt-icon',
          src: item.icon,
          alt: '',
          width: 24,
          height: 24,
          onerror() { this.style.display = 'none'; },
        })
        : null;

      let badgeText = `已加载 · ${channelLabel(item.channel)}`;
      let badgeClass = 'provider-badge is-ok';
      if (!isLoaded) {
        badgeText = '已安装（未加载）';
        badgeClass = 'provider-badge is-err';
      } else if (!isEnabled) {
        badgeText = '已停用';
        badgeClass = 'provider-badge is-disabled';
      }

      const updateBadge = hasUpdate
        ? h('span', { class: 'provider-badge is-update' }, `有更新 (${item.version || '?'} → ${remote.version || '?'})`)
        : null;

      const metaParts = [
        item.version ? `v${item.version}` : null,
        item.size ? formatCacheBytes(item.size) : null,
      ].filter(Boolean);

      const controls = h('div', { class: 'provider-mgmt-controls' });
      if (isLoaded) {
        const toggle = h('input', {
          type: 'checkbox',
          checked: isEnabled,
          disabled: busy,
          'aria-label': `启用 ${item.name || item.id}`,
        });
        toggle.addEventListener('change', async () => {
          toggle.disabled = true;
          try {
            await api(`/providers/${encodeURIComponent(item.id)}/toggle`, {
              method: 'POST',
              body: { enabled: toggle.checked },
              withSite: false,
            });
            toast(`${item.name || item.id} 已${toggle.checked ? '启用' : '停用'}`);
            if (onPluginsChanged) {
              await onPluginsChanged();
              return;
            }
            await load(false);
          } catch (e) {
            toggle.checked = !toggle.checked;
            toast(e.message);
          } finally {
            toggle.disabled = false;
          }
        });
        controls.append(h('label', { class: 'checkbox-label' }, toggle, h('span', {}, '启用')));
      }
      if (hasUpdate && remote) {
        controls.append(h('button', {
          type: 'button',
          class: 'primary',
          disabled: busy,
          onclick: () => void installPlugin(remote),
        }, '下载更新'));
      }
      controls.append(h('button', {
        type: 'button',
        class: 'm3-danger-btn',
        disabled: busy,
        onclick: () => void uninstallPlugin(item),
      }, '卸载'));

      return h('div', { class: 'provider-mgmt-row plugin-mgmt-row' },
        h('div', { class: 'provider-mgmt-info' },
          iconEl,
          h('div', { class: 'provider-mgmt-text' },
            h('div', { class: 'provider-mgmt-head' },
              h('strong', { 'data-no-i18n': 'true' }, item.name || item.id),
              item.shortName ? h('span', { class: 'muted', 'data-no-i18n': 'true' }, `(${item.shortName})`) : null,
              h('span', { class: badgeClass }, badgeText),
              updateBadge),
            item.description ? h('p', { class: 'plugin-mgmt-desc muted' }, item.description) : null,
            metaParts.length ? h('div', { class: 'provider-cap-pills' },
              ...metaParts.map((t) => h('span', { class: 'provider-cap-pill', 'data-no-i18n': 'true' }, t))) : null)),
        controls);
    }));
  }

  function renderCloud(data) {
    currentChannel = data.channel === 'beta' ? 'beta' : 'stable';
    channelSelect.value = currentChannel;
    if (data.remoteError) {
      remoteWarn.textContent = data.remoteError;
      remoteWarn.hidden = false;
    } else {
      remoteWarn.textContent = '';
      remoteWarn.hidden = true;
    }

    const installedById = new Map((data.installed || []).map((i) => [i.id, i]));
    const catalog = Array.isArray(data.catalog) ? data.catalog : [];
    if (!catalog.length) {
      cloudList.replaceChildren(h('p', { class: 'muted' }, data.remoteError ? '未能拉取云端插件列表，请检查代理或网络后重试。' : '当前频道暂无云端插件'));
      return;
    }

    cloudList.replaceChildren(...catalog.map((item) => {
      const local = installedById.get(item.id);
      const isInstalled = Boolean(local || item.installed);
      const hasUpdate = Boolean(item.updateAvailable);
      const channelDiff = isInstalled && item.installedChannel && item.installedChannel !== currentChannel;
      const iconSrc = local?.icon || item.remoteIcon || '';
      const iconEl = iconSrc
        ? h('img', {
          class: 'provider-mgmt-icon',
          src: iconSrc,
          alt: '',
          width: 24,
          height: 24,
          onerror() { this.style.display = 'none'; },
        })
        : null;

      let badgeText = '未安装';
      let badgeClass = 'provider-badge';
      if (isInstalled) {
        if (hasUpdate) {
          badgeText = `有更新 (${item.installedVersion || '?'} → ${item.version || '?'})`;
          badgeClass = 'provider-badge is-update';
        } else {
          badgeText = `已安装 · ${channelLabel(item.installedChannel || local?.channel)}`;
          badgeClass = 'provider-badge is-ok';
        }
      }

      const metaParts = [
        item.version ? `v${item.version}` : null,
        item.size ? formatCacheBytes(item.size) : null,
      ].filter(Boolean);

      const actionLabel = !isInstalled
        ? '下载安装'
        : hasUpdate
          ? '下载更新'
          : channelDiff
            ? `切换至${channelLabel(currentChannel)}`
            : '重新下载';
      const isPrimary = !isInstalled || hasUpdate || channelDiff;

      const controls = h('div', { class: 'provider-mgmt-controls' },
        h('button', {
          type: 'button',
          class: isPrimary ? 'primary' : '',
          disabled: busy,
          onclick: () => void installPlugin(item),
        }, actionLabel));

      return h('div', { class: 'provider-mgmt-row plugin-mgmt-row' },
        h('div', { class: 'provider-mgmt-info' },
          iconEl,
          h('div', { class: 'provider-mgmt-text' },
            h('div', { class: 'provider-mgmt-head' },
              h('strong', { 'data-no-i18n': 'true' }, item.name || item.id),
              item.shortName ? h('span', { class: 'muted', 'data-no-i18n': 'true' }, `(${item.shortName})`) : null,
              h('span', { class: badgeClass }, badgeText)),
            item.description ? h('p', { class: 'plugin-mgmt-desc muted' }, item.description) : null,
            metaParts.length ? h('div', { class: 'provider-cap-pills' },
              ...metaParts.map((t) => h('span', { class: 'provider-cap-pill', 'data-no-i18n': 'true' }, t))) : null)),
        controls);
    }));
  }

  function renderAll(data) {
    lastData = data;
    renderInstalled(data);
    renderCloud(data);
  }

  async function load(fetchRemote = true, channelOverride = null) {
    setBusy(true);
    cloudStatus.textContent = fetchRemote ? '正在获取云端插件列表…' : '';
    try {
      const qs = new URLSearchParams();
      if (!fetchRemote) qs.set('fetch', '0');
      if (channelOverride) qs.set('channel', channelOverride);
      const suffix = qs.toString() ? `?${qs.toString()}` : '';
      const data = await api(`/admin/plugins${suffix}`, { withSite: false });
      renderAll(data);
      cloudStatus.textContent = '';
      installedStatus.textContent = '';
    } catch (e) {
      cloudStatus.textContent = e.message;
      if (lastData) renderInstalled(lastData);
    } finally {
      setBusy(false);
    }
  }

  async function installPlugin(item) {
    setBusy(true);
    cloudStatus.textContent = `正在从 ${channelLabel(currentChannel)} 频道下载并安装 ${item.name || item.id}…`;
    try {
      await api('/admin/plugins/install', {
        method: 'POST',
        body: { id: item.id, channel: currentChannel },
        withSite: false,
      });
      toast(`${item.name || item.id} 已安装并加载`);
      if (onPluginsChanged) {
        await onPluginsChanged();
        return;
      }
      await load(true);
    } catch (e) {
      cloudStatus.textContent = '安装失败：' + e.message;
      toast('安装失败：' + e.message);
    } finally {
      setBusy(false);
    }
  }

  async function uninstallPlugin(item) {
    if (!await m3Confirm(`确定卸载插件「${item.name || item.id}」？卸载后将移除对应站点入口，已有配置与下载文件会保留。`, {
      title: '卸载插件',
      confirmText: '卸载',
      danger: true,
    })) return;
    setBusy(true);
    installedStatus.textContent = `正在卸载 ${item.name || item.id}…`;
    try {
      await api('/admin/plugins/uninstall', {
        method: 'POST',
        body: { id: item.id },
        withSite: false,
      });
      toast(`${item.name || item.id} 已卸载`);
      if (onPluginsChanged) {
        await onPluginsChanged();
        return;
      }
      await load(true);
    } catch (e) {
      installedStatus.textContent = '卸载失败：' + e.message;
      toast('卸载失败：' + e.message);
    } finally {
      setBusy(false);
    }
  }

  async function rescan() {
    setBusy(true);
    installedStatus.textContent = '正在扫描本地插件目录…';
    try {
      const r = await api('/admin/plugins/rescan', { method: 'POST', body: {}, withSite: false });
      const count = Array.isArray(r.loaded) ? r.loaded.length : 0;
      toast(count ? `已新加载 ${count} 个本地插件` : '扫描完成，当前插件均已加载');
      if (onPluginsChanged) {
        await onPluginsChanged();
        return;
      }
      await load(true);
    } catch (e) {
      installedStatus.textContent = e.message;
    } finally {
      setBusy(false);
    }
  }

  channelSelect.addEventListener('change', async () => {
    const next = channelSelect.value;
    setBusy(true);
    cloudStatus.textContent = '正在切换插件源…';
    try {
      await api('/admin/plugins/channel', { method: 'POST', body: { channel: next }, withSite: false });
      currentChannel = next;
      await load(true, next);
    } catch (e) {
      channelSelect.value = currentChannel;
      cloudStatus.textContent = e.message;
      setBusy(false);
    }
  });

  const installedPanel = h('section', { class: 'panel', id: 'installedPluginsSettings' },
    h('h2', {}, '已安装插件'),
    h('p', { class: 'muted' }, '管理已下载到本地插件目录的站点插件，启动时自动加载，可随时启用、停用、更新或卸载。'),
    h('div', { class: 'plugin-local-bar' },
      h('div', { class: 'plugin-dir-group' },
        h('span', { class: 'plugin-dir-label' }, '插件安装目录'),
        dirText),
      h('div', { class: 'plugin-local-actions' }, rescanBtn, openDirBtn)),
    installedList,
    installedStatus);

  const cloudPanel = h('section', { class: 'panel', id: 'cloudPluginsSettings' },
    h('h2', {}, '云端插件'),
    h('p', { class: 'muted' }, '从 GitHub 官方仓库按需下载扩展站点插件（正式版对应 main:/plugin，Beta 对应 dev-v2:/plugin）。'),
    h('div', { class: 'plugin-mgmt-toolbar' },
      h('label', { class: 'plugin-channel-label' }, h('span', { class: 'plugin-dir-label' }, '插件源频道'), channelSelect),
      h('div', { class: 'plugin-local-actions' }, refreshBtn)),
    remoteWarn,
    cloudList,
    cloudStatus);

  // Load local plugins immediately, then refresh cloud catalog
  void load(false).then(() => load(true));

  return { installedPanel, cloudPanel };
}

function readDotPath(obj, path) {
  if (!obj || !path) return undefined;
  return String(path).split('.').reduce((acc, part) => (acc != null ? acc[part] : undefined), obj);
}

function isProviderLoggedIn(provider, settings) {
  const cap = provider?.capabilities?.auth || {};
  if (!cap.supported) return false;
  const key = cap.ui?.status?.summaryKey || cap.accountGroup || provider.id;
  if (key === 'eh') {
    return Boolean(settings?.cookies?.ipb_member_id && settings?.cookies?.ipb_pass_hash);
  }
  return Boolean(settings?.[key]?.loggedIn);
}

/**
 * Schema-driven account & site configuration dialog rendered entirely from
 * `provider.capabilities.auth.ui` (including its declared `style` preset).
 */
function openProviderAccountDialog(provider, accountCtx) {
  const m = provider?.metadata || {};
  const auth = provider?.capabilities?.auth || {};
  const ui = auth.ui || {
    title: `${m.name || provider.id} 账号设置`,
    subtitle: auth.supported ? '' : '当前站点无需账号登录。',
    emptyNotice: auth.supported ? '' : '当前站点无需配置账号凭证。',
    style: { layout: 'card', dialogWidth: 'sm', badgeStyle: 'tonal', showStatusCard: false },
    actions: [],
    loginMethods: [],
    extraSections: [],
  };
  const style = ui.style || {};
  const summaryKey = ui.status?.summaryKey || auth.accountGroup || provider.id;
  let liveStatus = null;

  const widthClass = ['sm', 'md', 'lg'].includes(style.dialogWidth) ? `auth-dialog-${style.dialogWidth}` : 'auth-dialog-md';
  const badgeStyleClass = ['tonal', 'outlined', 'filled'].includes(style.badgeStyle) ? `auth-badge-${style.badgeStyle}` : 'auth-badge-tonal';
  const dialogClasses = ['panel', 'm3-dialog', 'provider-auth-dialog', widthClass];
  if (style.customClass) dialogClasses.push(style.customClass);

  const dialog = h('dialog', {
    class: dialogClasses.join(' '),
    'aria-label': ui.title || `${m.name || provider.id} 账号设置`,
  });
  const accent = style.accentColor || m.theme?.accentColor;
  if (accent) dialog.style.setProperty('--auth-accent', accent);

  const close = () => {
    if (!dialog.open) return;
    dialog.close();
    if (window.AppMotion?.full()) setTimeout(() => dialog.remove(), 260);
    else dialog.remove();
  };

  const getSettings = () => accountCtx?.getSettings?.() || {};
  const applySettings = (next) => {
    if (next && accountCtx?.setSettings) accountCtx.setSettings(next);
    renderStatusCard();
    syncDynamicSections();
    accountCtx?.onAccountChanged?.();
  };

  const statusCard = h('div', { class: 'auth-status-card' });
  const actionButtons = new Map();

  function formatJmCdnText(cdnVal, st) {
    if (cdnVal === 'main') return '主线路直连（不使用 CDN）';
    if (cdnVal) return `${cdnVal}（手动指定）`;
    return st?.imgHost ? `自动（当前：${st.imgHost}）` : '自动（服务器推荐图床）';
  }

  function renderStatusCard() {
    const s = getSettings();
    const loggedIn = isProviderLoggedIn(provider, s);
    for (const [spec, btn] of actionButtons.entries()) {
      if (spec.requireLoggedIn) btn.disabled = !loggedIn;
    }
    if (style.showStatusCard === false) {
      statusCard.hidden = true;
      return;
    }
    statusCard.hidden = false;
    const rows = [];

    if (summaryKey === 'eh') {
      const cookies = s.cookies || {};
      rows.push(h('p', {}, loggedIn
        ? `已登录：${s.username || '(Cookie 导入)'} · member_id ${cookies.ipb_member_id}`
        : (ui.status?.loggedOutHint || '未登录 EH 账号（未登录也可以浏览 E-Hentai 公开内容）')));
      if (ui.status?.statusTargets?.length) {
        rows.push(h('div', { class: 'status-row' },
          ...ui.status.statusTargets.map((t) => statusLine(t.label, liveStatus && liveStatus[t.value]))));
      }
      rows.push(h('p', { class: 'muted' }, `igneous：${cookies.igneous || '无'} · ipb_pass_hash：${cookies.ipb_pass_hash || '无'}`));
    } else if (summaryKey === 'jm') {
      const jm = s.jm || {};
      const keepInfo = jm.keepAlive || {};
      const keepText = jm.autoKeepAlive
        ? (keepInfo.lastMessage
          ? `自动保活：已开启（${keepInfo.lastMessage}）`
          : '自动保活：已开启（:10 测速选优并检活 / :40 检活 / 00:10 刷新线路）')
        : '自动保活：未开启';
      rows.push(h('p', {}, jm.loggedIn
        ? `已登录：${jm.username || '18comic 用户'}${jm.uid ? ` · UID ${jm.uid}` : ''}`
        : (ui.status?.loggedOutHint || '未登录 18comic 账号')));
      rows.push(h('div', { class: 'status-row' }, statusLine(ui.status?.statusTargets?.[0]?.label || '18comic 站点', liveStatus)));
      rows.push(h('p', { class: 'muted' }, `API 线路：${jm.apiDomain || 'www.cdnutc.club'}${keepInfo.bestApiMs ? ` (${keepInfo.bestApiMs} ms)` : ''}`));
      rows.push(h('p', { class: 'muted' }, `图片 CDN：${formatJmCdnText(jm.imgCdn || '', liveStatus)}${keepInfo.bestCdnMs ? ` (${keepInfo.bestCdnMs} ms)` : ''}`));
      rows.push(h('p', { class: 'muted' }, keepText));
      if (jm.autoKeepAlive && !jm.hasSavedPassword) {
        rows.push(h('p', { class: 'muted' }, '提示：请重新输入账号密码登录一次，以保存自动重登凭据'));
      }
    } else {
      const info = s[summaryKey] || {};
      if (!auth.supported) {
        rows.push(h('p', {}, ui.status?.loggedOutHint || '无需登录'));
      } else {
        rows.push(h('p', {}, info.loggedIn
          ? `已登录：${info.username || `${m.name || provider.id} 用户`}${info.userId ? ` · ID ${info.userId}` : ''}`
          : (ui.status?.loggedOutHint || `未登录 ${m.name || provider.id} 账号`)));
      }
      if (ui.status?.statusTargets?.length) {
        rows.push(h('div', { class: 'status-row' },
          ...ui.status.statusTargets.map((t) => statusLine(t.label, t.value === 'self' ? liveStatus : (liveStatus && liveStatus[t.value])))));
      }
      if (info.apiKey !== undefined) {
        rows.push(h('p', { class: 'muted' }, `API Key：${info.apiKey || '无'}`));
      }
      if (liveStatus?.message) {
        rows.push(h('p', { class: 'muted' }, liveStatus.message));
      }
    }
    statusCard.replaceChildren(...rows);
  }

  const loginMsg = h('p', { role: 'status' });
  const dynamicSyncers = [];
  const syncDynamicSections = () => {
    for (const fn of dynamicSyncers) fn();
  };

  async function runAction(spec, btn) {
    if (spec.behavior === 'web_login') {
      if (!desktopWebLogin) return;
      btn.disabled = true;
      try {
        const saved = await api('/admin/settings', { withSite: false });
        if (appAuthed) window.ipc.postMessage(`${spec.endpoint || 'open-web-login'}:${saved.proxy}`);
      } catch (e) {
        toast('无法打开 Web 登录：' + e.message);
      } finally {
        btn.disabled = false;
      }
      return;
    }

    if (spec.confirmMessage) {
      const ok = await m3Confirm(spec.confirmMessage, {
        title: spec.confirmTitle || spec.label,
        confirmText: spec.confirmText || '确定',
        danger: Boolean(spec.danger),
      });
      if (!ok) return;
    }

    const origText = btn.textContent;
    btn.disabled = true;
    if (spec.busyLabel) btn.textContent = spec.busyLabel;
    try {
      const method = (spec.method || 'POST').toUpperCase();
      const opts = method === 'GET' ? { withSite: false } : { method, body: {}, withSite: false };
      const r = await api(spec.endpoint, opts);
      if (spec.behavior === 'status') {
        liveStatus = r;
        renderStatusCard();
      } else if (spec.behavior === 'refresh_ex') {
        liveStatus = null;
        if (r.settings) applySettings(r.settings);
        toast(r.ex?.ok ? '已获取 ExHentai 权限 (igneous)' : 'ExHentai：' + (r.ex?.reason || '无权限'));
      } else if (spec.behavior === 'logout') {
        liveStatus = null;
        loginMsg.textContent = '';
        loginMsg.className = '';
        if (r.settings) applySettings(r.settings);
        toast(spec.successToast || '已退出账号');
      } else if (spec.behavior === 'refresh_lines') {
        const s = getSettings();
        s[summaryKey] = { ...(s[summaryKey] || {}), apiLines: r.apiLines, imgCdns: r.imgCdns };
        applySettings(s);
        if (r.refreshed) toast(`已获取 ${(r.apiLines || []).length} 条 API 线路`);
        else toast(r.error ? `已保留内置线路（${r.error}）` : '已使用当前线路列表');
      } else if (spec.behavior === 'tcping') {
        liveStatus = { ok: Boolean(r.ok) };
        if (r.settings) applySettings(r.settings);
        else renderStatusCard();
        const apiText = r.bestApi ? `${r.bestApi} (${r.bestApiMs}ms)` : '未切换';
        const cdnText = r.bestCdn ? `${r.bestCdn} (${r.bestCdnMs}ms)` : '未切换';
        toast(`测速完成 · API ${apiText} · CDN ${cdnText}${r.loginStatus ? ` · ${r.loginStatus}` : ''}`);
      } else {
        if (r?.settings) applySettings(r.settings);
        if (spec.successToast) toast(spec.successToast);
      }
    } catch (e) {
      toast((spec.behavior === 'status' ? '检测失败：' : '操作失败：') + e.message);
    } finally {
      btn.disabled = false;
      btn.textContent = origText;
      renderStatusCard();
    }
  }

  function buildActionButton(spec) {
    const cls = spec.primary ? 'primary' : spec.danger ? 'm3-danger-btn' : '';
    const btn = h('button', {
      type: 'button',
      class: cls || undefined,
      onclick: () => void runAction(spec, btn),
    }, spec.label);
    actionButtons.set(spec, btn);
    return btn;
  }

  const topActions = (ui.actions || []).length
    ? h('div', { class: 'row' }, ...(ui.actions || []).map(buildActionButton))
    : null;

  // Build login method forms
  const methods = Array.isArray(ui.loginMethods) ? ui.loginMethods : [];
  let loginSection = null;
  if (methods.length) {
    const methodForms = methods.map((lm, idx) => {
      const inputs = new Map();
      const fieldEls = (lm.fields || []).map((f) => {
        const fid = `auth_${provider.id}_${lm.id}_${f.name}`;
        const input = h('input', {
          id: fid,
          name: f.name,
          type: f.inputType || 'text',
          required: Boolean(f.required),
          placeholder: f.placeholder || undefined,
          autocomplete: f.autocomplete || undefined,
          spellcheck: f.spellcheck === false ? 'false' : undefined,
        });
        inputs.set(f.name, input);
        return h('label', { for: fid }, f.label, input);
      });

      const descText = (desktopWebLogin && lm.desktopDescription) ? lm.desktopDescription : lm.description;
      const descEl = (descText || lm.helpLink)
        ? h('p', { class: 'muted' },
          descText || '',
          lm.helpLink ? h('a', { href: lm.helpLink.href, target: '_blank', rel: 'noopener noreferrer' }, lm.helpLink.label) : null)
        : null;

      const submitBtn = h('button', { class: 'primary', type: 'submit' }, lm.submitLabel || '提交');
      const form = h('form', {
        class: 'form',
        id: `auth-panel-${provider.id}-${lm.id}`,
        role: style.layout === 'tabs' ? 'tabpanel' : undefined,
        hidden: style.layout === 'tabs' && idx !== 0,
      },
      ...fieldEls,
      descEl,
      h('div', { class: 'row' }, submitBtn));

      form.addEventListener('submit', async (ev) => {
        ev.preventDefault();
        submitBtn.disabled = true;
        loginMsg.textContent = '提交中…';
        loginMsg.className = '';
        const body = {};
        for (const [name, el] of inputs.entries()) body[name] = el.value.trim();
        try {
          const r = await api(lm.endpoint, { method: (lm.method || 'POST').toUpperCase(), body, withSite: false });
          for (const el of inputs.values()) {
            if (el.type === 'password' || lm.id === 'cookies') el.value = '';
          }
          liveStatus = summaryKey === 'eh' ? null : { ok: true };
          if (r.settings) applySettings(r.settings);
          else renderStatusCard();
          if (r.ex) {
            loginMsg.textContent = (lm.id === 'cookies' ? 'Cookie 已保存。' : '登录成功。')
              + (r.ex.ok ? '已获取 ExHentai 权限。' : 'ExHentai：' + (r.ex.reason || '无权限'));
          } else {
            loginMsg.textContent = '登录成功。';
          }
          toast(`${m.name || provider.id} 保存成功`);
        } catch (e) {
          loginMsg.textContent = '操作失败：' + e.message;
          loginMsg.className = 'error';
        } finally {
          submitBtn.disabled = false;
        }
      });
      return { lm, form };
    });

    if (style.layout === 'tabs' && methods.length > 1) {
      let activeIdx = 0;
      const tabs = methods.map((lm, idx) => h('button', {
        type: 'button',
        role: 'tab',
        id: `auth-tab-${provider.id}-${lm.id}`,
        'aria-selected': String(idx === 0),
        'aria-controls': `auth-panel-${provider.id}-${lm.id}`,
        tabindex: idx === 0 ? 0 : -1,
      }, lm.label));
      const selectTab = (nextIdx) => {
        const changed = nextIdx !== activeIdx;
        activeIdx = nextIdx;
        tabs.forEach((t, i) => {
          t.setAttribute('aria-selected', String(i === nextIdx));
          t.tabIndex = i === nextIdx ? 0 : -1;
        });
        methodForms.forEach(({ form }, i) => { form.hidden = i !== nextIdx; });
        if (changed) {
          window.fadeThroughTabPanel?.(methodForms[nextIdx].form);
          window.animateConnectedButtonGroup?.(tabs[nextIdx].closest('.tabs'), tabs[nextIdx]);
        }
      };
      tabs.forEach((t, i) => t.addEventListener('click', () => selectTab(i)));
      const tablist = h('div', { class: 'tabs', role: 'tablist', 'aria-label': '登录方式' }, ...tabs);
      window.wireTablist?.(tablist, tabs, selectTab);
      const desktopBtn = (desktopWebLogin && ui.desktopLoginAction) ? buildActionButton(ui.desktopLoginAction) : null;
      loginSection = h('div', { class: 'tab-group login-tab-group' },
        h('div', { class: 'tab-strip-bar login-controls' }, tablist, desktopBtn),
        h('div', { class: 'tab-surface login-tab-surface' }, ...methodForms.map((x) => x.form), loginMsg));
    } else {
      loginSection = h('div', {},
        ...methodForms.map(({ lm, form }) => h('div', {},
          h('h3', { class: 'panel-subhead' }, lm.label),
          form)),
        loginMsg);
    }
  }

  // Build extra provider-owned sections (e.g. JM API lines & CDN)
  const extraEls = (ui.extraSections || []).map((sec) => {
    const fieldControllers = [];
    const fieldNodes = [];

    for (const f of sec.fields || []) {
      const fid = `auth_extra_${provider.id}_${sec.id}_${f.name}`;
      if (f.inputType === 'select') {
        const sel = h('select', { id: fid, name: f.name });
        const customInput = f.allowCustom
          ? h('input', { id: `${fid}_custom`, placeholder: f.customPlaceholder || '', spellcheck: 'false' })
          : null;
        const customRow = customInput
          ? h('div', { hidden: true }, h('label', { for: `${fid}_custom` }, f.customLabel || `自定义 ${f.label}`, customInput))
          : null;

        const syncSelect = () => {
          const s = getSettings();
          const curVal = String(readDotPath(s, f.valueSource) ?? '');
          const staticOpts = (f.options || []).map((o) => ({ value: o.value, label: o.label }));
          const dynRaw = f.optionsSource ? readDotPath(s, f.optionsSource) : null;
          const dynOpts = Array.isArray(dynRaw)
            ? dynRaw.map((item) => ({
              value: item.domain ?? item.value ?? '',
              label: item.label && item.domain ? `${item.label} · ${item.domain}` : (item.label || item.domain || item.value || ''),
            }))
            : [];
          const allOpts = [...staticOpts, ...dynOpts];
          const optionNodes = allOpts.map((o) => h('option', { value: o.value }, o.label));
          if (f.allowCustom) optionNodes.push(h('option', { value: '__custom__' }, `${f.customLabel || '自定义'}…`));
          sel.replaceChildren(...optionNodes);

          const matched = allOpts.some((o) => o.value === curVal);
          if (matched) {
            sel.value = curVal;
            if (customInput) { customInput.value = curVal; customRow.hidden = true; }
          } else if (curVal && f.allowCustom) {
            sel.value = '__custom__';
            customInput.value = curVal;
            customRow.hidden = false;
          } else if (allOpts.length) {
            sel.value = allOpts[0].value;
            if (customInput) { customInput.value = ''; customRow.hidden = true; }
          }
        };
        if (customInput) {
          sel.addEventListener('change', () => {
            const isCust = sel.value === '__custom__';
            customRow.hidden = !isCust;
          });
        }
        syncSelect();
        dynamicSyncers.push(syncSelect);
        fieldControllers.push({
          name: f.name,
          value: () => (f.allowCustom && sel.value === '__custom__' ? customInput.value.trim() : sel.value),
        });
        fieldNodes.push(h('label', { for: fid }, f.label, sel));
        if (customRow) fieldNodes.push(customRow);
      } else if (f.inputType === 'checkbox') {
        const cb = h('input', { id: fid, type: 'checkbox' });
        const syncCb = () => {
          cb.checked = Boolean(readDotPath(getSettings(), f.valueSource));
        };
        syncCb();
        dynamicSyncers.push(syncCb);
        if (f.immediateSubmit) {
          cb.addEventListener('change', async () => {
            const nextVal = cb.checked;
            cb.disabled = true;
            try {
              const r = await api(sec.endpoint, {
                method: (sec.method || 'POST').toUpperCase(),
                body: { [f.name]: nextVal },
                withSite: false,
              });
              if (r.settings) applySettings(r.settings);
              toast(`${f.label}：已${nextVal ? '开启' : '关闭'}`);
            } catch (e) {
              cb.checked = !nextVal;
              toast('更新失败：' + e.message);
            } finally {
              cb.disabled = false;
            }
          });
        }
        fieldControllers.push({ name: f.name, value: () => cb.checked });
        fieldNodes.push(h('label', { class: 'checkbox-label' }, cb, f.label));
      } else {
        const inp = h('input', {
          id: fid, name: f.name, type: f.inputType || 'text',
          placeholder: f.placeholder || undefined,
          value: String(readDotPath(getSettings(), f.valueSource) ?? ''),
        });
        fieldControllers.push({ name: f.name, value: () => inp.value.trim() });
        fieldNodes.push(h('label', { for: fid }, f.label, inp));
      }
    }

    const saveBtn = h('button', { type: 'submit', class: 'primary' }, sec.submitLabel || '保存设置');
    const secActions = (sec.actions || []).map(buildActionButton);
    const secForm = h('form', { class: 'form' },
      ...fieldNodes,
      sec.description ? h('p', { class: 'muted' }, sec.description) : null,
      h('div', { class: 'row' }, saveBtn, ...secActions));

    secForm.addEventListener('submit', async (ev) => {
      ev.preventDefault();
      saveBtn.disabled = true;
      const body = {};
      for (const c of fieldControllers) body[c.name] = c.value();
      try {
        const r = await api(sec.endpoint, { method: (sec.method || 'POST').toUpperCase(), body, withSite: false });
        liveStatus = null;
        if (r.settings) applySettings(r.settings);
        else renderStatusCard();
        toast(`${sec.title} 已保存`);
      } catch (e) {
        toast('保存失败：' + e.message);
      } finally {
        saveBtn.disabled = false;
      }
    });

    return h('div', {},
      h('hr', { class: 'panel-divider' }),
      h('h3', { class: 'panel-subhead' }, sec.title),
      secForm);
  });

  const header = h('div', { class: 'auth-dialog-header' },
    h('div', { class: 'auth-dialog-title-wrap' },
      m.icon ? h('img', { class: 'auth-dialog-icon', src: m.favicon || m.icon, alt: '' }) : null,
      h('div', {},
        h('h2', {}, ui.title || `${m.name || provider.id} 账号设置`),
        ui.subtitle ? h('p', { class: 'auth-dialog-sub' }, ui.subtitle) : null)),
    h('button', { type: 'button', class: 'm3-text-btn auth-close-btn', 'aria-label': '关闭', onclick: close }, '✕'));

  const bodyNodes = [header, statusCard, topActions];
  if (ui.emptyNotice) {
    bodyNodes.push(h('p', { class: `provider-badge ${badgeStyleClass}`, style: { display: 'inline-block', margin: '8px 0 4px' } }, auth.supported ? '账号认证' : '无需账号'));
    bodyNodes.push(h('p', { class: 'muted' }, ui.emptyNotice));
  }
  if (loginSection) {
    bodyNodes.push(h('hr', { class: 'panel-divider' }), loginSection);
  }
  bodyNodes.push(...extraEls);
  bodyNodes.push(h('div', { class: 'm3-dialog-actions' },
    h('button', { type: 'button', class: 'm3-text-btn', onclick: close }, '关闭')));

  renderStatusCard();
  dialog.addEventListener('cancel', (ev) => { ev.preventDefault(); close(); });
  dialog.append(...bodyNodes.filter(Boolean));
  document.body.append(dialog);
  dialog.showModal();
  return { dialog, close, refresh: () => { renderStatusCard(); syncDynamicSections(); } };
}

function providerManagementPanel(onProvidersChanged, accountCtx) {
  const list = h('div', { class: 'provider-mgmt-list' });
  const status = h('p', { class: 'muted', role: 'status' });
  const healthBtn = h('button', { type: 'button', onclick: () => void checkHealth() }, '检测连接');
  const saveWeightsBtn = h('button', { type: 'button', class: 'primary', onclick: () => void saveWeights() }, '保存权重');
  const healthMap = new Map();
  const weightInputs = new Map();
  let draggingId = null;

  async function persistOrder(orderIds) {
    try {
      window.ProviderRegistry?.reorder?.(orderIds);
      render();
      onProvidersChanged?.();
      await api('/providers/order', { method: 'POST', body: { order: orderIds }, withSite: false });
      const data = await api('/providers?all=1', { withSite: false });
      window.ProviderRegistry?.hydrate(data);
      render();
      onProvidersChanged?.();
      toast('展示顺序已保存');
    } catch (e) {
      status.textContent = e.message;
      toast('排序保存失败：' + e.message);
      await refreshProviders();
    }
  }

  function render() {
    const providers = window.ProviderRegistry?.all() || [];
    const currentSettings = accountCtx?.getSettings?.() || {};
    weightInputs.clear();
    list.replaceChildren(...providers.map((p) => {
      const m = p.metadata || {};
      const cap = p.capabilities || {};
      const health = healthMap.get(p.id);
      const badgeText = !p.enabled ? '已停用'
        : health ? (health.ok ? `正常${health.latencyMs != null ? ` (${health.latencyMs}ms)` : ''}` : (health.message || '离线'))
          : '未检测';
      const badgeClass = !p.enabled ? 'provider-badge is-disabled'
        : health ? (health.ok ? 'provider-badge is-ok' : 'provider-badge is-err')
          : 'provider-badge';

      const loggedIn = isProviderLoggedIn(p, currentSettings);
      const authBadge = cap.auth?.supported
        ? h('span', { class: `provider-badge ${loggedIn ? 'is-ok' : ''}` }, loggedIn ? '已登录' : '未登录')
        : h('span', { class: 'provider-badge' }, '无需账号');

      const toggle = h('input', {
        type: 'checkbox',
        checked: p.enabled !== false,
        'aria-label': `启用 ${m.name || p.id}`,
      });
      toggle.addEventListener('change', async () => {
        toggle.disabled = true;
        try {
          await api(`/providers/${encodeURIComponent(p.id)}/toggle`, {
            method: 'POST',
            body: { enabled: toggle.checked },
            withSite: false,
          });
          await refreshProviders();
          toast(`${m.name || p.id} 已${toggle.checked ? '启用' : '停用'}`);
        } catch (e) {
          toggle.checked = !toggle.checked;
          toast(e.message);
        } finally {
          toggle.disabled = false;
        }
      });

      const weightInput = h('input', {
        type: 'number',
        min: 0,
        max: 10,
        step: 0.1,
        value: String(Number(p.searchWeight ?? 1.0).toFixed(1)),
        class: 'provider-weight-input',
        'aria-label': `${m.name || p.id} 搜索权重`,
      });
      weightInputs.set(p.id, weightInput);

      const accountBtn = h('button', {
        type: 'button',
        class: 'provider-account-btn',
        onclick: () => openProviderAccountDialog(p, {
          ...accountCtx,
          onAccountChanged: () => {
            accountCtx?.onAccountChanged?.();
            render();
          },
        }),
      },
      h('span', { class: 'm3-icon', 'aria-hidden': 'true', style: { '--icon-url': 'url(icons/badge.svg)' } }),
      h('span', {}, '设置账号'));

      const capPills = [
        cap.search?.multiTag && '多标签',
        cap.community?.comments && '评论',
        cap.reader?.chapters && '多章节',
        cap.network?.supportsNodes && '分流节点',
        cap.favorites?.localOnly ? '本地收藏' : cap.favorites?.cloudSync ? '云端收藏' : null,
      ].filter(Boolean);

      const dragHandle = h('span', {
        class: 'provider-drag-handle',
        title: '拖动调整顺序',
        'aria-label': '拖动调整顺序',
      }, '⋮⋮');

      const row = h('div', {
        class: 'provider-mgmt-row',
        draggable: 'true',
        'data-provider-id': p.id,
      },
      h('div', { class: 'provider-mgmt-info' },
        dragHandle,
        m.icon ? h('img', { class: 'provider-mgmt-icon', src: m.favicon || m.icon, alt: '', width: 22, height: 22 }) : null,
        h('div', { class: 'provider-mgmt-text' },
          h('div', { class: 'provider-mgmt-head' },
            h('strong', { 'data-no-i18n': 'true' }, m.name || p.id),
            h('span', { class: 'muted', 'data-no-i18n': 'true' }, `(${m.shortName || p.id})`),
            h('span', { class: badgeClass }, badgeText),
            authBadge),
          h('div', { class: 'provider-cap-pills' },
            ...capPills.map((text) => h('span', { class: 'provider-cap-pill' }, text))))),
      h('div', { class: 'provider-mgmt-controls' },
        accountBtn,
        h('label', { class: 'provider-weight-label' }, h('span', {}, '搜索权重'), weightInput),
        h('label', { class: 'checkbox-label' }, toggle, h('span', {}, '启用'))));

      row.addEventListener('dragstart', (ev) => {
        if (ev.target && ['INPUT', 'BUTTON', 'SELECT', 'TEXTAREA'].includes(ev.target.tagName)) {
          ev.preventDefault();
          return;
        }
        draggingId = p.id;
        row.classList.add('is-dragging');
        ev.dataTransfer.effectAllowed = 'move';
        ev.dataTransfer.setData('text/plain', p.id);
      });
      row.addEventListener('dragover', (ev) => {
        if (!draggingId || draggingId === p.id) return;
        ev.preventDefault();
        ev.dataTransfer.dropEffect = 'move';
        row.classList.add('is-drag-over');
      });
      row.addEventListener('dragleave', () => {
        row.classList.remove('is-drag-over');
      });
      row.addEventListener('drop', (ev) => {
        ev.preventDefault();
        row.classList.remove('is-drag-over');
        const sourceId = draggingId || ev.dataTransfer.getData('text/plain');
        if (!sourceId || sourceId === p.id) return;
        const ids = (window.ProviderRegistry?.all() || []).map((item) => item.id);
        const fromIdx = ids.indexOf(sourceId);
        const toIdx = ids.indexOf(p.id);
        if (fromIdx < 0 || toIdx < 0) return;
        ids.splice(fromIdx, 1);
        ids.splice(toIdx, 0, sourceId);
        void persistOrder(ids);
      });
      row.addEventListener('dragend', () => {
        draggingId = null;
        list.querySelectorAll('.provider-mgmt-row').forEach((el) => {
          el.classList.remove('is-dragging', 'is-drag-over');
        });
      });

      return row;
    }));
  }

  async function refreshProviders() {
    try {
      const data = await api('/providers?all=1', { withSite: false });
      window.ProviderRegistry?.hydrate(data);
      render();
      onProvidersChanged?.();
    } catch (e) {
      status.textContent = e.message;
    }
  }

  async function checkHealth() {
    healthBtn.disabled = true;
    status.textContent = '正在检测各站点连接…';
    try {
      const data = await api('/providers/health', { withSite: false });
      healthMap.clear();
      for (const item of data.providers || []) healthMap.set(item.providerId, item);
      render();
      status.textContent = '站点连接检测完成';
    } catch (e) {
      status.textContent = e.message;
    } finally {
      healthBtn.disabled = false;
    }
  }

  async function saveWeights() {
    saveWeightsBtn.disabled = true;
    const weights = {};
    for (const [id, input] of weightInputs.entries()) {
      const v = Number(input.value);
      if (!Number.isFinite(v) || v < 0 || v > 10) {
        status.textContent = '搜索权重需在 0.0 至 10.0 之间';
        saveWeightsBtn.disabled = false;
        return;
      }
      weights[id] = v;
    }
    try {
      await api('/providers/weights', { method: 'POST', body: { weights }, withSite: false });
      await refreshProviders();
      status.textContent = '搜索权重已保存';
      toast('搜索权重已保存');
    } catch (e) {
      status.textContent = e.message;
    } finally {
      saveWeightsBtn.disabled = false;
    }
  }

  render();
  void refreshProviders();
  return h('section', { class: 'panel', id: 'providersSettings' },
    h('h2', {}, '来源站点管理'),
    h('p', { class: 'muted' }, '控制已注册来源站点的启用状态、查看能力声明与实时连接状态，拖拽卡片可调整主页右上角排序，并可独立配置各站点账号。'),
    list,
    status,
    h('div', { class: 'row' }, saveWeightsBtn, healthBtn));
}

function userManagementPanel() {
  const list = h('ul', { class: 'history-list user-list', 'aria-label': '普通用户' });
  const status = h('p', { class: 'muted', role: 'status' });
  const add = h('button', { class: 'primary', type: 'button', onclick: () => showEditor() }, '添加账号');

  function buildSiteCheckboxes(initialSites) {
    const options = sitePermissionOptions();
    const selected = new Set(Array.isArray(initialSites) && initialSites.length
      ? initialSites
      : options.map(([id]) => id));
    const boxes = [];
    const group = h('fieldset', { class: 'user-sites-fieldset' },
      h('legend', {}, '可见分组'),
      h('div', { class: 'user-sites-grid' },
        ...options.map(([id, shortLabel, fullName]) => {
          const input = h('input', { type: 'checkbox', value: id, checked: selected.has(id) });
          boxes.push(input);
          return h('label', { class: 'checkbox-label user-site-option' },
            input,
            h('span', { 'data-no-i18n': 'true' }, `${shortLabel} (${fullName})`));
        })));
    return {
      element: group,
      values: () => boxes.filter((b) => b.checked).map((b) => b.value),
    };
  }

  function buildFeaturePermissions(initialLib = true, initialProfile = true) {
    const libBox = h('input', { type: 'checkbox', checked: initialLib !== false });
    const profBox = h('input', { type: 'checkbox', checked: initialProfile !== false });
    const group = h('fieldset', { class: 'user-sites-fieldset' },
      h('legend', {}, '2.0 功能权限'),
      h('div', { class: 'user-sites-grid' },
        h('label', { class: 'checkbox-label user-site-option' },
          libBox,
          h('span', {}, '动态资料库（统一发现、跨站搜索与词库）')),
        h('label', { class: 'checkbox-label user-site-option' },
          profBox,
          h('span', {}, '独立用户画像（创建并学习个人偏好画像）'))));
    return {
      element: group,
      values: () => ({
        dynamicLibrary: libBox.checked,
        dynamicProfile: profBox.checked,
      }),
    };
  }

  async function load() {
    try {
      const users = await api('/admin/users', { withSite: false });
      const options = sitePermissionOptions();
      list.replaceChildren(...users.map(user => {
        const sites = Array.isArray(user.sites) && user.sites.length
          ? user.sites
          : options.map(([id]) => id);
        const badges = h('div', { class: 'user-site-badges', 'aria-label': '可见分组' },
          ...options
            .filter(([id]) => sites.includes(id))
            .map(([, shortLabel]) => h('span', { class: 'user-site-badge', 'data-no-i18n': 'true' }, shortLabel)),
          user.dynamicLibrary !== false
            ? h('span', { class: 'user-site-badge' }, '动态资料库')
            : null,
          user.dynamicProfile !== false
            ? h('span', { class: 'user-site-badge' }, '独立画像')
            : null);
        return h('li', { class: 'history-item' },
          h('div', { class: 'user-meta' },
            h('strong', { class: 'user-remark', 'data-no-i18n': 'true' }, user.remark),
            badges),
          h('div', { class: 'user-actions' },
            h('button', { type: 'button', onclick: () => showRename(user) }, '更改名称'),
            h('button', { type: 'button', onclick: () => showPermissions(user) }, '权限设置'),
            h('button', { type: 'button', onclick: () => showEditor(user) }, '更改密码'),
            h('button', { type: 'button', onclick: () => remove(user, false) }, '删除记录'),
            h('button', { type: 'button', class: 'm3-danger-btn', onclick: () => remove(user, true) }, '删除账号')));
      }));
      status.textContent = users.length ? '' : '暂无普通用户';
    } catch (error) {
      status.textContent = error.message;
    }
  }

  function showRename(user) {
    const title = '更改名称';
    const nameInput = h('input', {
      id: 'renameAccountInput',
      type: 'text',
      value: user.remark || '',
      required: true,
      maxlength: 80,
      autocomplete: 'off',
    });
    const submit = h('button', { class: 'primary', type: 'submit' }, '保存');
    const error = h('p', { class: 'error', role: 'alert' });
    const dialog = h('dialog', { class: 'panel m3-dialog user-editor', 'aria-label': title });
    const close = () => {
      if (!dialog.open) return;
      dialog.close();
      if (window.AppMotion?.full()) setTimeout(() => dialog.remove(), 260);
      else dialog.remove();
    };
    const form = h('form', { class: 'form' },
      h('h2', {}, title),
      h('label', { for: 'renameAccountInput' }, '用户名', nameInput),
      error,
      h('div', { class: 'm3-dialog-actions' },
        h('button', { type: 'button', class: 'm3-text-btn', onclick: close }, '取消'), submit));
    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      submit.disabled = true;
      error.textContent = '';
      try {
        await api(`/admin/users/${user.id}/rename`, {
          method: 'POST',
          body: { username: nameInput.value.trim() },
          withSite: false,
        });
        close();
        toast('用户名已修改');
        await load();
      } catch (e) { error.textContent = e.message; }
      finally { submit.disabled = false; }
    });
    dialog.addEventListener('cancel', event => { event.preventDefault(); close(); });
    dialog.append(form);
    document.body.append(dialog);
    dialog.showModal();
    nameInput.focus();
    nameInput.select();
  }

  function showPermissions(user) {
    const title = '权限设置';
    const sitePicker = buildSiteCheckboxes(user.sites);
    const featurePicker = buildFeaturePermissions(user.dynamicLibrary, user.dynamicProfile);
    const submit = h('button', { class: 'primary', type: 'submit' }, '保存');
    const error = h('p', { class: 'error', role: 'alert' });
    const dialog = h('dialog', { class: 'panel m3-dialog user-editor', 'aria-label': title });
    const close = () => {
      if (!dialog.open) return;
      dialog.close();
      if (window.AppMotion?.full()) setTimeout(() => dialog.remove(), 260);
      else dialog.remove();
    };
    const form = h('form', { class: 'form' },
      h('h2', {}, title),
      h('p', { class: 'm3-dialog-body', 'data-no-i18n': 'true' }, user.remark),
      sitePicker.element,
      featurePicker.element,
      error,
      h('div', { class: 'm3-dialog-actions' },
        h('button', { type: 'button', class: 'm3-text-btn', onclick: close }, '取消'), submit));
    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      const sites = sitePicker.values();
      if (!sites.length) {
        error.textContent = '请至少选择一个可见分组';
        return;
      }
      submit.disabled = true;
      error.textContent = '';
      try {
        const feat = featurePicker.values();
        await api(`/admin/users/${user.id}/permissions`, {
          method: 'POST',
          body: { sites, dynamicLibrary: feat.dynamicLibrary, dynamicProfile: feat.dynamicProfile },
          withSite: false,
        });
        close();
        toast('权限已更新');
        await load();
      } catch (e) { error.textContent = e.message; }
      finally { submit.disabled = false; }
    });
    dialog.addEventListener('cancel', event => { event.preventDefault(); close(); });
    dialog.append(form);
    document.body.append(dialog);
    dialog.showModal();
  }

  function showEditor(user) {
    const title = user ? '更改密码' : '添加账号';
    const remark = h('input', { id: 'accountRemark', required: true, maxlength: 80, autocomplete: 'off' });
    const password = h('input', { id: 'accountPassword', type: 'password', required: true,
      minlength: 6, maxlength: 128, autocomplete: 'new-password' });
    const sitePicker = user ? null : buildSiteCheckboxes(null);
    const featurePicker = user ? null : buildFeaturePermissions(true, true);
    const submit = h('button', { class: 'primary', type: 'submit' }, '保存');
    const error = h('p', { class: 'error', role: 'alert' });
    const dialog = h('dialog', { class: 'panel m3-dialog user-editor', 'aria-label': title });
    const close = () => {
      if (!dialog.open) return;
      dialog.close();
      if (window.AppMotion?.full()) setTimeout(() => dialog.remove(), 260);
      else dialog.remove();
    };
    const form = h('form', { class: 'form' },
      h('h2', {}, title),
      user ? h('p', { class: 'm3-dialog-body', 'data-no-i18n': 'true' }, user.remark) : h('label', { for: 'accountRemark' }, '用户名', remark),
      h('label', { for: 'accountPassword' }, user ? '新密码' : '密码', password),
      sitePicker?.element,
      featurePicker?.element,
      error,
      h('div', { class: 'm3-dialog-actions' },
        h('button', { type: 'button', class: 'm3-text-btn', onclick: close }, '取消'), submit));
    form.addEventListener('submit', async (event) => {
      event.preventDefault();
      const sites = sitePicker ? sitePicker.values() : null;
      if (sites && !sites.length) {
        error.textContent = '请至少选择一个可见分组';
        return;
      }
      submit.disabled = true;
      error.textContent = '';
      try {
        const path = user ? `/admin/users/${user.id}/password` : '/admin/users';
        const feat = featurePicker ? featurePicker.values() : null;
        const body = user
          ? { password: password.value }
          : {
            remark: remark.value.trim(),
            password: password.value,
            sites,
            dynamicLibrary: feat?.dynamicLibrary !== false,
            dynamicProfile: feat?.dynamicProfile !== false,
          };
        await api(path, { method: 'POST', body, withSite: false });
        password.value = '';
        close();
        toast(user ? '密码已更改' : '账号已添加');
        await load();
      } catch (e) { error.textContent = e.message; }
      finally { submit.disabled = false; }
    });
    dialog.addEventListener('cancel', event => { event.preventDefault(); close(); });
    dialog.append(form);
    document.body.append(dialog);
    dialog.showModal();
    (user ? password : remark).focus();
  }

  async function remove(user, account) {
    const title = account ? '删除账号' : '删除记录';
    const message = account
      ? `删除「${user.remark}」的账号、历史和收藏？当前登录会话也会退出。`
      : `清除「${user.remark}」的阅读历史和搜索历史？`;
    if (!await m3Confirm(message, { title, confirmText: '删除', danger: true })) return;
    try {
      await api(`/admin/users/${user.id}/${account ? 'delete' : 'clear-history'}`, {
        method: 'POST', body: {}, withSite: false,
      });
      toast(account ? '账号已删除' : '记录已删除');
      await load();
    } catch (error) { toast(error.message); }
  }

  void load();
  return h('section', { class: 'panel', id: 'userManagementSettings' },
    h('h2', {}, '用户管理'),
    h('div', { class: 'row user-management-bar' }, add), list, status);
}

function accountPasswordPanel(admin, currentUsername = '') {
  const nameInput = h('input', {
    id: admin ? 'adminUsernameInput' : 'userUsernameInput',
    type: 'text',
    value: currentUsername || (admin ? 'admin' : ''),
    required: true,
    maxlength: 80,
    autocomplete: 'username',
  });
  const saveName = h('button', { class: 'primary', type: 'submit' }, '保存用户名');
  const nameForm = h('form', { class: 'form' },
    h('label', { for: nameInput.id }, admin ? '管理员用户名' : '用户名', nameInput),
    h('div', { class: 'row' }, saveName));
  nameForm.addEventListener('submit', async (event) => {
    event.preventDefault();
    saveName.disabled = true;
    try {
      const res = await api(admin ? '/admin/username' : '/session/username', {
        method: 'POST',
        body: { username: nameInput.value.trim() },
        withSite: false,
      });
      const updated = res.username || nameInput.value.trim();
      nameInput.value = updated;
      appUsername = updated;
      toast('用户名已修改');
    } catch (error) { toast(error.message); }
    finally { saveName.disabled = false; }
  });
  const userForm = [nameForm, h('hr', { class: 'panel-divider' })];

  const current = h('input', { id: 'curPw', type: 'password', autocomplete: 'current-password', required: true });
  const next = h('input', { id: 'newPw', type: 'password', autocomplete: 'new-password', required: true,
    ...(admin ? passcodeAttributes : { minlength: 6, maxlength: 128 }) });
  const submit = h('button', { class: 'primary', type: 'submit' }, '修改密码');
  const form = h('form', { class: 'form' },
    h('label', { for: 'curPw' }, '当前密码', current),
    h('label', { for: 'newPw' }, admin ? '新密码（6 位数字）' : '新密码', next),
    h('div', { class: 'row' }, submit, h('button', { type: 'button', onclick: async () => {
      if (!await m3Confirm('确定退出当前账号？', { title: '退出登录', confirmText: '退出' })) return;
      try {
        await api('/session/logout', { method: 'POST', body: {}, withSite: false });
        showGate();
      } catch (error) { toast(error.message); }
    } }, '退出登录')));
  form.addEventListener('submit', async event => {
    event.preventDefault();
    submit.disabled = true;
    try {
      await api(admin ? '/admin/password' : '/session/password', {
        method: 'POST', body: { current: current.value, next: next.value }, withSite: false,
      });
      current.value = next.value = '';
      toast('密码已修改');
    } catch (error) { toast(error.message); }
    finally { submit.disabled = false; }
  });
  return h('section', { class: 'panel', id: admin ? 'passwordSettings' : undefined }, h('h2', {}, '修改密码'), ...userForm, form);
}

function createChevronSvg() {
  const ns = 'http://www.w3.org/2000/svg';
  const svg = document.createElementNS(ns, 'svg');
  svg.setAttribute('viewBox', '0 0 24 24');
  svg.setAttribute('width', '20');
  svg.setAttribute('height', '20');
  svg.setAttribute('fill', 'none');
  svg.setAttribute('stroke', 'currentColor');
  svg.setAttribute('stroke-width', '2');
  svg.setAttribute('stroke-linecap', 'round');
  svg.setAttribute('stroke-linejoin', 'round');
  svg.setAttribute('aria-hidden', 'true');
  const path = document.createElementNS(ns, 'path');
  path.setAttribute('d', 'M6 9l6 6 6-6');
  svg.append(path);
  return svg;
}

function enhanceAdminCollapsibleCards(container, opts = {}) {
  const panels = [...container.querySelectorAll(':scope > section.panel')];
  if (!panels.length) return { expandById() {}, expandAll() {} };

  const defaultCollapsed = opts.defaultCollapsed !== false;
  const icons = opts.icons || {};
  const controllers = [];

  const toggleAllBtn = h('button', { type: 'button', class: 'm3-text-btn admin-collapse-all' }, '全部折叠');
  if (opts.toolbarSlot) {
    opts.toolbarSlot.append(toggleAllBtn);
  } else {
    const toolbar = h('div', { class: 'admin-toolbar' },
      opts.title ? h('h2', { class: 'admin-category-heading' }, opts.title) : null,
      toggleAllBtn);
    container.insertBefore(toolbar, panels[0]);
  }

  function syncToggleAllLabel() {
    const allCollapsed = controllers.every((c) => c.isCollapsed());
    toggleAllBtn.textContent = allCollapsed ? '全部展开' : '全部折叠';
  }

  panels.forEach((panel, index) => {
    const heading = panel.querySelector(':scope > h2');
    if (!heading) return;
    const key = panel.id || `admin-card-${index}`;
    const bodyId = `admin-card-body-${key}`;
    const siblings = [...panel.childNodes].filter((node) => node !== heading);
    const iconName = icons[panel.id] || panel.dataset.icon;
    const titleGroup = h('span', { class: 'admin-card-title-group' },
      iconName ? h('span', {
        class: 'admin-item-icon',
        style: `--item-icon: url('icons/${iconName}.svg')`,
        'aria-hidden': 'true',
      }) : null,
      heading);

    const toggle = h('button', {
      type: 'button',
      class: 'admin-card-toggle',
      'aria-expanded': 'true',
      'aria-controls': bodyId,
    }, titleGroup, h('span', { class: 'admin-card-chevron', 'aria-hidden': 'true' }, createChevronSvg()));

    const inner = h('div', { class: 'admin-card-inner' }, ...siblings);
    const body = h('div', { class: 'admin-card-body', id: bodyId }, inner);

    panel.classList.add('admin-card');
    panel.replaceChildren(toggle, body);

    let animTimer = null;
    const clearAnimating = () => {
      if (animTimer) {
        clearTimeout(animTimer);
        animTimer = null;
      }
      panel.classList.remove('is-animating');
    };

    body.addEventListener('transitionend', (event) => {
      if (event.target === body && event.propertyName === 'grid-template-rows') {
        clearAnimating();
      }
    });

    const setCollapsed = (collapsed, { animate = true } = {}) => {
      const currentlyCollapsed = panel.classList.contains('is-collapsed');
      if (collapsed === currentlyCollapsed && animate) return;
      if (animate && window.AppMotion?.full?.() !== false && document.documentElement.dataset.motion !== 'reduced') {
        if (animTimer) clearTimeout(animTimer);
        panel.classList.add('is-animating');
        animTimer = setTimeout(clearAnimating, 420);
      } else {
        clearAnimating();
      }
      panel.classList.toggle('is-collapsed', collapsed);
      toggle.setAttribute('aria-expanded', String(!collapsed));
      body.inert = collapsed;
      syncToggleAllLabel();
    };

    setCollapsed(defaultCollapsed, { animate: false });

    toggle.addEventListener('click', () => {
      setCollapsed(!panel.classList.contains('is-collapsed'));
    });

    controllers.push({
      id: panel.id,
      isCollapsed: () => panel.classList.contains('is-collapsed'),
      setCollapsed,
    });
  });

  toggleAllBtn.addEventListener('click', () => {
    const nextCollapsed = !controllers.every((c) => c.isCollapsed());
    controllers.forEach((c) => c.setCollapsed(nextCollapsed));
    syncToggleAllLabel();
  });

  syncToggleAllLabel();

  return {
    expandById(id) {
      const target = controllers.find((c) => c.id === id);
      if (target && target.isCollapsed()) {
        target.setCollapsed(false, { animate: false });
      }
    },
    expandAll() {
      controllers.forEach((c) => c.setCollapsed(false, { animate: false }));
      syncToggleAllLabel();
    },
  };
}

function viewUserAccount() {
  const panels = [
    appearanceSettingsPanel(),
    languageSettingsPanel(),
  ];
  if (appPermissions?.dynamicProfile && typeof userProfileCalibrationPanel === 'function') {
    panels.push(userProfileCalibrationPanel());
  }
  if (appPermissions?.dynamicProfile && typeof personalPreferencesPanel === 'function') {
    panels.push(personalPreferencesPanel());
  }
  panels.push(accountPasswordPanel(false, appUsername));
  $main.replaceChildren(...panels);
}
