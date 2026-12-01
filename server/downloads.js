'use strict';
const fs = require('node:fs/promises');
const storage = require('node:fs');
const path = require('node:path');
const { randomUUID } = require('node:crypto');
const { setTimeout: delay } = require('node:timers/promises');
const { stageJpeg } = require('./images');
const config = require('./config');
const eh = require('./eh');

const DB = path.join(config.DATA_DIR, 'downloads.json');
const OWNER = '.eh-web-download';
const failure = (status, message) => Object.assign(new Error(message), { status });
let jobs;
let worker = false;
let active;

function save(value = jobs) {
  storage.mkdirSync(config.DATA_DIR, { recursive: true });
  storage.writeFileSync(DB + '.tmp', JSON.stringify(value), { mode: 0o600 });
  storage.renameSync(DB + '.tmp', DB);
}

function load() {
  if (jobs) return jobs;
  let saved = [];
  try { saved = JSON.parse(storage.readFileSync(DB, 'utf8')); }
  catch (e) { if (e.code !== 'ENOENT') throw e; }
  if (!Array.isArray(saved)) throw failure(500, '无法读取下载任务');
  const interrupted = saved.filter((job) => ['downloading', 'pausing'].includes(job.status));
  for (const job of interrupted) job.status = 'paused';
  jobs = saved;
  if (interrupted.length) save();
  return jobs;
}

function update(job, changes) {
  const previous = { ...job };
  Object.assign(job, changes);
  try { save(); } catch (e) { Object.assign(job, previous); throw e; }
}

function publicJob({ id, site, gid, token, title, folder, total, completed, status, error }) {
  return { id, site, gid, token, title, folder, total, completed, status, error };
}

function list() {
  return load().map(publicJob).reverse();
}

const canRemove = (job) => ['completed', 'paused', 'error'].includes(job.status);

function clearRecords(id) {
  const current = load();
  if (id !== undefined) {
    const job = current.find((entry) => entry.id === id);
    if (!job) throw failure(404, '找不到下载任务');
    if (!canRemove(job)) throw failure(409, '请先暂停或等待下载完成');
  }
  const remaining = current.filter((job) => !canRemove(job) || (id !== undefined && job.id !== id));
  const removed = current.length - remaining.length;
  if (removed) {
    save(remaining);
    jobs = remaining;
  }
  return { removed };
}

async function setDirectory(value) {
  if (typeof value !== 'string' || !path.isAbsolute(value) || value.includes('\0')) {
    throw failure(400, '请选择已存在的绝对路径');
  }
  let directory;
  try {
    directory = await fs.realpath(value);
    if (!(await fs.stat(directory)).isDirectory()) throw new Error();
    await fs.access(directory, storage.constants.W_OK);
  } catch { throw failure(400, '下载目录不存在或无法写入'); }
  config.update({ downloadDirectory: directory });
  return directory;
}

function applySettings(settings) {
  config.update({ downloads: settings });
  if (!settings.enabled && active?.status === 'downloading') update(active, { status: 'pausing' });
  if (settings.enabled) schedule();
}

function enqueue(site, { gid, token, title } = {}) {
  if (!config.load().downloads.enabled) throw failure(409, '下载功能已停用');
  const root = config.load().downloadDirectory;
  if (!root) throw failure(409, '请先在电脑端的「管理 → 下载设置」选择下载位置');
  if (typeof gid !== 'string' || !/^\d{1,16}$/.test(gid) || typeof token !== 'string' || !/^[a-f0-9]{10}$/.test(token)) {
    throw failure(400, '画廊编号无效');
  }
  const existing = load().find((job) => job.site === site && job.gid === gid && job.token === token);
  if (existing) return publicJob(existing);
  const job = { id: randomUUID(), site, gid, token, root, title: typeof title === 'string' ? title.slice(0, 500) : `画廊 ${gid}`,
    folder: '', total: 0, completed: 0, status: 'queued', error: null, reset: false };
  jobs.push(job);
  try { save(); } catch (e) { jobs.pop(); throw e; }
  schedule();
  return publicJob(job);
}

function change(id, action) {
  if (action === 'remove') return clearRecords(id);
  const job = load().find((entry) => entry.id === id);
  if (!job) throw failure(404, '找不到下载任务');
  if (action === 'pause' && ['queued', 'downloading'].includes(job.status)) {
    update(job, { status: active === job ? 'pausing' : 'paused' });
  } else if (['resume', 'restart'].includes(action) && ['paused', 'error'].includes(job.status)) {
    if (!config.load().downloads.enabled) throw failure(409, '下载功能已停用');
    update(job, { status: 'queued', error: null, reset: action === 'restart' || job.reset });
    schedule();
  } else throw failure(409, '当前任务状态无法执行此操作');
  return publicJob(job);
}

