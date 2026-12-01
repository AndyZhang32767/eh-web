'use strict';
const fs = require('node:fs');
const http = require('node:http');
const https = require('node:https');
const os = require('node:os');
const config = require('./config');

function isLoopback(address) {
  return address === '::1' || /^(?:::ffff:)?127\./.test(address || '');
}

function failure(status, message) {
  return Object.assign(new Error(message), { status });
}

function createRemoteAccess(app, localPort) {
  let active = null;
  let error = null;
  let pending = false;
  const canManage = (req) => req.socket.localPort === localPort && isLoopback(req.socket.remoteAddress);

  function status(req) {
    const saved = config.load().remoteAccess;
    const local = canManage(req);
    return {
      ...saved,
      running: !!active,
      canManage: local,
      tlsAvailable: !!(process.env.EH_TLS_CERT && process.env.EH_TLS_KEY),
      error: local ? error : null,
      urls: active && local ? Object.values(os.networkInterfaces()).flat()
        .filter((nic) => nic.family === 'IPv4' && !nic.internal)
        .map((nic) => `${active.tls ? 'https' : 'http'}://${nic.address}:${active.port}`) : [],
    };
  }

  async function apply(settings, persist) {
    if (pending) throw failure(409, '正在切换访问端口，请稍后重试');
    const { enabled, port, tls } = settings || {};
    if (typeof enabled !== 'boolean' || typeof tls !== 'boolean' || !Number.isInteger(port) || port < 1 || port > 65535 || port === localPort) {
      throw failure(400, '请输入 1–65535 之间且与本机管理端口不同的端口');
    }
    if (enabled && !config.load().passwordHash) throw failure(409, '请先设置访问密码');
    if (enabled && active?.port === port && active.tls !== tls) {
      throw failure(409, '请先关闭远程访问，再在同一端口切换 HTTP / HTTPS');
    }
    pending = true;
    let next = active;
    try {
      if (!enabled) next = null;
      else if (active?.port !== port) {
        let server;
        if (tls) {
          try {
            server = https.createServer({ cert: fs.readFileSync(process.env.EH_TLS_CERT), key: fs.readFileSync(process.env.EH_TLS_KEY) }, app);
          } catch {
            throw failure(400, '无法读取 HTTPS 证书或私钥，请检查 EH_TLS_CERT 和 EH_TLS_KEY');
          }
        } else server = http.createServer(app);
        await new Promise((resolve, reject) => {
          server.once('error', reject);
          server.listen(port, '0.0.0.0', () => {
            server.removeListener('error', reject);
            resolve();
          });
        });
        next = { server, port, tls };
      }
      if (persist) config.update({ remoteAccess: { enabled, port, tls } });
      const previous = active;
      active = next;
      if (previous && previous !== next) previous.server.close();
      error = null;
    } catch (e) {
      if (next && next !== active) next.server.close();
      if (e.code === 'EADDRINUSE') throw failure(409, `端口 ${port} 已被占用`);
      if (e.code === 'EACCES') throw failure(403, `系统拒绝监听端口 ${port}`);
      throw e;
    } finally {
      pending = false;
    }
  }

  return {
    canManage,
    status,
    async update(req) {
      if (!canManage(req)) throw failure(403, '请在服务所在电脑的本机页面修改远程访问设置');
      await apply(req.body, true);
      return status(req);
    },
    async restore() {
      const saved = config.load().remoteAccess;
      if (!saved.enabled) return;
      try { await apply(saved, false); }
      catch (e) { error = e.message; }
    },
  };
}

module.exports = { createRemoteAccess };
