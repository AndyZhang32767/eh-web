'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');
const source = file => fs.readFileSync(require.resolve('../' + file), 'utf8');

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
