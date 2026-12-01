'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const { setTimeout: delay } = require('node:timers/promises');
const sharp = require('sharp');

test('downloads transcode pages, resume and safely replace a task folder', async () => {
  const scratch = await fs.mkdtemp(path.join(os.tmpdir(), 'eh-download-test-'));
  const root = path.join(scratch, 'library');
  await fs.mkdir(root);
  process.env.EH_DATA_DIR = path.join(scratch, 'state');
  const eh = require('../server/eh');
  const downloads = require('../server/downloads');
  downloads.applySettings({ enabled: true, concurrency: 1, resolution: 0, ascending: true });
  const title = 'Test: Gallery';
  const token = 'abcdef1234';
  const fixture = sharp({ create: { width: 8, height: 6, channels: 4, background: '#9d355988' } });
  const images = [await fixture.clone().png().toBuffer(), await fixture.clone().webp().toBuffer(), await fixture.clone().jpeg().toBuffer()];
  const preexisting = path.join(root, 'Test_ Gallery');
  await fs.mkdir(preexisting);
  await fs.writeFile(path.join(preexisting, 'unrelated.txt'), 'untouched');
  const counters = [0, 0, 0];
  let signalSecond;
  let releaseSecond;
  const second = new Promise((resolve) => { signalSecond = resolve; });
  const blocked = new Promise((resolve) => { releaseSecond = resolve; });
  let failThird = true;
  eh.gallery = async (site, gid, token, index = 0) => ({ title, pages: 3, detailPageCount: 2,
    thumbs: (index ? [3] : [1, 2]).map((page) => ({ page, ptoken: '1234567890' })) });
  eh.imagePage = async (site, gid, ptoken, page) => ({ src: String(page) });
  eh.fetchImage = async (url) => {
    const index = Number(url) - 1;
    counters[index]++;
    if (index === 1 && counters[index] === 1) { signalSecond(); await blocked; }
    return index === 2 && failThird ? new Response(null, { status: 509 }) : new Response(images[index]);
  };

  async function waitFor(id, status) {
    for (let i = 0; i < 150; i++) {
      const job = downloads.list().find((entry) => entry.id === id);
      if (job.status === status) return job;
      await delay(20);
    }
    assert.fail(`Expected task status ${status}, received ${downloads.list().find((entry) => entry.id === id)?.status}`);
  }

  try {
    assert.throws(() => downloads.enqueue('eh', { gid: '1', token }), /选择下载位置/);
    assert.equal(await downloads.setDirectory(root), await fs.realpath(root));
    const { id } = downloads.enqueue('eh', { gid: '1', token, title });
    await second;
    downloads.change(id, 'pause');
    releaseSecond();
    const paused = await waitFor(id, 'paused');
    assert.equal(paused.completed, 1);
    assert.equal(paused.folder, 'Test_ Gallery (2)');
    const directory = path.join(root, paused.folder);
    assert.equal((await sharp(path.join(directory, '00000001.jpeg')).metadata()).format, 'jpeg');
    await assert.rejects(fs.stat(path.join(directory, '00000002.jpeg')), { code: 'ENOENT' });
    await fs.rename(path.join(directory, '00000001.jpeg'), path.join(directory, '1.jpeg'));

    downloads.change(id, 'resume');
    const failed = await waitFor(id, 'error');
    assert.equal(failed.completed, 2);
    assert.equal(counters[0], 1);
    await fs.access(path.join(directory, '00000001.jpeg'));
    await assert.rejects(fs.stat(path.join(directory, '1.jpeg')), { code: 'ENOENT' });
    assert.equal((await sharp(path.join(directory, '00000002.jpeg')).metadata()).format, 'jpeg');
    await fs.writeFile(path.join(directory, 'old.txt'), 'replace with the task');
    failThird = false;
    downloads.change(id, 'restart');
    assert.equal((await waitFor(id, 'completed')).completed, 3);
    assert.equal(counters[0], 2);
    await assert.rejects(fs.stat(path.join(directory, 'old.txt')), { code: 'ENOENT' });
    assert.equal((await sharp(path.join(directory, '00000003.jpeg')).metadata()).format, 'jpeg');
    assert.equal(await fs.readFile(path.join(preexisting, 'unrelated.txt'), 'utf8'), 'untouched');
    assert.equal(downloads.enqueue('eh', { gid: '1', token }).id, id);

    failThird = true;
    const secondJob = downloads.enqueue('eh', { gid: '2', token });
    const other = await waitFor(secondJob.id, 'error');
    const replacement = path.join(root, other.folder);
    await fs.rename(replacement, replacement + '-old');
    await fs.mkdir(replacement);
    await fs.writeFile(path.join(replacement, 'private.txt'), 'keep');
    downloads.change(secondJob.id, 'restart');
    assert.match((await waitFor(secondJob.id, 'error')).error, /不属于此下载任务/);
    assert.equal(await fs.readFile(path.join(replacement, 'private.txt'), 'utf8'), 'keep');

    downloads.applySettings({ enabled: false, concurrency: 3, resolution: 780, ascending: true });
    assert.throws(() => downloads.enqueue('eh', { gid: '3', token }), /已停用/);
    assert.throws(() => downloads.change(secondJob.id, 'resume'), /已停用/);
    const wide = await sharp({ create: { width: 900, height: 180, channels: 3, background: '#d55483' } }).png().toBuffer();
    eh.gallery = async () => ({ title: 'Parallel', pages: 2, detailPageCount: 1,
      thumbs: [1, 2].map((page) => ({ page, ptoken: '1234567890' })) });
    for (const ascending of [true, false]) {
      downloads.applySettings({ enabled: true, concurrency: 3, resolution: 780, ascending });
      let release;
      let arrived;
      const firstPage = new Promise((resolve) => { release = resolve; });
      const secondPage = new Promise((resolve) => { arrived = resolve; });
      eh.fetchImage = async (src) => {
        if (src === '1') await firstPage;
        else arrived();
        return new Response(wide);
      };
      const job = downloads.enqueue('eh', { gid: ascending ? '3' : '4', token });
      const secondFile = path.join(root, ascending ? 'Parallel' : 'Parallel (2)', '00000002.jpeg');
      try {
        await secondPage;
        if (ascending) await assert.rejects(fs.stat(secondFile), { code: 'ENOENT' });
        else {
          for (let i = 0; i < 100 && !await fs.stat(secondFile).catch(() => null); i++) await delay(20);
          assert.equal((await sharp(secondFile).metadata()).width, 780);
        }
      } finally { release(); }
      assert.equal((await waitFor(job.id, 'completed')).completed, 2);
      assert.equal((await sharp(secondFile).metadata()).width, 780);
    }

    eh.gallery = async () => ({ title: 'Retry', pages: 1, detailPageCount: 1, thumbs: [{ page: 1, ptoken: '1234567890' }] });
    const skips = [];
    const referer = 'https://exhentai.org/s/1234567890/5-1';
    eh.imagePage = async (site, gid, ptoken, page, skip) => {
      skips.push(skip);
      return { src: String(skips.length), nl: `key${skips.length}`, referer };
    };
    eh.fetchImage = async (src, options) => {
      assert.equal(options.referer, referer);
      if (src !== '3') throw new TypeError('fetch failed', { cause: { code: 'ECONNRESET' } });
      return new Response(wide);
    };
    const retry = downloads.enqueue('ex', { gid: '5', token });
    assert.equal((await waitFor(retry.id, 'completed')).completed, 1);
    assert.deepEqual(skips, [undefined, 'key1', 'key2']);

    downloads.applySettings({ enabled: true, concurrency: 50, resolution: 0, ascending: true });
    eh.gallery = async () => ({ title: 'Fifty pages', pages: 50, detailPageCount: 1,
      thumbs: Array.from({ length: 50 }, (_, index) => ({ page: index + 1, ptoken: '1234567890' })) });
    eh.imagePage = async (site, gid, ptoken, page) => ({ src: String(page) });
    let reached;
    let resume;
    let concurrent = 0;
    const fiftyFetches = new Promise((resolve) => { reached = resolve; });
    const permitWrites = new Promise((resolve) => { resume = resolve; });
    eh.fetchImage = async () => {
      if (++concurrent === 50) reached();
      await permitWrites;
      return new Response(images[0]);
    };
    const fifty = downloads.enqueue('eh', { gid: '6', token });
    try {
      assert.equal(await Promise.race([fiftyFetches.then(() => true), delay(2000, false, { ref: false })]), true);
      assert.throws(() => downloads.change(fifty.id, 'remove'), { status: 409 });
    } finally { resume(); }
    assert.equal((await waitFor(fifty.id, 'completed')).completed, 50);
    const names = await fs.readdir(path.join(root, 'Fifty pages'));
    assert.deepEqual(names.filter((name) => /^\d+\.jpeg$/.test(name)).sort(),
      Array.from({ length: 50 }, (_, index) => `${String(index + 1).padStart(8, '0')}.jpeg`));
    assert.equal(names.some((name) => name.startsWith('.partial-')), false);

    const queued = downloads.enqueue('eh', { gid: '7', token });
    assert.throws(() => downloads.change(queued.id, 'remove'), { status: 409 });
    assert.deepEqual(downloads.change(fifty.id, 'remove'), { removed: 1 });
    assert.equal(downloads.list().some(({ id }) => id === fifty.id), false);
    const count = downloads.list().length;
    assert.deepEqual(downloads.clearRecords(), { removed: count - 1 });
    assert.deepEqual(downloads.list().map(({ id }) => id), [queued.id]);
    downloads.change(queued.id, 'pause');
    assert.deepEqual(downloads.clearRecords(), { removed: 1 });
    assert.deepEqual(JSON.parse(await fs.readFile(path.join(process.env.EH_DATA_DIR, 'downloads.json'), 'utf8')), []);
    assert.deepEqual(await fs.readdir(path.join(root, 'Fifty pages')), names);
    assert.equal(await fs.readFile(path.join(replacement, 'private.txt'), 'utf8'), 'keep');
  } finally {
    releaseSecond();
    await fs.rm(scratch, { recursive: true, force: true });
  }
});
