'use strict';
const path = require('path');
const { Readable } = require('stream');
const express = require('express');
const config = require('./config');
const auth = require('./auth');
const eh = require('./eh');
const { createRemoteAccess } = require('./remote');
const tags = require('./tags');
const downloads = require('./downloads');
const { RESOLUTIONS, jpeg } = require('./images');

const desktop = process.argv.includes('--desktop');
const HOST = desktop ? '127.0.0.1' : process.env.HOST || '127.0.0.1';
const PORT = desktop ? 32178 : Number(process.env.PORT) || 3000;

const app = express();
const remote = createRemoteAccess(app, PORT);
app.disable('x-powered-by');
if (desktop) {
  app.use((req, res, next) => {
    if (req.socket.localPort === PORT && req.headers.host !== `${HOST}:${PORT}`) return res.sendStatus(403);
    next();
  });
}
const parseJson = express.json({ limit: '64kb' });
app.use((req, res, next) => req.method === 'POST' && req.path.toLowerCase().replace(/\/$/, '') === '/api/tags/dictionary/import'
  ? next() : parseJson(req, res, next));

app.use((req, res, next) => {
  res.setHeader('X-Content-Type-Options', 'nosniff');
  res.setHeader('Referrer-Policy', 'no-referrer');
  res.setHeader('X-Frame-Options', 'DENY');
  next();
});

// Mutating requests must be JSON (blocks cross-site form posts; SameSite=Strict covers the rest)
app.use('/api', (req, res, next) => {
  if (req.method !== 'GET' && !req.is('application/json')) return res.status(415).json({ error: 'JSON required' });
  next();
});

const wrap = (fn) => (req, res) =>
  Promise.resolve(fn(req, res)).catch((e) => {
    const status = e.status || (e.name === 'TimeoutError' ? 504 : 502);
    const msg = e.cause?.code ? `${e.message} (${e.cause.code})` : e.message;
    if (!res.headersSent) res.status(status).json({ error: msg });
    else res.end();
  });

const site = (req) => (req.query.site === 'ex' ? 'ex' : req.query.site === 'eh' ? 'eh' : config.load().defaultSite);
const validPasscode = (value) => typeof value === 'string' && /^[0-9]{6}$/.test(value) && value.length === 6;

// ---------- App session ----------

app.get('/api/session', (req, res) => {
  const cfg = config.load();
  res.json({ setup: !cfg.passwordHash, authed: !!auth.currentSession(req) });
});

app.post('/api/session/setup', (req, res) => {
  const cfg = config.load();
  if (cfg.passwordHash) return res.status(409).json({ error: 'Already set up' });
  const pw = req.body?.password;
  if (!validPasscode(pw)) return res.status(400).json({ error: '请输入 6 位数字作为访问密码' });
  config.update({ passwordHash: auth.hashPassword(pw) });
  auth.startSession(req, res);
  res.json({ ok: true });
});

app.post('/api/session/login', (req, res) => {
  if (auth.throttle(req)) return res.status(429).json({ error: 'Too many attempts, try again later' });
  const { passwordHash } = config.load();
  if (!passwordHash || !auth.verifyPassword(String(req.body.password || ''), passwordHash)) {
    return res.status(401).json({ error: 'Wrong password' });
  }
  auth.startSession(req, res);
  res.json({ ok: true });
});

app.post('/api/session/logout', (req, res) => {
  const session = auth.currentSession(req);
  if (session) auth.revokeSession(session.id);
  auth.clearSessionCookie(res);
  res.json({ ok: true });
});

// Everything below requires the app password
app.use('/api', auth.requireAuth);
app.use('/api', (req, res, next) => {
  res.setHeader('Cache-Control', 'no-store');
  next();
});

// ---------- Admin ----------

function publicSettings() {
  const cfg = config.load();
  const mask = (v) => (v ? v.slice(0, 4) + '…' + v.slice(-2) : '');
  return {
    proxy: cfg.proxy,
    defaultSite: cfg.defaultSite,
    username: cfg.username,
    cookies: {
      ipb_member_id: cfg.cookies.ipb_member_id,
      ipb_pass_hash: mask(cfg.cookies.ipb_pass_hash),
      igneous: mask(cfg.cookies.igneous),
      sk: mask(cfg.cookies.sk),
    },
  };
}

