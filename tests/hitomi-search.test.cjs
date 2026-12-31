'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const vm = require('node:vm');
const fs = require('node:fs');
const source = fs.readFileSync(require.resolve('../plugin/ht/plugin.js'), 'utf8');

function fixture(indexes, options = {}) {
  const requests = [];
  function request({url, headers}) {
    const path = new URL(url).pathname;
    if (path === '/gg.js') return {ok:true, text:"b:'test/'"};
    if (path.startsWith('/galleries/')) {
      const id = Number(path.split('/')[2].split('.')[0]);
      const files = Array(options.pages?.(id) ?? 1).fill({});
      return {ok:true, text: JSON.stringify({id, files, ...options.titles?.(id)})};
    }
    const name = decodeURIComponent(path.slice(3));
    requests.push([name, headers.Range]);
    const ids = indexes[name];
    if (!ids) return {ok:false, status:404};
    if (options.fail) return {ok:false, status:503};
    const bytes = Buffer.alloc(ids.length * 4);
    ids.forEach((id, i) => bytes.writeUInt32BE(id, i * 4));
    if (!headers.Range || options.ignoreRange) return {ok:true, status:200, base64:bytes.toString('base64')};
    const [start, end] = headers.Range.match(/\d+/g).map(Number);
    if (start >= bytes.length) return {ok:false, status:416};
    const data = bytes.subarray(start, end + 1);
    return {ok:true, status:206, base64:data.toString('base64'),
      headers:{'content-range':'bytes '+start+'-'+(start+data.length-1)+'/'+bytes.length}};
  }
  const ctx = {eh:{
    http: raw => JSON.stringify(request(JSON.parse(raw))),
    httpBatch: raw => JSON.stringify(JSON.parse(raw).map(request)),
    base64ToU32BE: raw => {
      const bytes = Buffer.from(raw,'base64');
      return JSON.stringify(Array.from({length:bytes.length / 4}, (_, i) => bytes.readUInt32BE(i * 4)));
    },
  }};
  vm.runInNewContext(source,ctx);
  return {requests, search: (raw, parts = {}) => {
    const result = ctx.plugin.invoke({method:'search', params:{raw, ...parts}});
    return {...result, ids:Array.from(result.galleries, g => Number(g.gid))};
  }};
}
const ids = Array.from({length:55}, (_, i) => i+1);
for (const ignoreRange of [true,false]) {
  test('single tag paging, server ignores Range = '+ignoreRange, () => {
    const {search, requests} = fixture({'artist/a b-chinese.nozomi':ids},{ignoreRange});
    const raw = {search:'artist:"A B" language:chinese'};
    const first = search(raw);
    assert.deepEqual(first.ids, ids.slice(0,25));
    assert.deepEqual(search({...raw,next:first.next}).ids,ids.slice(25,50));
    assert.equal(search({...raw,next:'3'}).next,null);
    assert.equal(requests[1][1],'bytes=100-199');
    assert.equal(requests.length,3);
  });
}
test('OR, intersection, exclusion, language and popularity order', () => {
  const {search} = fixture({'popular/week-all.nozomi':[2,4,1,3],
    'artist/a-all.nozomi':[1,2], 'artist/b-all.nozomi':[3,4],
    'group/x-all.nozomi':[1,3,4], 'index-english.nozomi':[3]});
  for (const query of ['artist:a OR artist:b','~artist:a ~artist:b']) {
    assert.deepEqual(search({type:'popular',search:query+' group:x -language:english'}).ids,[4,1]);
  }
  assert.throws(()=>search({search:'artist:a OR'}), /OR/);
});
test('page bounds resume after the last accepted record and can go back', () => {
  const {search} = fixture({'index-all.nozomi':ids}, {pages:i=>i%3?25:5});
  const raw = {minPages:20,maxPages:30};
  const a = search(raw);
  const b = search({...raw,next:a.next});
  assert.deepEqual([...a.ids,...b.ids],ids.filter(i=>i%3));
  assert.equal(b.next,null);
  assert.deepEqual(search({...raw,prev:b.prev}).ids,a.ids);
});
test('temporary failure is not cached as an empty set', () => {
  const opts = {fail:true};
  const {search} = fixture({'artist/a-all.nozomi':[1,2],'group/b-all.nozomi':[2]},opts);
  const raw = {search:'artist:a group:b'};
  assert.throws(()=>search(raw), e=>e.status===503);
  opts.fail=false;
  assert.deepEqual(search(raw).ids,[2]);
});
test('sparse filters advance even when the first scan finds no cards', () => {
  const {search} = fixture({'index-all.nozomi':Array.from({length:101},(_,i)=>i+1)},
    {pages:i=>i===101?30:5});
  const first = search({minPages:20});
  assert.deepEqual(first.ids,[]);
  assert.equal(first.next,'offset:100');
  assert.deepEqual(search({minPages:20,next:first.next}).ids,[101]);
});
test('a missing alternative does not discard the other OR matches', () => {
  const {search} = fixture({'index-all.nozomi':[3,2,1],'artist/a-all.nozomi':[2]});
  assert.deepEqual(search({search:'artist:a OR artist:missing'}).ids,[2]);
});

