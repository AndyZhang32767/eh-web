# EH Web 代码插件开发与接口规范（`/plugin`）

本文档说明 EH Web `/plugin` 目录的文件结构、插件包构成、`manifest.json` / `index.json` 规范、核心运行时接口（`globalThis.plugin` 与宿主桥接 `eh.*`）、标准原生库 ABI（`ehp_native_*`）、统一 EH 格式搜索与 UTD 查表协议、多章节下载接口、账号配置 UI（`AuthUiSchema`）以及开发、校验与发布流程。

---

## 1. 插件体系概述

EH Web 采用 **纯净主程序 + 按需云端拉取的可读代码插件** 架构：

- **主程序 EXE 零内置扩展站点**：`EH-Web-Windows-x64.exe` 仅内置 `E-Hentai (eh)` 与 `ExHentai (ex)`，**打包时不包含 `/plugin` 目录及任何扩展插件源码、图标或 DLL**。
- **主程序零站点硬编码**：主程序内部统一使用 **标准 EH 标签格式**，搜索时按已启用插件声明的简称（`metadata.shortName` 小写）通用查询 UTD `native` 表并随 EH 查询一并下发；原生语法转换、并发分支与特殊协议均由各插件自行实现。
- **独立可读代码插件**：除 `jm` 的私有协议加解密与拼图分段逻辑外，其余插件（如 `nh`、`ht`）均要求为 **100% 纯可读 JavaScript 代码插件（零 DLL）**，用户下载至本地后可直接审查 `plugin.js` 全部源码。
- **本地安装路径**：`%LOCALAPPDATA%\Eh-web\plugin\<id>\`（可通过环境变量 `EH_PLUGIN_DIR` 覆盖）。主程序每次启动时自动扫描该目录、校验 `manifest.json` 的 SHA-256 并热注册为标准 `Provider`。
- **云端分发频道**：
  - 正式版（`stable`）：`https://raw.githubusercontent.com/AndyZhang32767/eh-web/main/plugin`
  - 测试版（`beta`）：`https://raw.githubusercontent.com/AndyZhang32767/eh-web/dev-v2/plugin`

---

## 2. 单个插件的目录结构与文件构成