function folderName(title, gid) {
  let name = '';
  let bytes = 0;
  for (const char of title.replace(/[<>:"/\\|?*\p{Cc}]/gu, '_').trim()) {
    bytes += Buffer.byteLength(char);
    if (bytes > 230) break;
    name += char;
  }
  name = name.replace(/[ .]+$/, '');
  if (/^(con|conin\$|conout\$|prn|aux|nul|com[0-9¹²³]|lpt[0-9¹²³])(?:[ .]|$)/i.test(name)) name = '_' + name;
  return name || `画廊 ${gid}`;
}

async function localRoot(job) {
  const root = await fs.realpath(job.root);
  if (root !== job.root || !(await fs.stat(root)).isDirectory()) throw failure(409, '下载位置已变更，请恢复原目录');
  return root;
}

async function ownedFolder(root, name, id) {
  if (!name || path.basename(name) !== name || name === '.' || name === '..') throw failure(409, '下载文件夹无效');
  const directory = path.join(root, name);
  const metadata = await fs.lstat(directory).catch((e) => { if (e.code !== 'ENOENT') throw e; });
  if (!metadata) return null;
  const marker = path.join(directory, OWNER);
  if (!metadata.isDirectory() || await fs.realpath(directory) !== directory ||
      !(await fs.lstat(marker).catch(() => null))?.isFile() || await fs.readFile(marker, 'utf8') !== id) {
    throw failure(409, '文件夹已被替换或不属于此下载任务');
  }
  return directory;
}

async function createFolder(directory, id) {
  await fs.mkdir(directory);
  await fs.writeFile(path.join(directory, OWNER), id, { flag: 'wx' });
}

async function prepareFolder(job, root) {
  if (!job.folder) {
    const name = folderName(job.title, job.gid);
    for (let i = 1; i <= 1000; i++) {
      const folder = i === 1 ? name : `${name} (${i})`;
      try { await createFolder(path.join(root, folder), job.id); }
      catch (e) { if (e.code === 'EEXIST') continue; throw e; }
      update(job, { folder, reset: false });
      return path.join(root, folder);
    }
    throw failure(409, '同名下载文件夹过多');
  }

  const directory = path.join(root, job.folder);
  const original = await ownedFolder(root, job.folder, job.id);
  if (job.reset) {
    const trashName = `.eh-web-restart-${job.id}`;
    const trash = path.join(root, trashName);
    const backup = await ownedFolder(root, trashName, job.id);
    if (original && !backup) await fs.rename(original, trash);
    if (!original || !backup) await createFolder(directory, job.id);
    if (await ownedFolder(root, trashName, job.id)) await fs.rm(trash, { recursive: true });
    update(job, { completed: 0, reset: false });
  } else if (!original) {
    await createFolder(directory, job.id);
    update(job, { completed: 0 });
  }
  return directory;
}

async function downloadPage(job, root, ptoken, page, resolution, temporary) {
  let skip;
  let lastError;
  const triedKeys = new Set();
  let phase;
  for (let attempt = 0; attempt < 5 && job.status === 'downloading'; attempt++) {
    phase = '画廊页面';
    try {
      const info = await eh.imagePage(job.site, job.gid, ptoken, page, skip, resolution);
      if (job.status !== 'downloading') return null;
      skip = info.nl && !triedKeys.has(info.nl) ? info.nl : undefined;
      if (skip) triedKeys.add(skip);
      phase = '图片节点';
      if (/(?:^|[/-])509\.(?:gif|png|jpe?g)(?:\?|$)/i.test(info.src)) throw failure(509, '站点图片配额不足');
      if (!await ownedFolder(root, job.folder, job.id)) throw failure(409, '下载文件夹已移动');
      if (job.status !== 'downloading') return null;
      await stageJpeg(await eh.fetchImage(info.src, { referer: info.referer, timeout: 30_000 }), resolution, temporary);
      return temporary;
    } catch (e) {
      lastError = e;
      if ([409, 429, 509].includes(e.status) || (phase === '画廊页面' && [401, 403, 404].includes(e.status))) break;
      if (attempt < 4 && job.status === 'downloading') await delay(300 * (attempt + 1));
    }
  }
  if (job.status !== 'downloading') return null;
  const code = lastError.cause?.code || lastError.code;
  throw failure(lastError.status || 502, `第 ${page} 页 · ${phase}：${lastError.message}${code ? ` (${code})` : ''}`);
}

async function writePage(job, root, file, output) {
  if (!output || job.status !== 'downloading') return;
  if (!await ownedFolder(root, job.folder, job.id)) throw failure(409, '下载文件夹已移动');
  if (job.status !== 'downloading') return;
  await fs.rename(output, file);
  update(job, { completed: job.completed + 1 });
}

async function hasPage(file, page) {
  const entry = await fs.lstat(file).catch((error) => { if (error.code !== 'ENOENT') throw error; });
  if (entry && (!entry.isFile() || entry.size === 0)) throw failure(409, `第 ${page} 页的本地文件异常`);
  return !!entry;
}

async function run(job) {
  const root = await localRoot(job);
  const gallery = await eh.gallery(job.site, job.gid, job.token);
  if (job.status !== 'downloading') return;
  if (!Number.isSafeInteger(gallery.pages) || gallery.pages < 1) throw failure(502, '画廊没有可下载的页面');
  update(job, { title: gallery.title, total: gallery.pages });
  const directory = await prepareFolder(job, root);
  const tokens = new Map(gallery.thumbs.map((thumb) => [thumb.page, thumb.ptoken]));
  const { concurrency, resolution, ascending } = config.load().downloads;
  const pending = [];
  let completed = 0;
  let index = 0;
  for (let page = 1; page <= gallery.pages; page++) {
    if (job.status !== 'downloading') return;
    const file = path.join(directory, `${String(page).padStart(8, '0')}.jpeg`);
    if (await hasPage(file, page)) {
      completed++;
      continue;
    }
    const legacy = path.join(directory, `${page}.jpeg`);
    if (legacy !== file && await hasPage(legacy, page)) {
      if (!await ownedFolder(root, job.folder, job.id)) throw failure(409, '下载文件夹已移动');
      await fs.rename(legacy, file);
      completed++;
      continue;
    }
    pending.push({ page, file });
  }
  update(job, { completed });
  for (let first = 0; first < pending.length && job.status === 'downloading'; first += concurrency) {
    const batch = pending.slice(first, first + concurrency).map((item, i) => ({
      ...item, temporary: path.join(directory, `.partial-${randomUUID()}-${i}.jpeg`),
    }));
    for (const { page } of batch) {
      while (!tokens.has(page) && index + 1 < gallery.detailPageCount) {
        const detail = await eh.gallery(job.site, job.gid, job.token, ++index);
        if (job.status !== 'downloading') return;
        for (const thumb of detail.thumbs) tokens.set(thumb.page, thumb.ptoken);
      }
      if (!tokens.has(page)) throw failure(502, `找不到第 ${page} 页`);
    }
    if (job.status !== 'downloading') return;
    const results = batch.map(async ({ page, file, temporary }) => {
      try {
        const output = await downloadPage(job, root, tokens.get(page), page, resolution, temporary);
        if (!ascending && output) await writePage(job, root, file, output);
        return { output };
      } catch (error) { return { error }; }
    });
    try {
      for (const [i, pendingResult] of results.entries()) {
        const result = await pendingResult;
        if (job.status !== 'downloading') return;
        if (result.error) throw result.error;
        if (ascending) await writePage(job, root, batch[i].file, result.output);
      }
    } finally {
      await Promise.all(results);
      await Promise.all(batch.map(({ temporary }) => fs.unlink(temporary).catch(() => {})));
    }
  }
  if (job.status === 'downloading') update(job, { status: 'completed' });
}

function schedule() {
  if (worker) return;
  worker = true;
  setImmediate(async () => {
    try {
      for (let job; config.load().downloads.enabled && (job = load().find((entry) => entry.status === 'queued'));) {
        active = job;
        update(job, { status: 'downloading' });
        try { await run(job); }
        catch (e) {
          if (job.status !== 'pausing') update(job, { status: 'error', error: e.code ? `下载失败（${e.code}）` : e.message });
        }
        if (job.status === 'pausing') update(job, { status: 'paused' });
      }
    } catch (e) { console.error('Unable to persist download queue:', e.code || e.message); }
    finally { worker = false; active = null; }
  });
}

module.exports = { list, enqueue, change, clearRecords, setDirectory, applySettings, schedule };
