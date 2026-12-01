'use strict';
const fs = require('node:fs/promises');
const path = require('node:path');
const { DATA_DIR } = require('./config');

const SOURCES = [
  'https://raw.githubusercontent.com/EhTagTranslation/DatabaseReleases/master/db.text.json',
  'https://github.com/EhTagTranslation/Database/releases/latest/download/db.text.json',
];
const LIMIT = 12 * 1024 * 1024;
const NAMESPACES = new Map(Object.entries({
  language: 'language', l: 'language', lang: 'language', 语言: 'language', 語言: 'language',
  artist: 'artist', a: 'artist', 作者: 'artist', parody: 'parody', p: 'parody', series: 'parody', 原作: 'parody',
  character: 'character', c: 'character', char: 'character', 角色: 'character',
  group: 'group', g: 'group', circle: 'group', 社团: 'group', 社團: 'group',
  cosplayer: 'cosplayer', cos: 'cosplayer', location: 'location', loc: 'location', 地点: 'location', 地點: 'location',
  female: 'female', f: 'female', 女性: 'female', male: 'male', m: 'male', 男性: 'male',
  mixed: 'mixed', x: 'mixed', other: 'other', o: 'other', misc: 'other', reclass: 'reclass', r: 'reclass',
}));
const ALIASES = new Map([
  ['language:chinese', ['中文', '漢語', '华语', '華語']],
  ['language:japanese', ['日文', '日語']],
  ['language:english', ['英文', '英語']],
]);
const FILE = path.join(DATA_DIR, 'tags.json');
const normalize = (s) => s.normalize('NFKC').toLowerCase().trim().replace(/\s+/g, ' ');
const hasChinese = (s) => /\p{Script=Han}/u.test(s);
const error = (status, message) => Object.assign(new Error(message), { status });
let dictionary;
let loading;
let updating;
let triedDownload = false;

