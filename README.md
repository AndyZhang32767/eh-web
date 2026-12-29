<p align="center">
  <img src="public/app.png" width="104" alt="EH Web 图标">
</p>

<h1 align="center">EH Web</h1>

<p align="center"><strong>一个主机，多设备浏览。可自托管的网页阅读服务。</strong></p>

<p align="center">
  <strong>简体中文</strong> · <a href="README.zh-TW.md">繁體中文</a> · <a href="README.en-US.md">English</a>
</p>

<p align="center">
  <a href="https://github.com/AndyZhang32767/eh-web/releases"><img src="https://img.shields.io/badge/%E4%B8%8B%E8%BD%BD-Windows%20x64-9C387C?style=for-the-badge&logo=windows&logoColor=white" alt="下载 Windows x64 版"></a>
</p>

<p align="center">
  <a href="https://github.com/AndyZhang32767/eh-web/tree/dev-v2"><img src="https://img.shields.io/badge/branch-dev--v2-6E7781?style=flat-square" alt="dev-v2"></a>
  <img src="https://img.shields.io/badge/Rust-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-6E7781?style=flat-square" alt="GPL-3.0"></a>
</p>

## 快速开始

**无需单独部署数据库或网页服务。** Windows 桌面版将程序和服务打包在一个 EXE 中。

1. 前往 [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases)，选择合适的版本，下载 `EH-Web-Windows-x64.exe`。
2. 双击运行，根据首次启动引导完成配置。
3. 在主机上直接使用，或在启用局域网访问后，通过手机、平板及其他电脑的浏览器打开程序提供的访问地址。

<<<<<<< HEAD
- **通用搜索系统（FSS）与 UGI / UCM**：内置完整的 [Federated Search System (FSS)](docs/FSS_ARCHITECTURE.md)，整合 **UTD 离线词库**、**UGI 轻量级作品索引**（Series/Work/Edition/Gallery 四级跨站去重与人工拆分）、**UCM 独立统一分类筛选**（三态包含/排除，默认排除 Cosplay/Misc/Image Set）、**查询优化器**（按标签选择性避免笛卡尔积爆炸）、**五维 Ranking Engine**（贝叶斯质量、跨站归一化热度、动态曝光衰减与 60/20/20 探索混排）以及 **Legacy 单站旧版搜索热切换与会话恢复**。
- **UTD 统一离线标签词库**：默认接入 [Universal Tag Database (UTD)](https://github.com/AndyZhang32767/utd)，采用原生 Rust SQLite 离线查询，支持简体中文、繁體中文、英文与日文标签解析、SHA-256 校验、完整性检查与更新失败自动回滚，并兼容旧版 EhPanda / EhTagTranslation 词库配置。
- **插件化 Provider SDK 与三模式 `tagSearch`**：支持 `specified`、`detailed` 与 `fuzzy` 三种搜索能力声明与 `AuthUiSchema` 账号配置接口，详见 [Provider SDK 与插件开发指南](docs/PROVIDER_SDK.md) 及 [plugin/PLUGIN.md](plugin/PLUGIN.md)。
- **768 MB 全局缓存与多用户管理**：默认 768 MB 全局缓存预算统一统计图片、封面、路径、UGI（64 MB 软上限，保护历史/收藏/下载身份）与搜索会话缓存；支持 1–50 并发 JPEG 下载、0–100 页预加载、多用户权限分组与设备会话管理。
=======
> [!NOTE]
> 本文档对应 `dev-v2` 开发分支。Releases 中的正式版和预发布版可能与当前分支不同。
> HTTP 仅适用于可信局域网；如需对外提供服务，请先配置 HTTPS 和访问控制。
>>>>>>> 466297d65c8b99d61b6215f485268b64152711c7

## 项目概况

EH Web 是一个基于 Rust 的自托管桌面程序与网页服务。由 Windows 主机统一处理站点连接、数据与缓存，其他设备无需安装专用客户端即可通过浏览器访问。

| 特性 | 说明 |
| :--- | :--- |
| 跨设备访问 | Windows 主机运行，其他设备通过浏览器使用。 |
| 多站点架构 | 内置 E-Hentai / ExHentai，支持独立扩展插件。 |
| 统一标签词库 | [UTD](https://github.com/AndyZhang32767/utd) 提供离线多语言标签查询，支持简中、繁中、英文及日文。 |
| 搜索与阅读 | 多语言标签联想、筛选、跨站搜索、历史记录、缓存、预加载与下载管理。 |
| 用户与设备管理 | 多用户权限分组、站点权限及设备会话管理。 |

### 站点与插件

| 类型 | 来源 | 实现 |
| :--- | :--- | :--- |
| 内置 | E-Hentai、ExHentai | Rust Provider |
| 可选插件 | nHentai、Hitomi.la | JavaScript |
| 可选插件 | JMComic（18comic） | JavaScript + `jcon.dll` |

扩展插件不随主程序打包，可在 **管理 → 插件 → 云端插件** 中按需安装。JavaScript 源码可供审查；JMComic 的独立协议库 `jcon.dll` 不开源。

## 开发与构建

- [Provider SDK 与统一标签搜索](docs/PROVIDER_SDK.md)：`specified`、`detailed`、`fuzzy` 三种搜索模式，以及并发调度和 WRRF 融合排序。
- [插件开发与接口规范](plugin/PLUGIN.md)：插件结构、运行时接口、校验及发布流程。
- [标签搜索 JSON Schema](docs/tag-search.schema.json)：`tagSearch` 能力声明。

<details>
<summary><strong>从源码构建 Windows 桌面版</strong></summary>

安装 `x86_64-pc-windows-msvc` Rust 工具链和 Visual Studio C++ Build Tools。在仓库根目录运行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

输出文件：`dist/EH-Web-Windows-x64.exe`。

</details>

<details>
<summary><strong>单独运行网页服务与测试</strong></summary>

在仓库根目录运行：

```sh
cargo test --manifest-path backend/Cargo.toml
cargo run --locked --manifest-path backend/Cargo.toml
```

访问 `http://127.0.0.1:3000`。可通过以下环境变量配置服务：

| 变量 | 用途 |
| :--- | :--- |
| `HOST` / `PORT` | 监听地址 / 端口 |
| `EH_DATA_DIR` | 数据目录 |
| `EH_PLUGIN_DIR` | 插件目录 |

</details>

## 反馈与贡献

欢迎在 [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) 报告问题或提出建议，也可以提交 [Pull Request](https://github.com/AndyZhang32767/eh-web/pulls)。版本更新请关注 [Releases](https://github.com/AndyZhang32767/eh-web/releases)。

### 致谢

感谢 [Universal Tag Database](https://github.com/AndyZhang32767/utd)、[EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ)、[EhTagTranslation](https://github.com/EhTagTranslation/Database) 与 [Google Material Symbols](https://github.com/google/material-design-icons) 提供的词库、功能参考及界面图标。

## 许可证

主项目采用 [GNU General Public License v3.0](LICENSE)（GPL-3.0-only）。

---

<p align="center"><a href="https://github.com/AndyZhang32767/eh-web">EH Web</a> · <a href="https://github.com/AndyZhang32767/eh-web/releases">版本发布</a> · <a href="https://github.com/AndyZhang32767/eh-web/issues">问题反馈</a></p>
