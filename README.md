<p align="center">
  <img src="public/app.png" width="112" alt="EH Web 图标">
</p>

<h1 align="center">EH Web</h1>

<p align="center">
  <img alt="简体中文 · 当前版本" src="https://img.shields.io/badge/ZH--CN-9c387c.svg">
  <a href="README.zh-TW.md"><img alt="繁體中文" src="https://img.shields.io/badge/ZH--TW-555555.svg"></a>
  <a href="README.en-US.md"><img alt="English (US)" src="https://img.shields.io/badge/EN--US-555555.svg"></a>
</p>

<p align="center">
  <strong><a href="https://github.com/AndyZhang32767/eh-web/releases/latest">下载 Windows x64 版</a></strong><br>
</p>

EH Web 将桌面程序和网页服务打包进单个 EXE。Windows 主机负责连接来源站点并提供网页界面，其他设备用浏览器访问。内置 **E-Hentai** 与 **ExHentai**，并可通过可读代码插件按需扩展 **NHentai**、**Hitomi.la** 与 **JMComic**。

1. **下载并启动。** 从 [GitHub Releases 下载 `EH-Web-Windows-x64.exe`](https://github.com/AndyZhang32767/eh-web/releases/latest)，在 Windows 上双击运行。
2. 根据启动引导完成设置；如需 NH / Hitomi / JM 扩展站点，请在 **管理 → 插件 → 云端插件** 中按需下载安装。

> HTTP 远程访问仅用于可信局域网。对外访问请使用下面的 SSL 设置。

## 核心特性

- **UTD 统一离线标签词库**：默认接入 [Universal Tag Database (UTD)](https://github.com/AndyZhang32767/utd)，采用原生 Rust SQLite 离线查询，支持简体中文、繁體中文、英文与日文标签解析、SHA-256 校验、完整性检查与更新失败自动回滚，并兼容旧版 EhPanda / EhTagTranslation 词库配置。
- **插件化 Provider SDK 与三模式 `tagSearch`**：支持 `specified`（站点原生映射）、`detailed`（基于正则的命名空间转换）与 `fuzzy`（多同义词并发检索）三种搜索能力声明，内置通用并发搜索调度器（≥1 秒错峰启动、并发上限控制、Singleflight 去重、HTTP 429/403 规范处理）以及跨站 WRRF 加权排序。详见 [Provider SDK 与插件开发指南](docs/PROVIDER_SDK.md)。
- **可读代码插件体系**：主程序单 EXE 仅内置 EH / EX，扩展插件从云端拉取至 `%LOCALAPPDATA%\Eh-web\plugin\`。NH 与 Hitomi 为 100% 纯可读 JS 插件（零 DLL），JM 使用可读 JS 与线程安全 ABI v2 协议库 `jcon.dll`。
- **筛选、历史、缓存与下载**：搜索框支持多语言标签联想与精确标签芯片展示；支持图片/封面/路径分层缓存统计、1–50 并发 JPEG 下载、0–100 页预加载、多用户权限分组及设备会话管理。

### Windows 桌面版

安装 `x86_64-pc-windows-msvc` Rust 工具链和 Visual Studio C++ Build Tools，在 PowerShell 中运行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

生成文件为 `dist/EH-Web-Windows-x64.exe`（不打包 `/plugin`）。

### 单独运行网页服务与测试

```sh
cargo test --manifest-path backend/Cargo.toml
cargo run --locked --manifest-path backend/Cargo.toml
```

打开 `http://127.0.0.1:3000`。可用 `HOST`、`PORT`、`EH_DATA_DIR` 和 `EH_PLUGIN_DIR` 分别设置监听地址、端口、数据目录和插件目录。

## 反馈与更新

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) 提供下载和版本更新。
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) 用于报告问题或提出功能建议。

## 致谢

- [Universal Tag Database (UTD)](https://github.com/AndyZhang32767/utd) 提供跨站点多语言统一标签数据库。
- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) 提供功能与搜索逻辑参考。
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) 提供中文标签词库参考。
- [Google Material Symbols](https://github.com/google/material-design-icons) 提供界面图标。

## 许可证

项目采用 [GNU GPL v3](LICENSE)。