开发一个新插件时，只需创建一个以插件 ID 命名的独立目录（例如 `<plugin-id>/`，本地调试时放置于 `%LOCALAPPDATA%\Eh-web\plugin\<plugin-id>\`，提交云端仓库时放置于 `/plugin/<plugin-id>/`）：

```text
<plugin-id>/
├── manifest.json                       # [必需] 插件元数据、脚本入口、静态资源与 SHA-256 校验清单
├── plugin.js                           # [必需] 插件主源码（纯可读 JS，导出 globalThis.plugin）
├── assets/                             # [推荐] 静态资源目录，运行时经 /api/plugins/<plugin-id>/assets/<file> 暴露
│   ├── icon.svg                        #        站点主图标（支持 SVG / PNG / JPG / ICO / WebP）
│   └── favicon.png                     #        [可选] 站点小图标 / 标签页图标
├── bin/                                # [可选，仅特例] 原生协议库目录（普通插件严禁使用 DLL）
│   └── windows-x64/
│       └── <lib>.dll                   #        实现标准 ehp_native_* ABI，需在 manifest.json 的 nativeLibs 中声明并校验 SHA-256
└── .source.json                        # [运行时自动生成] 记录安装频道与安装时间，请勿手动创建或提交 Git
```

### 各文件职责与安全限制

| 文件路径（相对插件根目录） | 必需 | 职责与约束 |
|---|---|---|
| `manifest.json` | 必需 | 声明插件 `id`、`shortName`、版本、入口文件、SHA-256、静态资源列表及可选原生库清单。 |
| `plugin.js` | 必需 | 可读 JS 源码，运行于内置纯 Rust `boa_engine` 6 线程并行 Worker Pool；文件大小上限 **2 MB**。 |
| `assets/*` | 推荐 | 站点图标（SVG / PNG / JPG / ICO / WebP），单文件上限 **4 MB**；仅允许相对路径，严禁 `..` 路径穿越。 |
| `bin/windows-x64/*.dll` | 仅特例 | 独立原生协议库，单文件上限 **8 MB**，加载前强制校验 SHA-256 并通过标准 `ehp_native_*` ABI 通信。 |
| `.source.json` | 自动生成 | 由主程序在云端安装时写入本地目录，记录 `channel` 与 `installedAt`，**不要提交到 Git 仓库**。 |

> **说明**：向官方云端仓库发布时，顶层的 `plugin/index.json` 仅作为仓库目录索引由脚本自动生成，不属于单个插件包的内部文件。

---

## 3. 插件清单与仓库索引格式

### 3.1 `<plugin-id>/manifest.json`

```json
{
  "id": "nh",
  "shortName": "NH",
  "name": "Nhentai",
  "version": "2.0.0",
  "runtime": "js",
  "abiVersion": 2,
  "minAppVersion": "2.0.0-pre1",
  "description": "支持浏览和搜索 Nhentai 画廊，提供按语言筛选、随机本子、查看评论与账号收藏同步。",
  "icon": "assets/nh.svg",
  "entry": "plugin.js",
  "sha256": "<plugin.js 的小写十六进制 SHA-256>",
  "size": 33933,
  "assets": [
    "assets/nh.svg",
    "assets/nh-favicon.png"
  ],
  "nativeLibs": []
}
```

- **ID 与简称规范**：
  - `id` 为小写字母/数字/连字符，不得与内置站点 `eh` / `ex` 冲突，目录名必须与 `manifest.json` 的 `id` 及 `plugin.manifest().id` 完全一致。
  - `shortName`（2–4 字符，如 `NH` / `JM` / `HT`）同时作为站点短标识和 **UTD `native` 表的查询键**（主程序自动按 `shortName.toLowerCase()` 查询 `utd.sqlite` 的 `native.site` 列）。
- **描述规范**：`description` 与 `auth.ui.subtitle` 应简明扼要地说明功能，避免堆砌底层实现细节。
- **SHA-256 强制校验**：若 `manifest.json` 中提供 `sha256`（或 `nativeLibs[].sha256`），宿主加载前会实时计算磁盘文件哈希，不匹配将直接拒绝加载并在 `runtime.log` 记录告警。
- **自动维护**：修改 `plugin.js` 或原生库后，请统一运行仓库根目录的 `scripts/update-plugin-index.ps1`，自动执行 `node --check` 语法检查并刷新所有 `manifest.json` 与 `plugin/index.json` 的 `sha256` 和 `size`。

### 3.2 `plugin/index.json`

`index.json` 为顶层索引文件，包含 `schemaVersion: 2`、`updatedAt`（UTC ISO-8601）以及 `plugins` 数组；每项在 `manifest.json` 字段基础上将 `icon`、`manifest`、`entry`、`assets` 补齐为相对于 `/plugin` 根目录的路径（如 `"nh/plugin.js"`）。

---

## 4. 插件入口接口（`globalThis.plugin`）

每个 `plugin.js` 必须在顶层挂载全局对象 `globalThis.plugin`，并实现以下两个同步方法：

```js
'use strict';

globalThis.plugin = {
  manifest() { /* 返回站点元数据、能力声明与默认配置 */ },
  invoke(req) { /* 处理宿主转发的业务调用并返回可 JSON 序列化的结果 */ }
};
```

> **重要**：宿主运行环境是纯 Rust `boa_engine` **6 线程并行 Worker Pool**（插件加载时并行启动 6 个独立 `Context` 工作线程，支撑高并发综合搜索、多分支召回与详情补全）。
> - `manifest()` 与 `invoke()` 均为**同步函数**（所有网络请求经由同步桥接 `eh.http` / `eh.httpBatch` 在 Rust Tokio 运行时上异步并发执行，并自动复用全局直连 / 重定向 keep-alive 连接池）。
> - 不要依赖仅存在于单个 Worker 内存中的关键持久状态；需持久化的配置或数据应写入 `eh.configPatch()` 或 `eh.dataWriteJson()`。

### 4.1 `manifest()` 返回结构

```js
{
  id: 'my-site',
  // 宿主如何用 UTD 翻译画廊详情标签：
  // - 'none'：跳过（例如源站本身就是中文标签）
  // - 'resolve_untyped'（兼容旧值 'nh'）：翻译标签并对 `tag` 组反查标准 EH 命名空间
  // - 'eh' / 'hitomi' 或其他非 'none' 值：按 UTD 翻译标签译文，不改写原始 `ns`
  tagTranslationMode: 'none',
  tokenBoundToGid: false,       // true 表示画廊 token 即 gid 或章节 ID（如 ht / jm）
  metadata: {
    id: 'my-site',
    shortName: 'MS',            // 站点短名（2-4 字符），小写值同时作为主程序查询 UTD native 表的 site 键
    name: 'My Site',            // 完整显示名称
    icon: 'api/plugins/my-site/assets/icon.png',
    favicon: 'api/plugins/my-site/assets/icon.png',
    version: '2.0.0',
    homepage: 'https://example.com',
    // 接口保留字段：主程序已移除全局源站主题切换（外观仅保留跟随系统/现代浅色/现代深色/纯黑），
    // 插件仍可保留 theme 字段用于元数据兼容及弹窗强调色参考。
    theme: {
      defaultTheme: 'modern-dark',
      accentColor: '#3b82f6',
      surfaceTint: null,
      classicTheme: null
    },
    nav: {
      home: '首页',
      popular: '热门',
      watched: '订阅',          // 若无订阅而有随机，可设为 '随机' 并设 watchedHref: '#/random'
      favorites: '收藏',
      watchedHref: '#/list?type=watched'
    },
    searchBucket: 'my-site',    // 兼容保留字段（新版搜索历史已全局合并）
    searchPlaceholder: '标题或中文标签'
  },
  capabilities: {
    catalog: {
      home: true, popular: true, watched: false, random: false, related: false,
      // 分类标准：
      // - 'eh'：分类体系与 EH 类似，统一搜索的高级分类包含/排除会生效，卡片展示统一 UCM 分类
      // - 'norm'：插件自定义分类体系（由 categories 声明），不受统一高级分类影响，卡片展示该站自身分类
      categoryStandard: 'norm',
      categories: [{ id: 'manga', label: 'Manga', cssClass: 'c-manga' }],
      categoryParam: 'cats',    // 提交筛选时的 URL 参数名（如 'cats' / 'types' / 'category'）
      singleCategory: false,    // true 为单选分类芯片，false 为多选
      categoryLabel: '画廊分类',
      subToolbars: false        // 是否在热门/列表顶部显示子工具栏
    },
    search: {
      keyword: true, tags: true, multiTag: true, excludeTags: true, orTags: false,
      tagSuggest: true, tagMapping: true,
      syntaxMode: 'eh',         // 统一推荐 'eh'（主程序始终下发标准 EH 格式）
      languages: [],            // [{ value, label, cssClass? }]
      languageParam: null,      // 'lang' | 'countries' | null
      languageUi: null,         // 'select' | 'chips' | null
      languageLabel: null,
      sorts: [],                // [{ value, label }]
      splitPopularSort: false,
      popularRanges: [],
      minRating: false,
      pageRange: false,
      extraFlags: [],
      filtersOnPopular: false,
      totalCount: true,
      nativeRanking: true,
      cursorPagination: true,
      hint: null,
      searchGuide: true,
      panelTitle: '分类与筛选',
      languageFilterMode: 'advanced', // 'tag' | 'advanced' | 'unsupported'
      languageParamMap: { chinese: 'cn', japanese: 'jp', english: 'us' },
      tagSearch: { /* 可选，供 UTD 诊断与筛选器声明参考，见第 6.1 节 */ }
    },
    auth: {
      supported: false, required: false, kind: 'none', // 'none' | 'cookies_or_password' | 'api_key' | 'username_password'
      accountGroup: null,
      supportsWebLogin: false, supportsCookieImport: false, supportsRefresh: false,
      ui: { /* 见第 6.3 节 AuthUiSchema */ }
    },
    network: { supportsProxy: true, supportsNodes: false, defaultTimeoutSecs: 30, maxRetries: 2, rateLimitPerSec: null },
    reader: { chapters: false, resolutions: false, reloadToken: false, descrambledImages: false },
    favorites: { supported: true, cloudSync: false, categories: false, localOnly: true },
    subscription: { supported: false, authors: false, tags: false, adminOnly: false },
    community: { comments: false, commentsEndpoint: false, rating: false, likes: false },
    download: { supported: true, multiChapter: false, tokenIsChapterOrGid: false },
    linkParser: { supported: true, hosts: ['example.com'] }
  },
  config: {
    enabled: true,
    searchWeight: 1.0,
    network: { timeoutSecs: 30, maxRetries: 2, supportsProxy: true, supportsNodes: false },
    defaults: {}
  }
}
```

### 4.2 `invoke(req)` 请求格式与标准方法表

宿主传入的 `req` 结构统一为：

```js
{
  method: 'search',
  ctx: {
    proxy: 'http://127.0.0.1:10808',
    dataDir: '...',
    pluginDir: '...',
    config: { /* 完整只读配置快照 */ },
    language: 'zh-CN'
  },
  params: { /* 方法专属参数 */ }
}
```

| `method` | 级别 | `params` 说明 | 返回值结构 |
|---|---|---|---|
| `search` | **必须** | `{ raw, tagTokens, textQuery, ehQuery, resolvedSearch, utdSite, utdTerms }`（详见第 6.1 节） | `{ galleries: GalleryCard[], next, prev, favCats, notice? }` |
| `gallery` | **必须** | `{ gid, token, page }` | `{ gid, token, title, titleJpn, thumb, category, language, pages, rating, favorites, tags, thumbs, chapters?, activeChapter?, comments?, ... }` |
| `page` | **必须** | `{ gid, token, page, query }`（多章节下载/阅读时 `token` 为 `chapterId`） | `{ src, nativeSrc?, rawUrl?, referer?, nl?, segments?, descrambleSegments?, info? }` |
| `health` | **必须** | `{}` | `{ ok: bool, message?: string, loggedIn?: bool, ... }` |
| `valid_gallery` | **必须** | `{ gid, token }` | `{ valid: bool }` |
| `matches_image_host` | **必须** | `{ host }` | `{ matched: bool }`（决定图片代理是否放行该域名；宿主按 `(registry_version, config_version)` 缓存） |
| `image_fetch_spec` | **必须** | `{ url }` | `{ referer: string\|null, userAgent: string\|null, extraHeaders: [[k, v], ...] }`（宿主按 host 缓存，配置变更自动失效） |
| `preview` | 推荐 | `{ gid, query }`（若 `query.pagesOnly === '1'` 可仅返回 `{ gid, token, pages }` 轻量响应） | 单个 `GalleryCard` 对象或 `{ gid, token, pages }` |
| `parse_link` | 推荐 | `{ input }` | `{ providerId, gid, token, isChapter }` 或 `null` |
| `favorite` | 按能力 | `{ gid, token, body }`（`body=null` 为查询） | 查询 `{ favorited }`；修改 `{ ok: true, favorited }` |
| `comments` | 按能力 | `{ gid, token, page }` | `{ comments: [...], more?: bool, total?: number }` |
| `random` | 按能力 | `{}` | `{ gid, token }` |
| `chapter_page_count` | 多章节必需 | `{ chapterId }` | `{ pages: number }`（当 `gallery().chapters[i]` 未内联 `pages` 时由下载器并发调用） |
| `descramble_segments` | 混淆图必需 | `{ query }` | `{ segments: number }`（仅 `reader.descrambledImages: true`、非封面且携带附加查询参数时调用） |
| `cloud_history` | 可选 | `{}` | `GalleryCard[]` |
| `auth_status` | 按能力 | `{}` | `{ ok: bool, loggedIn?: bool, ... }` |
| `settings_summary` | 按能力 | `{}` | 写入 `/api/admin/settings[id]` 的脱敏账号与配置摘要（多插件由宿主并行拉取） |
| `admin_action` | 按能力 | `{ action, query, body }` | 响应 `GET/POST /api/providers/<id>/admin/<action>` 与 `/api/admin/<id>/<action>` |
| `tick` | 可选 | `{}` | 宿主每 60 秒触发一次的后台周期任务（如节点测速保活） |

### 4.3 标准化错误处理

插件抛出的 `Error` 对象若携带数字属性 `err.status`（范围 `400..599`），宿主会自动将其映射为对应 HTTP 状态码与标准错误信息：

```js
function httpError(status, message) {
  const err = new Error(message);
  err.status = status;
  return err;
}
```

- **限流规范**：上游返回 `429` 时应在错误消息中保留 `Retry-After`（例如 `HTTP 429 Retry-After: 5`）。
- **权限拒绝规范**：上游返回 `403` 时应直接抛出 `httpError(403, ...)`，**禁止在插件中通过切换节点绕过 403 访问限制**。
- **质量指标与综合搜索准入**：`GalleryCard` 返回的 `rating`（评分）、`favorites`（收藏数）或 `likes` / `likeCount` / `likesCount`（点赞数）会参与综合搜索与推荐的质量门槛判定。若某站点列表接口未提供指标，请省略或返回 `null`，**切勿用 `0` 填充缺失值**。
- **高并发流式返回与图片缓存约定**：综合搜索会为各启用站点并行派发召回与过滤，首个合格源返回后即向前端推送首屏；宿主会对 `matches_image_host` 与 `image_fetch_spec` 按域名缓存，调用 `eh.configPatch` 修改域名/CDN 后宿主会自动失效缓存。

---

## 5. 宿主安全桥接 API（`globalThis.eh`）

所有网络、配置、存储、编解码、UTD 查询与原生库调用必须通过只读全局对象 `eh` 完成（复杂参数与返回值均为 JSON 字符串）：

| 接口 | 说明 |
|---|---|
| `eh.http(reqJson)` | 经宿主代理配置发出单次 HTTP 请求（复用全局 keep-alive 连接池）。入参 `{ url, method?, headers?, body?, form?, json?, binary?, followRedirects?, timeoutMs?, maxBytes? }`（`timeoutMs` 范围 `500..60000`，`maxBytes` 默认 12 MB、上限 32 MB）；返回 `{ ok, status, finalUrl, headers, setCookies, text, error? }`（`binary: true` 时返回 `base64` 与 `byteLength`）。 |
| `eh.httpLocal(reqJson)` | 用同样的请求和响应格式直连本机服务。仅接受字面 IPv4/IPv6 回环地址的 HTTP(S) URL，拒绝 URL 凭据和重定向。插件可用 `typeof eh.httpLocal` 检测宿主是否支持。 |
| `eh.httpBatch(reqsJson, optsJson?)` | 在 Rust Tokio 运行时上异步并发执行一组 HTTP 请求。`opts` 支持 `{ concurrency, maxConcurrency, minIntervalMs, abortOn403 }`，返回与输入等长的响应数组（推荐用于插件内部多分支并发搜索）。 |
| `eh.tcping(host, port, timeoutMs)` | 单次 TCP 建连测速，返回延迟毫秒数（失败返回 `-1`）。 |
| `eh.tcpingBatch(targetsJson)` | 并发 TCP 测速，入参 `[{ host, port, timeoutMs }]`，返回延迟数组。 |
| `eh.configGet()` | 读取当前完整配置 JSON 字符串（只读快照）。 |
| `eh.configPatch(patchJson)` | 将部分配置深度合并并持久化写入主程序 `config.json`（仅修改本插件专属命名空间键，如 `{ mySite: { ... } }`）。 |
| `eh.dataReadJson(fileName, fallbackJson)` | 读取数据目录下单层安全 JSON 文件（如 `hitomi_favorites.json`，禁止子路径与 `..`）。 |
| `eh.dataWriteJson(fileName, jsonStr)` | 原子写入数据目录下单层 JSON 文件。 |
| `eh.base64Encode(str)` / `eh.base64Decode(b64)` | UTF-8 Base64 编解码。 |
| `eh.base64ToU32BE(b64)` | 将 Base64 二进制按大端 `u32` 解码为数字数组 JSON（适用于 Hitomi `.nozomi`）。 |
| `eh.sha256(str)` | 计算字符串小写十六进制 SHA-256。 |
| `eh.urlEncode(str)` | RFC 百分号 URL 编码。 |
| `eh.warn(message)` | 记录告警日志（写入内存告警队列并持久化至 `<EH_DATA_DIR>/runtime.log`）。 |
| `eh.utdLoaded()` | 返回布尔值，标识宿主 UTD SQLite 数据库是否已加载就绪。 |
| `eh.utdResolve(targetSite, ehTermsJson)` | 通用 UTD 只读查询桥：传入目标站点简称（如 `'nh'` / `'jm'` / `'ht'`）与 EH 词元数组 JSON 字符串，返回 `utd.sqlite` 中对应 `native` 行与概念译名数组 JSON。 |
| `eh.nativeInvoke(libName, op, reqJson?)` | 调用本插件 `manifest.json` 中 `nativeLibs` 声明且通过 SHA-256 校验的原生库（按标准 `ehp_native_invoke` ABI 分发），返回 JSON 字符串结果；未声明该原生库将抛出权限错误。 |
| `eh.hasNative(libName)` | 返回布尔值，标识当前插件是否已成功加载名为 `libName` 的原生库。 |

### 5.1 标准原生库 C ABI 规范（`ehp_native_*`）

主程序通过 [native_bridge.rs](../backend/src/plugins/native_bridge.rs) 通用加载插件在 `manifest.json` 的 `nativeLibs` 中声明的 DLL，**不内置任何特定原生库的业务符号**。任何插件原生库只需导出以下 3 个标准 C 符号即可接入：

```c
// 返回原生库桥接协议版本（当前为 1）
uint32_t ehp_native_abi_version(void);