function build(raw) {
  if (!Array.isArray(raw?.data)) throw error(400, '请导入 EhTagTranslation 的 db.text.json 文件');
  const byKey = new Map();
  const byChinese = new Map();
  const labels = new Map();
  for (const row of raw.data) {
    if (row?.namespace === 'rows') {
      for (const [key, value] of Object.entries(row.data || {})) {
        if (typeof value?.name === 'string') labels.set(key, value.name.trim());
      }
      continue;
    }
    const ns = NAMESPACES.get(row?.namespace);
    if (!ns || !row.data || typeof row.data !== 'object' || Array.isArray(row.data)) continue;
    for (const [name, value] of Object.entries(row.data)) {
      const translation = typeof value?.name === 'string' ? value.name.trim() : '';
      if (!translation || translation.length > 250 || !name || name.length > 200 || /[:"$\r\n]/.test(name)) continue;
      const key = `${ns}:${name}`;
      const names = [...new Set([translation, ...(ALIASES.get(key) || [])].map(normalize))];
      const entry = { ns, name, key, translation, names };
      byKey.set(key, entry);
      for (const lookup of names) {
        if (!byChinese.has(lookup)) byChinese.set(lookup, []);
        byChinese.get(lookup).push(entry);
      }
    }
  }
  if (!byKey.size) throw error(400, '词库中没有可用标签');
  const sha = /^[a-f0-9]{7,64}$/i.test(raw.head?.sha || '') ? raw.head.sha : null;
  return { byKey, byChinese, labels, sha };
}

async function current() {
  if (dictionary !== undefined) return dictionary;
  loading ||= fs.readFile(FILE, 'utf8').then((content) => build(JSON.parse(content))).catch(() => null);
  const loaded = await loading;
  if (dictionary === undefined) dictionary = loaded;
  return dictionary;
}

async function install(read) {
  if (updating) throw error(409, '词库正在更新，请稍后重试');
  updating = (async () => {
    const raw = await read();
    const next = build(raw);
    await fs.mkdir(DATA_DIR, { recursive: true });
    await fs.writeFile(FILE + '.tmp', JSON.stringify(raw), { mode: 0o600 });
    await fs.rename(FILE + '.tmp', FILE);
    dictionary = next;
    return status();
  })();
  try { return await updating; }
  finally { updating = null; }
}

function download() {
  return install(async () => {
    for (const source of SOURCES) {
      try {
        const res = await fetch(source, { signal: AbortSignal.timeout(8000) });
        if (!res.ok || !res.body) continue;
        const chunks = [];
        let length = 0;
        for await (const chunk of res.body) {
          length += chunk.length;
          if (length > LIMIT) throw new Error('词库文件超过大小上限');
          chunks.push(chunk);
        }
        return JSON.parse(Buffer.concat(chunks).toString('utf8'));
      } catch { /* Fall back to the other official distribution endpoint. */ }
    }
    throw error(502, '无法从 GitHub 下载词库，可手动导入 db.text.json');
  });
}

async function status() {
  const db = await current();
  return { count: db?.byKey.size || 0, revision: db?.sha || null };
}

async function available() {
  const db = await current();
  if (db) return db;
  if (!triedDownload && !updating) {
    triedDownload = true;
    try { await download(); } catch { /* Tag search and gallery browsing still work without a dictionary. */ }
  } else await updating?.catch(() => {});
  return current();
}

function split(value) {
  const colon = value.indexOf(':');
  if (colon < 0) return { name: value, ns: null };
  return { ns: NAMESPACES.get(normalize(value.slice(0, colon))), name: value.slice(colon + 1) };
}

function canonical(value) {
  if (typeof value !== 'string' || value.length > 205 || !value.includes(':')) return null;
  const { ns, name } = split(normalize(value));
  if (!ns || !name || /[:"$\p{Cc}]/u.test(name)) return null;
  return `${ns}:${name}`;
}

function exact(key) {
  const { ns, name } = split(key);
  return `${ns}:${name.includes(' ') ? `"${name}$"` : `${name}$`}`;
}

function uniqueTranslation(db, value) {
  const { ns, name } = split(normalize(value));
  if (value.includes(':') && !ns) return null;
  const hits = (db.byChinese.get(name) || []).filter((entry) => !ns || ns === entry.ns);
  return hits.length === 1 ? hits[0].key : null;
}

async function resolveKey(value) {
  if (typeof value !== 'string' || value.length > 205) return null;
  const key = canonical(value);
  if (!hasChinese(value)) return key;
  const db = await available();
  if (!db) return null;
  return db.byKey.has(key) ? key : uniqueTranslation(db, value);
}

async function suggest(query) {
  if (typeof query !== 'string' || !query.trim() || query.length > 200) return [];
  const db = await available();
  if (!db) return [];
  const { ns, name } = split(normalize(query.replace(/"/g, '').replace(/\$$/, '')));
  if (query.includes(':') && !ns) return [];
  const best = [[], [], []];
  for (const entry of db.byKey.values()) {
    if (ns && ns !== entry.ns) continue;
    const rank = entry.name === name || entry.names.includes(name) ? 0
      : entry.name.startsWith(name) || entry.names.some((value) => value.startsWith(name)) ? 1
      : entry.name.includes(name) || entry.names.some((value) => value.includes(name)) ? 2 : -1;
    if (rank >= 0 && best[rank].length < 12) best[rank].push(entry);
  }
  return best.flat().slice(0, 12).map(({ key, translation }) => ({ key, translation, query: exact(key) }));
}

async function resolve(query) {
  if (!hasChinese(query) || query.length > 500) return query;
  const db = await available();
  if (!db) return query;
  return query.replace(/(?:[^\s"]+|"[^"]*")+/g, (term) => {
    const operator = /^[~-]/.test(term) ? term[0] : '';
    const weak = term.slice(operator.length).startsWith('weak:') ? 'weak:' : '';
    const value = term.slice(operator.length + weak.length).replace(/"/g, '').replace(/\$$/, '');
    if (!hasChinese(value)) return term;
    const key = uniqueTranslation(db, value);
    return key ? operator + weak + exact(key) : term;
  });
}

function translate(db, namespace, name) {
  return db?.byKey.get(`${NAMESPACES.get(namespace) || namespace}:${normalize(name)}`)?.translation;
}

module.exports = { LIMIT, install, download, status, current, available, suggest, resolve, resolveKey, translate, canonical, exact };
