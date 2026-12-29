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

- **Federated Search System (FSS), UGI & UCM**: Full [Federated Search System](docs/FSS_ARCHITECTURE.md) uniting offline **UTD** tag resolution, lightweight **UGI** (Series/Work/Edition/Gallery cross-site deduplication with manual split), independent **UCM** 3-state category filtering (default excluding Cosplay/Misc/Image Set), selectivity-aware **Query Optimizer**, 5-dimension **Ranking Engine** (Bayesian quality, normalized popularity, time-decaying exposure de-biasing, 60/20/20 exploration), plus instant **Legacy Search** fallback and session restoration.
- **Unified Offline UTD Tag Database**: Powered by [Universal Tag Database (UTD)](https://github.com/AndyZhang32767/utd) via native Rust SQLite with SHA-256 verification, integrity checks, and atomic rollback.
- **Modular Provider SDK & Inspectable Code Plugins**: Supports `specified`/`detailed`/`fuzzy` `tagSearch`, `categoryMapping`, and `AuthUiSchema`. See [Provider SDK Guide](docs/PROVIDER_SDK.md) and [plugin/PLUGIN.md](plugin/PLUGIN.md).
- **768 MB Global Cache & Multi-User Management**: Unified 768 MB default cache budget covering images, covers, path routes, UGI SQLite index (64 MB soft cap protecting history/favorites/downloads), and search sessions; 1–50 concurrent JPEG downloads and device session management.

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
