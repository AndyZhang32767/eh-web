# EH Web Provider SDK 与代码插件开发指南

本文档说明 EH Web 的 Provider 模块化架构、统一数据模型、能力声明规范以及独立可读代码插件（`/plugin`）体系。

## 1. 架构总览

EH Web 采用 **内置核心 + 可读代码插件（`plugin.js`）** 的双层 Provider 架构：

- **主程序内置（打包进 EXE）**：仅内置 `E-Hentai (eh)` 与 `ExHentai (ex)` 两个核心站点以及通用主程序服务，内置纯 Rust 的 `boa_engine` JavaScript 运行时，**不打包 `/plugin`**，也不含任何 NH / JM / HT 代码、图标或 `jcon.dll`。
- **扩展来源插件（位于顶层 `/plugin`，供云端拉取）**：
  - `Nhentai (nh)` 与 `Hitomi.la (ht)` 为**100% 纯可读 JavaScript 代码插件（零 DLL）**，用户下载后可直接审查 `plugin.js` 全部源码。
  - `18comic (jm)` 为**可读 `plugin.js` 代码插件 + 独立非开源协议库 `bin/windows-x64/jcon.dll`**（仅封装签名、解密与反混淆分段算法）。
- 用户在 **管理 → 插件 → 云端插件** 按需从 GitHub 下载至 `%LOCALAPPDATA%\Eh-web\plugin\<id>\`（可通过 `EH_PLUGIN_DIR` 覆盖），主程序每次启动时自动扫描、校验 SHA-256 并加载。

```text
eh-web/
├── backend/src/
│   ├── models/mod.rs            # 统一数据模型
│   ├── providers/
│   │   ├── mod.rs               # 内置注册入口（仅注册 eh / ex）
│   │   ├── traits.rs            # Provider Trait 与上下文
│   │   ├── capabilities.rs      # 结构化能力声明
│   │   ├── registry.rs          # 线程安全 RwLock ProviderManager
│   │   └── eh/                  # 内置 E-Hentai / ExHentai
│   ├── plugins/
│   │   ├── mod.rs               # PluginManager：启动扫描、GitHub 拉取、SHA-256 校验、热安装/热卸载
│   │   ├── js_runtime.rs        # 内置 boa_engine JS 插件运行时与安全宿主 API (eh.*)
│   │   ├── jcon.rs              # 仅在插件声明 nativeLibs["jcon"] 时加载的 jcon.dll 桥接
│   │   └── dynamic_provider.rs  # 将代码插件适配为标准 Provider Trait
│   └── search/                  # 统一联邦搜索、游标与 WRRF 排序预留层
└── plugin/                      # 纯净的云端插件目录（不随主 EXE 打包）
    ├── index.json               # 插件目录索引
    ├── nh/
    │   ├── manifest.json
    │   ├── plugin.js            # 纯 JS，无 DLL
    │   └── assets/{nh.svg, nh-favicon.png}
    ├── ht/
    │   ├── manifest.json
    │   ├── plugin.js            # 纯 JS，无 DLL
    │   └── assets/hitomi-icon.png
    └── jm/
        ├── manifest.json
        ├── plugin.js            # 可读 JS 源码
        ├── bin/windows-x64/jcon.dll  # 独立非开源协议库
        └── assets/jm-icon.jpg
```

## 2. 插件分发频道与本地路径

- **正式版 (`stable`)**：`https://raw.githubusercontent.com/AndyZhang32767/eh-web/main/plugin`
- **Beta (`beta`)**：`https://raw.githubusercontent.com/AndyZhang32767/eh-web/dev-v2/plugin`
- **本地安装位置**：`%LOCALAPPDATA%\Eh-web\plugin\<id>\`（启动时自动扫描并按 `manifest.json` 校验 SHA-256 后加载）

## 3. 代码插件接口规范 (`plugin.js`)

每个插件只需在 `plugin.js` 中导出 `globalThis.plugin = { manifest(), invoke(req) }`：

- `manifest()`：返回 `{ id, tagTranslationMode, tokenBoundToGid, metadata, capabilities, config }`。
- `invoke({ method, ctx, params })`：处理 `search`、`preview`、`gallery`、`page`、`comments`、`favorite`、`random`、`cloud_history`、`health`、`valid_gallery`、`parse_link`、`matches_image_host`、`image_fetch_spec`、`descramble_segments`、`settings_summary`、`admin_action`、`tick`。

宿主注入只读全局对象 `eh`：
- `eh.http(reqJson)` / `eh.httpBatch(reqsJson)`：经由宿主代理配置发出的单次 / 并发 HTTP 请求（支持文本、JSON、二进制 Base64 与 Range）。
- `eh.tcping(host, port, timeoutMs)` / `eh.tcpingBatch(targetsJson)`：并发 TCP 延迟探测。
- `eh.configGet()` / `eh.configPatch(patchJson)`：读取与回写站点配置。
- `eh.dataReadJson(file, fallback)` / `eh.dataWriteJson(file, json)`：读写主程序数据目录下的单文件 JSON（如 `hitomi_favorites.json`）。
- `eh.base64Encode` / `eh.base64Decode` / `eh.base64ToU32BE` / `eh.sha256` / `eh.urlEncode`。
- `eh.jcon(op, argsJson)`：仅当 `manifest.json` 声明并通过 SHA-256 校验 `nativeLibs["jcon"]` 时可用。
