'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const source = file => fs.readFileSync(require.resolve('../' + file), 'utf8');

for (const [id, planner] of [['jm','planJmBranches'], ['nh','planNhBranches']]) {
  test(id + ' appends text to every branch without translating or tokenizing it', () => {
    const calls = [];
    const ctx = {eh: {
      utdLoaded: () => true,
      utdResolve: (_, json) => {
        const keys = JSON.parse(json);
        calls.push(keys);
        return JSON.stringify(keys.map(raw => ({raw, targets:[{name:'A'}, {name:'B'}]})));
      },
    }};
    vm.runInNewContext(source('plugin/' + id + '/plugin.js'), ctx);
    const plan = params => Array.from(ctx[planner](ctx.searchParts(params), params.utdTerms));
    const textQuery = '  中文   Blue Sky +A -B OR "Hello!"  ';
    const raw = {search: 'artist:ignored$'};
    assert.deepEqual(plan({raw, tagTokens:[], textQuery}), [textQuery]);
    assert.deepEqual(plan({raw:{search:textQuery}}), [textQuery]);
    assert.deepEqual(calls, []);
    const tag = 'other:"full color$"';
    const expected = ['A','B'].map(t => (id==='jm' ? '+' : 'tag:') + t + ' ' + textQuery);
    assert.deepEqual(plan({raw, tagTokens:[tag], textQuery}), expected);
    assert.deepEqual(calls, [[tag]]);
    const terms = [{raw:tag,targets:[{name:'A'},{name:'B'}]}, {raw:'中文',targets:[{name:'wrong'}]}];
    assert.deepEqual(plan({raw,tagTokens:[tag],textQuery,utdTerms:terms}), expected);
    assert.deepEqual(plan({raw:{search:'Blue   Sky '+tag},utdTerms:terms}),
      ['A','B'].map(t => (id==='jm' ? '+' : 'tag:') + t + ' Blue   Sky'));
    assert.deepEqual(calls, [[tag]]);
    if (id==='jm') assert.deepEqual(plan({tagTokens:['language:chinese$'],textQuery,utdTerms:terms}), [textQuery]);
  });
}

test('JM combines two mapped tags and appends the same original text to all four queries', () => {
  const ctx = {};
  vm.runInNewContext(source('plugin/jm/plugin.js'), ctx);
  const tokens = ['parody:one$', 'other:glasses$'];
  const text = '中文   Book  ';
  const terms = [
    { raw: tokens[0], targets: [{name:'甲'}, {name:'乙'}] },
    { raw: tokens[1], targets: [{name:'眼镜'}, {name:'眼鏡'}] },
  ];
  assert.deepEqual(Array.from(ctx.planJmBranches({tokens, text}, terms)),
    ['+甲 +眼镜', '+甲 +眼鏡', '+乙 +眼镜', '+乙 +眼鏡'].map(q => q + ' ' + text));
});

test('NH sends filters before literal text in single and batch searches', () => {
  const queries = [];
  const response = ({url}) => {
    queries.push(new URL(url).searchParams.get('query'));
    return {ok:true, text:'{"result":[]}'};
  };
  const ctx = {eh:{
    configGet: () => '{}', urlEncode: encodeURIComponent,
    http: req => JSON.stringify(response(JSON.parse(req))),
    httpBatch: req => JSON.stringify(JSON.parse(req).map(response)),
  }};
  vm.runInNewContext(source('plugin/nh/plugin.js'), ctx);
  const textQuery = '  中文   Blue Sky +A  ';
  const raw = {minPages:'10'};
  const tag = 'other:glasses$';
  const utdTerms = [{raw:tag, targets:[{name:'A'},{name:'B'}]}];
  ctx.handleSearch({raw, tagTokens:[], textQuery});
  ctx.handleSearch({raw, tagTokens:[tag], textQuery, utdTerms});
  assert.deepEqual(queries, ['', 'tag:A ', 'tag:B '].map(q => q + 'pages:>=10 ' + textQuery));
});

test('search box keeps the text after chips even when entered first or edited before a chip', () => {
  const catalog = source('public/catalog.js');
  const ctx = {window:{}, document:{}, clearTimeout, h:(_, opts) => opts};
  vm.runInNewContext(catalog.slice(0, catalog.indexOf('function viewSearchGuide(')), ctx);
  const events = {};
  const input = { value:'', classList:{toggle(){}}, style:{setProperty(){},removeProperty(){}},
    addEventListener(key, fn){events[key]=fn;}, focus(){}, setSelectionRange(){}, scrollIntoView(){} };
  const display = {dataset:{},classList:input.classList,addEventListener(){},replaceChildren(){}};
  const box = ctx.bindSearchTokens(input, display);
  const tag = 'artist:"A B$"';
  const text = '  Blue   Sky  ';
  input.value = text;
  assert.equal(box.value(), text);
  input.value = text+' '+tag+' ';
  box.select('', {query:tag, translation:'Artist'});
  assert.equal(box.value(), tag+' '+text);
  box.set('');
  input.value = tag+' ';
  box.select('', {query:tag, translation:'Artist'});
  input.selectionStart = input.selectionEnd = 0;
  events.keydown({key:'ArrowLeft',preventDefault(){}});
  input.value = text;
  assert.equal(box.value(), tag+' '+text);
});