app.get('/api/admin/settings', (req, res) => res.json(publicSettings()));
app.get('/api/admin/sessions', (req, res) => res.json(auth.listSessions(req.session.id)));
app.post('/api/admin/sessions/:id', (req, res) => {
  if (!auth.revokeSession(req.params.id)) return res.status(404).json({ error: '会话已结束' });
  const current = req.params.id === req.session.id;
  if (current) auth.clearSessionCookie(res);
  res.json({ current });
});
app.get('/api/admin/remote-access', (req, res) => res.json(remote.status(req)));
app.post('/api/admin/remote-access', wrap(async (req, res) => res.json(await remote.update(req))));
app.get('/api/admin/downloads', (req, res) => {
  const canManage = remote.canManage(req);
  const directory = config.load().downloadDirectory;
  res.json({ canManage, configured: !!directory, directory: canManage ? directory : null, ...config.load().downloads });
});
app.post('/api/admin/downloads', wrap(async (req, res) => {
  if (!remote.canManage(req)) return res.status(403).json({ error: '请在服务所在电脑设置下载位置' });
  const { directory, ...patch } = req.body || {};
  const { enabled, concurrency, resolution, ascending } = { ...config.load().downloads, ...patch };
  if (typeof enabled !== 'boolean' || !Number.isInteger(concurrency) || concurrency < 1 || concurrency > 50 ||
      !RESOLUTIONS.includes(resolution) || typeof ascending !== 'boolean') {
    return res.status(400).json({ error: '下载设置无效' });
  }
  if (directory) await downloads.setDirectory(directory);
  downloads.applySettings({ enabled, concurrency, resolution, ascending });
  res.json({ directory: config.load().downloadDirectory, ...config.load().downloads });
}));

app.get('/api/reader-settings', (req, res) => res.json(config.load().reader));
app.post('/api/admin/reader-settings', (req, res) => {
  const { preload, resolution } = req.body || {};
  if (!Number.isInteger(preload) || preload < 0 || preload > 100 || !RESOLUTIONS.includes(resolution)) {
    return res.status(400).json({ error: '阅读器设置无效' });
  }
  res.json(config.update({ reader: { preload, resolution } }).reader);
});

app.get('/api/downloads', wrap(async (req, res) => res.json(downloads.list())));
app.post('/api/downloads', wrap(async (req, res) => res.status(202).json(downloads.enqueue(site(req), req.body || {}))));
app.post('/api/downloads/clear', wrap(async (req, res) => res.json(downloads.clearRecords())));
app.post('/api/downloads/:id', wrap(async (req, res) => res.json(downloads.change(req.params.id, req.body?.action))));

app.post('/api/admin/settings', (req, res) => {
  const patch = {};
  if (req.body.proxy !== undefined) {
    const p = String(req.body.proxy).trim();
    if (p && !/^https?:\/\/[\w.-]+(:\d+)?\/?$/.test(p)) return res.status(400).json({ error: 'Proxy must look like http://host:port' });
    patch.proxy = p;
  }
  if (req.body.defaultSite !== undefined) patch.defaultSite = req.body.defaultSite === 'ex' ? 'ex' : 'eh';
  config.update(patch);
  res.json(publicSettings());
});

app.get('/api/admin/status', wrap(async (req, res) => res.json(await eh.accountStatus())));

app.post('/api/admin/login', wrap(async (req, res) => {
  const { username, password } = req.body;
  if (!username || !password) return res.status(400).json({ error: 'Username and password required' });
  const r = await eh.login(String(username), String(password));
  res.json({ ok: true, ...r, settings: publicSettings() });
}));

app.post('/api/admin/cookies', wrap(async (req, res) => {
  eh.setCookies(req.body);
  let ex = null;
  if (!req.body.igneous) ex = await eh.refreshExCookies();
  res.json({ ok: true, ex, settings: publicSettings() });
}));

app.post('/api/admin/refresh-ex', wrap(async (req, res) => {
  const ex = await eh.refreshExCookies();
  res.json({ ok: true, ex, settings: publicSettings() });
}));

