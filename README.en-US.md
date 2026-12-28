<p align="center">
  <img src="public/app.png" width="112" alt="EH Web icon">
</p>

<h1 align="center">EH Web</h1>

<p align="center">
  <a href="README.md"><img alt="简体中文" src="https://img.shields.io/badge/ZH--CN-555555.svg"></a>
  <a href="README.zh-TW.md"><img alt="繁體中文" src="https://img.shields.io/badge/ZH--TW-555555.svg"></a>
  <img alt="English (US) · Current version" src="https://img.shields.io/badge/EN--US-9c387c.svg">
</p>

<p align="center">
  <strong><a href="https://github.com/AndyZhang32767/eh-web/releases/latest">Download Windows x64</a></strong><br>
</p>

EH Web bundles the desktop app and web server into a single EXE. The Windows host connects to source sites and serves the web UI, while other devices access it via browser. Built-in support covers **E-Hentai** and **ExHentai**, with on-demand inspectable code plugins for **nHentai**, **Hitomi.la**, and **JMComic**.

1. **Download and launch.** Download [`EH-Web-Windows-x64.exe` from GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases/latest) and double-click to run on Windows.
2. Complete setup via the onboarding flow. To add NH / Hitomi / JM, install them from **Admin → Plugins → Cloud Plugins**.

> HTTP remote access is intended for trusted local networks only. For external access, use the SSL settings below.

## Key features

- **Unified Offline UTD Tag Database**: Powered by [Universal Tag Database (UTD)](https://github.com/AndyZhang32767/utd) through native Rust SQLite offline queries. Supports Simplified Chinese, Traditional Chinese, English, and Japanese tag resolution, SHA-256 verification, SQLite integrity checks, and atomic rollback on failed updates, with backward compatibility for EhPanda / EhTagTranslation configs.
- **Modular Provider SDK & 3-Mode `tagSearch`**: Supports `specified` (direct UTD native mappings), `detailed` (load-time validated regex namespace conversion rules), and `fuzzy` (multi-synonym concurrent search). Includes a centralized concurrent branch scheduler (≥1s launch stagger, configurable concurrency cap, singleflight deduplication, HTTP 429 `Retry-After` backoff, HTTP 403 sibling abort) and fair Weighted RRF ranking. See [Provider SDK & Plugin Guide](docs/PROVIDER_SDK.md) and [tag-search.schema.json](docs/tag-search.schema.json).
- **Inspectable Code Plugin Architecture**: The standalone EXE ships only EH / EX. Optional plugins download into `%LOCALAPPDATA%\Eh-web\plugin\`. NH and Hitomi are 100% pure readable JavaScript (zero DLLs), while JM combines readable JS with its thread-safe ABI v2 `jcon.dll` protocol library.
- **Filtering, History, Caching & Downloads**: Multilingual tag autocomplete with rounded tag chips, segmented image/cover/path cache visualization, 1–50 concurrent JPEG downloads, 0–100 page preloading, per-user site permissions, and device session management.

### Windows desktop app

Install the `x86_64-pc-windows-msvc` Rust toolchain and Visual Studio C++ Build Tools, then run in PowerShell:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

The generated file is `dist/EH-Web-Windows-x64.exe` (without bundling `/plugin`).

### Run tests & web server standalone

```sh
cargo test --manifest-path backend/Cargo.toml
cargo run --locked --manifest-path backend/Cargo.toml
```

Open `http://127.0.0.1:3000`. Use `HOST`, `PORT`, `EH_DATA_DIR`, and `EH_PLUGIN_DIR` to configure listen address, port, data directory, and plugin directory.

## Feedback and updates

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) provides downloads and version updates.
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) is for reporting bugs or suggesting features.

## Credits

- [Universal Tag Database (UTD)](https://github.com/AndyZhang32767/utd) for the unified multilingual cross-site tag database.
- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) for feature and search logic references.
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) for Chinese tag dictionary references.
- [Google Material Symbols](https://github.com/google/material-design-icons) for UI icons.

## License

This project is licensed under [GNU GPL v3](LICENSE).
