'use strict';
const test = require('node:test');
const assert = require('node:assert');
const parser = require('../server/parser');

test('parseList extracts unique galleries and cursors', () => {
  const html = `
    <a id="uprev" href="https://e-hentai.org/?prev=200">prev</a>
    <a id="unext" href="https://e-hentai.org/?next=100">next</a>
    <table class="itg gltc">
      <tr><td><a href="https://e-hentai.org/g/123/abcdef0123/">A</a><a href="https://e-hentai.org/g/123/abcdef0123/">A again</a></td></tr>
      <tr><td><a href="https://exhentai.org/g/456/0123456789/">B</a></td></tr>
      <tr><td><a href="https://e-hentai.org/tag/foo">tag</a></td></tr>
    </table>`;
  const r = parser.parseList(html);
  assert.deepStrictEqual(r.items, [{ gid: 123, token: 'abcdef0123' }, { gid: 456, token: '0123456789' }]);
  assert.strictEqual(r.next, '100');
  assert.strictEqual(r.prev, '200');
});

test('parseSpriteStyle reads url, offsets and size', () => {
  const s = parser.parseSpriteStyle('width:200px;height:258px;background:transparent url(https://x.hath.network/a.webp) -400px 0 no-repeat');
  assert.deepStrictEqual(s, { url: 'https://x.hath.network/a.webp', x: -400, y: 0, w: 200, h: 258 });
});

test('parseGallery reads title, info, tags, thumbs, pager and comments', () => {
  const html = `
    <div id="gd1"><div style="background:transparent url(https://ehgt.org/c.webp) 0 0 no-repeat"></div></div>
    <h1 id="gn">Title</h1><h1 id="gj">タイトル</h1>
    <div id="gdc"><div class="cs ct2">Doujinshi</div></div>
    <div id="gdn"><a href="#">uploader1</a></div>
    <div id="gdd"><table>
      <tr><td class="gdt1">Length:</td><td class="gdt2">42 pages</td></tr>
      <tr><td class="gdt1">Language:</td><td class="gdt2">Chinese</td></tr>
    </table></div>
    <a id="favoritelink" href="#">Add to Favorites</a>
    <span id="rating_count">10</span>
    <script>var average_rating = 4.5; var apiuid = 99; var apikey = "abcdef";</script>
    <div id="taglist"><table>
      <tr><td class="tc">female:</td><td><div class="gt"><a>big breasts</a></div><div class="gtw"><a>glasses</a></div></td></tr>
    </table></div>
    <table class="ptt"><tr><td class="ptds"><a>1</a></td><td><a>2</a></td><td><a>3</a></td><td><a>&gt;</a></td></tr></table>
    <div id="gdt">
      <a href="https://e-hentai.org/s/aaaaaaaaaa/123-1"><div title="Page 1: a.jpg" style="width:200px;height:280px;background:transparent url(https://s.hath.network/t.webp) -0px 0 no-repeat"></div></a>
      <a href="https://e-hentai.org/s/bbbbbbbbbb/123-2"><div title="Page 2: b.jpg" style="width:200px;height:280px;background:transparent url(https://s.hath.network/t.webp) -200px 0 no-repeat"></div></a>
    </div>
    <div id="cdiv"><div class="c1"><div class="c3">Posted by: bob</div><div class="c5"><span>+3</span></div>
      <div class="c6">line1<br>line2 <script>alert(1)</script><b>bold</b></div></div></div>`;
  const g = parser.parseGallery(html);
  assert.strictEqual(g.title, 'Title');
  assert.strictEqual(g.titleJpn, 'タイトル');
  assert.strictEqual(g.category, 'Doujinshi');
  assert.strictEqual(g.uploader, 'uploader1');
  assert.strictEqual(g.cover, 'https://ehgt.org/c.webp');
  assert.strictEqual(g.pages, 42);
  assert.strictEqual(g.rating, 4.5);
  assert.strictEqual(g.ratingCount, 10);
  assert.strictEqual(g.favorited, false);
  assert.strictEqual(Object.hasOwn(g, 'apikey'), false);
  assert.strictEqual(Object.hasOwn(g, 'apiuid'), false);
  assert.deepStrictEqual(g.tags, [{ namespace: 'female', tags: [{ name: 'big breasts', weak: false }, { name: 'glasses', weak: true }] }]);
  assert.strictEqual(g.thumbs.length, 2);
  assert.deepStrictEqual(g.thumbs[1], { page: 2, ptoken: 'bbbbbbbbbb', title: 'Page 2: b.jpg', sprite: { url: 'https://s.hath.network/t.webp', x: -200, y: 0, w: 200, h: 280 } });
  assert.strictEqual(g.detailPageCount, 3);
  assert.strictEqual(g.comments.length, 1);
  assert.strictEqual(g.comments[0].score, '+3');
  // Comment is plain text, no markup survives
  assert.match(g.comments[0].text, /^line1\nline2/);
  assert.doesNotMatch(g.comments[0].text, /</);
});

test('parseGallery throws when gallery is missing', () => {
  assert.throws(() => parser.parseGallery('<div class="d"><p>Key missing, or incorrect key provided.</p></div>'), /Key missing/);
});

test('parseImagePage reads image, nl key and original link', () => {
  const html = `<div id="i3"><a><img id="img" src="https://h.hath.network/h/x/1.webp" onerror="this.onerror=null; nl('12345-678')"></a></div>
    <div id="i4"><div>1.jpg :: 800 x 1200 :: 100 KiB</div></div>
    <a href="https://e-hentai.org/fullimg/1/1/key/1.jpg">Download original</a>`;
  const r = parser.parseImagePage(html);
  assert.deepStrictEqual(r, {
    src: 'https://h.hath.network/h/x/1.webp',
    nl: '12345-678',
    info: '1.jpg :: 800 x 1200 :: 100 KiB',
    original: 'https://e-hentai.org/fullimg/1/1/key/1.jpg',
  });
});

test('parseImagePage reads the reload button before unrelated script examples', () => {
  const html = `<script>nl('unrelated')</script><img id="img" src="https://example.org/sample.webp">
    <a id="loadfail" onclick='return nl( "new-node_1" );'>Reload</a>`;
  assert.strictEqual(parser.parseImagePage(html).nl, 'new-node_1');
});
