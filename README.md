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

- **通用搜索系统（FSS）与 UGI / UCM**：内置完整的 [Federated Search System (FSS)](docs/FSS_ARCHITECTURE.md)，整合 **UTD 离线词库**、**UGI 轻量级作品索引**（Series/Work/Edition/Gallery 四级跨站去重与人工拆分）、**UCM 独立统一分类筛选**（三态包含/排除，默认排除 Cosplay/Misc/Image Set）、**查询优化器**（按标签选择性避免笛卡尔积爆炸）、**五维 Ranking Engine**（贝叶斯质量、跨站归一化热度、动态曝光衰减与 60/20/20 探索混排）以及 **Legacy 单站旧版搜索热切换与会话恢复**。
- **UTD 统一离线标签词库**：默认接入 [Universal Tag Database (UTD)](https://github.com/AndyZhang32767/utd)，采用原生 Rust SQLite 离线查询，支持简体中文、繁體中文、英文与日文标签解析、SHA-256 校验、完整性检查与更新失败自动回滚，并兼容旧版 EhPanda / EhTagTranslation 词库配置。
- **插件化 Provider SDK 与三模式 `tagSearch`**：支持 `specified`、`detailed` 与 `fuzzy` 三种搜索能力声明与 `AuthUiSchema` 账号配置接口，详见 [Provider SDK 与插件开发指南](docs/PROVIDER_SDK.md) 及 [plugin/PLUGIN.md](plugin/PLUGIN.md)。
- **768 MB 全局缓存与多用户管理**：默认 768 MB 全局缓存预算统一统计图片、封面、路径、UGI（64 MB 软上限，保护历史/收藏/下载身份）与搜索会话缓存；支持 1–50 并发 JPEG 下载、0–100 页预加载、多用户权限分组与设备会话管理。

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