test('global heat is opt-in, independent of tag order and cached across pages', () => {
  const {search, requests} = fixture({
    'artist/a-all.nozomi':[4,1,2,3],
    'popular/today-all.nozomi':[1],
    'popular/week-all.nozomi':[2],
    'popular/month-all.nozomi':[2],
    'popular/year-all.nozomi':[3],
  });
  const raw = {search:'artist:a'};
  assert.equal(search(raw).galleries[0].estimatedLikes, undefined);
  assert.equal(requests.length,1);
  raw.includePopularity = '1';
  const result = search(raw);
  assert.deepEqual(result.ids,[4,1,2,3]);
  assert.deepEqual(Array.from(result.galleries, g=>g.estimatedLikes),[0,200,1400,400]);
  assert.ok(result.galleries.every(g=>g.likes === undefined && g.favorites === undefined));
  search(raw);
  assert.equal(requests.filter(([path,range])=>path.startsWith('popular/') && range==='bytes=0-39999').length,4);
});
test('Pupil fallback ranks globally without resetting at a page boundary', () => {
  const {search} = fixture({'index-all.nozomi':ids,'popular-all.nozomi':ids});
  const raw = {includePopularity:'1'};
  assert.equal(search(raw).galleries[0].estimatedLikes,2000);
  assert.equal(search({...raw,next:'2'}).galleries[0].estimatedLikes,1905);
});
test('unavailable indexes do not invent zeroes', () => {
  for (const extra of [{},{'popular/week-all.nozomi':[2]}]) {
    const {search} = fixture({'index-all.nozomi':[1],...extra});
    assert.equal(search({includePopularity:'1'}).galleries[0].estimatedLikes,undefined);
  }
});

test('literal titles use paged metadata, not tag indexes, and retain repeated spaces', () => {
  const many = Array.from({length: 104}, (_, i) => i + 1);
  const {search, requests} = fixture({'index-all.nozomi':many,'artist/a-all.nozomi':[1,103]}, {
    titles: id => ({ title:'Blue Sky', japanese_title:id===103 ? 'BLUE   SKY' : '' }),
  });
  const plain = {tagTokens:[], textQuery:'Blue   Sky', utdTerms:[{raw:'Blue',targets:[{name:'wrong'}]}]};
  const first = search({},plain);
  assert.deepEqual(first.ids,[]);
  assert.equal(first.next,'offset:100');
  assert.deepEqual(search({next:first.next},plain).ids,[103]);
  assert.ok(requests.every(([path,range]) => path==='index-all.nozomi' && range));
  assert.deepEqual(search({}, {...plain,tagTokens:['artist:a$']}).ids,[103]);
  assert.equal(requests.at(-1)[0],'artist/a-all.nozomi');
});