// 通用 JSON-over-FFI 调用入口：
// - op_ptr/op_len: UTF-8 操作名
// - req_ptr/req_len: UTF-8 JSON 请求对象
// - out_ptr/out_len: 输出由原生库分配的 UTF-8 缓冲区（成功为 JSON 结果，失败为错误消息）
// - 返回值：>= 0 表示成功；< 0 表示错误（-rc 经 clamp(400, 599) 映射为 HTTP 状态码）
int32_t ehp_native_invoke(
    const uint8_t* op_ptr, size_t op_len,
    const uint8_t* req_ptr, size_t req_len,
    uint8_t** out_ptr, size_t* out_len
);

// 释放由 ehp_native_invoke 分配的输出缓冲区
void ehp_native_free(uint8_t* ptr, size_t len);
```

---

## 6. 核心协议与能力声明规范

### 6.1 统一 EH 格式搜索与 UTD `native` 通用查表协议

主程序与插件之间的搜索解耦遵循 **“主程序统一 EH 格式 + 按插件简称查 UTD `native` 表 → 插件自行转换原生语法并并发执行”** 原则：

1. **主程序侧**：
   - 所有插件共用同一份输入契约。`tagTokens` 仅包含显式 EH 标签（已选标签、命名空间、精确 `$` 表达式、独立 `raw.tag`）和标签间的 `OR`；只有标签参与 UTD 查询。`textQuery` 是保留空格、标点、引号和大小写的原文，词典命中不改变它的类型。`ehQuery` / `resolvedSearch` 为兼容字段，按标签在前、原文在后拼接。
   - 取当前已启用插件声明的 `metadata.shortName.toLowerCase()`（为空时回退 `id`）作为 `utdSite`，通用查询 `utd.sqlite` 的 `native` 表（`WHERE site = utdSite`），生成 `utdTerms` 数组随请求一并下发：
     ```js
     params = {
       raw: { search: 'Blue   Sky parody:"ryuuou no oshigoto$"' },
       tagTokens: ['parody:"ryuuou no oshigoto$"'],
       textQuery: 'Blue   Sky',
       ehQuery: 'parody:"ryuuou no oshigoto$" Blue   Sky',
       resolvedSearch: 'parody:"ryuuou no oshigoto$" Blue   Sky', // 向后兼容别名
       utdSite: 'jm',
       utdTerms: [
         {
           raw: 'parody:"ryuuou no oshigoto$"',
           operator: 'and',        // 'and' | 'or' | 'exclude'
           weak: false,
           ns: 'parody',           // 规范 EH 命名空间或 null
           name: 'ryuuou no oshigoto',
           exact: true,
           matched: true,
           status: 'exact',
           conceptIds: ['parody:ryuuou no oshigoto'],
           en: 'ryuuou no oshigoto',
           cn: '龙王的工作！',
           tw: '龍王的工作！',
           targets: [              // 按证据优先级排序（reviewed > translation > source > semantic > projected）
             { ns: 'parody', name: '龙王的工作', evidence: 'translation', priority: 1 },
             { ns: 'parody', name: '龍王的工作', evidence: 'semantic', priority: 3 }
           ]
         }
       ]
     }
     ```
2. **插件侧**：
   - 插件按 `tagTokens` 转换标签，并将 `textQuery` 原样追加到每条查询末尾（独立标题索引可单独匹配）。空标签数组表示不查词典；不要重新分词、翻译原文或追加运算符。旧主程序缺少这些字段时才解析原始查询。
     - **按 `utdTerms` 中的 `raw` 匹配标签（`OR` 没有对应项），使用其 `targets`** 映射为目标站原生词（若 UTD 离线导致 `utdTerms` 为空，回退插件自带本地规则）。
     - **自行处理语言标签与不支持的 EH 元数据**（例如 `nh` 转为 `language:` 或结合 `countries`；`ht` 路由至对应语言 `.nozomi`；`jm` 跳过 `language:chinese$`）。
     - **自行实现未覆盖回退策略**（例如 `jm` 对 `targets` 为空的标签取 `cn || tw` 译名，去除 emoji、标点符号与制表符后格式化为 `+<TRANSLATION>`）。
     - **自行完成多目标排列组合与并发搜索**：当 1 个概念映射多个原生词或站点原生不支持 OR 时，插件内部展开笛卡尔积分支并通过 `eh.httpBatch()` 并发请求、按 `gid` 去重轮询融合，并用自定义前缀游标（如 `jm_mb:...` / `nh_mb:...`）支持翻页。
   - 若未来新增简称为 `XX` 的插件，只要 `utd.sqlite` 的 `native` 表存在 `site = 'xx'` 的记录，主程序无需修改任何代码即可自动为其查表并下发 `utdTerms`。

### 6.2 多章节阅读与下载标准接口

所有需要支持多章节的插件只需在 `capabilities` 中声明：

```json
"reader": { "chapters": true, "resolutions": false, "reloadToken": false, "descrambledImages": true },
"download": { "supported": true, "multiChapter": true, "tokenIsChapterOrGid": true }
```

并遵循统一的多章节协议（主程序下载器与阅读器完全按 capabilities 调度，与单章节插件使用同一套流程）：

1. **`gallery({ gid, token, page })`** 返回：
   - `chapters`: `[{ id, sort, name, active, pages? }, ...]`（当章节已知页数时建议内联返回 `pages`，可省去额外 RPC）
   - `activeChapter`: 当前激活章节的 `id`
   - `pages`: 当前激活章节总页数
   - `thumbs`: 当前章节各页缩略图，每项包含 `ptoken`（多章节为 `chapterId`）
2. **`chapter_page_count({ chapterId })`** 返回 `{ pages: number }`：下载多章节作品时，主程序仅对未内联 `pages` 且非当前激活章节的条目并发调用此方法获取总页数。
3. **`page({ gid, token, page, query })`**：多章节下载与阅读时，主程序将 `token` 设为对应 `chapterId`、`page` 为 1-based 页码，插件返回 `{ src, nativeSrc?, rawUrl?, referer?, descrambleSegments? }`。
4. 下载任务在 `downloads.json` 中统一记录 `"multiChapter": true/false`（主程序自动兼容旧版 `"jmAlbum": true` 任务记录）。

### 6.3 账号登录与站点配置 UI 接口（`capabilities.auth.ui`）

管理页「来源站点管理」每张卡片上的 **「设置账号」** 按钮完全由插件声明的 `capabilities.auth.ui` 驱动渲染，包括独立的外观样式控制 `style`：

```json
"auth": {
  "supported": true,
  "required": false,
  "kind": "api_key",
  "accountGroup": "nh",
  "ui": {
    "title": "Nhentai 账号设置",
    "subtitle": "使用 API Key 登录并同步收藏。",
    "emptyNotice": null,
    "style": {
      "layout": "stacked",
      "dialogWidth": "md",
      "accentColor": "#ed2553",
      "badgeStyle": "tonal",
      "showStatusCard": true,
      "customClass": "auth-ui-nh"
    },
    "status": {
      "summaryKey": "nh",
      "statusEndpoint": "/providers/nh/admin/status",
      "loggedOutHint": "未登录 Nhentai 账号",
      "statusTargets": [{ "value": "self", "label": "Nhentai" }]
    },
    "actions": [
      { "id": "check", "label": "检测站点", "method": "GET", "endpoint": "/providers/nh/admin/status", "busyLabel": "检测中…", "behavior": "status" },
      { "id": "logout", "label": "退出账号", "method": "POST", "endpoint": "/providers/nh/admin/logout", "danger": true, "requireLoggedIn": true, "confirmTitle": "退出账号", "confirmMessage": "确定退出？", "behavior": "logout" }
    ],
    "loginMethods": [
      {
        "id": "api_key",
        "label": "API Key 登录",
        "endpoint": "/providers/nh/admin/login",
        "method": "POST",
        "submitLabel": "登录",
        "fields": [{ "name": "apiKey", "label": "API Key", "inputType": "password", "required": true }]
      }
    ],
    "extraSections": []
  }
}
```

- **`style` 样式字段**：
  - `layout`：`"tabs"`（多登录方式标签页切换）| `"stacked"`（纵向堆叠表单）| `"card"`（无登录纯状态/说明卡片）。
  - `dialogWidth`：`"sm"`（440px）| `"md"`（560px）| `"lg"`（680px）。
  - `accentColor`：弹窗强调色（注入 CSS 变量 `--auth-accent`）。
  - `badgeStyle`：`"tonal"` | `"outlined"` | `"filled"`。
  - `showStatusCard`：是否在顶部展示状态卡片；`customClass`：附加到 `<dialog>` 的样式类名。
- **`extraSections`**：支持声明额外站点配置区（如 JM 的「线路与 CDN 设置」），字段支持 `text`、`password`、`url`、`select`（含 `optionsSource` 动态选项和 `allowCustom` 自定义输入框）、`checkbox`（含 `immediateSubmit` 即时保存）以及独立动作按钮。
- **无需登录的站点**：将 `auth.supported` 设为 `false`，`style.layout` 设为 `"card"` 并填写 `emptyNotice` 与站点检测 `actions`，卡片仍可点击「设置账号」查看说明与检测连接。

---

## 7. 职责边界与开发规范

### 7.1 必须遵循的原则

1. **职责清晰、禁止重复造轮子**：下载队列与写盘、阅读历史与进度、统一搜索历史、图片/封面/路径缓存、用户权限与登录会话、UTD SQLite 生命周期与通用查表、跨站 WRRF 融合排序、分享链接与 SSL 均由主程序统一负责；**各站点自身的搜索语法转换、站点级多分支并发搜索与协议加解密由插件自行负责**。
2. **禁止硬编码代理或明文泄露凭证**：所有网络请求必须走 `eh.http` / `eh.httpBatch` 以自动遵守全局代理设置；`settings_summary` 返回的密码/Cookie/API Key 必须脱敏。
3. **严格声明图片白名单**：`matches_image_host` 仅放行本站点合法图片 CDN 域名，严禁返回无条件 `true`（防止 SSRF）。
4. **保持可读性与独立性**：除明确声明并通过 SHA-256 校验的 `ehp_native_*` 原生库外，插件必须是可直接审查的纯 JS 源码，不得混淆或夹带未声明的二进制文件。
5. **不依赖特定排序位置**：主页站点切换器支持用户自由拖拽排序，插件不得假设自己位于固定索引或默认站点。

### 7.2 现有官方插件对照

| 插件 ID | 简称（UTD `site`） | 名称 | 当前版本 | 构成 | `categoryStandard` / `languageFilterMode` | `auth.ui.style` | 特色能力 |
|---|---|---|---|---|---|---|---|
| `nh` | `NH` (`nh`) | Nhentai | `2.0.0` | 纯 JS + SVG/PNG 图标 | `norm` / `advanced` | `stacked` / `md` / `#ed2553` | 官方 API v2、EH→NH 原生转换与 OR/多目标并发搜索、按语言筛选、随机本子、API Key 云端收藏 |
| `ht` | `HT` (`ht`) | Hitomi.la | `2.0.0` | 纯 JS + PNG 图标 | `eh` / `advanced` | `card` / `sm` / `#3b82f6` | EH→HT UTD 原生路径映射、`.nozomi` 交集/OR/排除与语言筛选、按页数续页、`gg.js` 路由、本地收藏 |
| `jm` | `JM` (`jm`) | 18comic (JM) | `2.0.0` | 可读 JS + `jcon.dll`（`ehp_native` ABI v1）+ JPG 图标 | `norm` / `unsupported` | `stacked` / `lg` / `#f59e0b` | EH→JM 1→多排列组合并发搜索、未覆盖标签清洗后 `+<TRANSLATION>` 回退、多章节直达阅读与下载、线路 TCPing 优选、自动保活 |
| `pica` | `PICA` (`pica`) | 哔咔漫画 | `2.0.0` | 纯 JS + SVG 图标 | `norm` / `unsupported` | 默认 | 通过本机 Pica Comic Now 登录、搜索和分章阅读 |

