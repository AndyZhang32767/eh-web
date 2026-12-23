<p align="center">
  <img src="public/app.png" width="112" alt="EH Web icon">
</p>

<h1 align="center">EH Web</h1>

<p align="center">
  <a href="README.md"><img alt="简体中文" src="https://img.shields.io/badge/ZH--CN-555555.svg"></a>
  <a href="README.zh-TW.md"><img alt="繁體中文" src="https://img.shields.io/badge/ZH--TW-555555.svg"></a>
  <img alt="English (US) · Current version" src="https://img.shields.io/badge/EN--US-9c387c.svg">
</p>

<p align="center">Run it on Windows. Browse galleries from any device on the same local network.</p>

<p align="center">
  <strong><a href="https://github.com/AndyZhang32767/eh-web/releases/latest">Download for Windows x64</a></strong><br>
  <a href="https://github.com/AndyZhang32767/eh-web/releases/latest"><img alt="Total downloads" src="https://img.shields.io/github/downloads/AndyZhang32767/eh-web/total.svg"></a>
</p>

EH Web bundles a Windows desktop app and a web server into a single executable. The Windows host connects to the source sites and serves the web interface to other devices. It supports E-Hentai, ExHentai, nHentai, and JMComic.

## Quick start

1. Download `EH-Web-Windows-x64.exe` from [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) and double-click it.
2. Set a six-digit access password on first launch. In **Management** (管理), link your EH account, enter your nHentai API details, or configure a proxy as needed. Leave the proxy field blank to connect directly.
3. Connect your phone or tablet to the same local network as the Windows host. On the host, open **Management → Remote Access** (管理 → 远程访问) and enable the access port. Open the displayed local address in your device’s browser and enter the password. Keep the app running on the host.

> [!IMPORTANT]
> Use plain HTTP only on a trusted local network. For external access, configure SSL.

In **Manage → SSL Settings**, enter the external HTTPS URL and the EH Web HTTPS port. Upload the site certificate and private key in PEM format, plus an optional intermediate chain. **Apply SSL Settings** restarts the HTTPS listener and refreshes open pages. You can connect directly or use Nginx on the same host. [Nginx configuration example](README.md#sslnginx-与分享链接)

With SSL enabled, **Share** copies a link that grants read-only access to one gallery without signing in. In **Manage Share Links**, select individual links or all links to copy, reset, or delete them.

## Features

| Feature | Details |
| --- | --- |
| Cross-site search | EH, EX, and NH support automatic tag conversion. JM currently supports one-way tag conversion. |
| Chinese tags and filters | Get Chinese tag suggestions, use exact tags, and filter by category, rating, or page count. |
| Browser reading | Switch search results between card and list views. Set how many pages to preload, from 0 to 100. Use 0 to turn preloading off. |
| Reading history | Server-side history is stored as `history.json` in the data directory. Set how many entries to keep under **Management → Reading History Settings** (管理 → 阅读历史设置). |
| Downloads to the host | Choose a folder under **Management → Download Settings** (管理 → 下载设置). Pages are saved as JPEGs. You can set 1–50 concurrent image downloads, set image width, write pages in ascending order, or turn downloads off. |
| Guests and sessions | Create separate guest passwords and view or revoke individual device sessions. |

### Add a guest

In **Management → User Management** (管理 → 用户管理), add a note and an access password for the guest, then share the local network address. Guests’ favorites and reading history are stored in their own browsers. The administrator can access the favorites and history of the linked site account. Use **Login Sessions** (登录会话) to revoke an individual device session.

## Build from source

Clone the repository and run the relevant command from the project root.

```sh
git clone https://github.com/AndyZhang32767/eh-web.git
cd eh-web
```

### Windows desktop app

Install the `x86_64-pc-windows-msvc` Rust toolchain and Visual Studio C++ Build Tools. Run the following command in PowerShell.

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

The output is `dist/EH-Web-Windows-x64.exe`.

### Run the web server on its own

```sh
cargo run --locked --manifest-path backend/Cargo.toml
```

Open `http://127.0.0.1:3000`. Set `HOST`, `PORT`, and `EH_DATA_DIR` to change the listening address, port, and data directory. The Rust backend can read existing settings, tag databases, and download records.

## Feedback and updates

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) hosts downloads and release updates.
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) is where you can report bugs or request features.

## Credits

- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) served as a reference for features and search behavior.
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) provides the Chinese tag database.
- [Google Material Symbols](https://github.com/google/material-design-icons) provides interface icons.

## License

EH Web is licensed under the [GNU GPL v3](LICENSE).