app.post('/api/admin/logout', (req, res) => {
  eh.logout();
  res.json({ ok: true, settings: publicSettings() });
});

app.post('/api/admin/password', (req, res) => {
  const { current, next } = req.body;
  if (!auth.verifyPassword(String(current || ''), config.load().passwordHash)) return res.status(401).json({ error: 'Current password is wrong' });
  if (!validPasscode(next)) return res.status(400).json({ error: '请输入 6 位数字作为访问密码' });
  config.update({ passwordHash: auth.hashPassword(next), sessions: {} });
  auth.startSession(req, res);
  res.json({ ok: true });
});

// ---------- Browsing ----------

app.get('/api/list', wrap(async (req, res) => {
  const q = {};
  for (const k of ['type', 'search', 'cats', 'next', 'prev', 'favcat', 'tag', 'minRating', 'minPages', 'maxPages',
    'torrents', 'expunged', 'ignoreLanguage', 'ignoreUploader', 'ignoreTags']) {
    if (typeof req.query[k] === 'string' && req.query[k]) q[k] = req.query[k];
  }
  if ([q.minPages, q.maxPages].some((value) => value && !/^[1-9]\d{0,4}$/.test(value)) ||
      (q.minPages && q.maxPages && Number(q.minPages) > Number(q.maxPages))) {
    return res.status(400).json({ error: '请输入有效的页数范围，最少页数应小于或等于最多页数' });
  }
  if (q.minRating && !/^[2-5]$/.test(q.minRating)) return res.status(400).json({ error: '最低评分须为 2 到 5 星' });
  if (q.search) q.search = await tags.resolve(q.search);
  res.json(await eh.list(site(req), q));
}));

app.get('/api/gallery/:gid/:token', wrap(async (req, res) => {
  const [gallery, dictionary] = await Promise.all([
    eh.gallery(site(req), req.params.gid, req.params.token, req.query.p), tags.current(),
  ]);
  for (const group of gallery.tags) {
    group.translation = dictionary?.labels.get(group.namespace);
    for (const tag of group.tags) tag.translation = tags.translate(dictionary, group.namespace, tag.name);
  }
  res.json(gallery);
}));

app.get('/api/tags/dictionary', wrap(async (req, res) => {
  await tags.available();
  res.json(await tags.status());
}));
app.post('/api/tags/dictionary/update', wrap(async (req, res) => res.json(await tags.download())));
app.post('/api/tags/dictionary/import', express.json({ limit: tags.LIMIT }),
  wrap(async (req, res) => res.json(await tags.install(() => req.body))));
app.get('/api/tags/suggest', wrap(async (req, res) => res.json(await tags.suggest(req.query.q))));

async function translatedMyTags(result) {
  const db = await tags.current();
  for (const tag of result.tags) {
    const key = tags.canonical(tag.key);
    if (!key) continue;
    const colon = key.indexOf(':');
    tag.translation = tags.translate(db, key.slice(0, colon), key.slice(colon + 1));
    tag.query = tags.exact(key);
  }
  return result;
}

