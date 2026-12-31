'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync(require.resolve('../plugin/pica/plugin.js'), 'utf8');
const gid = 'a'.repeat(24);
const url = page => `https://s3.picacomic.com/static/${page}.jpg`;

function fixture({ local = true, proxy = 'http://127.0.0.1:10808' } = {}) {
  const requests = [];
  const eh = {
    configGet: () => JSON.stringify({ proxy }),
    http: () => assert.fail('Pica credentials must stay on the local bridge'),
  };
  if (local) eh.httpLocal = raw => {
    const request = JSON.parse(raw);
    const path = new URL(request.url);
    assert.equal(path.origin, 'http://127.0.0.1:3107');
    assert.equal(request.followRedirects, false);
    assert.equal(request.headers.Authorization, 'fixture-token');
    requests.push(path);
    const page = Number(path.searchParams.get('page'));
    const list = (docs, pages = 1) => ({ page, docs, pages });
    let body;
    if (path.pathname === '/api/comics') {
      body = { comics: list([{ _id: gid, title: 'Book without cover' }]) };
    } else if (path.pathname === '/api/comics/' + gid) {
      body = { comic: { _id: gid, title: 'Book', thumb: { fileUrl: url('cover') } } };
    } else if (path.pathname.endsWith('/eps')) {
      body = { eps: list([{ order: 1 }]) };
    } else {
      const limit = 20;
      const total = 33;
      const start = (page - 1) * limit;
      body = { pages: {
        ...list(Array.from({ length: Math.min(limit, total - start) }, (_, i) => ({
          media: { fileUrl: url(start + i + 1) },
        })), 2),
        total, limit,
      } };
    }
    return JSON.stringify({ ok: true, status: 200, text: JSON.stringify({ code: 200, body }) });
  };
  const ctx = vm.createContext({ eh });
  vm.runInContext(source, ctx);
  return {
    requests,
    invoke: (method, params) => ctx.plugin.invoke({
      method, params, ctx: { config: { pica: { token: 'fixture-token' } } },
    }),
  };
}

test('Pica uses the local bridge with the global proxy configured and tolerates missing covers', () => {
  const { invoke, requests } = fixture();
  const result = invoke('search', { raw: {} });
  assert.equal(result.galleries[0].gid, gid);
  assert.equal(result.galleries[0].thumb, null);
  assert.equal(requests.length, 1);
});

test('an older host refuses to send Pica credentials via the configured proxy', () => {
  const { invoke } = fixture({ local: false });
  assert.throws(() => invoke('search', { raw: {} }), error => error.status === 400 && /更新 EH Web/.test(error.message));
});

test('Pica numbers thumbnails and resolves reader pages using the upstream limit', () => {
  const { invoke } = fixture();
  const token = gid + 'c1';
  assert.equal(invoke('page', { gid, token, page: 21 }).src, url(21));
  const detail = invoke('gallery', { gid, token, page: 1 });
  assert.equal(detail.thumbs[0].page, 21);
  assert.equal(detail.thumbs[0].sprite.fit, true);
  assert.equal(detail.thumbs[0].sprite.url, url(21));
  assert.equal(invoke('page', { gid, token, page: 20 }).src, url(20));
  assert.throws(() => invoke('page', { gid, token, page: 34 }), error => error.status === 404);
});
