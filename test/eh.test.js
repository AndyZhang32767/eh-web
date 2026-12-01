'use strict';
const test = require('node:test');
const assert = require('node:assert');
const os = require('os');
const path = require('path');
const fs = require('fs');

process.env.EH_DATA_DIR = fs.mkdtempSync(path.join(os.tmpdir(), 'ehweb-test-'));
const eh = require('../server/eh');

test('image proxy allowlist', () => {
  const ok = [
    'https://ehgt.org/w/01/abc.webp',
    'https://abc.def.hath.network/h/x/1.webp',
    'https://exhentai.org/t/aa/bb.jpg',
    'https://s.exhentai.org/t/aa.jpg',
    'http://8.8.8.8:1234/h/x.jpg',
  ];
  const bad = [
    'https://evil.com/e-hentai.org',
    'https://e-hentai.org.evil.com/x',
    'http://127.0.0.1:10808/',
    'http://192.168.1.1/x',
    'http://10.0.0.1/x',
    'http://[::1]/x',
    'file:///etc/passwd',
    'https://user:pw@ehgt.org/x',
    'not a url',
  ];
  for (const u of ok) assert.ok(eh.isAllowedImageUrl(u), u);
  for (const u of bad) assert.ok(!eh.isAllowedImageUrl(u), u);
});

test('buildListUrl', () => {
  assert.strictEqual(eh.buildListUrl('eh', { type: 'home' }), 'https://e-hentai.org/');
  assert.strictEqual(eh.buildListUrl('ex', { type: 'popular' }), 'https://exhentai.org/popular');
  assert.strictEqual(
    eh.buildListUrl('eh', { type: 'home', search: 'language:chinese', cats: 'doujinshi,manga', next: '123' }),
    'https://e-hentai.org/?f_search=language%3Achinese&f_cats=1017&next=123',
  );
  assert.strictEqual(eh.buildListUrl('ex', { type: 'favorites', favcat: '3' }), 'https://exhentai.org/favorites.php?favcat=3');
  assert.strictEqual(eh.buildListUrl('eh', { type: 'tag', tag: 'female:big breasts' }), 'https://e-hentai.org/tag/female%3Abig+breasts');
});

test('advanced search maps rating, page bounds and flags to the upstream query', () => {
  const url = new URL(eh.buildListUrl('ex', {
    type: 'watched', cats: 'doujinshi,manga', minRating: '4', maxPages: '100',
    torrents: '1', expunged: '1', ignoreLanguage: '1', ignoreUploader: '1', ignoreTags: '1', next: '123',
  }));
  assert.strictEqual(url.pathname, '/watched');
  assert.deepStrictEqual(Object.fromEntries(url.searchParams), {
    f_cats: '1017', advsearch: '1', f_sr: 'on', f_srdd: '4', f_sp: 'on', f_spf: '', f_spt: '100',
    f_sto: 'on', f_sh: 'on', f_sfl: 'on', f_sfu: 'on', f_sft: 'on', next: '123',
  });
  const tag = new URL(eh.buildListUrl('eh', { type: 'tag', tag: 'parody:touhou project', minPages: '20' }));
  assert.strictEqual(tag.pathname, '/');
  assert.strictEqual(tag.searchParams.get('f_search'), 'parody:"touhou project$"');
  assert.strictEqual(tag.searchParams.get('f_spf'), '20');
  assert.strictEqual(eh.buildListUrl('eh', { type: 'popular', minRating: '5', torrents: '1' }), 'https://e-hentai.org/popular');
});

test('setCookies rejects header injection', () => {
  assert.throws(() => eh.setCookies({ ipb_member_id: '1; evil=1', ipb_pass_hash: 'x' }), /Invalid/);
  assert.throws(() => eh.setCookies({ ipb_member_id: '1\r\nX: y', ipb_pass_hash: 'x' }), /Invalid/);
  eh.setCookies({ ipb_member_id: '123', ipb_pass_hash: 'abcdef' });
});