app.get('/api/tags/mine', wrap(async (req, res) => res.json(await translatedMyTags(await eh.myTags(site(req), req.query.set)))));
app.post('/api/tags/mine', wrap(async (req, res) => {
  const { action, key, id, mode, color, weight } = req.body || {};
  let changes;
  let result;
  if (action === 'add') {
    const canonical = await tags.resolveKey(key);
    if (!canonical) return res.status(400).json({ error: '请选择联想中的标签，或输入可唯一匹配的中文标签或原始标签' });
    if (!['flag', 'watch', 'hide'].includes(mode) || typeof color !== 'string' ||
        (color && !/^#[a-f\d]{6}$/i.test(color)) || !Number.isInteger(weight) || weight < -99 || weight > 99) {
      return res.status(400).json({ error: '请选择站点标签、有效颜色和 -99 至 99 的权重' });
    }
    changes = { usertag_action: 'add', tagname_new: canonical, tagcolor_new: color, tagweight_new: weight };
    if (mode === 'watch') changes.tagwatch_new = 'on';
    if (mode === 'hide') changes.taghide_new = 'on';
    result = await eh.myTags(site(req), req.query.set, changes);
    if (!result.tags.some((tag) => tags.canonical(tag.key) === canonical && tag.watched === (mode === 'watch') && tag.hidden === (mode === 'hide'))) {
      return res.status(422).json({ error: result.message || '站点未确认新增。请检查标签名称和标签组容量。' });
    }
  } else if (action === 'remove' && typeof id === 'string' && /^[1-9]\d{0,14}$/.test(id)) {
    changes = { usertag_action: 'mass', tagname_new: '', tagcolor_new: '', tagweight_new: '10', 'modify_usertags[]': id };
    result = await eh.myTags(site(req), req.query.set, changes);
    if (result.tags.some((tag) => tag.id === id)) return res.status(422).json({ error: result.message || '站点未确认删除该标签' });
  } else return res.status(400).json({ error: '无效的标签操作' });
  res.json(await translatedMyTags(result));
}));

app.get('/api/page/:gid/:ptoken/:page', wrap(async (req, res) => {
  const resolution = Number(req.query.width);
  res.json(await eh.imagePage(site(req), req.params.gid, req.params.ptoken, req.params.page, req.query.nl,
    RESOLUTIONS.includes(resolution) ? resolution : 0));
}));

app.get('/api/favorite/:gid/:token', wrap(async (req, res) => {
  res.json(await eh.favoriteInfo(site(req), req.params.gid, req.params.token));
}));

app.post('/api/favorite/:gid/:token', wrap(async (req, res) => {
  res.json(await eh.setFavorite(site(req), req.params.gid, req.params.token, req.body.favcat, req.body.note));
}));

app.get('/api/img', wrap(async (req, res) => {
  const url = String(req.query.u || '');
  if (!eh.isAllowedImageUrl(url)) return res.status(400).json({ error: 'Image host not allowed' });
  const up = await eh.fetchImage(url);
  const type = up.headers.get('content-type') || '';
  if (!up.ok || !/^image\//.test(type)) {
    const body = await up.text().catch(() => '');
    return res.status(up.ok ? 502 : up.status).json({ error: body.replace(/<[^>]+>/g, ' ').trim().slice(0, 200) || `Upstream HTTP ${up.status}` });
  }
  const width = Number(req.query.width);
  if (width && RESOLUTIONS.includes(width)) {
    const data = await jpeg(up, width);
    res.setHeader('Cache-Control', 'private, max-age=86400');
    res.setHeader('Content-Security-Policy', 'sandbox');
    return res.type('jpeg').send(data);
  }
  res.setHeader('Content-Type', type);
  res.setHeader('Content-Security-Policy', 'sandbox');
  const len = up.headers.get('content-length');
  if (len) res.setHeader('Content-Length', len);
  res.setHeader('Cache-Control', 'private, max-age=86400');
  const stream = Readable.fromWeb(up.body);
  res.on('close', () => stream.destroy());
  stream.on('error', () => res.destroy());
  stream.pipe(res);
}));

// ---------- Static frontend ----------

const publicDir = path.join(__dirname, '..', 'public');
app.use('/icons', express.static(path.join(publicDir, 'icons'), { maxAge: '7d' }));
app.use(express.static(publicDir, { index: 'index.html' }));
app.use('/api', (error, req, res, next) => {
  if (!['entity.too.large', 'entity.parse.failed'].includes(error.type)) return next(error);
  res.status(error.status).json({ error: error.type === 'entity.too.large' ? '文件超过允许的大小' : 'JSON 格式不正确' });
});

app.listen(PORT, HOST, (error) => {
  if (error) {
    console.error(error);
    process.exit(1);
  }
  config.load();
  downloads.schedule();
  void remote.restore();
  if (desktop) {
    console.log('EH_DESKTOP_READY');
    return;
  }
  console.log(`EH Web running at http://${HOST}:${PORT}`);
  if (HOST !== '127.0.0.1' && HOST !== 'localhost') {
    console.warn('Warning: listening on a non-loopback address. Use HTTPS (reverse proxy) to protect the app password.');
  }
});

if (desktop) {
  // The Rust launcher keeps stdin open for as long as it owns this server.
  process.stdin.on('end', () => process.exit(0));
  process.stdin.resume();
}
