'use strict';

function showSetup(step = 'welcome', settings = {}) {
  const steps = [
    ['welcome', '欢迎', '欢迎使用 EH Web', '选择界面语言，稍后也可以在管理中更改。'],
    ['password', '管理员密码', '设置管理员密码', '使用 6 位数字保护应用和已绑定的平台账号。'],
    ['remote', '外部访问', '外部访问', '默认仅限本机使用。只在可信网络中允许其他设备访问。'],
    ['ssl', 'SSL', 'SSL 设置', '使用 HTTPS 加密连接。没有证书可以稍后设置。'],
    ['users', '普通用户', '添加普通用户', '为每位用户设置独立密码。保存后可以继续添加。'],
    ['eh', '平台账号', 'E-Hentai / ExHentai', '使用 E-Hentai 账号登录，应用会自动检查 ExHentai 权限。'],
    ['nh', '平台账号', 'nHentai', '使用账号设置中生成的 API Key 登录。'],
    ['jm', '平台账号', 'JMComic', '登录后可同步收藏和浏览历史。'],
    ['downloads', '下载设置', '下载设置'],
    ['appearance', '外观', '选择外观', '选择主题即可预览并保存。'],
    ['window', '窗口与托盘', '窗口与托盘'],
  ];
  if (!(settings.desktop ?? window.ipc?.postMessage)) steps.pop();
  if (step === 'window' && !settings.desktop) step = 'appearance';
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
  const shell = h('div', { class: 'setup-shell', 'data-step': step },
    h('aside', {}, h('div', { class: 'setup-brand' }, h('img', { src: 'app.png', alt: '', width: 36, height: 36 }), 'EH Web'), progress),
    h('section', { class: 'setup-page' },
      h('header', {}, h('progress', { max: steps.length, value: index + 1, 'aria-label': '设置进度' }),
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
    await openApp({ admin: true });
    route();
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
    const factory = { remote: remoteAccessPanel, ssl: sslSettingsPanel, downloads: downloadSettingsPanel }[step];
    const panel = factory(advance);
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
    const connected = step === 'eh' ? settings.cookies.ipb_member_id && settings.cookies.ipb_pass_hash : settings[step].loggedIn;
    if (connected) {
      content.append(h('p', { role: 'status' }, '账号已连接'));
    } else {
      optional = true;
      const nh = step === 'nh';
      const username = !nh && field('用户名', { autocomplete: 'username' });
      const secret = field(nh ? 'API Key' : '密码', { type: 'password', autocomplete: nh ? 'off' : 'current-password' });
      if (step === 'eh' && desktopWebLogin) {
        content.append(action('Web 登录', () => window.ipc.postMessage('open-web-login:' + settings.proxy)));
        shell.addEventListener('eh:connected', () => run(advance));
      }
      if (nh) content.append(h('a', { href: 'https://nhentai.net/user/settings#apikeys', target: '_blank', rel: 'noopener noreferrer' }, '生成 API Key'));
      primary = '登录并继续';
      proceed = async () => {
        const result = await post(step === 'eh' ? '/admin/login' : '/admin/' + step + '/login',
          nh ? { apiKey: secret.value.trim() } : { username: username.value.trim(), password: secret.value });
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
  $main.replaceChildren(shell);
  heading.focus();
}
