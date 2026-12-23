<p align="center">
  <img src="public/app.png" width="112" alt="EH Web 图标">
</p>

<h1 align="center">EH Web</h1>

<p align="center">
  <img alt="简体中文 · 当前版本" src="https://img.shields.io/badge/ZH--CN-9c387c.svg">
  <a href="README.zh-TW.md"><img alt="繁體中文" src="https://img.shields.io/badge/ZH--TW-555555.svg"></a>
  <a href="README.en-US.md"><img alt="English (US)" src="https://img.shields.io/badge/EN--US-555555.svg"></a>
</p>

<p align="center">在 Windows 上运行，用同一局域网里的手机、平板或电脑浏览画廊。</p>

<p align="center">
  <strong><a href="https://github.com/AndyZhang32767/eh-web/releases/latest">下载 Windows x64 版</a></strong><br>
</p>

EH Web 将桌面程序和网页服务打包进单个 EXE。Windows 主机负责连接来源站点并提供网页界面，其他设备用浏览器访问。支持 E-Hentai、ExHentai、nHentai 和 JMComic。

1. **下载并启动。** 从 [GitHub Releases 下载 `EH-Web-Windows-x64.exe`](https://github.com/AndyZhang32767/eh-web/releases/latest)，在 Windows 上双击运行。
2. **设置访问密码。** 首次启动时按提示设置 6 位数字管理员密码。按需在「管理 → 站点账号」登录 EH 账号或配置 NH API Key。只在电脑上用的话，到这里就可以了。
3. **用手机访问（可选）。** 让手机和电脑连接同一个可信 Wi-Fi。在电脑端打开「管理 → 远程访问」，勾选「允许其他设备访问」，选择「HTTP（局域网）」后点「应用访问设置」。在手机浏览器打开下方显示的电脑局域网地址，输入访问密码。

> HTTP 远程访问仅用于可信局域网。对外访问请使用下面的 SSL 设置。

## SSL、Nginx 与分享链接

「管理 → SSL设置 → HTTP 自动跳转到 HTTPS」使用「远程访问」的端口（默认 8080）。开启后，即使远程访问原先关闭，该端口也会监听 HTTP 并跳转到配置的外部 HTTPS 地址，保留路径和查询参数。本机管理地址可继续使用。直连时省略外部端口会使用 HTTPS 监听端口，同机 Nginx 模式下默认使用 443。外部端口与监听端口不同时，请在外部地址中显式填写端口。

「管理 → 登录会话」可按分钟设置登录有效期，默认关闭。启用后从登录时开始计时，持续操作也会到期。缩短有效期会限制现有会话的剩余时间，延长或关闭限制从下次登录生效。

在服务所在电脑打开「管理 → SSL 设置」，勾选「启用 SSL」，填写用户实际访问的 HTTPS 地址（例如 `https://gallery.example.com:443`）和 EH Web 的 HTTPS 监听端口。上传 PEM 站点证书、对应的未加密私钥，以及可选的中间证书链，然后点击「应用 SSL 设置」。证书已保存时可以留空并继续使用。直接连接时，外部端口应能转发到 EH Web 的 HTTPS 端口。

同机运行 Nginx 时勾选「通过同机 Nginx 反向代理」。EH Web 的 HTTPS 端口只监听 `127.0.0.1`。在 Nginx 中配置外部证书和端口，并将以下示例中的域名、端口和 PEM 路径替换为实际值。Nginx 的证书由 Nginx 配置管理，EH Web 上传的证书用于反代的上游连接。修改 Nginx 配置后运行 `nginx -t`，并按部署方式加载它。[Nginx 反向代理文档](https://nginx.org/en/docs/http/ngx_http_proxy_module.html)

```nginx
server {
    listen 443 ssl;
    server_name gallery.example.com;
    ssl_certificate /path/to/public-fullchain.pem;
    ssl_certificate_key /path/to/public-key.pem;

    location / {
        proxy_pass https://127.0.0.1:8443;
        proxy_set_header Host $host;
        proxy_set_header X-Real-IP $remote_addr;
        proxy_ssl_name gallery.example.com;
        proxy_ssl_server_name on;
        proxy_ssl_verify on;
        proxy_ssl_trusted_certificate /path/to/upstream-ca.pem;
        proxy_ssl_verify_depth 3;
        proxy_cache off;
        access_log off;
    }
}
```

应用 SSL 设置会重启 EH Web 的 HTTPS 监听器，打开的网页会自动刷新。启用后，从画廊详情点击「分享」即可复制链接。持有链接的人可免登录查看这一个画廊。可以在「SSL 设置 → 分享链接管理」选中一个、多个或全部链接，进行复制、删除或重置。删除和重置会使旧链接失效。

## 常用功能

- 搜索框支持中文标签联想，并以圆角标签显示已识别的精确标签。「分类与筛选」可设置分类、评分和页数。阅读历史保存在服务端数据目录的 `history.json`，可在「管理 → 阅读历史设置」调整保留条数。
- 在服务所在电脑的「管理 → 下载设置」选好目录后，可从画廊发起下载。每页转换成 JPEG。
- 下载设置可独立停用下载，支持输入 1–50 张并发，以及设置图片宽度和升序写盘。阅读设置可输入 0–100 页预加载，填 0 时关闭。「登录会话」可查看或踢除单个设备的应用会话。

## 共享给舍友

先克隆仓库，然后在项目根目录执行对应命令。

```sh
git clone https://github.com/AndyZhang32767/eh-web.git
cd eh-web
```

### Windows 桌面版

安装 `x86_64-pc-windows-msvc` Rust 工具链和 Visual Studio C++ Build Tools，在 PowerShell 中运行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

生成文件为 `dist/EH-Web-Windows-x64.exe`。

### 单独运行网页服务

```sh
cargo run --locked --manifest-path backend/Cargo.toml
```

打开 `http://127.0.0.1:3000`。可用 `HOST`、`PORT` 和 `EH_DATA_DIR` 分别设置监听地址、端口和数据目录。Rust 后端可以读取已有的配置、词库和下载记录。

## 反馈与更新

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) 提供下载和版本更新。
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) 用于报告问题或提出功能建议。

## 致谢

- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) 提供功能与搜索逻辑参考。
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) 提供中文标签词库。
- [Google Material Symbols](https://github.com/google/material-design-icons) 提供界面图标。

## 许可证

项目采用 [GNU GPL v3](LICENSE)。
