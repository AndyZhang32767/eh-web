'use strict';
const sharp = require('sharp');
const { createWriteStream } = require('node:fs');
const { unlink } = require('node:fs/promises');
const { pipeline } = require('node:stream/promises');

const RESOLUTIONS = [0, 780, 1280, 1600, 2400];
const LIMIT = 64 * 1024 * 1024;
sharp.cache({ files: 0 }); // Let Windows unlink the staging file immediately after conversion.

async function* imageChunks(response) {
  if (!response.ok) {
    await response.body?.cancel();
    throw Object.assign(new Error(`图片节点返回 HTTP ${response.status}`), { status: response.status });
  }
  if (!response.body || Number(response.headers.get('content-length')) > LIMIT) {
    await response.body?.cancel();
    throw Object.assign(new Error('图片下载失败或文件超过 64 MB'), { status: 502 });
  }
  let size = 0;
  for await (const chunk of response.body) {
    size += chunk.length;
    if (size > LIMIT) throw Object.assign(new Error('图片超过 64 MB'), { status: 502 });
    yield chunk;
  }
}

function convertJpeg(source, width) {
  const image = sharp(source, { limitInputPixels: 64_000_000 }).autoOrient().flatten({ background: '#fff' });
  if (width) image.resize({ width, withoutEnlargement: true });
  return image.jpeg({ quality: 92 });
}

async function jpeg(response, width) {
  const chunks = [];
  for await (const chunk of imageChunks(response)) chunks.push(chunk);
  return convertJpeg(Buffer.concat(chunks), width).toBuffer();
}

async function stageJpeg(response, width, output) {
  const input = output + '.input';
  try {
    await pipeline(imageChunks(response), createWriteStream(input, { flags: 'wx' }));
    await convertJpeg(input, width).toFile(output);
  } catch (error) {
    await unlink(output).catch(() => {});
    throw error;
  } finally { await unlink(input).catch(() => {}); }
}

module.exports = { RESOLUTIONS, jpeg, stageJpeg };
