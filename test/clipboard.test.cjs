const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const context = { URL, document: { getElementById: () => ({ addEventListener() {} }) } };
vm.runInNewContext(fs.readFileSync(require.resolve('../public/clipboard.js'), 'utf8'), context);
const parse = text => Array.from(context.pastedLinks(text));

test('mixed clipboard keeps order, duplicate entries and platform identifiers', () => {
  const entries = parse([
    'https://e-hentai.org/g/123/0123456789/?p=42，车号JM321',
    'exhentai.org/g/123/ABCDEF1234/ https://nhentai.net/g/45/6/',
    '18comic.vip/album/789/title、https://www.jmcomic.me/photo/456/ 321',
  ].join('\n'));
  assert.deepEqual(entries, [
    'eh-123-0123456789', 'jm-321', 'ex-123-abcdef1234', 'nh-45',
    'jm-789', 'jm-456-photo', 'jm-321',
  ]);
  assert.deepEqual(Array.from(context.pasteEntries('#/paste/' + entries.join(','))), entries);
});

test('unrelated URLs, broken tokens and embedded numbers are ignored', () => {
  assert.deepEqual(parse('https://example.org/123?x=456 e-hentai.org/g/123/abcd/ abc42 123456789 0'), []);
  assert.deepEqual(parse('12345678 jm123456789'), ['jm-12345678', 'jm-123456789']);
});

test('ordinary searches and invalid history cannot open a paste route', () => {
  for (const value of ['language:chinese$', '#/paste/', '#/paste/nh-0', '#/paste/jm-2,ex-42', '#/paste/eh-1-../../']) {
    assert.equal(context.pasteEntries(value), null);
  }
});
