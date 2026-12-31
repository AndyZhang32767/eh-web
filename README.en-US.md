<p align="center">
  <img src="public/app.png" width="104" alt="EH Web icon">
</p>

<h1 align="center">EH Web</h1>

<p align="center"><strong>One host, multiple devices. A self-hosted web reader.</strong></p>

<p align="center">
  <a href="README.md">简体中文</a> · <a href="README.zh-TW.md">繁體中文</a> · <strong>English</strong>
</p>

<p align="center">
  <a href="https://github.com/AndyZhang32767/eh-web/releases"><img src="https://img.shields.io/badge/Download-Windows%20x64-9C387C?style=for-the-badge&logo=windows&logoColor=white" alt="Download for Windows x64"></a>
</p>

<p align="center">
  <a href="https://github.com/AndyZhang32767/eh-web/tree/dev-v2"><img src="https://img.shields.io/badge/branch-dev--v2-6E7781?style=flat-square" alt="dev-v2"></a>
  <img src="https://img.shields.io/badge/Rust-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-6E7781?style=flat-square" alt="GPL-3.0"></a>
</p>

## Quick start

**No separate database or web server setup required.** The Windows desktop app bundles the application and server into a single EXE.

1. Visit [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases), choose the appropriate release, and download `EH-Web-Windows-x64.exe`.
2. Double-click the executable and complete the first-run setup.
3. Use the app directly on the host, or enable local network access and open the address provided by the app in a browser on your phone, tablet, or another computer.

<<<<<<< HEAD
- **Federated Search System (FSS), UGI & UCM**: Full [Federated Search System](docs/FSS_ARCHITECTURE.md) uniting offline **UTD** tag resolution, lightweight **UGI** (Series/Work/Edition/Gallery cross-site deduplication with manual split), independent **UCM** 3-state category filtering (default excluding Cosplay/Misc/Image Set), selectivity-aware **Query Optimizer**, 5-dimension **Ranking Engine** (Bayesian quality, normalized popularity, time-decaying exposure de-biasing, 60/20/20 exploration), plus instant **Legacy Search** fallback and session restoration.
- **Unified Offline UTD Tag Database**: Powered by [Universal Tag Database (UTD)](https://github.com/AndyZhang32767/utd) via native Rust SQLite with SHA-256 verification, integrity checks, and atomic rollback.
- **Modular Provider SDK & Inspectable Code Plugins**: Supports `specified`/`detailed`/`fuzzy` `tagSearch`, `categoryMapping`, and `AuthUiSchema`. See [Provider SDK Guide](docs/PROVIDER_SDK.md) and [plugin/PLUGIN.md](plugin/PLUGIN.md).
- **768 MB Global Cache & Multi-User Management**: Unified 768 MB default cache budget covering images, covers, path routes, UGI SQLite index (64 MB soft cap protecting history/favorites/downloads), and search sessions; 1–50 concurrent JPEG downloads and device session management.
=======
> [!NOTE]
> This document describes the `dev-v2` development branch. Stable releases and prereleases may differ from the current branch.
> HTTP is intended for trusted local networks only. Configure HTTPS and access controls before exposing the service externally.
>>>>>>> 466297d65c8b99d61b6215f485268b64152711c7

## Overview

EH Web is a Rust-based, self-hosted desktop application and web server. A Windows host handles site connections, data, and caching, while other devices access the service through a browser without installing a dedicated client.

| Feature | Description |
| :--- | :--- |
| Cross-device access | Run on a Windows host and access it from other devices in a browser. |
| Multi-site architecture | Built-in E-Hentai / ExHentai support, with independent extension plugins. |
| Unified tag database | [UTD](https://github.com/AndyZhang32767/utd) provides offline multilingual tag lookup in Simplified Chinese, Traditional Chinese, English, and Japanese. |
| Search and reading | Multilingual tag suggestions, filters, cross-site search, history, caching, preloading, and download management. |
| Users and devices | User permission groups, per-site permissions, and device session management. |

### Sites and plugins

| Type | Source | Implementation |
| :--- | :--- | :--- |
| Built-in | E-Hentai, ExHentai | Rust Provider |
| Optional plugin | nHentai, Hitomi.la | JavaScript |
| Optional plugin | JMComic (18comic) | JavaScript + `jcon.dll` |

Extension plugins are not bundled with the main executable. Install them as needed under **Admin → Plugins → Cloud Plugins**. JavaScript source files are inspectable; JMComic's separate protocol library, `jcon.dll`, is closed-source.

## Development and building

- [Provider SDK and unified tag search](docs/PROVIDER_SDK.md): three search modes (`specified`, `detailed`, and `fuzzy`), concurrent scheduling, and WRRF ranking.
- [Plugin development and interface specification](plugin/PLUGIN.md): plugin structure, runtime interfaces, verification, and publishing.
- [Tag search JSON Schema](docs/tag-search.schema.json): `tagSearch` capability declarations.

<details>
<summary><strong>Build the Windows desktop app from source</strong></summary>

Install the `x86_64-pc-windows-msvc` Rust toolchain and Visual Studio C++ Build Tools. Run from the repository root:

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

Output: `dist/EH-Web-Windows-x64.exe`.

</details>

<details>
<summary><strong>Run the standalone web server and tests</strong></summary>

Run from the repository root:

```sh
cargo test --manifest-path backend/Cargo.toml
cargo run --locked --manifest-path backend/Cargo.toml
```

Open `http://127.0.0.1:3000`. Configure the service using these environment variables:

| Variable | Purpose |
| :--- | :--- |
| `HOST` / `PORT` | Listen address / port |
| `EH_DATA_DIR` | Data directory |
| `EH_PLUGIN_DIR` | Plugin directory |

</details>

## Feedback and contributions

Report bugs or suggest improvements in [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues), or submit a [Pull Request](https://github.com/AndyZhang32767/eh-web/pulls). Follow [Releases](https://github.com/AndyZhang32767/eh-web/releases) for updates.

### Credits

Thanks to [Universal Tag Database](https://github.com/AndyZhang32767/utd), [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ), [EhTagTranslation](https://github.com/EhTagTranslation/Database), and [Google Material Symbols](https://github.com/google/material-design-icons) for tag data, feature references, and UI icons.

## License

The main project is licensed under the [GNU General Public License v3.0](LICENSE) (GPL-3.0-only).

---

<p align="center"><a href="https://github.com/AndyZhang32767/eh-web">EH Web</a> · <a href="https://github.com/AndyZhang32767/eh-web/releases">Releases</a> · <a href="https://github.com/AndyZhang32767/eh-web/issues">Issues</a></p>
