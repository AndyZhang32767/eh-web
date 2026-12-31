'use strict';

// Browser validation normally follows the operating system language.
function setupValidation(event) {
  const input = event.target;
  if (!(input instanceof HTMLInputElement) || !input.closest('.setup-shell, .user-editor')) return;
  input.setCustomValidity('');
  if (event.type !== 'invalid') return;
  const state = input.validity;
  let message;
  if (state.badInput || state.stepMismatch) message = '请输入有效的整数。';
  else if (state.valueMissing) message = '请填写此字段。';
  else if (state.typeMismatch) message = '请输入有效的网址。';
  else if (state.patternMismatch) message = '请输入 6 位数字';
  else if (state.tooShort) message = '请输入 6–128 个字符的密码';
  else if (state.rangeOverflow || state.rangeUnderflow) message = '请输入 ' + input.min + '–' + input.max + ' 之间的整数。';
  if (message) input.setCustomValidity(i18n.t(message));
}
document.addEventListener('invalid', setupValidation, true);
document.addEventListener('input', setupValidation, true);

function showSetup(step = 'welcome', settings = {}) {
  const pluginAuthSteps = [];
  const seenAuthGroups = new Set(['eh']);
  for (const p of window.ProviderRegistry?.enabled?.() || []) {
    if (p.builtin || !p.capabilities?.auth?.supported) continue;
    const groupKey = p.capabilities.auth.accountGroup || p.id;
    if (seenAuthGroups.has(groupKey)) continue;
    seenAuthGroups.add(groupKey);
    const ui = p.capabilities.auth.ui;
    pluginAuthSteps.push([
      p.id,
      '平台账号',
      p.metadata?.name || p.id.toUpperCase(),
      ui?.subtitle || '登录后可同步收藏和浏览历史。',
    ]);
  }
  const steps = [
    ['welcome', '欢迎', '欢迎使用 EH Web', '选择界面语言，稍后也可以在管理中更改。'],
    ['password', '管理员密码', '设置管理员密码', '使用 6 位数字保护应用和已绑定的平台账号。'],
    ['remote', '外部访问', '外部访问', '默认仅限本机使用。只在可信网络中允许其他设备访问。'],
    ['ssl', 'SSL', 'SSL 设置', '使用 HTTPS 加密连接。没有证书可以稍后设置。'],
    ['users', '普通用户', '添加普通用户', '为每位用户设置独立密码。保存后可以继续添加。'],
    ['eh', '平台账号', 'E-Hentai / ExHentai', '使用 E-Hentai 账号登录，应用会自动检查 ExHentai 权限。'],
    ...pluginAuthSteps,
    ['downloads', '下载设置', '下载设置'],
    ['appearance', '外观', '选择外观', '选择主题即可预览并保存。'],
    ['window', '窗口与托盘', '窗口与托盘'],
  ];
  if (!(settings.desktop ?? window.ipc?.postMessage)) steps.pop();
  if (step === 'window' && !settings.desktop) step = 'appearance';
  if (!steps.some(([id]) => id === step)) step = 'downloads';
  const index = steps.findIndex(([id]) => id === step);
  const [, group, title, hint] = steps[index];
  const groups = [...new Set(steps.map(row => row[1]))];
  const current = groups.indexOf(group);
  const next = steps[index + 1]?.[0] || 'done';
  const previous = steps[index - 1]?.[0];
  const heading = h('h1', { tabindex: -1 }, title);
  const error = h('div', { role: 'alert', class: 'error' });
  const content = h('div', { class: 'setup-content' });
  const actions = h('footer', {});
  const progress = h('ol', {}, groups.map((label, i) =>
    h('li', { 'aria-current': i === current ? 'step' : null },
      h('span', { 'aria-hidden': 'true' }, i < current ? '✓' : String(i + 1)), label)));
  const fill = h('span', { style: { transform: 'scaleX(' + (index + 1) / steps.length + ')' } });
  const meter = h('div', { class: 'setup-meter', role: 'progressbar', 'aria-label': '设置进度',
    'aria-valuemax': steps.length, 'aria-valuenow': index + 1 }, fill);
  const shell = h('div', { class: 'setup-shell', 'data-step': step },
    h('aside', {}, h('div', { class: 'setup-brand' }, h('img', { src: 'app.png', alt: '', width: 36, height: 36 }), 'EH Web'), progress),
    h('section', { class: 'setup-page' },
      h('header', {}, meter,
        h('span', {}, (index + 1) + ' / ' + steps.length)),
      heading, hint && h('p', { class: 'setup-hint' }, hint), content, error, actions));

  const post = (path, body) => api(path, { method: 'POST', body, withSite: false });
  async function move(destination) {
    if (!shell.isConnected) return;
    if (index < 2) return showSetup(destination);
    if (step === 'appearance' || step === 'window') {
      await (step === 'appearance' ? appearanceWrite : closeActionWrite);
      if (content.querySelector('.appearance-status.error')) return;
    }
    const saved = await post('/admin/settings', { setupStep: destination });
    if (!shell.isConnected) return;
    if (destination !== 'done') return showSetup(destination, saved);
    await showSetupComplete(shell);
  }
  const advance = () => move(next);
  async function run(task) {
    if (shell.inert || content.querySelector('button[type=submit][disabled]')) return;
    shell.inert = true;
    shell.setAttribute('aria-busy', 'true');
    error.textContent = '';
    try { await task(); }
    catch (e) { error.textContent = e.message; }
    finally {
      shell.inert = false;
      shell.removeAttribute('aria-busy');
    }
  }
  const action = (label, task, style = '') => h('button', {
    type: 'button', class: style, onclick: () => run(task),
  }, label);
  if (previous && step !== 'remote') actions.append(action('返回', () => move(previous)));
  actions.append(h('div', { class: 'setup-space' }));
  let primary = next === 'done' ? '完成设置' : '下一步';
  let proceed = advance;
  let optional = ['ssl', 'users', 'downloads'].includes(step);
  const field = (label, attrs) => {
    const input = h('input', { required: true, ...attrs });
    content.append(h('label', {}, label, input));
    return input;
  };
  if (step === 'welcome') {
    content.append(languageSettingsPanel());
    primary = '开始设置';
  } else if (step === 'password') {
    const attrs = { type: 'password', autocomplete: 'new-password', ...passcodeAttributes };
    const pass = field('管理员密码', attrs);
    const confirm = field('确认密码', attrs);
    proceed = async () => {
      if (pass.value !== confirm.value) throw new Error('两次输入的密码不一致');
      const session = await post('/session/setup', { password: pass.value, language: i18n.current });
      pass.value = confirm.value = '';
      try { await openApp(session); }
      catch { await showGate(); }
    };
    primary = '保存并继续';
  } else if (['remote', 'ssl', 'downloads'].includes(step)) {
    const panel = step === 'remote' ? remoteAccessPanel(advance, settings)
      : step === 'ssl' ? sslSettingsPanel(advance) : downloadSettingsPanel(advance);
    const form = panel.querySelector('form');
    const submit = form.querySelector('button[type=submit]');
    submit.hidden = true;
    content.append(panel);
    primary = '保存并继续';
    proceed = () => {
      if (form.hidden || submit.matches(':disabled')) {
        if (panel.dataset.ready) return advance();
        return showSetup(step, settings);
      }
      shell.inert = false;
      form.requestSubmit();
    };
  } else if (step === 'users') {
    content.append(userManagementPanel());
  } else if (step === 'appearance') {
    content.append(appearanceSettingsPanel());
  } else if (step === 'window') {
    content.append(desktopWindowPanel(settings));
  } else {
    const prov = window.ProviderRegistry?.get?.(step);
    const auth = prov?.capabilities?.auth;
    const summaryKey = auth?.ui?.status?.summaryKey || step;
    const connected = step === 'eh' ? settings.cookies.ipb_member_id && settings.cookies.ipb_pass_hash : Boolean(settings[summaryKey]?.loggedIn);
    if (connected) {
      content.append(h('p', { role: 'status' }, '账号已连接'));
    } else {
      optional = true;
      const isApiKey = auth?.kind === 'api_key';
      const primaryMethod = auth?.ui?.loginMethods?.[0];
      const username = !isApiKey && field('用户名', { autocomplete: 'username' });
      const secret = field(isApiKey ? 'API Key' : '密码', { type: 'password', autocomplete: isApiKey ? 'off' : 'current-password', 'data-api-key': isApiKey });
      if (step === 'eh' && desktopWebLogin) {
        content.append(action('Web 登录', () => window.ipc.postMessage('open-web-login:' + settings.proxy)));
        shell.addEventListener('eh:connected', () => run(advance));
      }
      if (primaryMethod?.helpLink?.href) {
        content.append(h('a', { href: primaryMethod.helpLink.href, target: '_blank', rel: 'noopener noreferrer' }, primaryMethod.helpLink.label || '获取凭证'));
      }
      primary = '登录并继续';
      const endpoint = primaryMethod?.endpoint || (step === 'eh' ? '/admin/login' : `/providers/${encodeURIComponent(step)}/admin/login`);
      proceed = async () => {
        const result = await post(endpoint,
          isApiKey ? { apiKey: secret.value.trim() } : { username: username.value.trim(), password: secret.value });
        secret.value = '';
        if (result.ex && !result.ex.ok) toast('ExHentai：' + (result.ex.reason || '无权限'));
        await advance();
      };
    }
  }
  if (optional) actions.append(action('跳过', advance, 'setup-skip'));
  if (content.querySelector(':scope > label')) {
    const form = h('form', { class: 'form', id: 'setupForm', onsubmit: event => {
      event.preventDefault();
      run(proceed);
    } }, ...content.children);
    content.replaceChildren(form);
    actions.append(h('button', { type: 'submit', form: form.id, class: 'primary' }, primary));
  } else {
    actions.append(action(primary, proceed, 'primary'));
  }
  const from = $main.querySelector('.setup-shell')?.dataset.step;
  const oldIndex = steps.findIndex(([id]) => id === from);
  if (oldIndex >= 0) shell.classList.add('setup-continuing');
  $main.replaceChildren(shell);
  heading.focus({ preventScroll: true });
  if (oldIndex < 0 || oldIndex === index || !window.AppMotion?.full()) return;

  const { play, profiles } = window.AppMotion;
  const offset = index > oldIndex ? 20 : -20;
  for (const node of [heading, shell.querySelector('.setup-hint'), content]) {
    if (!node) continue;
    play(node, [
      { opacity: 0, transform: 'translateX(' + offset + 'px)' },
      { opacity: 1, transform: 'translateX(0)' },
    ], { ...profiles.effects, duration: 260 });
  }
  play(fill, [
    { transform: 'scaleX(' + (oldIndex + 1) / steps.length + ')' },
    { transform: fill.style.transform },
  ], { ...profiles.effects, duration: 320 });
  if (steps[oldIndex][1] !== group) {
    play(progress.querySelector('[aria-current] span'), [
      { transform: 'scale(.8)' }, { transform: 'scale(1)' },
    ], profiles['spatial-fast']);
  }
}

