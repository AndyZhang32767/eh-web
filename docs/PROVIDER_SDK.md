# EH Web Provider SDK 与插件开发指南

本文档说明 EH Web 的 Provider 模块化架构、统一数据模型、能力声明规范、独立动态插件（`/plugin`）体系以及新增来源站点的完整步骤。

## 1. 架构总览

EH Web 采用 **内置核心 + 动态插件（C-ABI v1 DLL）** 的双层 Provider 架构：

- **主程序内置（打包进 EXE）**：仅内置 `E-Hentai (eh)` 与 `ExHentai (ex)` 两个核心站点以及通用主程序服务。
- **扩展来源插件（独立目录 `/plugin`，不打包进 EXE）**：`Nhentai (nh)`、`18comic / JMComic (jm)`、`Hitomi.la (ht)` 的源码、图标、`jcon.lib` 及编译产物全部位于仓库顶层 `/plugin` 目录。用户在「管理 → 站点 → 插件管理」按需从 GitHub 安装到 `%LOCALAPPDATA%\Eh-web\plugin`（可通过环境变量 `EH_PLUGIN_DIR` 覆盖），主程序在启动时自动扫描并动态加载。

```text
eh-web/
├── backend/src/
│   ├── models/mod.rs            # 统一数据模型 (ProviderMetadata, ProviderCapabilities, SearchQuery/Result, Gallery, Page, ...)
│   ├── providers/
│   │   ├── mod.rs               # 内置注册入口 build_default_registry() (仅注册 eh / ex)
│   │   ├── traits.rs            # Provider Trait、BoxFuture、ProviderContext
│   │   ├── capabilities.rs      # 结构化能力声明 (Catalog/Search/Auth/Network/Reader/Favorites/Community/Download/LinkParser)
│   │   ├── registry.rs          # 线程安全 RwLock ProviderManager：动态注册/卸载、启停、权重、健康检测、链接识别、定时保活
│   │   └── eh/                  # 内置 E-Hentai (eh) & ExHentai (ex)
│   ├── plugins/
│   │   ├── mod.rs               # PluginManager：启动扫描、GitHub main/dev-v2 源拉取、SHA-256 校验、热安装/热卸载、静态资源分发
│   │   ├── abi.rs               # Win32 LoadLibraryW / GetProcAddress / FreeLibrary 安全封装（ABI v1）
│   │   └── dynamic_provider.rs  # DynamicPluginProvider：将动态 DLL 插件适配为标准 Provider Trait
│   └── search/
│       ├── mod.rs               # 统一搜索层入口
│       ├── query.rs             # 查询标准化与跨站点标签映射适配
│       ├── pagination.rs        # 多站点独立游标 FederatedCursor
│       ├── ranking.rs           # 中心化搜索权重、WRRF (Weighted Reciprocal Rank Fusion) 与标题去重
│       └── federated.rs         # 并发联邦搜索、局部超时与错误隔离
├── plugin/                      # 纯净的云端插件分发目录（仅含插件产物与索引，不随主 EXE 打包）
│   ├── index.json               # 供客户端拉取的插件目录索引
│   ├── nh/                      # Nhentai 插件（manifest.json、assets/、bin/windows-x64/nh.dll）
│   ├── jm/                      # 18comic 插件（manifest.json、assets/、bin/windows-x64/jm.dll）
│   └── ht/                      # Hitomi.la 插件（manifest.json、assets/、bin/windows-x64/ht.dll）
└── plugins-src/                 # 插件 Rust 编译源码 Workspace（不随主 EXE 打包，构建输出至 ../plugin/）
    ├── Cargo.toml
    ├── build.ps1                # 编译全部插件 DLL、写入 ../plugin/<id>/manifest.json（含 SHA-256）并生成 ../plugin/index.json
    ├── sdk/                     # 共享插件 SDK（C-ABI v1 导出宏、HTTP 代理客户端、配置补丁回写）
    ├── nh/                      # Nhentai 插件源码
    ├── jm/                      # 18comic 插件源码（含 libs/jcon.lib）
    └── ht/                      # Hitomi.la 插件源码
```

### 主程序与 Provider / 插件的职责边界

- **主程序统一负责**：下载队列与本地文件校验、阅读历史与进度、本地资源库、图片/封面/路径缓存、用户账号与站点可见权限、双表登录会话、标签翻译词库与跨站映射、搜索权重与 WRRF 排序聚合、分享链接、SSL/远程访问、界面与三语国际化。
- **Provider / 插件仅负责**：目标站点的协议解析、数据模型转换、能力声明、品牌元信息与图标资源、连接健康探测、原站链接识别、图片域名白名单与请求头（Referer/UA）、图片反混淆切片信息（如 JM）、以及可选的站点专属认证或定时保活任务。

## 2. 插件分发与安装机制

### GitHub 插件频道

| 频道 | 分支路径 | 说明 |
|---|---|---|
| `stable`（正式版） | `https://raw.githubusercontent.com/AndyZhang32767/eh-web/main/plugin` | 默认频道，引用 `main` 分支 `/plugin` |
| `beta`（Beta） | `https://raw.githubusercontent.com/AndyZhang32767/eh-web/dev-v2/plugin` | 测试频道，引用 `dev-v2` 分支 `/plugin` |