---

### FSS 通用热度接口

插件在 `capabilities.community.popularity` 声明一个可选的计数指标。以下示例适用于任何插件。

```js
popularity: {
  field: 'heatCount',
  label: 'Estimated likes',
  labels: { 'zh-CN': '等效赞数', 'zh-TW': '等效讚數' },
  minimum: 200,
  relaxed: [100, 0],
  preview: false,
  estimated: true,
}
```

- FSS 搜索和推荐请求会设置 `raw.includePopularity === '1'`。插件在每条搜索卡片的 `field` 指定字段返回非负整数。缺失或 null 表示未知，0 表示有依据的零值。估算指标使用独立字段和 `estimated: true`。
- `minimum` 是推荐和普通搜索首档的默认准入值。管理员可通过 `search.admission.providers[providerId]` 单独覆盖。可选的 `relaxed` 指定搜索后两档门槛，只有上游和当前缓冲耗尽才放宽，且不会高于上一档。当前档零命中时，FSS 直接跳到有可展示结果的最高档，档内统一排序后再分页。省略时维持原门槛。精确搜索保留原有绕过准入行为。
- `preview: true` 表示缺失时可在预算内通过 `preview` 或 `gallery` 补齐同名字段。插件负责取数、缓存、估算和标签归一化，宿主按统一规则进行准入、站内百分位和跨站综合评分。
- Hitomi 插件按 Pupil 全站排名求交的思路，取日、周、月、年榜各前一万名，权重依次为 10%、30%、40%、20%。名次 r 从 1 开始，单榜分为 `2000 / (1 + (r - 1) / 500)`，按可用权重归一并四舍五入。榜单均不可用时尝试旧版 `popular-all.nozomi`。榜单不完整且未命中时保留未知。结果缓存五分钟，数值未经真实点赞样本校准。

