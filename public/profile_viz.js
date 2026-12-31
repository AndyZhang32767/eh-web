'use strict';

/**
 * Interactive Dynamic Visual Preference Profile Map («设置 -> 偏好推荐 -> 视觉偏好画像»).
 *
 * Pure HTML5 Canvas 2D renderer — zero third-party charting libraries, Material 3 theme-aware,
 * HiDPI sharp, desktop pan/zoom + mobile touch/pinch, collision-avoiding Tag callout layout,
 * causal historical timeline playback, detail inspector, and Tag distribution cross-highlighting.
 */
function visualProfileMapPanel() {
  const root = h('section', { class: 'panel profile-viz-panel', id: 'visualProfileMap' });
  const headerDesc = h('p', { class: 'muted' },
    '基于 DINOv2 384 维真实视觉向量经 PCA 投影至二维空间；正向与负向样本共享同一坐标基准，实际推荐仍使用高维多中心画像。');

  const controlsBar = h('div', { class: 'profile-viz-controls' });
  const toggles = {
    keyPoints: true,
    clusterTags: true,
    direction: true,
    trajectory: true,
  };

  const mkToggleChip = (key, label) => {
    const btn = h('button', {
      type: 'button',
      class: 'm3-filter-chip',
      'aria-pressed': String(toggles[key]),
      onclick() {
        toggles[key] = !toggles[key];
        btn.setAttribute('aria-pressed', String(toggles[key]));
        renderCanvas();
      },
    }, label);
    return btn;
  };

  const importHistoryBtn = h('button', { type: 'button', class: 'primary', onclick: () => void startHistoryImport() }, '从阅读历史生成向量');
  const repairTagsBtn = h('button', { type: 'button', onclick: () => void triggerRepairTags() }, '修复标签数据');
  const rebuildProfileBtn = h('button', { type: 'button', onclick: () => void triggerRebuildProfile() }, '重建用户画像');
  const resetViewBtn = h('button', { type: 'button', onclick: () => resetViewport() }, '重置视角');
  const refitBtn = h('button', { type: 'button', onclick: () => void fetchViz(true, true) }, 'Procrustes 对齐重投影');
  const refreshBtn = h('button', { type: 'button', onclick: () => void fetchViz(false, true) }, '刷新画像图');
  const pcaBanner = h('div', { class: 'profile-viz-pca-banner muted' });

  controlsBar.append(
    mkToggleChip('keyPoints', '关键影响点'),
    mkToggleChip('clusterTags', '聚类 Tag'),
    mkToggleChip('direction', '运动方向'),
    mkToggleChip('trajectory', '历史轨迹'),
    h('span', { class: 'profile-viz-spacer' }),
    importHistoryBtn,
    repairTagsBtn,
    refreshBtn,
    rebuildProfileBtn,
    refitBtn,
    resetViewBtn);

  // Live background history backfill progress panel (Section 8 & 10)
  const importBadge = h('span', { class: 'user-site-badge' }, '空闲');
  const importStageEl = h('span', { class: 'muted' }, '');
  const importTimingEl = h('span', { class: 'muted profile-viz-time-label', 'data-no-i18n': 'true' }, '');
  const importBarFill = h('div', { class: 'history-import-bar-fill' });
  const importBarTrack = h('div', { class: 'history-import-bar-track' }, importBarFill);
  const importMetricsGrid = h('div', { class: 'history-import-stats' });
  const pauseImportBtn = h('button', { type: 'button', onclick: () => void controlHistoryImport('pause') }, '暂停');
  const resumeImportBtn = h('button', { type: 'button', class: 'primary', onclick: () => void controlHistoryImport('resume') }, '继续');
  const cancelImportBtn = h('button', { type: 'button', class: 'm3-danger-btn', onclick: () => void controlHistoryImport('cancel') }, '取消');
  const retryImportBtn = h('button', { type: 'button', onclick: () => void controlHistoryImport('retry-failed') }, '重试失败记录');
  const importErrorEl = h('p', { class: 'muted history-import-err', hidden: true });
  const importPanel = h('div', { class: 'history-import-panel', hidden: true },
    h('div', { class: 'history-import-head' },
      h('div', { class: 'row', style: { gap: '8px', alignItems: 'center' } },
        h('strong', {}, '历史向量回填任务'),
        importBadge,
        importStageEl),
      importTimingEl),
    importBarTrack,
    importMetricsGrid,
    importErrorEl,
    h('div', { class: 'row history-import-actions' },
      pauseImportBtn,
      resumeImportBtn,
      cancelImportBtn,
      retryImportBtn));

  const legendBar = h('div', { class: 'profile-viz-legend', 'aria-label': '图例' },
    h('span', { class: 'viz-leg' }, h('i', { class: 'viz-dot viz-pos' }), '正向样本'),
    h('span', { class: 'viz-leg' }, h('i', { class: 'viz-dot viz-neg' }), '负向样本'),
    h('span', { class: 'viz-leg' }, h('i', { class: 'viz-dot viz-neu' }), '中性样本'),
    h('span', { class: 'viz-leg' }, h('i', { class: 'viz-dot viz-cluster' }), '长期中心'),
    h('span', { class: 'viz-leg' }, h('i', { class: 'viz-dot viz-cur' }), '当前兴趣重心'),
    h('span', { class: 'viz-leg' }, h('i', { class: 'viz-dot viz-traj' }), '实时轨迹'),
    h('span', { class: 'viz-leg' }, h('i', { class: 'viz-dot viz-traj-est' }), '历史估算轨迹'),
    h('span', { class: 'viz-leg' }, h('i', { class: 'viz-dot viz-dir' }), '近期运动方向'));

  const canvas = h('canvas', { class: 'profile-viz-canvas', 'aria-label': '视觉偏好向量空间散点图' });
  const hoverTip = h('div', { class: 'profile-viz-tooltip', hidden: true });
  const emptyOverlay = h('div', { class: 'profile-viz-empty', hidden: true });
  const canvasWrap = h('div', { class: 'profile-viz-canvas-wrap' }, canvas, hoverTip, emptyOverlay);

  // Timeline scrubber + play/pause controls (M3 Expressive Slider, Section 8)
  const playBtn = h('button', { type: 'button', class: 'primary' }, '播放轨迹');
  const timelineRange = h('input', {
    type: 'range',
    class: 'm3-slider-input',
    min: 0,
    max: 0,
    step: 1,
    value: 0,
    'aria-label': '兴趣历史时间轴',
  });
  const timelineTrackActive = h('span', { class: 'm3-slider-track-active', 'aria-hidden': 'true' });
  const timelineTrackInactive = h('span', { class: 'm3-slider-track-inactive', 'aria-hidden': 'true' });
  const timelineStopsEl = h('span', { class: 'm3-slider-stops', 'aria-hidden': 'true' });
  const timelineHandle = h('span', { class: 'm3-slider-handle', 'aria-hidden': 'true' });
  const timelineValueBubble = h('span', { class: 'm3-slider-value', 'aria-hidden': 'true' }, '1');
  const timelineSliderWrap = h('div', { class: 'm3-slider profile-viz-m3-slider is-disabled' },
    timelineTrackActive,
    timelineTrackInactive,
    timelineStopsEl,
    timelineHandle,
    timelineValueBubble,
    timelineRange);
  let timelineStopDots = [];
  const timelineLabel = h('span', { class: 'muted profile-viz-time-label', 'data-no-i18n': 'true' }, '—');
  const timelineMarkers = h('div', { class: 'profile-viz-milestones' });
  const timelineBar = h('div', { class: 'profile-viz-timeline', hidden: true },
    h('div', { class: 'profile-viz-timeline-row' }, playBtn, timelineSliderWrap),
    timelineLabel,
    timelineMarkers);

  // Detail inspector + Stats + Tag distribution panels (Sections 9 & 10)
  const inspectorBox = h('div', { class: 'profile-viz-inspector' },
    h('p', { class: 'muted' }, '点击画布中的任意样本点、关键影响点或紫色聚类中心以查看详情；拖拽可平移，滚轮或双指可缩放。'));
  const statsGrid = h('div', { class: 'profile-metrics-grid' });
  const tagDistBox = h('div', { class: 'profile-viz-tags' });
  const statusMsg = h('p', { class: 'muted', role: 'status' });

  const vizBody = h('div', { class: 'profile-viz-body' },
    headerDesc,
    controlsBar,
    importPanel,
    pcaBanner,
    legendBar,
    canvasWrap,
    timelineBar,
    inspectorBox,
    statsGrid,
    tagDistBox,
    statusMsg);

  root.append(
    h('h2', {}, '视觉偏好画像'),
    vizBody);

  let vizData = null;
  let timelineIdx = 0;
  let playTimer = null;
  let importPollTimer = null;
  let lastSeenVizRevision = 0;
  let currentImportTask = null;
  let selectedTagKey = null;
  let selectedItem = null; // { kind: 'sample' | 'cluster', id }
  let hoveredItem = null;
  let view = { panX: 0, panY: 0, zoom: 1.0 };
  let dragging = null;
  let pinchStart = null;
  let hitTargets = []; // updated on each paint for exact click/hover picking
  let rafRenderId = 0;

  function scheduleRenderCanvas() {
    if (rafRenderId) return;
    rafRenderId = requestAnimationFrame(() => {
      rafRenderId = 0;
      renderCanvas();
    });
  }

  const fmtTime = (ms) => (ms ? new Date(ms).toLocaleString() : '—');
  const fmtPct = (r) => `${(Number(r || 0) * 100).toFixed(1)}%`;
  const fmtDuration = (ms) => {
    const sec = Math.max(0, Math.round(Number(ms || 0) / 1000));
    if (sec < 60) return `${sec}s`;
    const m = Math.floor(sec / 60);
    const s = sec % 60;
    return `${m}m ${s}s`;
  };
  const reliabilityLabel = (rel) => ({
    REALTIME: '实时记录',
    HISTORY_ESTIMATED: '历史估算',
    UNKNOWN: '进度未知',
  }[rel] || '实时记录');

  function resetViewport() {
    view = { panX: 0, panY: 0, zoom: 1.0 };
    renderCanvas();
  }

  function stopPlayback() {
    if (playTimer) {
      clearInterval(playTimer);
      playTimer = null;
      playBtn.textContent = '播放轨迹';
    }
  }

  playBtn.addEventListener('click', () => {
    const frames = vizData?.timeline || [];
    if (frames.length <= 1) return;
    if (playTimer) {
      stopPlayback();
      return;
    }
    if (timelineIdx >= frames.length - 1) timelineIdx = 0;
    playBtn.textContent = '暂停播放';
    playTimer = setInterval(() => {
      if (!document.body.contains(root)) {
        stopPlayback();
        return;
      }
      if (timelineIdx >= frames.length - 1) {
        stopPlayback();
        return;
      }
      timelineIdx += 1;
      syncTimelineSlider(timelineIdx);
      syncTimelineLabel();
      renderCanvas();
    }, 650);
  });

  function syncTimelineSlider(idx) {
    const frames = vizData?.timeline || [];
    const maxIdx = Math.max(0, frames.length - 1);
    const clamped = Math.max(0, Math.min(Math.round(Number(idx) || 0), maxIdx));
    timelineIdx = clamped;
    timelineRange.max = String(maxIdx);
    timelineRange.value = String(clamped);
    timelineRange.disabled = maxIdx <= 0;
    timelineSliderWrap.classList.toggle('is-disabled', maxIdx <= 0);
    const pct = maxIdx <= 0 ? 0 : clamped / maxIdx;
    timelineSliderWrap.style.setProperty('--slider-pct', String(pct));
    timelineValueBubble.textContent = `${clamped + 1}/${frames.length || 1}`;
    timelineRange.setAttribute('aria-valuetext', `第 ${clamped + 1} 帧，共 ${frames.length || 1} 帧`);
    for (const dot of timelineStopDots) {
      dot.classList.toggle('is-active', Number(dot.dataset.ratio) <= pct + 1e-6);
    }
  }

  function scrubTimelineFromClientX(clientX) {
    const frames = vizData?.timeline || [];
    const maxIdx = Math.max(0, frames.length - 1);
    if (maxIdx <= 0) return;
    const rect = timelineSliderWrap.getBoundingClientRect();
    if (!rect.width) return;
    const inset = Math.min(10, rect.width / 4);
    const pct = Math.max(0, Math.min(1, (clientX - rect.left - inset) / (rect.width - 2 * inset)));
    const nextIdx = Math.round(pct * maxIdx);
    if (nextIdx !== timelineIdx) {
      syncTimelineSlider(nextIdx);
      syncTimelineLabel();
      scheduleRenderCanvas();
    }
  }

  let timelinePointerId = null;
  timelineRange.addEventListener('pointerdown', (ev) => {
    const frames = vizData?.timeline || [];
    if (frames.length <= 1 || !ev.isPrimary || ev.button !== 0) return;
    timelineRange.focus({ preventScroll: true });
    stopPlayback();
    timelinePointerId = ev.pointerId;
    timelineSliderWrap.classList.add('is-dragging');
    try { timelineRange.setPointerCapture(ev.pointerId); } catch { /* ignore */ }
    scrubTimelineFromClientX(ev.clientX);
    ev.preventDefault();
  });
  timelineRange.addEventListener('pointermove', (ev) => {
    if (timelinePointerId !== ev.pointerId) return;
    scrubTimelineFromClientX(ev.clientX);
  });
  const endTimelineDrag = (ev) => {
    if (timelinePointerId === null) return;
    if (ev && ev.pointerId !== undefined && ev.pointerId !== timelinePointerId) return;
    if (ev.type === 'pointerup') scrubTimelineFromClientX(ev.clientX);
    try { timelineRange.releasePointerCapture(timelinePointerId); } catch { /* ignore */ }
    timelinePointerId = null;
    timelineSliderWrap.classList.remove('is-dragging');
  };
  timelineRange.addEventListener('pointerup', endTimelineDrag);
  timelineRange.addEventListener('pointercancel', endTimelineDrag);
  timelineRange.addEventListener('lostpointercapture', endTimelineDrag);

  timelineRange.addEventListener('input', () => {
    stopPlayback();
    syncTimelineSlider(Number(timelineRange.value) || 0);
    syncTimelineLabel();
    scheduleRenderCanvas();
  });

  function currentFrame() {
    const frames = vizData?.timeline || [];
    if (!frames.length) return null;
    const idx = Math.max(0, Math.min(timelineIdx, frames.length - 1));
    return frames[idx];
  }

  function syncTimelineLabel() {
    const fr = currentFrame();
    if (!fr) {
      timelineLabel.textContent = '—';
      return;
    }
    const modeStr = fr.mode || 'GENERAL';
    const relStr = reliabilityLabel(fr.sourceReliability);
    const tagStr = (fr.topTags || []).slice(0, 3).map((t) => t.label).join(' / ');
    timelineLabel.textContent = `${fmtTime(fr.timestampMs)} · ${fr.sampleCount} 样本 · ${modeStr} · ${relStr}${fr.markerLabel ? ` · [${fr.markerLabel}]` : ''}${tagStr ? ` · ${tagStr}` : ''}`;
  }

  function worldToScreen(wx, wy, w, hPx) {
    const pad = Math.min(w, hPx) * 0.14;
    const scale = (Math.min(w, hPx) * 0.5 - pad) * view.zoom;
    const cx = w * 0.5 + view.panX;
    const cy = hPx * 0.5 + view.panY;
    return [cx + wx * scale, cy - wy * scale];
  }

  function resolveColors() {
    const cs = getComputedStyle(document.documentElement);
    const dark = document.documentElement.dataset.theme?.includes('dark')
      || document.documentElement.dataset.theme?.includes('classic')
      || window.matchMedia?.('(prefers-color-scheme: dark)').matches;
    return {
      bg: cs.getPropertyValue('--surface-container-low').trim() || (dark ? '#18181c' : '#f7f4ef'),
      grid: dark ? 'rgba(255,255,255,0.08)' : 'rgba(0,0,0,0.08)',
      axis: dark ? 'rgba(255,255,255,0.16)' : 'rgba(0,0,0,0.16)',
      text: cs.getPropertyValue('--text').trim() || (dark ? '#ece8e2' : '#1f1c18'),
      muted: cs.getPropertyValue('--muted').trim() || (dark ? '#a5a09a' : '#66605a'),
      labelBg: dark ? 'rgba(24,24,30,0.88)' : 'rgba(255,255,255,0.92)',
      labelBorder: dark ? 'rgba(255,255,255,0.18)' : 'rgba(0,0,0,0.14)',
      pos: '#4f8df7',
      neg: '#e55353',
      neu: '#949aa4',
      cluster: '#a46cf5',
      clusterFill: dark ? 'rgba(164,108,245,0.13)' : 'rgba(164,108,245,0.11)',
      negClusterFill: dark ? 'rgba(229,83,83,0.10)' : 'rgba(229,83,83,0.09)',
      current: '#f5c542',
      currentGlow: 'rgba(245,197,66,0.34)',
      traj: '#f0be38',
      trajEst: '#d99a3e',
      dir: '#39c472',
      highlight: '#ff9800',
    };
  }

  function boxesOverlap(a, b) {
    return !(a.x + a.w + 4 < b.x || b.x + b.w + 4 < a.x || a.y + a.h + 4 < b.y || b.y + b.h + 4 < a.y);
  }

  function drawRoundedRect(ctx, x, y, w, hPx, r) {
    ctx.beginPath();
    ctx.moveTo(x + r, y);
    ctx.arcTo(x + w, y, x + w, y + hPx, r);
    ctx.arcTo(x + w, y + hPx, x, y + hPx, r);
    ctx.arcTo(x, y + hPx, x, y, r);
    ctx.arcTo(x, y, x + w, y, r);
    ctx.closePath();
  }

  function renderCanvas() {
    const w = Math.max(240, Math.floor(canvasWrap.clientWidth || 640));
    const hPx = Math.max(240, Math.floor(canvasWrap.clientHeight || (w < 520 ? 320 : 420)));
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const targetW = Math.floor(w * dpr);
    const targetH = Math.floor(hPx * dpr);
    if (canvas.width !== targetW || canvas.height !== targetH) {
      canvas.width = targetW;
      canvas.height = targetH;
    }
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);

    const col = resolveColors();
    ctx.fillStyle = col.bg;
    ctx.fillRect(0, 0, w, hPx);

    hitTargets = [];
    if (!vizData || vizData.status !== 'ready') return;

    const frame = currentFrame();
    const cutoffTs = frame ? frame.timestampMs : Number.MAX_SAFE_INTEGER;
    const isLatestFrame = !frame || timelineIdx >= (vizData.timeline?.length || 1) - 1;

    // 1. Subtle coordinate grid & axes
    ctx.save();
    ctx.strokeStyle = col.grid;
    ctx.lineWidth = 1;
    for (const v of [-1, -0.5, 0.5, 1]) {
      const [gx] = worldToScreen(v, 0, w, hPx);
      const [, gy] = worldToScreen(0, v, w, hPx);
      ctx.beginPath();
      ctx.moveTo(gx, 0);
      ctx.lineTo(gx, hPx);
      ctx.stroke();
      ctx.beginPath();
      ctx.moveTo(0, gy);
      ctx.lineTo(w, gy);
      ctx.stroke();
    }
    const [ox, oy] = worldToScreen(0, 0, w, hPx);
    ctx.strokeStyle = col.axis;
    ctx.beginPath();
    ctx.moveTo(ox, 0);
    ctx.lineTo(ox, hPx);
    ctx.moveTo(0, oy);
    ctx.lineTo(w, oy);
    ctx.stroke();
    ctx.restore();

    const pad = Math.min(w, hPx) * 0.14;
    const unitScale = (Math.min(w, hPx) * 0.5 - pad) * view.zoom;
    const visibleSamples = (vizData.samples || []).filter((s) => s.timestampMs <= cutoffTs);

    // 2. Soft cluster distribution regions (generated from real member distribution!)
    for (const cl of vizData.clusters || []) {
      const [cx, cy] = worldToScreen(cl.x, cl.y, w, hPx);
      const rx = Math.max(18, cl.radiusX * unitScale);
      const ry = Math.max(14, cl.radiusY * unitScale);
      ctx.save();
      ctx.translate(cx, cy);
      ctx.rotate(-cl.angle);
      ctx.beginPath();
      ctx.ellipse(0, 0, rx, ry, 0, 0, Math.PI * 2);
      ctx.fillStyle = cl.kind === 'negative' ? col.negClusterFill : col.clusterFill;
      ctx.fill();
      ctx.strokeStyle = cl.kind === 'negative' ? 'rgba(229,83,83,0.28)' : 'rgba(164,108,245,0.28)';
      ctx.lineWidth = 1;
      ctx.setLineDash([4, 4]);
      ctx.stroke();
      ctx.restore();
    }

    // 3. Historical interest trajectory (solid yellow = realtime, dashed amber = history-estimated)
    if (toggles.trajectory) {
      const traj = (vizData.trajectory || []).filter((n) => n.timestampMs <= cutoffTs);
      if (traj.length >= 2) {
        for (let i = 1; i < traj.length; i += 1) {
          const p0 = traj[i - 1];
          const p1 = traj[i];
          const [x0, y0] = worldToScreen(p0.x, p0.y, w, hPx);
          const [x1, y1] = worldToScreen(p1.x, p1.y, w, hPx);
          const isEstimated = p1.sourceReliability === 'HISTORY_ESTIMATED' || p1.sourceReliability === 'UNKNOWN';
          ctx.save();
          ctx.strokeStyle = isEstimated ? col.trajEst : col.traj;
          ctx.globalAlpha = Math.max(0.22, p1.alpha * (isEstimated ? 0.8 : 0.92));
          ctx.lineWidth = isEstimated ? 2.0 : 2.3;
          if (p1.mode === 'RECOVERY') ctx.setLineDash([4, 3]);
          else if (isEstimated) ctx.setLineDash([7, 4]);
          ctx.beginPath();
          ctx.moveTo(x0, y0);
          ctx.lineTo(x1, y1);
          ctx.stroke();
          ctx.restore();

          if (p1.marker) {
            ctx.save();
            ctx.fillStyle = p1.marker === 'rollback_recovery' ? col.neg : col.current;
            ctx.strokeStyle = col.bg;
            ctx.lineWidth = 1.5;
            ctx.beginPath();
            ctx.arc(x1, y1, 4.5, 0, Math.PI * 2);
            ctx.fill();
            ctx.stroke();
            ctx.restore();
          }
        }
      }
    }

    // 4. Real projected sample points (blue dots = pos, red crosses = neg, gray dots = neutral)
    for (const s of visibleSamples) {
      const [sx, sy] = worldToScreen(s.x, s.y, w, hPx);
      const isTagMatch = selectedTagKey && (s.canonicalTags || []).includes(selectedTagKey);
      const isSelected = selectedItem?.kind === 'sample' && selectedItem.id === s.eventId;
      const isHovered = hoveredItem?.kind === 'sample' && hoveredItem.id === s.eventId;

      const baseR = Math.max(4, Math.min(11, 3.8 + Math.log1p(Math.abs(s.rawWeight || 0)) * 3.1));
      const r = s.isKeyImpact ? baseR + 2 : baseR;
      const alpha = selectedTagKey && !isTagMatch ? 0.16 : s.decayedAlpha;

      ctx.save();
      ctx.globalAlpha = isSelected || isHovered || isTagMatch ? 1 : alpha;

      if (s.polarity === 'negative') {
        ctx.strokeStyle = isTagMatch ? col.highlight : col.neg;
        ctx.lineWidth = s.isKeyImpact || isSelected ? 2.8 : 2.1;
        const arm = r * 0.9;
        ctx.beginPath();
        ctx.moveTo(sx - arm, sy - arm);
        ctx.lineTo(sx + arm, sy + arm);
        ctx.moveTo(sx + arm, sy - arm);
        ctx.lineTo(sx - arm, sy + arm);
        ctx.stroke();
        if (s.isKeyImpact || isSelected || isTagMatch) {
          ctx.beginPath();
          ctx.arc(sx, sy, r + 3, 0, Math.PI * 2);
          ctx.strokeStyle = isTagMatch ? col.highlight : col.neg;
          ctx.lineWidth = 1.4;
          ctx.stroke();
        }
      } else {
        ctx.fillStyle = isTagMatch ? col.highlight : (s.polarity === 'positive' ? col.pos : col.neu);
        ctx.beginPath();
        ctx.arc(sx, sy, r, 0, Math.PI * 2);
        ctx.fill();
        if (s.isKeyImpact || isSelected || isHovered || isTagMatch) {
          ctx.strokeStyle = isTagMatch ? '#fff' : (isSelected ? col.current : col.text);
          ctx.lineWidth = isSelected ? 2.4 : 1.6;
          ctx.stroke();
        }
      }
      ctx.restore();

      hitTargets.push({ kind: 'sample', id: s.eventId, data: s, x: sx, y: sy, r: Math.max(10, r + 4) });
    }

    // 5. Long-term preference cluster centers (purple diamonds)
    for (const cl of vizData.clusters || []) {
      if (cl.kind !== 'positive_long') continue;
      const [cx, cy] = worldToScreen(cl.x, cl.y, w, hPx);
      const isSelected = selectedItem?.kind === 'cluster' && selectedItem.id === cl.id;
      const sz = isSelected ? 10 : 8;
      ctx.save();
      ctx.translate(cx, cy);
      ctx.beginPath();
      ctx.moveTo(0, -sz);
      ctx.lineTo(sz, 0);
      ctx.lineTo(0, sz);
      ctx.lineTo(-sz, 0);
      ctx.closePath();
      ctx.fillStyle = col.cluster;
      ctx.fill();
      ctx.strokeStyle = isSelected ? col.current : '#fff';
      ctx.lineWidth = isSelected ? 2.4 : 1.6;
      ctx.stroke();
      ctx.restore();

      hitTargets.push({ kind: 'cluster', id: cl.id, data: cl, x: cx, y: cy, r: 14 });
    }

    // 6. Current interest centroid (yellow dot + luminous halo) & movement direction arrow (green)
    const protectedBoxes = [];
    const curPt = isLatestFrame ? vizData.centroids?.current : frame?.current;
    if (curPt) {
      const [cx, cy] = worldToScreen(curPt.x, curPt.y, w, hPx);
      ctx.save();
      ctx.beginPath();
      ctx.arc(cx, cy, 18, 0, Math.PI * 2);
      ctx.fillStyle = col.currentGlow;
      ctx.fill();
      ctx.beginPath();
      ctx.arc(cx, cy, 7.5, 0, Math.PI * 2);
      ctx.fillStyle = col.current;
      ctx.fill();
      ctx.strokeStyle = '#1f1c18';
      ctx.lineWidth = 2;
      ctx.stroke();
      ctx.restore();

      protectedBoxes.push({ x: cx - 22, y: cy - 22, w: 44, h: 44 });

      const dirVis = isLatestFrame ? vizData.direction?.visible : frame?.directionVisible;
      const ddx = isLatestFrame ? (vizData.direction?.dx || 0) : (frame?.directionDx || 0);
      const ddy = isLatestFrame ? (vizData.direction?.dy || 0) : (frame?.directionDy || 0);
      if (toggles.direction && dirVis) {
        const lenRaw = Math.hypot(ddx, ddy);
        if (lenRaw > 1e-5) {
          // Visual scaling proportional to actual 384-d movement magnitude (clamped 28..92 px)
          const mag384 = vizData.direction?.magnitude384d || lenRaw;
          const arrowPx = Math.max(28, Math.min(92, 26 + mag384 * 170));
          const ux = ddx / lenRaw;
          const uy = -ddy / lenRaw; // canvas y inverted
          const ex = cx + ux * arrowPx;
          const ey = cy + uy * arrowPx;

          ctx.save();
          ctx.strokeStyle = col.dir;
          ctx.fillStyle = col.dir;
          ctx.lineWidth = 3;
          ctx.lineCap = 'round';
          ctx.beginPath();
          ctx.moveTo(cx, cy);
          ctx.lineTo(ex, ey);
          ctx.stroke();

          const head = 10;
          const ang = Math.atan2(ey - cy, ex - cx);
          ctx.beginPath();
          ctx.moveTo(ex, ey);
          ctx.lineTo(ex - head * Math.cos(ang - 0.45), ey - head * Math.sin(ang - 0.45));
          ctx.lineTo(ex - head * Math.cos(ang + 0.45), ey - head * Math.sin(ang + 0.45));
          ctx.closePath();
          ctx.fill();
          ctx.restore();

          protectedBoxes.push({
            x: Math.min(cx, ex) - 12,
            y: Math.min(cy, ey) - 12,
            w: Math.abs(ex - cx) + 24,
            h: Math.abs(ey - cy) + 24,
          });
        }
      }
    }

    // 7. Automatic collision-avoiding Tag callout layout (Section 6)
    const placedBoxes = [...protectedBoxes];
    const maxLabels = Math.max(3, Math.min(8, Math.floor((w * hPx) / 48000) + Math.floor((view.zoom - 1) * 2)));
    const labelSpecs = [];

    if (toggles.clusterTags) {
      for (const cl of vizData.clusters || []) {
        const cleanRep = validTags(cl.representativeTags);
        if (cl.kind !== 'positive_long' || !cleanRep.length) continue;
        const [cx, cy] = worldToScreen(cl.x, cl.y, w, hPx);
        if (cx < -20 || cx > w + 20 || cy < -20 || cy > hPx + 20) continue;
        const text = cleanRep.slice(0, 3).map((t) => t.label).join(' · ');
        labelSpecs.push({ ax: cx, ay: cy, text, accent: col.cluster, priority: 100 + cl.weight });
      }
    }

    if (toggles.keyPoints) {
      const keyList = visibleSamples
        .filter((s) => s.isKeyImpact && validTags(s.ownTags).length)
        .sort((a, b) => b.impactScore - a.impactScore);
      for (const s of keyList) {
        const [sx, sy] = worldToScreen(s.x, s.y, w, hPx);
        if (sx < 0 || sx > w || sy < 0 || sy > hPx) continue;
        const text = validTags(s.ownTags).slice(0, 3).map((t) => t.label).join(' · ');
        labelSpecs.push({
          ax: sx,
          ay: sy,
          text,
          accent: s.polarity === 'negative' ? col.neg : col.pos,
          priority: 50 + s.impactScore,
        });
      }
    }

    labelSpecs.sort((a, b) => b.priority - a.priority);
    ctx.font = '12px system-ui, -apple-system, "Segoe UI", sans-serif';
    let drawn = 0;

    const offsets = [
      [14, -28], [14, 14], [-14, -28], [-14, 14],
      [26, -46], [-26, -46], [26, 30], [-26, 30],
      [0, -48], [0, 34],
    ];

    for (const spec of labelSpecs) {
      if (drawn >= maxLabels) break;
      const tw = Math.ceil(ctx.measureText(spec.text).width);
      const bw = Math.min(200, tw + 18);
      const bh = 22;

      let chosen = null;
      for (const [oxOff, oyOff] of offsets) {
        const bx = Math.max(6, Math.min(w - bw - 6, (oxOff < 0 ? spec.ax + oxOff - bw : spec.ax + oxOff)));
        const by = Math.max(6, Math.min(hPx - bh - 6, spec.ay + oyOff));
        const cand = { x: bx, y: by, w: bw, h: bh };
        if (!placedBoxes.some((b) => boxesOverlap(b, cand))) {
          chosen = cand;
          break;
        }
      }
      if (!chosen) continue;
      placedBoxes.push(chosen);
      drawn += 1;

      // Thin leader line connecting callout pill to anchor point
      const lx = chosen.x + chosen.w * 0.5;
      const ly = chosen.y + chosen.h * 0.5;
      ctx.save();
      ctx.strokeStyle = spec.accent;
      ctx.globalAlpha = 0.55;
      ctx.lineWidth = 1;
      ctx.beginPath();
      ctx.moveTo(spec.ax, spec.ay);
      ctx.lineTo(lx, ly);
      ctx.stroke();

      ctx.globalAlpha = 1;
      drawRoundedRect(ctx, chosen.x, chosen.y, chosen.w, chosen.h, 8);
      ctx.fillStyle = col.labelBg;
      ctx.fill();
      ctx.strokeStyle = spec.accent;
      ctx.lineWidth = 1.2;
      ctx.stroke();

      ctx.fillStyle = col.text;
      ctx.textBaseline = 'middle';
      ctx.fillText(spec.text, chosen.x + 9, chosen.y + chosen.h * 0.5, bw - 16);
      ctx.restore();
    }
  }

  function pickAt(clientX, clientY) {
    const rect = canvas.getBoundingClientRect();
    const x = clientX - rect.left;
    const y = clientY - rect.top;
    let best = null;
    let bestDist = Infinity;
    for (const t of hitTargets) {
      const d = Math.hypot(x - t.x, y - t.y);
      if (d <= t.r && d < bestDist) {
        best = t;
        bestDist = d;
      }
    }
    return best;
  }

  const isCleanTagLabel = (label) => {
    if (typeof label !== 'string') return false;
    const t = label.trim();
    if (!t) return false;
    const l = t.toLowerCase();
    return l !== 'null' && l !== 'undefined' && !(l.includes('[object ') && l.includes(']'));
  };
  const validTags = (arr) => (Array.isArray(arr) ? arr.filter((t) => t && typeof t === 'object' && isCleanTagLabel(t.label)) : []);

  function renderInspector(target) {
    if (!target) return;
    if (target.kind === 'sample') {
      const s = target.data;
      const fbMap = {
        read: '阅读',
        short_complete: '短篇完读',
        like: '喜欢',
        favorite: '收藏',
        dislike: '不喜欢',
        click: '点击',
        history_unknown: '历史（进度未知）',
      };
      const cleanOwn = validTags(s.ownTags);
      const tagPills = cleanOwn.length
        ? h('div', { class: 'viz-tag-pills' },
          ...cleanOwn.map((t) => h('button', {
            type: 'button',
            class: `m3-filter-chip${selectedTagKey === t.canonicalKey ? ' is-active' : ''}`,
            'aria-pressed': String(selectedTagKey === t.canonicalKey),
            title: t.mapped ? t.canonicalKey : `${t.raw} (未映射)`,
            onclick: () => toggleTagHighlight(t.canonicalKey),
          }, t.label)))
        : h('span', { class: 'muted' }, '暂无标签');

      const extraImpact = s.isKeyImpact
        ? h('div', { class: 'viz-inspector-impact' },
          h('strong', {}, s.impactMeasured ? '关键影响点（实际贡献）' : '关键影响点（估算贡献）'),
          h('p', { class: 'muted' },
            `影响原因：${(s.impactReasons || []).join('、') || '综合高影响样本'} · 画像移动幅度：${s.shiftMagnitude} · 关联中心：${s.relatedCenterIdx != null ? `#${s.relatedCenterIdx + 1}` : '—'} · 事件：${s.eventId}`))
        : null;

      inspectorBox.replaceChildren(...[
        h('div', { class: 'viz-inspector-head' },
          h('strong', { 'data-no-i18n': 'true' }, s.title || s.workId),
          h('div', { class: 'row', style: { gap: '6px' } },
            h('span', { class: 'user-site-badge' }, reliabilityLabel(s.sourceReliability)),
            h('span', { class: 'user-site-badge', 'data-no-i18n': 'true' }, (s.source || '').toUpperCase()))),
        h('p', { class: 'muted' },
          `反馈：${fbMap[s.feedbackType] || s.feedbackType} · 已读/总页数：${s.pagesViewed ?? '—'}/${s.pages ?? '—'} · 原始权重：${s.rawWeight} · 当前有效权重：${s.effectiveWeight} · 时间：${fmtTime(s.timestampMs)}`),
        extraImpact,
        h('div', { class: 'viz-inspector-tags' }, h('span', { class: 'muted' }, '作品主要 Tag：'), tagPills),
      ].filter(Boolean));
      return;
    }

    if (target.kind === 'cluster') {
      const cl = target.data;
      const trendMap = { rising: '近期上升', stable: '保持稳定', fading: '影响减弱' };
      const cleanRep = validTags(cl.representativeTags);
      const tagPills = cleanRep.length
        ? h('div', { class: 'viz-tag-pills' },
          ...cleanRep.map((t) => h('button', {
            type: 'button',
            class: 'm3-filter-chip',
            'aria-pressed': String(selectedTagKey === t.canonicalKey),
            title: t.mapped ? t.canonicalKey : `${t.raw} (未映射)`,
            onclick: () => toggleTagHighlight(t.canonicalKey),
          }, `${t.label} (${t.score})`)))
        : h('span', { class: 'muted' }, '暂无代表性标签');

      inspectorBox.replaceChildren(
        h('div', { class: 'viz-inspector-head' },
          h('strong', {}, `长期视觉偏好中心 #${cl.id + 1}`),
          h('span', { class: 'user-site-badge' }, trendMap[cl.trend] || cl.trend)),
        h('p', { class: 'muted' },
          `样本数：${cl.sampleCount} · 聚类权重：${cl.weight} · 置信度：${cl.confidence} · 主要作者：${(cl.topAuthors || []).join('、') || '—'}`),
        h('div', { class: 'viz-inspector-tags' }, h('span', { class: 'muted' }, '聚类代表 Tag（TF-IDF）：'), tagPills));
    }
  }

  function toggleTagHighlight(ck) {
    selectedTagKey = selectedTagKey === ck ? null : ck;
    renderTagDistribution();
    renderCanvas();
  }

  function renderStats() {
    const st = vizData?.stats;
    if (!st) {
      statsGrid.replaceChildren();
      return;
    }
    const ctrText = typeof st.recentCtr === 'number' ? fmtPct(st.recentCtr) : '暂无窗口';
    statsGrid.replaceChildren(
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '有效学习样本 / 向量样本'),
        h('strong', { 'data-no-i18n': 'true' }, `${st.validSampleCount} / ${st.embeddedSampleCount}`)),
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '正 / 中 / 负反馈样本'),
        h('strong', { 'data-no-i18n': 'true' }, `${st.positiveCount} / ${st.neutralCount} / ${st.negativeCount}`)),
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '模式 / 偏好中心数'),
        h('strong', { 'data-no-i18n': 'true' }, `${st.mode} · 正 ${st.positiveCenterCount} / 负 ${st.negativeCenterCount}`)),
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '最近 CTR / 整体偏移'),
        h('strong', { 'data-no-i18n': 'true' }, `${ctrText} · 偏移 ${st.driftOverall}`)),
      h('div', { class: 'profile-metric-tile' },
        h('span', { class: 'muted' }, '近 7 天变化幅度 / 最近校准'),
        h('strong', { 'data-no-i18n': 'true' }, `${st.sevenDayShift} · ${fmtTime(st.lastCalibratedAt)}`)));
  }

  function renderTagDistribution() {
    const td = vizData?.tagDistribution;
    if (!td) {
      tagDistBox.replaceChildren();
      return;
    }
    const buildSection = (title, items, showDelta = false) => {
      const clean = validTags(items);
      if (!clean.length) return null;
      return h('div', { class: 'viz-tag-group' },
        h('span', { class: 'muted' }, title),
        h('div', { class: 'viz-tag-pills' },
          ...clean.map((item) => h('button', {
            type: 'button',
            class: 'm3-filter-chip',
            'aria-pressed': String(selectedTagKey === item.canonicalKey),
            title: item.mapped ? item.canonicalKey : `${item.raw || item.label} (未映射)`,
            onclick: () => toggleTagHighlight(item.canonicalKey),
          }, showDelta
            ? `${item.label} (${item.recentDelta >= 0 ? '+' : ''}${item.recentDelta})`
            : `${item.label} · ${item.weight}`))));
    };

    const clearBtn = selectedTagKey
      ? h('button', { type: 'button', class: 'm3-text-btn', onclick: () => toggleTagHighlight(selectedTagKey) }, '取消标签高亮')
      : null;

    const sections = [
      buildSection('高权重正向标签：', td.topTags, false),
      buildSection('负向偏好标签：', td.negativeTags, false),
      buildSection('近期上升标签：', td.risingTags, true),
      buildSection('近期下降标签：', td.fallingTags, true),
    ].filter(Boolean);

    const headChildren = [
      h('strong', {}, 'Tag 兴趣分布（点击高亮对应样本，统计关联不代表必然因果）'),
      clearBtn,
    ].filter(Boolean);

    tagDistBox.replaceChildren(
      h('div', { class: 'viz-tags-head' }, ...headChildren),
      ...(sections.length ? sections : [h('p', { class: 'muted' }, '暂无有效标签摘要，可点击「修复标签数据」补全历史作品标签。')]));
  }

  function renderAll() {
    if (!vizData) return;
    if (vizData.status !== 'ready') {
      pcaBanner.textContent = '';
      emptyOverlay.hidden = false;
      timelineBar.hidden = true;
      const have = vizData.stats?.embeddedSampleCount ?? 0;
      const need = vizData.minRequiredSamples ?? 3;
      emptyOverlay.replaceChildren(
        h('strong', {}, vizData.status === 'empty' ? '暂无视觉偏好画像数据' : '向量样本数量不足，暂无法生成二维投影'),
        h('p', { class: 'muted' },
          `当前仅有 ${have} 个含 DINOv2 视觉向量的反馈样本（至少需要 ${need} 个真实样本以建立稳定 PCA 投影基准，系统不会生成随机模拟坐标）。可点击下方按钮在后台从阅读历史增量提取封面向量。`),
        h('div', { class: 'row', style: { justifyContent: 'center', marginTop: '6px' } },
          h('button', {
            type: 'button',
            class: 'primary',
            onclick: () => void startHistoryImport(),
          }, '从阅读历史生成向量')));
    } else {
      emptyOverlay.hidden = true;
      const p = vizData.projection;
      pcaBanner.textContent = p
        ? `PCA 投影基准 v${p.version}${p.procrustesAligned ? '（已 Procrustes 对齐）' : ''} · 解释方差 PC1 ${fmtPct(p.explainedVarianceRatio?.[0])} + PC2 ${fmtPct(p.explainedVarianceRatio?.[1])} = ${fmtPct(p.totalExplainedVariance)}（二维投影信息损失约 ${fmtPct(p.infoLossRatio)}）`
        : '';

      const frames = vizData.timeline || [];
      timelineBar.hidden = frames.length <= 1;
      timelineStopDots = [];
      timelineStopsEl.replaceChildren();
      if (frames.length > 1) {
        const stopCount = frames.length <= 30 ? frames.length : 15;
        for (let i = 0; i < stopCount; i++) {
          const ratio = i / (stopCount - 1);
          const dot = h('span', { class: 'm3-slider-stop', 'data-ratio': String(ratio), style: { '--stop-ratio': String(ratio) } });
          timelineStopDots.push(dot);
          timelineStopsEl.append(dot);
        }
      }
      syncTimelineSlider(Math.max(0, frames.length - 1));
      syncTimelineLabel();

      const milestones = frames.filter((f) => f.marker);
      timelineMarkers.replaceChildren(
        ...milestones.map((f) => h('button', {
          type: 'button',
          class: 'm3-filter-chip',
          onclick() {
            stopPlayback();
            syncTimelineSlider(f.index);
            syncTimelineLabel();
            renderCanvas();
          },
        }, `${f.markerLabel || f.marker} (${new Date(f.timestampMs).toLocaleDateString()})`)));
    }
    renderStats();
    renderTagDistribution();
    renderCanvas();
  }

  // Mouse pan / wheel zoom / hover / click
  canvas.addEventListener('mousedown', (ev) => {
    dragging = { startX: ev.clientX, startY: ev.clientY, panX: view.panX, panY: view.panY, moved: false };
  });
  window.addEventListener('mousemove', (ev) => {
    if (!document.body.contains(root)) return;
    if (dragging) {
      const dx = ev.clientX - dragging.startX;
      const dy = ev.clientY - dragging.startY;
      if (Math.hypot(dx, dy) > 4) dragging.moved = true;
      view.panX = dragging.panX + dx;
      view.panY = dragging.panY + dy;
      hoverTip.hidden = true;
      scheduleRenderCanvas();
      return;
    }
    const rect = canvas.getBoundingClientRect();
    if (ev.clientX < rect.left || ev.clientX > rect.right || ev.clientY < rect.top || ev.clientY > rect.bottom) {
      if (hoveredItem) {
        hoveredItem = null;
        hoverTip.hidden = true;
        scheduleRenderCanvas();
      }
      return;
    }
    const hit = pickAt(ev.clientX, ev.clientY);
    if (hit !== hoveredItem) {
      hoveredItem = hit;
      scheduleRenderCanvas();
    }
    if (hit) {
      canvas.style.cursor = 'pointer';
      hoverTip.hidden = false;
      hoverTip.textContent = hit.kind === 'sample'
        ? `${hit.data.title} · 权重 ${hit.data.effectiveWeight}`
        : `偏好中心 #${hit.data.id + 1} · ${hit.data.sampleCount} 样本`;
      hoverTip.style.left = `${Math.min(rect.width - 180, Math.max(8, ev.clientX - rect.left + 12))}px`;
      hoverTip.style.top = `${Math.max(8, ev.clientY - rect.top - 28)}px`;
    } else {
      canvas.style.cursor = 'grab';
      hoverTip.hidden = true;
    }
  });
  window.addEventListener('mouseup', (ev) => {
    if (!dragging) return;
    const wasMove = dragging.moved;
    dragging = null;
    if (!wasMove) {
      const hit = pickAt(ev.clientX, ev.clientY);
      if (hit) {
        selectedItem = { kind: hit.kind, id: hit.id };
        renderInspector(hit);
        renderCanvas();
      }
    }
  });
  canvas.addEventListener('wheel', (ev) => {
    ev.preventDefault();
    const factor = ev.deltaY < 0 ? 1.15 : 0.87;
    view.zoom = Math.max(0.45, Math.min(6.0, view.zoom * factor));
    scheduleRenderCanvas();
  }, { passive: false });

  // Mobile touch pan & pinch zoom
  canvas.addEventListener('touchstart', (ev) => {
    if (ev.touches.length === 1) {
      const t = ev.touches[0];
      dragging = { startX: t.clientX, startY: t.clientY, panX: view.panX, panY: view.panY, moved: false };
      pinchStart = null;
    } else if (ev.touches.length === 2) {
      dragging = null;
      const d = Math.hypot(
        ev.touches[0].clientX - ev.touches[1].clientX,
        ev.touches[0].clientY - ev.touches[1].clientY);
      pinchStart = { dist: Math.max(10, d), zoom: view.zoom };
    }
  }, { passive: true });
  canvas.addEventListener('touchmove', (ev) => {
    if (ev.touches.length === 1 && dragging) {
      const t = ev.touches[0];
      const dx = t.clientX - dragging.startX;
      const dy = t.clientY - dragging.startY;
      if (Math.hypot(dx, dy) > 4) dragging.moved = true;
      view.panX = dragging.panX + dx;
      view.panY = dragging.panY + dy;
      scheduleRenderCanvas();
    } else if (ev.touches.length === 2 && pinchStart) {
      ev.preventDefault();
      const d = Math.hypot(
        ev.touches[0].clientX - ev.touches[1].clientX,
        ev.touches[0].clientY - ev.touches[1].clientY);
      view.zoom = Math.max(0.45, Math.min(6.0, pinchStart.zoom * (d / pinchStart.dist)));
      scheduleRenderCanvas();
    }
  }, { passive: false });
  canvas.addEventListener('touchend', (ev) => {
    if (dragging && !dragging.moved && ev.changedTouches.length === 1) {
      const t = ev.changedTouches[0];
      const hit = pickAt(t.clientX, t.clientY);
      if (hit) {
        selectedItem = { kind: hit.kind, id: hit.id };
        renderInspector(hit);
        renderCanvas();
      }
    }
    dragging = null;
    pinchStart = null;
  });

  if (typeof ResizeObserver === 'function') {
    const ro = new ResizeObserver(() => {
      if (document.body.contains(root)) renderCanvas();
      else ro.disconnect();
    });
    ro.observe(canvasWrap);
  }

  const statusLabels = {
    idle: '空闲',
    running: '进行中',
    paused: '已暂停',
    completed: '已完成',
    cancelled: '已取消',
    failed: '失败',
  };
  const stageLabels = {
    idle: '',
    scanning_history: '扫描阅读历史',
    enriching_metadata: '补全作品元数据',
    extracting_embeddings: '提取 DINOv2 视觉向量',
    updating_profile: '按时序更新用户画像',
    paused: '已保存检查点，可随时恢复',
    completed: '后台回填已完成',
    cancelled: '任务已取消（已提交样本保留）',
    failed: '任务异常终止',
  };

  function stopImportPolling() {
    if (importPollTimer) {
      clearInterval(importPollTimer);
      importPollTimer = null;
    }
  }

  function renderImportStatus(task) {
    currentImportTask = task || null;
    const modelStatus = document.getElementById('modelHistoryStatus');
    const modelImportBtn = document.getElementById('modelHistoryImport');
    if (!task || task.status === 'idle') {
      importPanel.hidden = true;
      importHistoryBtn.disabled = false;
      if (modelImportBtn) modelImportBtn.disabled = false;
      return;
    }

    importPanel.hidden = false;
    const isRunning = task.status === 'running';
    const isPaused = task.status === 'paused';
    const pct = task.total > 0 ? Math.min(100, Math.round((task.processed / task.total) * 100)) : 0;

    importBadge.textContent = statusLabels[task.status] || task.status;
    importStageEl.textContent = stageLabels[task.stage] || task.stage || '';
    const etaPart = isRunning && typeof task.etaMs === 'number' ? ` · 预计剩余 ${fmtDuration(task.etaMs)}` : '';
    importTimingEl.textContent = `${task.processed}/${task.total} (${pct}%) · 已耗时 ${fmtDuration(task.elapsedMs)}${etaPart}`;
    importBarFill.style.width = `${pct}%`;
    importBarFill.dataset.state = task.status;

    importMetricsGrid.replaceChildren(
      h('span', { class: 'history-import-chip', 'data-no-i18n': 'true' }, `总计 ${task.total}`),
      h('span', { class: 'history-import-chip', 'data-no-i18n': 'true' }, `已处理 ${task.processed}`),
      h('span', { class: 'history-import-chip', 'data-no-i18n': 'true' }, `跳过 ${task.skipped}`),
      h('span', { class: 'history-import-chip', 'data-no-i18n': 'true' }, `补全元数据 ${task.metadataEnriched}`),
      h('span', { class: 'history-import-chip', 'data-no-i18n': 'true' }, `获取封面 ${task.coversFetched}`),
      h('span', { class: 'history-import-chip', 'data-no-i18n': 'true' }, `复用向量 ${task.embeddingsReused}`),
      h('span', { class: 'history-import-chip', 'data-no-i18n': 'true' }, `新提取向量 ${task.embeddingsComputed}`),
      h('span', { class: 'history-import-chip', 'data-no-i18n': 'true' }, `新增样本 ${task.samplesAdded}`),
      h('span', { class: 'history-import-chip', 'data-no-i18n': 'true' }, `补全样本 ${task.samplesEnriched}`),
      h('span', { class: `history-import-chip${task.failed > 0 ? ' is-warn' : ''}`, 'data-no-i18n': 'true' }, `失败 ${task.failed}`));

    if (task.lastError) {
      importErrorEl.hidden = false;
      importErrorEl.textContent = `最近错误：${task.lastError}`;
    } else {
      importErrorEl.hidden = true;
      importErrorEl.textContent = '';
    }

    importHistoryBtn.disabled = isRunning;
    if (modelImportBtn) modelImportBtn.disabled = isRunning;
    pauseImportBtn.hidden = !isRunning;
    resumeImportBtn.hidden = !isPaused;
    cancelImportBtn.hidden = !(isRunning || isPaused);
    retryImportBtn.hidden = isRunning || !(task.failedRetryable > 0);

    if (modelStatus) {
      modelStatus.textContent = `历史回填：${statusLabels[task.status] || task.status} · ${task.processed}/${task.total}（复用 ${task.embeddingsReused} / 新提取 ${task.embeddingsComputed} / 失败 ${task.failed}）`;
    }

    // Progressive Canvas refresh whenever backend advances vizRevision (preserving pan/zoom/selection!)
    const rev = Number(task.vizRevision || 0);
    if (rev > lastSeenVizRevision) {
      lastSeenVizRevision = rev;
      void fetchViz(false, true);
    }
    if (!isRunning) {
      stopImportPolling();
    }
  }

  function ensureImportPolling() {
    if (importPollTimer) return;
    importPollTimer = setInterval(() => {
      if (!document.body.contains(root)) {
        stopImportPolling();
        return;
      }
      void pollImportStatus();
    }, 1200);
  }

  async function pollImportStatus() {
    try {
      const res = await api('/profile/history-import/status', { withSite: false });
      const task = res?.task;
      if (!task) return;
      const wasRunning = currentImportTask?.status === 'running';
      renderImportStatus(task);
      if (task.status === 'running') {
        ensureImportPolling();
      } else if (wasRunning && task.status === 'completed') {
        await fetchViz(false, true);
        toast('历史向量回填已完成');
      }
    } catch {
      // Ignore transient poll errors
    }
  }

  async function startHistoryImport() {
    if (currentImportTask?.status === 'running') {
      toast('后台历史向量生成任务正在运行');
      return;
    }
    if (currentImportTask?.status === 'paused') {
      await controlHistoryImport('resume');
      return;
    }
    statusMsg.textContent = '正在启动后台历史向量增量回填任务…';
    try {
      const res = await api('/profile/history-import/start', {
        method: 'POST',
        body: {},
        withSite: false,
      });
      statusMsg.textContent = '';
      if (res?.task) {
        renderImportStatus(res.task);
        if (res.task.status === 'running') ensureImportPolling();
      }
      toast('已启动后台历史向量生成任务，离开此页面仍会继续运行');
    } catch (e) {
      statusMsg.textContent = '启动失败：' + e.message;
      toast('启动失败：' + e.message);
    }
  }

  async function controlHistoryImport(action) {
    try {
      const res = await api(`/profile/history-import/${action}`, {
        method: 'POST',
        body: {},
        withSite: false,
      });
      if (res?.task) {
        renderImportStatus(res.task);
        if (res.task.status === 'running') ensureImportPolling();
      }
      if (action === 'pause') toast('已暂停历史向量生成任务');
      else if (action === 'resume') toast('已从断点恢复历史向量生成任务');
      else if (action === 'cancel') toast('已取消任务（已学习的样本已保留）');
      else if (action === 'retry-failed') toast('已开始重试失败的历史记录');
    } catch (e) {
      toast('操作失败：' + e.message);
    }
  }

  async function triggerRebuildProfile() {
    const modelStatus = document.getElementById('modelHistoryStatus');
    const showStatus = (message) => {
      statusMsg.textContent = message;
      if (modelStatus) modelStatus.textContent = message;
    };
    if (!await m3Confirm(
      '将根据当前账号已有的全部学习样本（含实时记录与历史估算样本）重新计算兴趣权重、视觉偏好中心、聚类与运动轨迹，并保留 CTR 校准记录与历史数据。若缺少有效向量将保留原画像。确定重建？',
      { title: '重建用户画像', confirmText: '确认重建' },
    )) return;
    if (rebuildProfileBtn.disabled) return;
    stopPlayback();
    rebuildProfileBtn.disabled = true;
    refitBtn.disabled = true;
    refreshBtn.disabled = true;
    showStatus('正在根据已有学习样本重建用户画像…');
    try {
      const lang = encodeURIComponent(window.i18n?.current || 'zh-CN');
      const res = await api(`/profile/rebuild?lang=${lang}`, {
        method: 'POST',
        body: {},
        withSite: false,
      });
      if (res.visualization) {
        vizData = res.visualization;
        renderAll();
      } else {
        await fetchViz(false, true);
      }
      showStatus('用户画像已原子重建完成。');
      toast('用户画像已重建');
    } catch (e) {
      showStatus('重建失败：' + e.message);
      toast('重建用户画像失败：' + e.message);
    } finally {
      rebuildProfileBtn.disabled = false;
      refitBtn.disabled = false;
      refreshBtn.disabled = false;
    }
  }

  async function triggerRepairTags() {
    const modelStatus = document.getElementById('modelHistoryStatus');
    const modelRepairBtn = document.getElementById('modelRepairTags');
    const showStatus = (message) => {
      statusMsg.textContent = message;
      if (modelStatus) modelStatus.textContent = message;
    };
    if (repairTagsBtn.disabled) return;
    repairTagsBtn.disabled = true;
    if (modelRepairBtn) modelRepairBtn.disabled = true;
    showStatus('正在检查并清理非法标签、重新获取缺失标签并执行 UTD 标准化（保留已有视觉向量）…');
    try {
      const lang = encodeURIComponent(window.i18n?.current || 'zh-CN');
      const res = await api(`/profile/repair-tags?lang=${lang}`, {
        method: 'POST',
        body: {},
        withSite: false,
      });
      if (res.visualization) {
        vizData = res.visualization;
        renderAll();
      } else {
        await fetchViz(false, true);
      }
      const r = res.report || {};
      const msg = `标签修复完成：检查 ${r.samplesChecked ?? 0} 个样本，清理非法标签 ${r.invalidTagsRemoved ?? 0} 个与异常权重 ${r.invalidWeightKeysRemoved ?? 0} 项，补全作品 ${r.worksRefetched ?? 0} 部，保留视觉向量 ${r.embeddingsPreserved ?? 0} 个，有效标签权重 ${r.validTagWeightsAfter ?? 0} 项。`;
      showStatus(msg);
      toast('标签数据修复完成');
    } catch (e) {
      showStatus('标签修复失败：' + e.message);
      toast('修复标签数据失败：' + e.message);
    } finally {
      repairTagsBtn.disabled = false;
      if (modelRepairBtn) modelRepairBtn.disabled = false;
    }
  }

  root.startHistoryImport = startHistoryImport;
  root.repairProfileTags = triggerRepairTags;
  root.refreshProfileMap = () => fetchViz(false, true);
  root.rebuildUserProfile = triggerRebuildProfile;
  root.rebuildHistory = startHistoryImport;

  async function fetchViz(refit = false, preserveView = true) {
    stopPlayback();
    const prevSelected = preserveView ? selectedItem : null;
    statusMsg.textContent = refit ? '正在执行 Procrustes 对齐重投影…' : '正在加载视觉偏好画像…';
    try {
      const lang = encodeURIComponent(window.i18n?.current || 'zh-CN');
      vizData = await api(`/profile/visualization?lang=${lang}${refit ? '&refit=1' : ''}`, { withSite: false });
      statusMsg.textContent = '';
      if (!preserveView) resetViewport();
      renderAll();
      // Preserve active inspector selection across incremental refreshes!
      if (prevSelected && vizData?.status === 'ready') {
        const hit = hitTargets.find((t) => t.kind === prevSelected.kind && t.id === prevSelected.id);
        if (hit) {
          selectedItem = prevSelected;
          renderInspector(hit);
          renderCanvas();
        }
      }
      if (refit) toast('已完成 PCA 投影基准 Procrustes 对齐');
    } catch (e) {
      statusMsg.textContent = '加载失败：' + e.message;
    }
  }

  // Restore any active/paused background job state on mount (without starting a duplicate job!)
  void (async () => {
    try {
      const res = await api('/profile/history-import/status', { withSite: false });
      if (res?.task) {
        lastSeenVizRevision = Number(res.task.vizRevision || 0);
        renderImportStatus(res.task);
        if (res.task.status === 'running') ensureImportPolling();
      }
    } catch {
      // Ignore if unavailable
    }
    await fetchViz(false, true);
  })();
  return root;
}