### 本地安装目录结构

插件默认安装至 `%LOCALAPPDATA%\Eh-web\plugin\<id>\`：

```text
%LOCALAPPDATA%\Eh-web\plugin\
└── nh\
    ├── manifest.json            # 元信息、版本号、二进制相对路径、SHA-256、assets 清单
    ├── .source.json             # 记录安装来源频道与安装时间
    ├── assets\
    │   ├── nh.svg
    │   └── nh-favicon.png
    └── bin\windows-x64\
        └── nh.dll
```

安装流程采用临时目录隔离下载 → 校验 DLL 的 SHA-256 → 卸载旧版句柄 → 原子替换目录 → 立即热加载注册，无需重启主程序；卸载时同步释放 DLL 句柄并删除目录，既有配置与下载文件保持完整。

## 3. 暴露的 Provider 与插件管理 API

| 接口 | 方法 | 权限 | 说明 |
|---|---|---|---|
| `/api/providers` | `GET` | 已登录（`?all=1` 仅管理员含停用项） | 返回所有已注册可见 Provider 的 `metadata`、`capabilities`、`enabled`、`searchWeight` |
| `/api/providers/health` | `GET` | 管理员 | 并发探测所有已注册 Provider 的连接状态与延迟 |
| `/api/providers/:id/toggle` | `POST` | 管理员 | 启用或停用指定 Provider（至少保留 1 个启用） |
| `/api/providers/weights` | `POST` | 管理员 | 设置各 Provider 在统一搜索中的权重（`0.0` – `10.0`） |
| `/api/providers/parse-link` | `POST` | 已登录 | 调用各 Provider 的 `parse_link` 识别原站链接或作品 ID |
| `/api/search/federated` | `GET` | 已登录 | 预留的并发多站点联邦搜索接口（支持 `providers`、`q`、`cursor`、`timeoutMs`、`dedup`） |
| `/api/plugins/:id/assets/:file` | `GET` | 公开 | 分发已安装插件 `assets/` 目录下的图标等静态资源 |
| `/api/admin/plugins` | `GET` | 管理员 | 返回本地插件目录、当前频道、已安装插件列表及远端 GitHub 插件目录（`?fetch=0` 仅查本地） |
| `/api/admin/plugins/channel` | `POST` | 管理员 | 切换插件源频道（`stable` / `beta`） |
| `/api/admin/plugins/install` | `POST` | 管理员 | 从指定频道下载、校验并热加载插件（`{ id, channel }`） |
| `/api/admin/plugins/uninstall` | `POST` | 管理员 | 热卸载并移除插件目录（`{ id }`） |
| `/api/admin/plugins/rescan` | `POST` | 管理员 | 重新扫描本地插件目录并加载尚未注册的插件 |

前端通过 [public/providers.js](../public/providers.js) 在登录后自动拉取 `/api/providers`，动态驱动站点切换器、品牌图标与配色、导航栏入口、搜索与进阶筛选面板、站点账号选项卡、来源站点管理及普通用户权限勾选列表。

## 4. 插件 C-ABI v1 规范

每个动态插件 DLL 通过 `plugin/sdk` 中的 `export_plugin!` 宏导出以下 5 个 C-ABI 符号：

```c
uint32_t eh_plugin_abi_version(void);              // 必须返回 1
char*    eh_plugin_manifest(void);                 // 返回 JSON：metadata + capabilities
char*    eh_plugin_invoke(const char* req_json);   // 统一 JSON RPC 分发（search/preview/gallery/page/health/admin/...）
void     eh_plugin_free(char* ptr);                // 释放由插件分配的 C 字符串
void     eh_plugin_shutdown(void);                 // 卸载前清理内部运行时与状态
```

### 编译插件产物

在仓库根目录执行：

```powershell
powershell -ExecutionPolicy Bypass -File plugins-src\build.ps1
```

该脚本会自动编译 `nh`、`jm`、`ht` 的 Release DLL，复制到 `plugin/<id>/bin/windows-x64/<id>.dll`，计算并回填每个 `manifest.json` 的 `sha256` 与 `size`，并刷新 `plugin/index.json`。

### 打包主程序（不含 `/plugin`）

```powershell
powershell -ExecutionPolicy Bypass -File desktop\package.ps1
```

主程序 `dist/EH-Web-Windows-x64.exe` 仅包含内置 `eh` / `ex` 与通用核心模块，不打包 `/plugin`、`jcon.lib` 及任何扩展站点代码或图标资源。

## 5. 兼容性说明

- `config.json` 完全向后兼容既有配置（`cookies`、`nh`、`jm`、`users`、`defaultSite`、`sessions`、`retainedSessions` 等字段保持不变），仅新增可选的 `pluginChannel`、`providers.enabled` 与 `providers.weights` 字段。
- 已有历史记录、收藏、下载文件与代理设置无需迁移；安装对应插件后即可无缝恢复该站点的全部既有账号与数据。
- 所有既有 `/api/*` 路由和返回 JSON 结构保持 100% 兼容。