### 其他插件接口约定

- 剪贴板调用 `parse_link`，插件声明 `linkParser.supported` 并在 `hosts` 列出允许桌面打开的 HTTPS 主机。章节链接返回 `isChapter`。
- 标签在插件内转为 `{name, ns}` 或分组形式。无命名空间的标签可使用 `tagTranslationMode: 'resolve_untyped'`。UTD 通用映射从概念的 `targets` 读取。
- 管理页通过 `statusLines` 显示插件状态。自定义操作使用 `behavior: 'custom'`，POST 返回 `message` 供界面提示，宿主附加最新设置。

## 8. 开发、调试与发布流程

1. **创建插件目录**：在 `plugin/<id>/` 下创建 `plugin.js` 与 `assets/<icon>`，导出 `globalThis.plugin = { manifest(), invoke(req) }`，并设置正确的 `metadata.shortName`。
2. **更新脚本与索引**：将新插件元数据加入 [../scripts/update-plugin-index.ps1](../scripts/update-plugin-index.ps1)，执行：
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/update-plugin-index.ps1
   ```
   脚本会自动执行 `node --check` 校验 JS 语法、计算 `plugin.js` 与所有 `nativeLibs` 的 SHA-256 与总字节数，并生成 `plugin/<id>/manifest.json` 与 `plugin/index.json`。
3. **本地热调试**：
   - 将 `plugin/<id>/` 复制到 `%LOCALAPPDATA%\Eh-web\plugin\<id>\`（或启动后端时指定 `EH_PLUGIN_DIR=.\plugin`）；
   - 在 **管理 → 插件 → 已安装插件** 点击「扫描本地插件」即可热加载，无需重启主程序；
   - 若加载失败，查看 `<EH_DATA_DIR>/runtime.log` 定位具体语法、SHA-256 或原生库 ABI 错误。
4. **验证测试**：
   ```powershell
   cargo test --manifest-path backend/Cargo.toml --lib
   node --test test/*.cjs
   ```
5. **发布上线**：提交 `/plugin` 与 `scripts/update-plugin-index.ps1` 的变更至 `dev-v2`（Beta 频道）或合并至 `main`（正式版频道），客户端即可在云端插件列表中自动检测更新并下载安装。
