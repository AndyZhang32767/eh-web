'use strict';

const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const source = fs.readFileSync(require.resolve('../plugin/pica/plugin.js'), 'utf8');
const gid = 'a'.repeat(24);
const url = page => `https://s3.picacomic.com/static/${page}.jpg`;

function fixture({ resolve, results = [], local = true, proxy = 'http://127.0.0.1:10808' } = {}) {
  const requests = [];
  const eh = {
    configGet: () => JSON.stringify({ proxy }),
    http: () => assert.fail('Pica credentials must stay on the local bridge'),
  };
  const searches = [];
  if (resolve) {
    eh.utdLoaded = () => true;
    eh.utdResolve = (site, terms) => JSON.stringify(resolve(site, JSON.parse(terms)));
  }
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
    if (path.pathname === '/api/comics/advanced-search') {
      assert.equal(request.method, 'POST');
      assert.equal(request.json.sort, 'dd');
      searches.push(request.json.keyword);
      body = { comics: list(results, 3) };
    } else if (path.pathname === '/api/comics') {
      body = { comics: list([{ _id: gid, title: 'Book without cover' }]) };
    } else if (path.pathname === '/api/comics/' + gid) {
      body = { comic: { _id: gid, title: 'Book', totalLikes: '235', tags: ['样例'], thumb: { fileUrl: url('cover') } } };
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
    requests, searches, manifest: ctx.plugin.manifest(),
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

test('Pica declares the search metric and carries native tags and counts into FSS', () => {
  const { invoke, manifest, searches, requests } = fixture({ results: [
    { _id: gid, title: 'Title', tags: ['全彩', {name:'全彩'}, ' 漫画 ', null], likesCount: '201' },
    { _id: 'b'.repeat(24), totalLikes: 0 },
    { _id: 'c'.repeat(24), likesCount: null },
  ] });
  const caps = manifest.capabilities;
  assert.equal(caps.search.tagSearch.source, 'jm');
  assert.equal(caps.search.tags, true);
  assert.equal(caps.search.tagMapping, true);
  const policy = caps.community.popularity;
  assert.equal(policy.minimum, 200);
  assert.deepEqual(Array.from(policy.relaxed), [100, 0]);
  assert.equal(policy.preview, true);
  const result = invoke('search', { raw: { search: 'Title', next: '2', includePopularity: '1' } });
  assert.equal(requests[0].searchParams.get('page'), '2');
  assert.deepEqual(searches, ['Title']);
  assert.equal(result.next, '3');
  assert.equal(result.prev, '1');
  assert.deepEqual(Array.from(result.galleries, g => g[policy.field]), [201, 0, null]);
  assert.deepEqual(Array.from(result.galleries[0].tags), ['全彩', '漫画']);
});

test('Pica resolves namespace tags through the shared dictionary and retains title fragments', () => {
  const expression = 'other:"full color$"';
  const calls = [];
  const { invoke, searches } = fixture({ resolve(site, terms) {
    calls.push([site, terms]);
    return [{ raw: expression, targets: [{ name: '全彩' }, { name: '全彩' }] }];
  } });
  invoke('search', { raw: { search: '作品名 ' + expression }, utdSite: 'pica',
    utdTerms: [{ raw: expression, targets: [{name:'unrelated'}] }] });
  invoke('search', { raw: { search: '作品名' }, ehQuery: 'artist:translated$' });
  invoke('search', { raw: { search: '"A: Title"' } });
  assert.deepEqual(calls, [['jm', [expression]]]);
  assert.deepEqual(searches, ['全彩 作品名', '作品名', '"A: Title"']);
});

test('Pica fills missing mappings and handles an unavailable dictionary locally', () => {
  const lookups = [];
  const { invoke, searches } = fixture({ resolve(site, terms) {
    lookups.push([site, terms]);
    throw Error('offline');
  } });
  const term = { raw: 'tag:one$', targets: [{name:'一'}, {name:'壹'}], cn:'一' };
  invoke('search', { raw: { tag: term.raw, search: 'tag:missing$' }, utdSite:'jm', utdTerms:[term] });
  invoke('search', { raw: {}, resolvedSearch:'tag:one$', utdSite:'jm', utdTerms:[term] });
  assert.deepEqual(lookups, [['jm', ['tag:missing$']]]);
  assert.deepEqual(searches, ['一 missing', '一']);
  assert.throws(() => invoke('search', { raw:{ search:'-tag:test$' } }), e => e.status === 400);
  assert.equal(searches.length, 2);
});

test('Pica keeps a translated fallback when the shared lookup returns no target', () => {
  const { invoke, searches } = fixture({ resolve: (_, keys) => keys.map(raw => ({ raw, targets: [] })) });
  const raw = 'tag:sample$';
  invoke('search', { raw: { search: raw }, utdSite: 'pica', utdTerms: [{ raw, cn: '样例' }] });
  assert.deepEqual(searches, ['样例']);
});

test('Pica preview supplies missing quality data through the declared interface', () => {
  const { invoke, searches, requests } = fixture({ results: [{_id:gid, title:'sample'}] });
  const page = invoke('search', { raw:{ search:'sample' } });
  assert.equal(page.galleries[0].likes, null);
  const preview = invoke('preview', { gid });
  assert.equal(preview.likes, 235);
  assert.deepEqual(Array.from(preview.tags), ['样例']);
  assert.equal(requests.length, 2);
  assert.deepEqual(searches, ['sample']);
});

test('Pica honors explicit host parts and never translates title words', () => {
  const calls = [];
  const { invoke, searches } = fixture({ resolve(site, terms) {
    calls.push(terms);
    return terms.map(raw => ({raw, targets:[{name:'译名'}]}));
  }});
  const textQuery = '  作品名   +ABC -def OR "Title"  ';
  const raw = {search:'artist:ignore$'};
  invoke('search', {raw, tagTokens:[], textQuery});
  invoke('search', {raw, tagTokens:['artist:a$'], textQuery});
  assert.deepEqual(calls,[['artist:a$']]);
  assert.deepEqual(searches,[textQuery, '译名 '+textQuery]);
});
