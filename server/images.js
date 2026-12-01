'use strict';
const sharp = require('sharp');

const RESOLUTIONS = [0, 780, 1280, 1600, 2400];
const LIMIT = 64 * 1024 * 1024;

async function jpeg(response, width) {
  if (!response.ok) {
    await response.body?.cancel();
    throw Object.assign(new Error(`图片节点返回 HTTP ${response.status}`), { status: response.status });
  }
  if (!response.body || Number(response.headers.get('content-length')) > LIMIT) {
    await response.body?.cancel();
    throw Object.assign(new Error('图片下载失败或文件超过 64 MB'), { status: 502 });
  }
  const chunks = [];
  let size = 0;
  for await (const chunk of response.body) {
    size += chunk.length;
    if (size > LIMIT) throw Object.assign(new Error('图片超过 64 MB'), { status: 502 });
    chunks.push(chunk);
  }
  const image = sharp(Buffer.concat(chunks), { limitInputPixels: 64_000_000 }).autoOrient().flatten({ background: '#fff' });
  if (width) image.resize({ width, withoutEnlargement: true });
  return image.jpeg({ quality: 92 }).toBuffer();
}

module.exports = { RESOLUTIONS, jpeg };
