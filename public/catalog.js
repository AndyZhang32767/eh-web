'use strict';

function lastSearchTerm(value) {
  let start = 0;
  let quoted = false;
  for (let index = 0; index < value.length; index++) {
    if (value[index] === '"') quoted = !quoted;
    else if (!quoted && /\s/.test(value[index])) start = index + 1;
  }
  return value.slice(start);
}

function attachTagSuggestions(input, list, mode, onSelect, extra = {}) {
  const keyboardSearch = mode === 'search';
  let timer;
  let request;
  let requestedTerm;
  let options = [];
  let optionEntries = [];
  let active = -1;
  let motionGen = 0;
  let isOpen = false;
  let dropdownMode = 'none';
  let lastActiveCandidate = null;
  let pendingDoubleSpace = null;
  let inFlightHistory = false;
  if (keyboardSearch) {
    input.setAttribute('role', 'combobox');
    input.setAttribute('aria-autocomplete', 'list');
    input.setAttribute('aria-expanded', 'false');
    list.setAttribute('role', 'listbox');
  }
  function resetState() {
    list.hidden = true;
    list.inert = false;
    list.replaceChildren();
    options = [];
    optionEntries = [];
    active = -1;
    dropdownMode = 'none';
    lastActiveCandidate = null;
  }
  function close(immediate = false) {
    clearTimeout(timer);
    request?.abort();
    requestedTerm = undefined;
    inFlightHistory = false;
    if (keyboardSearch) {
      input.setAttribute('aria-expanded', 'false');
      input.removeAttribute('aria-activedescendant');
    }
    const wasOpen = isOpen && !list.hidden;
    isOpen = false;
    const gen = ++motionGen;
    if (!wasOpen || immediate || !window.AppMotion?.full()) {
      resetState();
      return;
    }
    list.inert = true;
    options = [];
    optionEntries = [];
    active = -1;
    dropdownMode = 'none';
    lastActiveCandidate = null;
    const animation = window.AppMotion.menu(list, false, false);
    const finish = () => {
      if (gen !== motionGen) return;
      resetState();
    };
    if (animation) animation.finished.catch(() => {}).then(finish);
    else finish();
  }
  function highlight(index, scroll = false) {
    if (active >= 0 && options[active]) options[active].setAttribute('aria-selected', 'false');
    active = (index + options.length) % options.length;
    const option = options[active];
    option.setAttribute('aria-selected', 'true');
    input.setAttribute('aria-activedescendant', option.id);
    if (scroll) option.scrollIntoView({ block: 'nearest' });
    if (keyboardSearch && dropdownMode === 'suggest' && optionEntries[active]) {
      const { raw, last, operator } = query();
      lastActiveCandidate = {
        raw,
        prefixBeforeTerm: raw.slice(0, -last.length),
        operator,
        entry: optionEntries[active],
      };
    } else {
      lastActiveCandidate = null;
    }
  }
  const isJm = () => window.ProviderRegistry?.caps(extra.getSite?.() || '')?.search?.syntaxMode === 'jm';
  function query() {
    const raw = input.value;
    const last = mode === 'search' ? lastSearchTerm(raw) : raw;
    const operator = mode === 'search'
      ? (isJm() ? last.match(/^[+-]?/)[0] : last.match(/^[~-]?(?:weak:)?/)[0])
      : '';
    return { raw, last, operator, term: last.slice(operator.length).trim() };
  }
  function formatEntryQuery(entry) {
    if (!isJm()) return entry.query;
    const label = String(entry.translation || '').trim().replaceAll('"', '');
    return /\s/.test(label) ? `"${label}"` : label;
  }
  function replacement(entry) {
    if (!keyboardSearch) return entry.key;
    const { raw, last, operator } = query();
    return `${raw.slice(0, -last.length)}${operator}${formatEntryQuery(entry)} `;
  }
  function applyCandidate(prefixBeforeTerm, operator, entry) {
    const queryPart = formatEntryQuery(entry);
    const next = `${prefixBeforeTerm}${operator}${queryPart} `;
    if (input.maxLength >= 0 && next.length > input.maxLength) return false;
    input.value = next;
    input.focus();
    input.setSelectionRange(next.length, next.length);
    pendingDoubleSpace = null;
    lastActiveCandidate = null;
    close();
    onSelect?.(operator, { ...entry, completedQuery: queryPart });
    return true;
  }
  function renderHistoryTerms(rawQuery, labels) {
    const pasted = pasteEntries(rawQuery);
    if (pasted) return h('span', { class: 'history-text' }, pasted.length + '个粘贴链接');
    const labelMap = new Map((labels || []).map((item) => [item.term, item]));
    const container = h('div', { class: 'suggestion-history-terms' });
    const tokens = String(rawQuery || '').match(/(?:[^\s"]+|"[^"]*")+/g) || [];
    for (const tok of tokens) {
      const info = labelMap.get(tok);
      if (info?.label) {
        const cond = info.kind ? ` jm-cond-${info.kind}` : '';
        container.append(h('span', { class: `history-tag-chip${cond}`, title: tok }, info.label));
      } else {
        container.append(h('span', { class: 'history-text' }, tok));
      }
    }
    return container;
  }
  function showHistory(force = false) {
    if (!keyboardSearch || document.activeElement !== input || !extra.isEmpty?.()) return;
    if (!force && requestedTerm === '__history__' && (inFlightHistory || (isOpen && !list.hidden))) return;
    clearTimeout(timer);
    request?.abort();
    requestedTerm = '__history__';
    inFlightHistory = true;
    const controller = new AbortController();
    request = controller;
    const site = extra.getSite?.() || 'eh';
    const meta = window.ProviderRegistry?.meta(site);
    const siteLabel = meta?.searchBucket === 'eh' ? 'EH / EX' : (meta?.name || site.toUpperCase());
    void (async () => {
      try {
        if (extra.beforeHistoryFetch) await extra.beforeHistoryFetch();
        if (controller.signal.aborted || !input.isConnected || document.activeElement !== input || !extra.isEmpty?.()) return;
        const entries = await api('/search-history', { signal: controller.signal });
        if (controller.signal.aborted || !input.isConnected || document.activeElement !== input || !extra.isEmpty?.()) return;
        const opening = !isOpen || list.hidden;
        ++motionGen;
        isOpen = true;
        dropdownMode = 'history';
        lastActiveCandidate = null;
        optionEntries = [];
        active = -1;
        list.inert = false;
        if (!Array.isArray(entries) || !entries.length) {
          options = [];
          list.replaceChildren(
            h('li', { class: 'suggestions-head', role: 'presentation' }, `最近搜索 · ${siteLabel}`),
            h('li', { class: 'suggestions-empty', role: 'presentation' }, '暂无搜索记录'),
          );
          list.hidden = false;
          list.scrollTop = 0;
          input.setAttribute('aria-expanded', 'true');
          input.removeAttribute('aria-activedescendant');
          if (opening) window.AppMotion?.menu(list, true, false);
          return;
        }
        const rows = [];
        options = [];
        for (let index = 0; index < entries.length; index++) {
          const entry = entries[index];
          const mainBtn = h('button', {
            type: 'button',
            id: `${list.id}-h-${index}`,
            class: 'suggestion-history-btn',
            role: 'option',
            tabindex: '-1',
            'aria-selected': 'false',
            onmousedown: (ev) => ev.preventDefault(),
            onclick: () => {
              close(true);
              extra.onHistorySelect?.(entry.query);
            },
          }, renderHistoryTerms(entry.query, entry.labels));
          const removeBtn = h('button', {
            type: 'button',
            class: 'suggestion-remove',
            tabindex: '-1',
            'aria-label': '删除此条搜索记录',
            title: '删除',
            onmousedown: (ev) => ev.preventDefault(),
            onclick: async (ev) => {
              ev.stopPropagation();
              removeBtn.disabled = true;
              try {
                await api('/search-history/remove', { method: 'POST', body: { query: entry.query } });
                if (document.activeElement === input && extra.isEmpty?.()) showHistory(true);
              } catch {
                removeBtn.disabled = false;
              }
            },
          });
          options.push(mainBtn);
          rows.push(h('li', { class: 'suggestion-history-row', role: 'presentation' }, mainBtn, removeBtn));
        }
        list.replaceChildren(
          h('li', { class: 'suggestions-head', role: 'presentation' }, `最近搜索 · ${siteLabel}`),
          ...rows,
        );
        list.hidden = false;
        list.scrollTop = 0;
        input.setAttribute('aria-expanded', 'true');
        input.removeAttribute('aria-activedescendant');
        if (opening) window.AppMotion?.menu(list, true, false);
      } catch {
        if (!controller.signal.aborted) requestedTerm = undefined;
      } finally {
        if (request === controller) inFlightHistory = false;
      }
    })();
  }
  function refresh(event) {
    if (keyboardSearch && document.activeElement === input && !event?.isComposing && extra.isEmpty?.()) {
      showHistory(false);
      return;
    }
    const { term } = query();
    if (!event?.isComposing && document.activeElement === input && event && term === requestedTerm && dropdownMode === 'suggest') return;
    clearTimeout(timer);
    request?.abort();
    if (event?.isComposing || document.activeElement !== input || !term || term.length > 200 || term.endsWith('$') || term.endsWith('$"')) {
      close();
      return;
    }
    requestedTerm = term;
    const controller = new AbortController();
    request = controller;
    timer = setTimeout(async () => {
      try {
        const results = await api('/tags/suggest?' + new URLSearchParams({ q: term }), { withSite: false, signal: controller.signal });
        if (controller.signal.aborted || query().term !== term || !input.isConnected || document.activeElement !== input) return;
        const matchedEntries = [];
        const nextOptions = results.flatMap((entry, index) => {
          if (input.maxLength >= 0 && replacement(entry).length > input.maxLength) return [];
          matchedEntries.push(entry);
          return h('button', {
            type: 'button',
            ...(keyboardSearch ? { id: `${list.id}-${index}`, role: 'option', tabindex: '-1', 'aria-selected': 'false' } : {}),
            onmousedown: (event) => event.preventDefault(), onclick: () => {
              const { raw, last, operator } = query();
              applyCandidate(raw.slice(0, -last.length), operator, entry);
            },
          }, h('span', {}, entry.translation), h('small', {}, entry.key));
        });
        if (!nextOptions.length) {
          close();
          return;
        }
        const opening = !isOpen || list.hidden;
        ++motionGen;
        isOpen = true;
        dropdownMode = 'suggest';
        options = nextOptions;
        optionEntries = matchedEntries;
        active = -1;
        list.inert = false;
        list.replaceChildren(...options.map(option => h('li', keyboardSearch ? { role: 'presentation' } : {}, option)));
        list.hidden = false;
        if (keyboardSearch) {
          list.scrollTop = 0;
          input.setAttribute('aria-expanded', 'true');
          highlight(0);
        }
        if (opening) window.AppMotion?.menu(list, true, false);
      } catch {
        if (!controller.signal.aborted) requestedTerm = undefined;
      }
    }, 45);
  }
  input.addEventListener('input', (event) => {
    if (keyboardSearch && !event.isComposing) {
      const val = input.value;
      if (pendingDoubleSpace) {
        const recent = Date.now() - pendingDoubleSpace.ts < 800;
        const isSecondSpace = val === pendingDoubleSpace.rawWithOneSpace + ' '
          || val === pendingDoubleSpace.rawWithOneSpace + '\u3000'
          || (recent && val === pendingDoubleSpace.rawBefore + '. ');
        if (isSecondSpace && input.selectionStart === val.length && input.selectionEnd === val.length) {
          const cand = pendingDoubleSpace;
          pendingDoubleSpace = null;
          applyCandidate(cand.prefixBeforeTerm, cand.operator, cand.entry);
          return;
        }
        if (val !== pendingDoubleSpace.rawWithOneSpace) {
          pendingDoubleSpace = null;
        }
      } else if (lastActiveCandidate && (val === lastActiveCandidate.raw + ' ' || val === lastActiveCandidate.raw + '\u3000')
        && input.selectionStart === val.length && input.selectionEnd === val.length) {
        pendingDoubleSpace = {
          rawBefore: lastActiveCandidate.raw,
          rawWithOneSpace: val,
          prefixBeforeTerm: lastActiveCandidate.prefixBeforeTerm,
          operator: lastActiveCandidate.operator,
          entry: lastActiveCandidate.entry,
          ts: Date.now(),
        };
      }
    }
    refresh(event);
  });
  input.addEventListener('compositionend', refresh);
  input.addEventListener('focus', refresh);
  if (keyboardSearch) input.addEventListener('click', refresh);
  input.addEventListener('keydown', (event) => {
    if (event.isComposing) return;
    if (keyboardSearch && event.key === ' ') {
      const atEnd = input.selectionStart === input.value.length && input.selectionEnd === input.value.length;
      if (pendingDoubleSpace && input.value === pendingDoubleSpace.rawWithOneSpace && atEnd) {
        event.preventDefault();
        const cand = pendingDoubleSpace;
        pendingDoubleSpace = null;
        applyCandidate(cand.prefixBeforeTerm, cand.operator, cand.entry);
        return;
      }
      if (!list.hidden && dropdownMode === 'suggest' && active >= 0 && optionEntries[active] && atEnd) {
        const { raw, last, operator } = query();
        pendingDoubleSpace = {
          rawBefore: raw,
          rawWithOneSpace: raw + ' ',
          prefixBeforeTerm: raw.slice(0, -last.length),
          operator,
          entry: optionEntries[active],
          ts: Date.now(),
        };
      }
    }
    if (list.hidden) return;
    if (event.key === 'Escape') {
      pendingDoubleSpace = null;
      close();
    }
    if (keyboardSearch) {
      if (event.key === 'ArrowUp' || event.key === 'ArrowDown') {
        if (!options.length) return;
        event.preventDefault();
        highlight(active + (event.key === 'ArrowDown' ? 1 : -1), true);
      }
      if ((event.key === 'Tab' && !event.shiftKey && active >= 0)
        || (dropdownMode === 'history' && event.key === 'Enter' && active >= 0)) {
        event.preventDefault();
        options[active].click();
      }
      return;
    }
    if (event.key === 'ArrowDown' && !list.hidden) {
      event.preventDefault();
      list.querySelector('button')?.focus();
    }
  });
  list.addEventListener('keydown', (event) => {
    const options = [...list.querySelectorAll('button')];
    const index = options.indexOf(event.target);
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      (options[index + (event.key === 'ArrowDown' ? 1 : -1)] || input).focus();
    }
    if (event.key === 'Escape') { close(); input.focus(); }
  });
  const onBlur = (event) => {
    if (input.closest('.search-tokens')?.dataset.reordering === '1') return;
    if (event.relatedTarget !== input && !list.contains(event.relatedTarget)) {
      pendingDoubleSpace = null;
      close();
    }
  };
  input.addEventListener('focusout', onBlur);
  list.addEventListener('focusout', onBlur);
  return { close, refresh };
}

function bindSearchTokens(input, display, getSite) {
  let request;
  let timer;
  let tokens = [];
  let cursorIndex = 0;
  const placeholder = input.placeholder;
  const isJm = () => window.ProviderRegistry?.caps(getSite?.() || '')?.search?.syntaxMode === 'jm';

  function joinParts(parts) {
    let out = '';
    for (const raw of parts) {
      if (!raw) continue;
      if (out && !/\s$/.test(out) && !/^\s/.test(raw)) out += ' ';
      out += raw;
    }
    return out;
  }

  const committedText = () => joinParts(tokens.map((part) => part.raw));
  const value = () => joinParts([
    ...tokens.slice(0, cursorIndex).map((part) => part.raw),
    input.value,
    ...tokens.slice(cursorIndex).map((part) => part.raw),
  ]);

  function jmTokenMeta(term) {
    const condClass = term.startsWith('+') ? 'jm-cond-and' : term.startsWith('-') ? 'jm-cond-not' : 'jm-cond-or';
    const stripped = term.replace(/^[+-]/, '').replaceAll('"', '').trim();
    if (!stripped) return null;
    const prefixOp = term.startsWith('+') ? '+' : term.startsWith('-') ? '-' : '';
    return { label: `${prefixOp}${stripped}`, condClass };
  }

  function syncInputSizing() {
    const inline = cursorIndex < tokens.length;
    input.classList.toggle('is-inline-caret', inline);
    if (inline) {
      let widthCh = 0;
      for (const ch of input.value) widthCh += ch.charCodeAt(0) > 0x7f ? 2 : 1;
      input.style.setProperty('--input-ch', String(widthCh));
    } else {
      input.style.removeProperty('--input-ch');
    }
  }

  function cancel() {
    clearTimeout(timer);
    request?.abort();
  }

  function removeTokenAt(idx) {
    if (idx < 0 || idx >= tokens.length) return;
    cancel();
    tokens.splice(idx, 1);
    if (idx < cursorIndex) cursorIndex -= 1;
    cursorIndex = Math.max(0, Math.min(cursorIndex, tokens.length));
    render(true);
    input.dispatchEvent(new Event('input'));
  }

  function stashInputAtCursor() {
    const trimmed = input.value.trim();
    if (!trimmed) {
      input.value = '';
      return false;
    }
    tokens.splice(cursorIndex, 0, { raw: `${trimmed} ` });
    input.value = '';
    return true;
  }

  function absorbPlainToken(idx, caretAtEnd) {
    if (idx < 0 || idx >= tokens.length || tokens[idx].label) return false;
    const text = tokens.splice(idx, 1)[0].raw.trim();
    cursorIndex = idx;
    input.value = text;
    const pos = caretAtEnd ? text.length : 0;
    render(true, pos);
    return true;
  }

  function moveCursorTo(targetIdx) {
    cancel();
    const clamped = Math.max(0, Math.min(targetIdx, tokens.length));
    if (clamped === cursorIndex) {
      input.focus({ preventScroll: true });
      return;
    }
    let nextIdx = clamped;
    if (stashInputAtCursor() && clamped > cursorIndex) {
      nextIdx += 1;
    }
    cursorIndex = Math.max(0, Math.min(nextIdx, tokens.length));
    render(true, 0);
  }

  function renderPart(part, idx) {
    if (!part.label) {
      return h('span', {
        class: 'search-token-text',
        onmousedown: (ev) => ev.preventDefault(),
        onclick: () => {
          cancel();
          const stashed = stashInputAtCursor();
          const targetIdx = stashed && idx >= cursorIndex ? idx + 1 : idx;
          absorbPlainToken(targetIdx, true);
        },
      }, part.raw.trim());
    }
    const chip = h('span', {
      class: `search-token${part.condClass ? ` ${part.condClass}` : ''}`,
      title: part.raw.trim(),
      onmousedown: (ev) => {
        if (!ev.target.closest('.search-token-remove')) ev.preventDefault();
      },
      onclick: (ev) => {
        if (ev.target.closest('.search-token-remove')) return;
        const rect = chip.getBoundingClientRect();
        const target = ev.clientX < rect.left + rect.width / 2 ? idx : idx + 1;
        moveCursorTo(target);
      },
    },
      h('span', { class: 'search-token-label' }, part.label),
      h('button', {
        type: 'button',
        class: 'search-token-remove',
        'aria-label': `删除 ${part.label}`,
        title: '删除',
        tabindex: '-1',
        onmousedown: (ev) => ev.preventDefault(),
        onclick: (ev) => {
          ev.stopPropagation();
          removeTokenAt(idx);
        },
      }, '×'));
    return chip;
  }

  function render(forceFocus = false, caretPos = null) {
    const wasFocused = forceFocus || document.activeElement === input;
    const savedStart = caretPos !== null ? caretPos : (input.selectionStart ?? input.value.length);
    const savedEnd = caretPos !== null ? caretPos : (input.selectionEnd ?? input.value.length);
    const before = tokens.slice(0, cursorIndex).map((part, i) => renderPart(part, i));
    const after = tokens.slice(cursorIndex).map((part, i) => renderPart(part, cursorIndex + i));
    const nodes = [...before, input, ...after];
    if (cursorIndex < tokens.length) {
      nodes.push(h('span', {
        class: 'search-tokens-tail',
        'aria-hidden': 'true',
        onmousedown: (ev) => ev.preventDefault(),
        onclick: () => moveCursorTo(tokens.length),
      }));
    }
    display.dataset.reordering = '1';
    try {
      display.replaceChildren(...nodes);
      display.classList.toggle('has-tokens', tokens.length > 0);
      input.placeholder = tokens.length ? '' : placeholder;
      input.maxLength = Math.max(0, 500 - committedText().length);
      syncInputSizing();
      if (wasFocused) {
        input.focus({ preventScroll: true });
        const maxLen = input.value.length;
        input.setSelectionRange(Math.min(savedStart, maxLen), Math.min(savedEnd, maxLen));
      }
    } finally {
      delete display.dataset.reordering;
    }
    input.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    window.syncEhSearchUi?.();
  }

  function commit(raw, labels, condClasses = null) {
    if (!input.value.startsWith(raw)) return;
    const additions = [];
    let end = 0;
    for (const found of raw.matchAll(/(?:[^\s"]+|"[^"]*")+/g)) {
      const term = found[0];
      const label = labels.get(term);
      const start = found.index;
      if (!label) continue;
      const termEnd = start + term.length;
      const next = termEnd + (raw.slice(termEnd).match(/^\s*/)?.[0].length || 0);
      if (end < start) {
        const plain = raw.slice(end, start).trim();
        if (plain) additions.push({ raw: `${plain} ` });
      }
      additions.push({ raw: raw.slice(start, next), label, condClass: condClasses?.get(term) || '' });
      end = next;
    }
    if (!end) return;
    const focused = document.activeElement === input;
    const start = input.selectionStart ?? input.value.length;
    const finish = input.selectionEnd ?? input.value.length;
    if (focused && start < end) return;
    if (!/\s$/.test(additions.at(-1).raw)) additions.at(-1).raw += ' ';
    tokens.splice(cursorIndex, 0, ...additions);
    cursorIndex += additions.length;
    input.value = input.value.slice(end);
    render(focused, focused ? Math.max(0, start - end) : null);
    if (focused) {
      input.setSelectionRange(Math.max(0, start - end), Math.max(0, finish - end));
      input.dispatchEvent(new Event('input'));
    }
  }

  function commitJm(raw = input.value) {
    const labels = new Map();
    const condClasses = new Map();
    for (const found of raw.matchAll(/(?:[^\s"]+|"[^"]*")+/g)) {
      const term = found[0];
      const meta = jmTokenMeta(term);
      if (!meta) continue;
      labels.set(term, meta.label);
      condClasses.set(term, meta.condClass);
    }
    if (labels.size) commit(raw, labels, condClasses);
  }

  async function refresh(raw = input.value) {
    cancel();
    if (isJm()) {
      commitJm(raw);
      return;
    }
    if (!raw.includes('$')) return;
    const controller = new AbortController();
    request = controller;
    try {
      const labels = await api('/tags/search-labels?' + new URLSearchParams({ q: raw }),
        { withSite: false, signal: controller.signal });
      if (!controller.signal.aborted) commit(raw, new Map(labels.map(({ term, label }) => [term, label])));
    } catch { /* The query can still be edited as text. */ }
  }

  input.addEventListener('input', event => {
    cancel();
    syncInputSizing();
    if (event.isComposing) return;
    const raw = input.value;
    const complete = raw.slice(0, raw.length - lastSearchTerm(raw).length);
    if (isJm()) {
      if (complete.trim()) timer = setTimeout(() => commitJm(complete), 40);
      return;
    }
    if (complete.includes('$')) timer = setTimeout(() => refresh(complete), 90);
  });
  input.addEventListener('blur', () => {
    if (display.dataset.reordering === '1') return;
    void refresh();
  });
  input.addEventListener('keydown', event => {
    if (event.isComposing || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey) return;
    const start = input.selectionStart ?? 0;
    const end = input.selectionEnd ?? 0;
    if (event.key === 'ArrowLeft' && start === 0 && end === 0 && cursorIndex > 0) {
      event.preventDefault();
      cancel();
      stashInputAtCursor();
      cursorIndex -= 1;
      if (!absorbPlainToken(cursorIndex, true)) render(true, 0);
      return;
    }
    if (event.key === 'ArrowRight' && start === input.value.length && end === input.value.length && cursorIndex < tokens.length) {
      event.preventDefault();
      cancel();
      if (stashInputAtCursor()) cursorIndex += 1;
      if (cursorIndex < tokens.length && !tokens[cursorIndex].label) {
        absorbPlainToken(cursorIndex, false);
      } else {
        cursorIndex = Math.min(cursorIndex + 1, tokens.length);
        render(true, 0);
      }
      return;
    }
    if (event.key === 'Backspace' && start === 0 && end === 0 && cursorIndex > 0) {
      event.preventDefault();
      cancel();
      tokens.splice(cursorIndex - 1, 1);
      cursorIndex -= 1;
      if (cursorIndex > 0 && !tokens[cursorIndex - 1].label) {
        const text = tokens.splice(cursorIndex - 1, 1)[0].raw.trim();
        cursorIndex -= 1;
        input.value = text + (input.value ? ` ${input.value}` : '');
        render(true, text.length);
      } else {
        render(true, 0);
      }
      input.dispatchEvent(new Event('input'));
      return;
    }
    if (event.key === 'Delete' && start === input.value.length && end === input.value.length && cursorIndex < tokens.length) {
      event.preventDefault();
      cancel();
      tokens.splice(cursorIndex, 1);
      render(true, input.value.length);
      input.dispatchEvent(new Event('input'));
    }
  });
  display.addEventListener('mousedown', (ev) => {
    if (ev.target === display) {
      ev.preventDefault();
      const inputRect = input.getBoundingClientRect();
      if (ev.clientX >= inputRect.right) moveCursorTo(tokens.length);
      else input.focus({ preventScroll: true });
    }
  });
  return {
    value,
    set(raw) {
      cancel();
      tokens = [];
      cursorIndex = 0;
      input.value = raw;
      render();
      void refresh();
    },
    refresh,
    select(operator, entry) {
      cancel();
      const raw = input.value;
      const queryPart = entry.completedQuery || entry.query;
      const term = operator + queryPart;
      const condClass = isJm()
        ? (operator.startsWith('+') ? 'jm-cond-and' : operator.startsWith('-') ? 'jm-cond-not' : 'jm-cond-or')
        : '';
      commit(raw, new Map([[term, operator + entry.translation]]), condClass ? new Map([[term, condClass]]) : null);
    },
  };
}

function viewSearchGuide() {
  const examples = [
    ['汉语', '输入中文标签。唯一匹配会自动转换，同名标签可从联想中选定。'],
    ['language:chinese$', '限定语言并精确匹配。末尾的 $ 表示精确标签。'],
    ['parody:"touhou project$"', '含空格的标签用半角双引号括起来。'],
    ['language:chinese$ -language:english$', '空格组合条件，减号排除标签。'],
    ['~language:chinese$ ~language:japanese$', '波浪号用于任一匹配。'],
    ['title:"sample title"', '按作品标题搜索。'],
  ];
  $main.replaceChildren(h('section', { class: 'panel feature-panel' },
    h('h1', {}, '搜索指引'), h('p', {}, '点击示例可直接搜索。中文标签可搭配命名空间，例如「语言:汉语」。'),
    h('ul', { class: 'search-examples' }, examples.map(([query, description]) => h('li', {},
      h('a', { href: '#/list?' + new URLSearchParams({ type: 'home', search: query }) }, h('code', {}, query)),
      h('span', {}, description)))),
    h('a', { href: 'https://ehwiki.org/wiki/Searching', target: '_blank', rel: 'noopener noreferrer' }, 'EHWiki 完整搜索语法')));
}

function aboutPanel({ standalone = false } = {}) {
  const links = [
    ['EH Web 项目仓库', 'https://github.com/AndyZhang32767/eh-web'],
    ['EhViewer_CN_SXJ', 'https://github.com/xiaojieonly/Ehviewer_CN_SXJ'],
    ['EhPanda-Team', 'https://github.com/EhPanda-Team/ehpanda-tag-database'],
    ['EhTagTranslation', 'https://github.com/EhTagTranslation/Database'],
  ];
  return h('section', {
    class: standalone ? 'panel feature-panel' : 'panel',
    id: 'aboutSettings',
  },
  h(standalone ? 'h1' : 'h2', {}, '关于 EH Web'),
  h('p', { class: 'muted' }, '版本 v2.0.0-pre7'),
  h('p', {}, '用于浏览 E-Hentai 和 ExHentai 的自托管网页服务，提供 Windows 桌面应用。'),
  h('ul', {}, links.map(([label, href]) => h('li', {}, h('a', {
    href, target: '_blank', rel: 'noopener noreferrer',
  }, label)))));
}

function viewAbout() {
  $main.replaceChildren(aboutPanel({ standalone: true }));
}

function dictionaryPanel(onChange) {
  const status = h('p', { class: 'muted', role: 'status' }, '正在检查词库…');
  const metaLine = h('p', { class: 'muted', hidden: true });
  const error = h('p', { class: 'error', role: 'alert' });
  const file = h('input', { type: 'file', accept: '.json,application/json', 'aria-label': '导入词库 JSON', hidden: true });
  const sourceSelect = h('select', { id: 'tagSourceSelect', 'aria-label': '词库来源' },
    h('option', { value: 'utd' }, 'UTD 统一词库（默认 · 多语言跨站）'),
    h('option', { value: 'ehpanda' }, 'EhPanda-Team（兼容旧版）'),
    h('option', { value: 'ehtag' }, 'EhTagTranslation/Database（兼容旧版）'));
  const sourceLink = h('a', { href: 'https://github.com/AndyZhang32767/utd', target: '_blank', rel: 'noopener noreferrer' }, 'UTD 词库项目');
  const download = h('button', { type: 'button', class: 'primary' }, '下载／更新词库');
  const checkBtn = h('button', { type: 'button' }, '检查更新');
  const upload = h('button', { type: 'button', onclick: () => file.click() }, '导入 JSON');
  const syncSourceLink = (source) => {
    const src = source === 'ehtag' ? 'ehtag' : source === 'ehpanda' ? 'ehpanda' : 'utd';
    sourceSelect.value = src;
    checkBtn.hidden = src !== 'utd';
    upload.hidden = src === 'utd';
    if (src === 'utd') {
      sourceLink.href = 'https://github.com/AndyZhang32767/utd';
      sourceLink.textContent = 'UTD 词库项目';
    } else if (src === 'ehtag') {
      sourceLink.href = 'https://github.com/EhTagTranslation/Database';
      sourceLink.textContent = 'EhTagTranslation 数据来源';
    } else {
      sourceLink.href = 'https://github.com/EhPanda-Team/ehpanda-tag-database';
      sourceLink.textContent = 'EhPanda-Team 数据来源';
    }
  };
  const display = (data) => {
    const { count, revision, source, version, updatedAt, jmTerms, sha256, fallbackCount } = data || {};
    if (source) syncSourceLink(source);
    if (source === 'utd') {
      if (count) {
        const verText = version ? `v${String(version).replace(/^v/i, '')}` : '';
        const jmText = jmTerms ? ` · JM 词条 ${Number(jmTerms).toLocaleString('zh-CN')}` : '';
        status.textContent = `UTD ${verText} · 已加载 ${Number(count).toLocaleString('zh-CN')} 个概念${jmText}`;
        const details = [];
        if (updatedAt) details.push(`更新时间：${new Date(updatedAt).toLocaleString()}`);
        if (sha256) details.push(`SHA256：${String(sha256).slice(0, 12)}`);
        metaLine.textContent = details.join(' · ');
        metaLine.hidden = !details.length;
      } else {
        status.textContent = fallbackCount
          ? `尚未下载 UTD 词库（当前回退使用旧版 ${Number(fallbackCount).toLocaleString('zh-CN')} 条标签），点击「下载／更新词库」获取最新 UTD。`
          : '尚未下载 UTD 统一词库，点击「下载／更新词库」自动从 GitHub Releases 下载。';
        metaLine.hidden = true;
      }
      return;
    }
    metaLine.hidden = true;
    status.textContent = count
      ? `已加载 ${Number(count).toLocaleString('zh-CN')} 个标签${revision ? ` · ${String(revision).slice(0, 8)}` : ''}`
      : '尚未加载词库，可下载或导入词库 JSON。';
  };
  const update = async (request) => {
    download.disabled = checkBtn.disabled = upload.disabled = sourceSelect.disabled = true;
    error.textContent = '';
    status.textContent = '正在更新词库…';
    try { display(await request()); onChange(); }
    catch (e) { status.textContent = ''; error.textContent = `词库更新失败：${e.message}`; }
    finally { download.disabled = checkBtn.disabled = upload.disabled = sourceSelect.disabled = false; file.value = ''; }
  };
  sourceSelect.addEventListener('change', () => {
    const next = sourceSelect.value;
    syncSourceLink(next);
    update(async () => {
      await api('/admin/settings', { method: 'POST', body: { tagSource: next }, withSite: false });
      return api('/tags/dictionary/update', { method: 'POST', body: {}, withSite: false });
    });
  });
  download.addEventListener('click', () => update(() => api('/tags/dictionary/update', { method: 'POST', body: {}, withSite: false })));
  checkBtn.addEventListener('click', async () => {
    checkBtn.disabled = true;
    error.textContent = '';
    try {
      const info = await api('/tags/utd/check', { withSite: false });
      if (info.updateAvailable) {
        toast(`发现新版本 UTD v${info.remoteVersion}（共 ${Number(info.remoteConcepts || 0).toLocaleString('zh-CN')} 个概念）`);
      } else {
        toast(`当前 UTD v${info.localVersion || info.remoteVersion} 已是最新版本`);
      }
    } catch (e) {
      error.textContent = `检查更新失败：${e.message}`;
    } finally {
      checkBtn.disabled = false;
    }
  });
  file.addEventListener('change', () => {
    const selected = file.files[0];
    if (!selected) return;
    update(async () => {
      if (selected.size > 12 * 1024 * 1024) throw new Error('文件超过 12 MB');
      return api('/tags/dictionary/import', { method: 'POST', body: JSON.parse(await selected.text()), withSite: false });
    });
  });
  const onSynced = (event) => {
    if (!panel.isConnected) {
      window.removeEventListener('eh:tag-dictionary-updated', onSynced);
      return;
    }
    if (event.detail) {
      error.textContent = '';
      display(event.detail);
      onChange();
    }
  };
  window.addEventListener('eh:tag-dictionary-updated', onSynced);
  api('/tags/dictionary', { withSite: false }).then(display, (e) => { status.textContent = e.message; });
  const panel = h('section', { class: 'panel', id: 'tagDictionary' }, h('h2', {}, '标签词库'), status, metaLine, error,
    h('div', { class: 'form' }, h('label', { for: 'tagSourceSelect' }, '词库来源', sourceSelect)),
    h('div', { class: 'row tag-actions' }, download, checkBtn, upload, file, sourceLink));
  return panel;
}

function myTagsPanel(hasAccount) {
  const version = routeVersion;
  const outlet = h('div');
  const description = h('p', { class: 'muted' });
  const siteLink = h('a', { target: '_blank', rel: 'noopener noreferrer' }, '打开站点标签设置');
  const chooseSet = h('select', { 'aria-label': '标签组', hidden: true });
  const keyInput = h('input', { id: 'myTag', placeholder: '中文或 language:chinese', autocomplete: 'off', required: true, 'aria-controls': 'myTagSuggestions' });
  const suggestions = h('ul', { id: 'myTagSuggestions', class: 'suggestions', 'aria-label': '标签建议', hidden: true });
  const { close: closeSuggestions } = attachTagSuggestions(keyInput, suggestions, 'tag');
  const mode = h('select', { 'aria-label': '标签类型' },
    h('option', { value: 'watch' }, '关注'), h('option', { value: 'hide' }, '隐藏'), h('option', { value: 'flag' }, '标记'));
  const color = h('input', { placeholder: '#3377FF', pattern: '#[a-fA-F0-9]{6}', maxlength: 7, 'aria-label': '标记颜色' });
  const weight = h('input', { type: 'number', min: -99, max: 99, value: 10, required: true, 'aria-label': '权重' });
  const submit = h('button', { type: 'submit', class: 'primary' }, '添加标签');
  const message = h('p', { role: 'status', class: 'error' });
  const form = h('form', { class: 'form', hidden: true },
    h('label', { for: 'myTag' }, '新增标签'), h('div', { class: 'tag-picker' }, keyInput, suggestions),
    h('div', { class: 'mytag-options' }, h('label', {}, '类型', mode), h('label', {}, '颜色（可选）', color), h('label', {}, '权重', weight)), submit);

  let selectedSet = '';
  let requestId = 0;
  let changing = false;

  function resolveMyTagsSite() {
    const cur = currentSite();
    if (window.ProviderRegistry?.caps(cur)?.subscription?.tags) return cur;
    for (const candidate of ['ex', 'eh']) {
      if (allowedSites.includes(candidate) && window.ProviderRegistry?.caps(candidate)?.subscription?.tags) {
        return candidate;
      }
    }
    return null;
  }

  const endpoint = (targetSite) => {
    const qs = new URLSearchParams();
    if (targetSite) qs.set('site', targetSite);
    if (selectedSet) qs.set('set', selectedSet);
    const s = qs.toString();
    return '/tags/mine' + (s ? '?' + s : '');
  };

  function syncSiteMeta(targetSite) {
    const site = targetSite || currentSite();
    if (!targetSite) {
      description.textContent = '当前已启用的站点不支持站内标签管理（仅 E-Hentai / ExHentai 支持）。';
      siteLink.hidden = true;
      return;
    }
    siteLink.hidden = false;
    const siteName = site === 'ex' ? 'ExHentai' : 'E-Hentai';
    const note = site !== currentSite() ? `（当前浏览站点不支持站内标签管理，已自动切换为管理 ${siteName} 标签）` : '';
    description.textContent = `同步到 ${siteName} 账号。关注的标签会影响订阅页，隐藏的标签会由站点筛除。${note}`;
    siteLink.href = `https://${site === 'ex' ? 'exhentai' : 'e-hentai'}.org/mytags`;
  }

  function render(result) {
    chooseSet.replaceChildren(...result.sets.map((set) => h('option', { value: set.id, selected: set.selected }, set.name)));
    chooseSet.hidden = result.sets.length < 2;
    selectedSet = chooseSet.value || '';
    form.hidden = false;
    outlet.replaceChildren(result.tags.length ? h('ul', { class: 'mytag-list' }, result.tags.map((tag) => h('li', {},
      h('div', { class: 'history-info' },
        tag.query ? h('a', { href: '#/list?' + new URLSearchParams({ search: tag.query }) }, tag.translation || tag.key) : tag.key,
        h('span', { class: 'muted' }, `${tag.key} · ${tag.watched ? '关注' : tag.hidden ? '隐藏' : '标记'} · 权重 ${tag.weight}${/^#[a-f\d]{6}$/i.test(tag.color) ? ` · ${tag.color}` : ''}`)),
      h('button', { type: 'button', onclick: async () => {
        if (await m3Confirm(`从站点账号移除标签「${tag.translation || tag.key}」？`, { title: '移除标签', confirmText: '移除', danger: true })) void change({ action: 'remove', id: tag.id });
      } }, '移除')))) : h('p', { class: 'muted' }, '此标签组暂无标签。'));
  }

  async function load() {
    const targetSite = resolveMyTagsSite();
    syncSiteMeta(targetSite);
    const id = ++requestId;
    message.textContent = '';
    if (!targetSite) {
      chooseSet.hidden = true;
      form.hidden = true;
      outlet.replaceChildren(h('p', { class: 'muted' }, '启用 E-Hentai 或 ExHentai 后可在此管理站点「我的标签」。'));
      return;
    }
    if (hasAccount && !hasAccount()) {
      chooseSet.hidden = true;
      form.hidden = true;
      outlet.replaceChildren(h('p', { class: 'muted' }, '登录 EH 账号后可管理站点标签。'));
      return;
    }
    outlet.replaceChildren(loading());
    form.hidden = true;
    try {
      const result = await api(endpoint(targetSite), { withSite: false });
      if (id === requestId && version === routeVersion) render(result);
    } catch (e) {
      if (id === requestId && version === routeVersion) outlet.replaceChildren(errorBox(e, load));
    }
  }

  async function change(body) {
    if (changing) return;
    const targetSite = resolveMyTagsSite();
    if (!targetSite) return;
    changing = true;
    chooseSet.disabled = submit.disabled = true;
    message.textContent = '';
    try {
      const result = await api(endpoint(targetSite), { method: 'POST', body, withSite: false });
      if (version !== routeVersion) return;
      if (body.action === 'add') keyInput.value = '';
      render(result);
      toast(body.action === 'add' ? '标签已添加至站点账号' : '标签已移除');
    } catch (e) { message.textContent = e.message; }
    finally { changing = false; chooseSet.disabled = submit.disabled = false; }
  }

  chooseSet.addEventListener('change', () => { selectedSet = chooseSet.value; load(); });
  form.addEventListener('submit', (event) => {
    event.preventDefault();
    closeSuggestions();
    const key = keyInput.value.trim();
    void change({ action: 'add', key, mode: mode.value, color: color.value.trim(), weight: Number(weight.value) });
  });

  const element = h('section', { class: 'panel', id: 'myTagsSettings' },
    h('h2', {}, '我的标签'), description,
    h('p', {}, siteLink),
    chooseSet, form, message, outlet);
  void load();
  return { element, reload: () => { if (!changing) void load(); } };
}

function remoteAccessPanel(onSave, settings) {
  const proxy = onSave && h('input', { type: 'url', name: 'proxy', value: settings.proxy || '',
    placeholder: 'http://127.0.0.1:10808', autocomplete: 'off', spellcheck: 'false' });
  const enabled = h('input', { type: 'checkbox' });
  const port = h('input', { type: 'number', min: 1, max: 65535, required: true, inputmode: 'numeric' });
  const protocol = h('select', {}, h('option', { value: 'http' }, 'HTTP（局域网）'), h('option', { value: 'https' }, 'HTTPS'));
  const save = h('button', { type: 'submit', class: 'primary' }, '应用访问设置');
  const status = h('p', { role: 'status', class: 'muted' }, '正在检查访问状态…');
  const urls = h('ul', { class: 'remote-urls' });
  const error = h('p', { role: 'alert', class: 'error' });
  const tlsHelp = h('p', { class: 'muted' }, '设置 EH_TLS_CERT 和 EH_TLS_KEY 后可启用 HTTPS。');
  const form = h('form', { class: 'form', hidden: true },
    h('label', { class: 'checkbox-label' }, enabled, '允许其他设备访问'),
    h('label', {}, '访问端口', port),
    onSave ? h('label', {}, 'HTTP 代理（留空为直连）', proxy) : h('label', {}, '访问协议', protocol),
    !onSave && h('p', { class: 'muted' }, '同一 Wi‑Fi 的手机可打开下方地址。公网访问请配置 HTTPS、系统防火墙和路由器端口转发。'), tlsHelp, save);
  function render(state) {
    form.closest('section').dataset.ready = 'true';
    form.hidden = !state.canManage;
    status.textContent = state.canManage ? state.running ? `正在监听端口 ${state.port}` : '远程访问已关闭' : '请在服务所在电脑的本机页面修改访问设置。';
    if (state.redirect && state.canManage && state.running) status.textContent = `端口 ${state.port} 正在自动跳转到 HTTPS，可在 SSL设置 中关闭跳转。`;
    error.textContent = state.error || '';
    enabled.checked = state.enabled;
    port.value = state.port;
    protocol.value = state.tls ? 'https' : 'http';
    protocol.options[1].disabled = !state.tlsAvailable && !state.tls;
    tlsHelp.hidden = Boolean(onSave) || state.tlsAvailable;
    urls.replaceChildren(...state.urls.map((url) => h('li', {}, h('a', { href: url, target: '_blank', rel: 'noopener noreferrer' }, url))));
  }
  form.addEventListener('submit', async (event) => {
    event.preventDefault();
    save.disabled = true;
    error.textContent = '';
    try {
      if (onSave && proxy.value.trim() !== settings.proxy) {
        const saved = await api('/admin/settings', { method: 'POST', body: { proxy: proxy.value.trim() }, withSite: false });
        settings.proxy = saved.proxy;
      }
      render(await api('/admin/remote-access', { method: 'POST', body: { enabled: enabled.checked, port: Number(port.value), tls: protocol.value === 'https' }, withSite: false }));
      document.getElementById('sslSettings')?.dispatchEvent(new CustomEvent('eh:remote-port', { detail: Number(port.value) }));
      if (onSave) await onSave(); else toast('访问设置已保存');
    } catch (e) {
      error.textContent = e.message;
      if (onSave) error.scrollIntoView({ block: 'nearest' });
    } finally { save.disabled = false; }
  });
  api('/admin/remote-access', { withSite: false }).then(render, (e) => { status.textContent = e.message; });
  return h('section', { class: 'panel', id: 'remoteAccessSettings' }, h('h2', {}, '远程访问'), status, form, error, urls);
}