async function showSetupComplete(shell) {
  const { play, profiles } = window.AppMotion;
  const fadeOut = async node => {
    const fade = play(node, [{ opacity: 1 }, { opacity: 0 }], { duration: 160, fill: 'forwards' });
    await fade?.finished.catch(() => {});
  };
  // Keep the card in place while its two columns give way to the completion message.
  await Promise.all([...shell.children].map(fadeOut));
  if (!shell.isConnected) return;

  const mark = h('div', { class: 'setup-check', 'aria-hidden': 'true' });
  const title = h('h1', { tabindex: -1 }, '设置完成');
  const copy = h('div', {}, title, h('p', {}, '一切准备就绪，现在可以开始使用了。'));
  const error = h('div', { class: 'error', role: 'alert' });
  const start = h('button', { type: 'button', class: 'primary' }, '开始使用');
  const card = h('section', { class: 'setup-shell setup-continuing setup-complete' }, mark, copy, start, error);
  start.addEventListener('click', async () => {
    start.disabled = true;
    error.textContent = '';
    try {
      await openApp({ admin: true }, () => fadeOut(card));
      if (!appAuthed) return;
      route({ noEnterAnim: true });
      for (const node of [document.getElementById('topbar'), $main]) {
        play(node, [{ opacity: 0 }, { opacity: 1 }], { duration: 220 });
      }
    } catch (e) {
      card.getAnimations().forEach(animation => animation.cancel());
      error.textContent = e.message;
      start.disabled = false;
    }
  });
  shell.replaceWith(card);
  title.focus({ preventScroll: true });
  play(mark, [
    { opacity: 0, transform: 'scale(.64)' },
    { opacity: 1, transform: 'scale(1)' },
  ], { ...profiles['spatial-fast'], duration: 280 });
  for (const [node, delay] of [[copy, 100], [start, 170]]) {
    play(node, [{ opacity: 0 }, { opacity: 1 }], { delay, duration: 180, fill: 'backwards' });
  }
}
