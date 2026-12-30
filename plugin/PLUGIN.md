# EH Web 代码插件开发与接口规范（`/plugin`）

本文档说明 EH Web `/plugin` 目录的文件结构、插件包构成、`manifest.json` / `index.json` 规范、核心运行时接口（`globalThis.plugin` 与宿主桥接 `eh.*`）、能力声明（含 UTD 三模式 `tagSearch` 与可定制样式的账号配置 `AuthUiSchema`）以及开发、校验与发布流程。

---

## 1. 插件体系概述

EH Web 采用 **纯净主程序 + 按需云端拉取的可读代码插件** 架构：

- **主程序 EXE 零内置扩展站点**：`EH-Web-Windows-x64.exe` 仅内置 `E-Hentai (eh)` 与 `ExHentai (ex)`，**打包时不包含 `/plugin` 目录及任何扩展插件源码、图标或 DLL**。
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
│       └── <lib>.dll                   #        需在 manifest.json 的 nativeLibs 中声明并校验 SHA-256
└── .source.json                        # [运行时自动生成] 记录安装频道与安装时间，请勿手动创建或提交 Git
```

### 各文件职责与安全限制

| 文件路径（相对插件根目录） | 必需 | 职责与约束 |
|---|---|---|
| `manifest.json` | 必需 | 声明插件 `id`、版本、入口文件、SHA-256、静态资源列表及可选原生库清单。 |
| `plugin.js` | 必需 | 可读 JS 源码，运行于内置纯 Rust `boa_engine` 6 线程并行 Worker Pool；文件大小上限 **2 MB**。 |
| `assets/*` | 推荐 | 站点图标（SVG / PNG / JPG / ICO / WebP），单文件上限 **4 MB**；仅允许相对路径，严禁 `..` 路径穿越。 |
| `bin/windows-x64/*.dll` | 仅特例 | 独立非开源协议库，单文件上限 **8 MB**，加载前强制校验 SHA-256（目前仅授权 JM 使用 `jcon.dll`）。 |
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
  "version": "2.0.0pre4",
  "runtime": "js",
  "abiVersion": 2,
  "minAppVersion": "2.0.0-pre1",
  "description": "Nhentai (nhentai.net) 官方 API v2 代码插件（纯 JS，无 DLL，tagSearch: specified/nh，内置账号设置 UI Schema），支持搜索、国家筛选、随机画廊、评论与 API Key 收藏同步。",
  "icon": "assets/nh.svg",
  "entry": "plugin.js",
  "sha256": "<plugin.js 的小写十六进制 SHA-256>",
  "size": 27812,
  "assets": [
    "assets/nh.svg",
    "assets/nh-favicon.png"
  ],
  "nativeLibs": []
}
```

- **ID 命名规范**：小写字母/数字/连字符，不得与内置站点 `eh` / `ex` 冲突，目录名必须与 `manifest.json` 的 `id` 及 `plugin.manifest().id` 完全一致。
- **SHA-256 强制校验**：若 `manifest.json` 中提供 `sha256`（或 `nativeLibs[].sha256`），宿主加载前会实时计算磁盘文件哈希，不匹配将直接拒绝加载并在 `runtime.log` 记录告警。
- **自动维护**：修改 `plugin.js` 后请统一运行仓库根目录的 `scripts/update-plugin-index.ps1`，自动执行 `node --check` 语法检查并刷新所有 `manifest.json` 与 `plugin/index.json` 的 `sha256` 和 `size`。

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
  tagTranslationMode: 'none',   // 'none' | 'eh' | 'nh' | 'hitomi'（指示宿主如何用 UTD 翻译画廊详情标签）
  tokenBoundToGid: false,       // true 表示画廊 token 即 gid 或章节 ID（如 ht / jm）
  metadata: {
    id: 'my-site',
    shortName: 'MS',            // 站点切换按钮短名（2-4 字符）
    name: 'My Site',            // 完整显示名称
    icon: 'api/plugins/my-site/assets/icon.png',
    favicon: 'api/plugins/my-site/assets/icon.png',
    version: '2.0.0pre4',
    homepage: 'https://example.com',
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
    searchBucket: 'my-site',    // 搜索历史分桶标识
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
      syntaxMode: 'eh',         // 'eh' 或 'jm'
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
      // 独立语言分类模式：'tag'（跟随 tag 传入，如 EH/EX）| 'advanced'（自动配置高级搜索语言参数，如 NH/HT）| 'unsupported'（搜索时自动排除语言 tag，如 JM）
      languageFilterMode: 'advanced',
      languageParamMap: { chinese: 'cn', japanese: 'jp', english: 'us' },
      tagSearch: { /* 见第 6.1 节 */ }
    },
    auth: {
      supported: false, required: false, kind: 'none', // 'none' | 'cookies_or_password' | 'api_key' | 'username_password'
      accountGroup: null,
      supportsWebLogin: false, supportsCookieImport: false, supportsRefresh: false,
      ui: { /* 见第 6.2 节 AuthUiSchema */ }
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
| `search` | **必须** | `{ raw, resolvedSearch, chineseCandidates }` | `{ galleries: GalleryCard[], next, prev, favCats, notice? }` |
| `gallery` | **必须** | `{ gid, token, page }` | `{ gid, token, title, titleJpn, thumb, category, language, pages, rating, favorites, tags, images, chapters?, comments?, ... }` |
| `page` | **必须** | `{ gid, token, page, query }` | `{ url, width?, height?, reload?, descrambleSegments? }` |
| `health` | **必须** | `{}` | `{ ok: bool, message?: string, loggedIn?: bool, ... }` |
| `valid_gallery` | **必须** | `{ gid, token }` | `{ valid: bool }` |
| `matches_image_host` | **必须** | `{ host }` | `{ matched: bool }`（决定图片代理是否放行该域名；宿主会按 `(registry_version, config_version)` 缓存结果） |
| `image_fetch_spec` | **必须** | `{ url }` | `{ referer: string\|null, userAgent: string\|null, extraHeaders: [[k, v], ...] }`（宿主按 host 缓存，配置变更时自动失效） |
| `preview` | 推荐 | `{ gid, query }` | 单个 `GalleryCard` 对象 |
| `parse_link` | 推荐 | `{ input }` | `{ providerId, gid, token, isChapter }` 或 `null` |
| `favorite` | 按能力 | `{ gid, token, body }`（`body=null` 为查询） | 查询 `{ favorited }`；修改 `{ ok: true, favorited }` |
| `comments` | 按能力 | `{ gid, token, page }` | `{ comments: [...], more?: bool, total?: number }` |
| `random` | 按能力 | `{}` | `{ gid, token }` |
| `chapter_page_count` | 多章节必需 | `{ chapterId }` | `{ pages: number }` |
| `descramble_segments` | 混淆图必需 | `{ query }` | `{ segments: number }`（仅 `reader.descrambledImages: true` 且非封面图时调用） |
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

- **限流规范**：上游返回 `429` 时应在错误消息中保留 `Retry-After`（例如 `HTTP 429 Retry-After: 5`），以便宿主并发调度器自动按 `Retry-After` 退避重试。
- **权限拒绝规范**：上游返回 `403` 时应直接抛出 `httpError(403, ...)`，宿主并发调度器会立即中止同次搜索的剩余分支，**禁止在插件中通过切换节点绕过 403 访问限制**。
- **质量指标与综合搜索准入**：`GalleryCard` 返回的 `rating`（评分）、`favorites`（收藏数）或 `likes` / `likeCount` / `likesCount`（点赞数）会参与综合搜索与推荐的质量门槛判定与分档降级。若某站点列表接口未提供指标，请省略或返回 `null`，**切勿用 `0` 填充缺失值**。
- **高并发流式返回与图片缓存约定**：综合搜索会为各启用站点并行派发召回与过滤，首个合格源返回后即向前端推送首屏；宿主会对 `matches_image_host` 与 `image_fetch_spec` 按域名缓存，因此两者应仅依赖 host 与持久化配置（调用 `eh.configPatch` 修改域名/CDN 后宿主会自动失效缓存）。

---

## 5. 宿主安全桥接 API（`globalThis.eh`）

所有网络、配置、存储与编解码操作必须通过只读全局对象 `eh` 完成（参数与复杂返回值均为 JSON 字符串）：

| 接口 | 说明 |
|---|---|
| `eh.http(reqJson)` | 经宿主代理配置发出单次 HTTP 请求（复用全局 keep-alive 连接池）。入参 `{ url, method?, headers?, body?, form?, json?, binary?, followRedirects?, timeoutMs?, maxBytes? }`（`timeoutMs` 范围 `500..60000`，`maxBytes` 默认 12 MB、上限 32 MB）；返回 `{ ok, status, finalUrl, headers, setCookies, text, error? }`（`binary: true` 时返回 `base64` 与 `byteLength`）。 |
| `eh.httpBatch(reqsJson, optsJson?)` | 在 Rust Tokio 运行时上异步并发执行一组 HTTP 请求。`opts` 支持 `{ maxConcurrency, minIntervalMs, abortOn403 }`，返回与输入等长的响应数组。 |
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
| `eh.jcon(op, argsJson)` | 仅当 `manifest.json` 声明并通过 SHA-256 校验 `nativeLibs["jcon"]` 时可用；其余纯 JS 插件调用将抛出权限错误。 |
| `eh.hasJcon` | 只读布尔属性，标识当前插件是否已成功加载 `jcon.dll` 原生库。 |

---

## 6. 核心能力声明规范

### 6.1 UTD 三模式标签搜索（`capabilities.search.tagSearch`）

完整 JSON Schema 见 [../docs/tag-search.schema.json](../docs/tag-search.schema.json)。插件**禁止**自建翻译词库，只需声明以下三种模式之一，由主程序统一完成 UTD 离线 SQLite 解析、查询规划、并发分支调度、去重、多分支分页与 WRRF 排名融合：

1. **`specified`（UTD 已原生收录站点，如 `nh` / `ht`）**
   ```json
   "tagSearch": {
     "type": "specified",
     "source": "nh",
     "fallbackPolicy": "keep_original",
     "operators": { "and": true, "or": false, "exclude": true, "exact": false, "excludePrefix": "-", "maxBranches": 4, "maxTermsPerConcept": 4 }
   }
   ```
   UTD 直接输出对应站点原生映射；若存在一对多映射且站点原生不支持 OR，宿主自动拆分为并发分支并合并去重。

2. **`detailed`（UTD 未收录但支持命名空间语法的新站点）**
   ```json
   "tagSearch": {
     "type": "detailed",
     "source": "eh",
     "fallbackPolicy": "keep_original",
     "operators": { "and": true, "or": true, "exclude": true, "orPrefix": "~", "excludePrefix": "-" },
     "rules": [
       { "namespace": "artist", "pattern": "^artist:(.+)$", "replacement": "author:$1", "quoteSpaces": true },
       { "namespace": "parody", "pattern": "^parody:(.+)$", "replacement": "series:$1", "quoteSpaces": true },
       { "namespace": "female", "pattern": "^female:(.+)$", "replacement": "tag:$1", "quoteSpaces": true },
       { "namespace": "reclass", "exclude": true }
     ]
   }
   ```
   所有 `rules` 正则在插件加载阶段由 Rust 宿主预编译校验；非法正则会拒绝加载并报错，未覆盖命名空间会在查询规划的 `limitations` 中明确提示，且不会破坏用户原始 AND / OR / Exclude 结构。

3. **`fuzzy`（无成熟命名空间、以关键词检索为主的站点，如 `jm`）**
   ```json
   "tagSearch": {
     "type": "fuzzy",
     "operators": { "and": true, "or": true, "exclude": true, "andPrefix": "+", "excludePrefix": "-", "maxBranches": 6, "maxTermsPerConcept": 4 },
     "concurrency": { "maxConcurrency": 3, "minIntervalMs": 1000, "timeoutMs": 20000 }
   }
   ```
   宿主自动优先提取 UTD 绑定原生词条，再按默认语言策略（`female/male/other` → 简中；`artist` → 日文；`character/parody` → 简繁中文）进行多标签笛卡尔展开与去重，并行派发搜索分支（并发度受全局 `search.maxConcurrency` 上限 8 与插件 `concurrency` 约束，错峰下限 250ms 或遵循 `network.rateLimitPerSec`，支持软超时融合与详情补全）。

### 6.2 账号登录与站点配置 UI 接口（`capabilities.auth.ui`）

管理页「来源站点管理」每张卡片上的 **「设置账号」** 按钮完全由插件声明的 `capabilities.auth.ui` 驱动渲染，包括独立的外观样式控制 `style`：

```json
"auth": {
  "supported": true,
  "required": false,
  "kind": "api_key",
  "accountGroup": "nh",
  "ui": {
    "title": "Nhentai 账号设置",
    "subtitle": "使用官方 API Key 登录以同步收藏夹。",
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
  - `accentColor`：弹窗主题强调色（注入 CSS 变量 `--auth-accent`）。
  - `badgeStyle`：`"tonal"` | `"outlined"` | `"filled"`。
  - `showStatusCard`：是否在顶部展示状态卡片；`customClass`：附加到 `<dialog>` 的样式类名。
- **`extraSections`**：支持声明额外站点配置区（如 JM 的「线路与 CDN 设置」），字段支持 `text`、`password`、`url`、`select`（含 `optionsSource` 动态选项和 `allowCustom` 自定义输入框）、`checkbox`（含 `immediateSubmit` 即时保存）以及独立动作按钮。
- **无需登录的站点**：将 `auth.supported` 设为 `false`，`style.layout` 设为 `"card"` 并填写 `emptyNotice` 与站点检测 `actions`，卡片仍可点击「设置账号」查看说明与检测连接。

---

## 7. 职责边界与开发规范

### 7.1 必须遵循的原则

1. **禁止重复造轮子**：下载任务队列与写盘、阅读历史与进度、图片/封面/路径缓存、用户权限与登录会话、UTD 词库翻译、多分支并发调度与 WRRF 排序、分享链接与 SSL 均由主程序统一负责，**禁止在插件内重复实现**。
2. **禁止硬编码代理或明文泄露凭证**：所有请求必须走 `eh.http` / `eh.httpBatch` 以自动遵守全局代理设置；`settings_summary` 返回的密码/Cookie/API Key 必须脱敏。
3. **严格声明图片白名单**：`matches_image_host` 仅放行本站点合法图片 CDN 域名，严禁返回无条件 `true`（防止 SSRF）。
4. **保持可读性与独立性**：除明确授权的私有协议原生库外，插件必须是可直接审查的纯 JS 源码，不得混淆或夹带未声明的二进制文件。
5. **不依赖特定排序位置**：主页站点切换器支持用户自由拖拽排序，插件不得假设自己位于固定索引或默认站点。

### 7.2 现有官方插件对照

| 插件 ID | 名称 | 当前版本 | 构成 | `tagSearch` 模式 | `categoryStandard` / `languageFilterMode` | `auth.ui.style` | 特色能力 |
|---|---|---|---|---|---|---|---|
| `nh` | Nhentai | `2.0.0pre4` | 纯 JS + SVG/PNG 图标 | `specified` (`nh`) | `norm` / `advanced` | `stacked` / `md` / `#ed2553` | 官方 API v2、国家多选筛选、随机画廊、API Key 云端收藏 |
| `ht` | Hitomi.la | `2.0.0pre5` | 纯 JS + PNG 图标 | `specified` (`ht`) | `eh` / `advanced` | `card` / `sm` / `#3b82f6` | `.nozomi` 单标签分页、多标签交集/OR、语言排除、按页数筛选续页、`gg.js` 路由、本地收藏 |
| `jm` | 18comic (JM) | `2.0.0pre6` | 可读 JS + `jcon.dll` ABI v2 + JPG 图标 | `fuzzy` | `norm` / `unsupported` | `stacked` / `lg` / `#f59e0b` | UTD 多词条全排列并发搜索、点赞数回传、多章节阅读下载、节点 TCPing 优选、自动保活 |

---

## 8. 开发、调试与发布流程

1. **创建插件目录**：在 `plugin/<id>/` 下创建 `plugin.js` 与 `assets/<icon>`，导出 `globalThis.plugin = { manifest(), invoke(req) }`。
2. **更新脚本与索引**：将新插件元数据加入 [../scripts/update-plugin-index.ps1](../scripts/update-plugin-index.ps1)，执行：
   ```powershell
   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/update-plugin-index.ps1
   ```
   脚本会自动执行 `node --check` 校验 JS 语法、计算 SHA-256 与总字节数，并生成 `plugin/<id>/manifest.json` 与 `plugin/index.json`。
3. **本地热调试**：
   - 将 `plugin/<id>/` 复制到 `%LOCALAPPDATA%\Eh-web\plugin\<id>\`（或启动后端时指定 `EH_PLUGIN_DIR=.\plugin`）；
   - 在 **管理 → 插件 → 已安装插件** 点击「扫描本地插件」即可热加载，无需重启主程序；
   - 若加载失败，查看 `<EH_DATA_DIR>/runtime.log` 定位具体语法、SHA-256 或 `tagSearch` 规则错误。
4. **验证测试**：
   ```powershell
   cargo test --offline --manifest-path backend/Cargo.toml
   ```
5. **发布上线**：提交 `/plugin` 与 `scripts/update-plugin-index.ps1` 的变更至 `dev-v2`（Beta 频道）或合并至 `main`（正式版频道），客户端即可在云端插件列表中自动检测更新并下载安装。
