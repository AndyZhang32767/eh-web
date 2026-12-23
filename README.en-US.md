<p align="center">
  <img src="public/app.png" width="112" alt="EH Web icon">
</p>

<h1 align="center">EH Web</h1>

<p align="center">
  <a href="README.md"><img alt="简体中文" src="https://img.shields.io/badge/ZH--CN-555555.svg"></a>
  <a href="README.zh-TW.md"><img alt="繁體中文" src="https://img.shields.io/badge/ZH--TW-555555.svg"></a>
  <img alt="English (US) · Current version" src="https://img.shields.io/badge/EN--US-9c387c.svg">
</p>

<p align="center">Run on Windows and browse galleries from phones, tablets, or PCs on the same LAN.</p>

<p align="center">
  <strong><a href="https://github.com/AndyZhang32767/eh-web/releases/latest">Download Windows x64</a></strong><br>
</p>

EH Web bundles the desktop app and web server into a single EXE. The Windows host connects to source sites and serves the web UI, while other devices access it via browser. Supports E-Hentai, ExHentai, nHentai, and JMComic.

1. **Download and launch.** Download [`EH-Web-Windows-x64.exe` from GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases/latest) and double-click to run on Windows.
2. Complete setup following the startup guide.

> HTTP remote access is intended for trusted local networks only. For external access, use the SSL settings below.

## Common features

- The search bar supports Chinese tag suggestions and displays recognized exact tags as rounded chips. **Filters** lets you configure categories, minimum rating, and page counts. Reading history is saved to `history.json` in the server data directory and can be adjusted under **Admin → History Settings**.
- After selecting a folder under **Admin → Download Settings** on the host computer, you can start downloads from any gallery. Each page is converted to JPEG.
- Downloads can be disabled independently, with 1–50 concurrent downloads, configurable image width, and ascending disk write order. Reader settings allow 0–100 preload pages (0 disables preloading). **Login Sessions** lets you view or revoke individual device sessions.

## Share with roommates

Clone the repository first, then run the corresponding command in the project root directory.

```sh
git clone https://github.com/AndyZhang32767/eh-web.git
cd eh-web
```

### Windows desktop app

Install the `x86_64-pc-windows-msvc` Rust toolchain and Visual Studio C++ Build Tools, then run in PowerShell:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

The generated file is `dist/EH-Web-Windows-x64.exe`.

### Run the web server on its own

```sh
cargo run --locked --manifest-path backend/Cargo.toml
```

Open `http://127.0.0.1:3000`. Use `HOST`, `PORT`, and `EH_DATA_DIR` to configure the listening address, port, and data directory. The Rust backend can read existing configurations, tag dictionaries, and download records.

## Feedback and updates

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) provides downloads and version updates.
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) is for reporting bugs or suggesting features.

## Credits

- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) for feature and search logic references.
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) for the Chinese tag dictionary.
- [Google Material Symbols](https://github.com/google/material-design-icons) for UI icons.

## License

This project is licensed under [GNU GPL v3](LICENSE).
