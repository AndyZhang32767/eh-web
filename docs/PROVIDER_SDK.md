# EH Web Provider SDK、UTD 统一词库与代码插件开发指南

本文档说明 EH Web `dev-v2` 的 Provider 模块化架构、**Universal Tag Database (UTD)** 离线词库接入规范、三模式 `tagSearch` 标签搜索接口、通用并发搜索调度器以及独立可读代码插件（`/plugin`）体系。

---

## 1. 架构总览

EH Web 采用 **内置核心 + 可读代码插件（`plugin.js`）+ 统一 UTD 词库与查询规划层** 的分层架构：

- **主程序内置（打包进 EXE）**：仅内置 `E-Hentai (eh)` 与 `ExHentai (ex)` 两个核心站点、原生 Rust SQLite UTD 词库引擎、统一查询规划与并发调度层、WRRF 融合排序以及纯 Rust `boa_engine` 线程池运行时；**不打包 `/plugin`**，也不含任何 NH / JM / HT 代码、图标或 `jcon.dll`。
- **扩展来源插件（位于顶层 `/plugin`，供云端拉取）**：
  - `Nhentai (nh)` 与 `Hitomi.la (ht)` 为 **100% 纯可读 JavaScript 代码插件（零 DLL）**，用户下载后可直接审查 `plugin.js` 全部源码。
  - `18comic (jm)` 为 **可读 `plugin.js` 代码插件 + 独立非开源协议库 `bin/windows-x64/jcon.dll`（ABI v2，线程安全、按请求隔离上下文）**。
- 用户在 **管理 → 插件 → 云端插件** 按需从 GitHub 下载至 `%LOCALAPPDATA%\Eh-web\plugin\<id>\`（可通过 `EH_PLUGIN_DIR` 覆盖），主程序每次启动时自动扫描、校验 SHA-256 并加载。

```text
eh-web/
├── backend/src/
│   ├── utd/
│   │   ├── mod.rs               # 原生 Rust SQLite UTD 离线查询、下载、校验与原子回滚
│   │   └── ts_characters.txt    # OpenCC 繁转简映射表（与 UTD fold() 完全一致）
│   ├── models/mod.rs            # 统一数据模型
│   ├── providers/
│   │   ├── mod.rs               # 内置注册入口（仅注册 eh / ex）
│   │   ├── traits.rs            # Provider Trait 与上下文
│   │   ├── capabilities.rs      # 结构化能力声明 + TagSearchCapabilities 预编译校验
│   │   ├── registry.rs          # 线程安全 RwLock ProviderManager
│   │   └── eh/                  # 内置 E-Hentai / ExHentai（declared: specified/eh）
│   ├── plugins/
│   │   ├── mod.rs               # PluginManager：启动扫描、GitHub 拉取、SHA-256 校验、热安装/热卸载
│   │   ├── js_runtime.rs        # 多线程 boa_engine JS 插件工作池（3 Worker）+ 异步 eh.httpBatch
│   │   ├── jcon.rs              # jcon.dll ABI v2（独立 JconContext）与 v1 兼容桥接
│   │   └── dynamic_provider.rs  # 将代码插件适配为标准 Provider Trait（加载时校验 tagSearch）
│   └── search/
│       ├── planner.rs           # 统一查询规划器（specified / detailed / fuzzy）
│       ├── scheduler.rs         # 通用并发分支调度器（>=1s 错峰、限流、去重、429/403、分支融合）
│       ├── federated.rs         # 跨站联邦搜索（单站点分支融合后按单个 Provider 参与 WRRF）
│       ├── ranking.rs           # Weighted Reciprocal Rank Fusion (WRRF)
│       └── pagination.rs        # 独立与多分支游标编解码（mb:...）
├── docs/
│   ├── PROVIDER_SDK.md          # 本文档
│   └── tag-search.schema.json   # tagSearch 能力声明 JSON Schema
├── scripts/
│   └── update-plugin-index.ps1  # 校验 plugin.js 语法并同步 manifest.json / index.json 的 SHA-256 与体积
└── plugin/                      # 纯净的云端插件目录（不随主 EXE 打包）
    ├── index.json
    ├── nh/{manifest.json, plugin.js, assets/}
    ├── ht/{manifest.json, plugin.js, assets/}
    └── jm/{manifest.json, plugin.js, bin/windows-x64/jcon.dll, assets/}
```

---

## 2. UTD 统一词库接入（离线 Rust SQLite）

主程序通过 `rusqlite`（`bundled` 静态链接 SQLite，零 Python、零外部 DLL 依赖）直接查询本地 `utd.sqlite`。

### 2.1 数据来源与安全更新流程

- Release 源：`https://api.github.com/repos/AndyZhang32767/utd/releases/latest` 及 `.../releases/latest/download/{manifest.json, utd.sqlite}`
- 本地存放路径：`<EH_DATA_DIR>/utd.sqlite` 与 `<EH_DATA_DIR>/utd.manifest.json`
- 更新与回滚机制：
  1. 流式下载 `utd.sqlite.part` 并实时计算 SHA-256，与 `manifest.json` 的 `files["utd.sqlite"]` 严格比对；
  2. 对临时库执行只读 `PRAGMA integrity_check` 及核心表结构验证（`concept`、`alias`、`native`、`jm_term`、`jm_projection`）；
  3. 释放旧连接后将旧库备份为 `utd.sqlite.bak`，原子替换新库并立即重新打开验证；
  4. 任一步骤失败则自动从 `.bak` 回滚，不中断现有离线词库服务。
- 配置兼容：默认 `tagSource` 为 `"utd"`，同时保留旧版 `"ehpanda"` 与 `"ehtag"` 词库配置并可在管理界面一键切换或迁移。

### 2.2 UTD 五表使用规范

| 表名 | 职责 |
|---|---|
| `concept` | 规范概念 ID（如 `female:big breasts`）、命名空间与 `en` / `cn` / `tw` 译名 |
| `alias` | 多语言（简中/繁中/英文/日文）别名及 `folded` 繁转简索引 |
| `native` | 各站点（`eh`/`nh`/`ht`/`jm`）原生映射及映射依据 `kind`（`source` / `reviewed` / `projected` / `translation` / `candidate`） |
| `jm_term` | JM 原生词条、译名及来源列表，在 `fuzzy` 模式中优先提取 |
| `jm_projection` | 多语言（含日文作者名 `ja`）概念投影，用于按命名空间偏好补充模糊搜索词条 |

### 2.3 管理与调试接口

- `GET /api/tags/utd/status`：返回本地 UTD 版本、更新时间、概念数、JM 词条数、文件体积与 SHA-256
- `GET /api/tags/utd/check`：检测 GitHub 最新 UTD Release 版本并报告是否可更新
- `GET /api/tags/utd/resolve?q=<query>&source=<site>&target=<site>`：调试多语言标签解析与映射依据
- `GET /api/tags/utd/plan?provider=<id>&q=<query>`：调试指定 Provider 的 `ProviderQueryPlan` 规划结果

---

## 3. 插件 SDK 标签搜索接口 (`tagSearch`)

完整 JSON Schema 见 [tag-search.schema.json](tag-search.schema.json)。

所有内置 Provider 与外部插件均在 `capabilities.search.tagSearch` 声明自己的标签搜索模式，统一搜索层（`backend/src/search/planner.rs`）自动完成 UTD 解析、查询规划、运算符校验与分支调度。旧版插件若未声明 `tagSearch`，主程序自动按 `syntaxMode` 启用兼容回退（`legacyCompat: true`），不会静默失效。

### 3.1 现有站点配置

| Provider | 搜索类型 (`type`) | UTD 来源 (`source`) | 说明 |
|---|---|---|---|
| `eh` | `specified` | `eh` | 原生支持 AND / OR (`~`) / Exclude (`-`) / 精确匹配 (`$`) |
| `ex` | `specified` | `eh` | 独立身份与权限，复用 EH 标签体系 |
| `nh` | `specified` | `nh` | 保留 UTD 一对多映射；原生无 OR 时由调度器拆分支并发 |
| `ht` | `specified` | `ht` | 使用 UTD `ht` 原生命名空间（如 `series` / `female`） |
| `jm` | `fuzzy` | 无需声明 | 优先使用 UTD 绑定 JM 词条，再按命名空间语言偏好补充并去重 |

---

## 4. 三种搜索模式完整插件示例

### 4.1 模式一：`specified`（UTD 已收录站点，如 NH / HT）

```js
globalThis.plugin = {
  manifest() {
    return {
      id: "example-specified",
      tagTranslationMode: "nh",
      tokenBoundToGid: true,
      metadata: {
        id: "example-specified",
        name: "Example Specified",
        shortName: "EXS",
        version: "2.0.0",
        accentColor: "#ed2553"
      },
      capabilities: {
        search: {
          keyword: true,
          tags: true,
          multiTag: true,
          excludeTags: true,
          orTags: false,
          syntaxMode: "nh",
          tagSearch: {
            type: "specified",
            source: "nh",
            fallbackPolicy: "keep_original",
            operators: {
              and: true,
              or: false,
              exclude: true,
              exact: false,
              excludePrefix: "-",
              maxBranches: 4,
              maxTermsPerConcept: 4
            }
          }
        }
      }
    };
  },
  invoke(req) {
    if (req.method === "search") {
      // req.params.query 已由主程序查询规划器转换为原生 NH 语法
      const res = JSON.parse(eh.http(JSON.stringify({
        url: "https://example.org/api/search?q=" + eh.urlEncode(req.params.query || "")
      })));
      return { galleries: JSON.parse(res.text).items || [], cursor: { next: null } };
    }
    throw new Error("unsupported method: " + req.method);
  }
};
```

### 4.2 模式二：`detailed`（UTD 未收录但支持规范标签语法的新站点）

插件在加载时由 Rust 宿主预编译并校验全部 `rules` 正则表达式；非法正则会直接拒绝加载并给出明确报错，未覆盖命名空间会在查询规划中明确写入 `limitations`。

```js
globalThis.plugin = {
  manifest() {
    return {
      id: "example-detailed",
      tagTranslationMode: "eh",
      tokenBoundToGid: false,
      metadata: {
        id: "example-detailed",
        name: "Example Detailed",
        shortName: "EXD",
        version: "2.0.0",
        accentColor: "#3b82f6"
      },
      capabilities: {
        search: {
          keyword: true,
          tags: true,
          multiTag: true,
          excludeTags: true,
          orTags: true,
          syntaxMode: "eh",
          tagSearch: {
            type: "detailed",
            source: "eh",
            fallbackPolicy: "keep_original",
            operators: {
              and: true,
              or: true,
              exclude: true,
              exact: false,
              orPrefix: "~",
              excludePrefix: "-",
              maxBranches: 4,
              maxTermsPerConcept: 4
            },
            rules: [
              { namespace: "artist", pattern: "^artist:(.+)$", replacement: "author:$1", quoteSpaces: true },
              { namespace: "parody", pattern: "^parody:(.+)$", replacement: "series:$1", quoteSpaces: true },
              { namespace: "character", pattern: "^character:(.+)$", replacement: "character:$1", quoteSpaces: true },
              { namespace: "female", pattern: "^female:(.+)$", replacement: "tag:$1", quoteSpaces: true },
              { namespace: "male", pattern: "^male:(.+)$", replacement: "tag:$1", quoteSpaces: true },
              { namespace: "reclass", exclude: true }
            ]
          }
        }
      }
    };
  },
  invoke(req) {
    if (req.method === "search") {
      // 例如用户输入 `海賊王 -巨乳 ~artist:朝凪`
      // 规划器会自动转换为 `series:"one piece" -tag:"big breasts" ~author:asanagi`
      const res = JSON.parse(eh.http(JSON.stringify({
        url: "https://site.example/search?q=" + eh.urlEncode(req.params.query || "")
      })));
      return { galleries: JSON.parse(res.text).results || [], cursor: { next: null } };
    }
    throw new Error("unsupported method: " + req.method);
  }
};
```

### 4.3 模式三：`fuzzy`（无成熟命名空间体系、以关键词检索为主的站点，如 JM）

默认语言选择策略：`female` / `male` / `other` 优先简体中文；`artist` 优先日语名称；`character` / `parody` 优先简体及繁體中文。若 UTD 存在已绑定的站点原生词条，自动排在最前并去重。

```js
globalThis.plugin = {
  manifest() {
    return {
      id: "example-fuzzy",
      tagTranslationMode: "jm",
      tokenBoundToGid: true,
      metadata: {
        id: "example-fuzzy",
        name: "Example Fuzzy",
        shortName: "EXF",
        version: "2.0.0",
        accentColor: "#f59e0b"
      },
      capabilities: {
        search: {
          keyword: true,
          tags: true,
          multiTag: true,
          excludeTags: true,
          orTags: false,
          syntaxMode: "jm",
          tagSearch: {
            type: "fuzzy",
            operators: {
              and: true,
              or: false,
              exclude: true,
              exact: false,
              andPrefix: "+",
              excludePrefix: "-",
              maxBranches: 4,
              maxTermsPerConcept: 4
            },
            languagePreferences: {
              artist: ["ja", "zh-CN"],
              character: ["zh-CN", "zh-TW"],
              parody: ["zh-CN", "zh-TW"]
            },
            concurrency: {
              maxConcurrency: 3,
              minIntervalMs: 1000,
              timeoutMs: 20000
            }
          }
        }
      }
    };
  },
  invoke(req) {
    if (req.method === "search") {
      // 主程序已为每个同义词生成独立 SearchBranch 并按 >=1s 间隔并发调用 invoke("search")
      // 插件只需执行单次本站原生搜索，无需自行实现限速、去重或分页融合
      const res = JSON.parse(eh.http(JSON.stringify({
        url: "https://fuzzy.example/api/search?q=" + eh.urlEncode(req.params.query || "") + "&page=" + (req.params.page || 1)
      })));
      return { galleries: JSON.parse(res.text).list || [], cursor: { next: "2" } };
    }
    throw new Error("unsupported method: " + req.method);
  }
};
```

---

## 5. 通用并发搜索调度器与 WRRF 公平性

`backend/src/search/scheduler.rs` 统一调度由 `specified`、`detailed`、`fuzzy` 产生的多分支搜索：

- **错峰启动**：首个分支立即启动；后续分支启动间隔严格不小于 **1 秒**，且**不等待**前一个分支完成。
- **并发与限流**：单 Provider 默认最大并发数为 **3**（可配置），同 Provider 所有查询共享速率限制器，不同 Provider 互不阻塞。
- **查询去重与 Singleflight**：完全相同的 `(provider, query, cursor)` 请求自动复用在途请求并支持短时结果缓存。
- **异常处理**：
  - `HTTP 429`：解析 `Retry-After` 响应头（或退避时间）后重试；
  - `HTTP 403`：立即取消同次搜索的剩余待发分支，绝不通过切换节点规避访问限制；
  - 外部取消与超时：通过 `watch::Receiver<bool>` 立即中止排队任务。
- **站内去重与多分支分页**：按 `(provider_id, gid)` 去重并合并 `matchedTerms`（展示命中了哪些词条，不重复展示作品）；每个 `SearchBranch` 独立维护游标，编码为 `mb:<base64url>`。
- **WRRF 跨站公平排序**：同一 Provider 的多个分支先在站内完成融合，再以**单个 Provider 身份**参与跨站 Weighted RRF，防止多译名分支人为放大该站点权重。

---

## 6. JS 运行时线程池与 `jcon.dll` ABI v2

### 6.1 多线程 `boa_engine` 工作池与 `eh.httpBatch`

- `backend/src/plugins/js_runtime.rs` 内置 **3 线程 `boa_engine` Worker Pool**（共享任务队列与只读 `Arc<JconLibrary>`），解决单线程 JS VM 导致的并发分支串行阻塞问题。
- 宿主提供 `eh.httpBatch(reqsJson, optsJson)`，支持 `maxConcurrency`、`minIntervalMs`、`abortOn403` 等并发参数，由 Rust Host 异步并发执行 HTTP 请求，JS 插件只负责解析响应。

### 6.2 `jcon.dll` ABI v2（仅用于 JM 协议处理）

`plugin/jm/bin/windows-x64/jcon.dll` 已从源码升级为 **ABI v2**（同时保持 v1 导出符号完全向后兼容）：

- 新增 `jcon_abi_version() -> 2` 与按调用方独立分配的 `JconContext`（`jcon_ctx_size` / `jcon_ctx_init` / `jcon_ctx_set_version` / `jcon_ctx_last_error` / `jcon_ctx_build_headers` / `jcon_ctx_decrypt_data` / `jcon_ctx_decrypt_domain_server` / `jcon_ctx_scramble_num` / `jcon_ctx_media_path`）。
- 零全局可变状态（无 `static mut`），每次调用在栈上拥有独立上下文与错误缓冲区，16 线程高并发压测零串扰、零内存泄漏。

---

## 7. 账号登录配置 UI 接口 (`capabilities.auth.ui`) 与分区自排序

### 7.1 `AuthUiSchema` 接口规范（含独立样式配置 `style`）

每个内置 Provider（`eh` / `ex`）和代码插件（`nh` / `ht` / `jm` 及第三方插件）均在 `capabilities.auth.ui` 声明自身的账号配置界面与样式规范，点击 **管理 → 站点 → 来源站点管理** 对应卡片上的 **「设置账号」** 按钮时由前端自动渲染，无需在主程序硬编码具体站点表单：

```json
{
  "auth": {
    "supported": true,
    "kind": "api_key",
    "accountGroup": "nh",
    "ui": {
      "title": "Nhentai 账号设置",
      "subtitle": "使用 nHentai 官方 API Key 登录，可同步收藏夹并提升搜索限频。",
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
        "statusEndpoint": "/admin/nh/status",
        "loggedOutHint": "未登录 Nhentai 账号",
        "statusTargets": [{ "value": "self", "label": "Nhentai" }]
      },
      "actions": [
        { "id": "check", "label": "检测站点", "method": "GET", "endpoint": "/admin/nh/status", "behavior": "status" },
        { "id": "logout", "label": "退出账号", "method": "POST", "endpoint": "/admin/nh/logout", "danger": true, "requireLoggedIn": true, "behavior": "logout" }
      ],
      "loginMethods": [
        {
          "id": "api_key",
          "label": "API Key 登录",
          "endpoint": "/providers/nh/admin/login",
          "method": "POST",
          "submitLabel": "登录 Nhentai",
          "fields": [{ "name": "apiKey", "label": "API Key", "inputType": "password", "required": true }]
        }
      ],
      "extraSections": []
    }
  }
}
```

- `style` 字段独立控制弹窗样式与布局：
  - `layout`：`"tabs"`（多登录方式标签页，如 EH 密码/Cookie + 桌面 Web 登录）| `"stacked"`（纵向表单，如 NH/JM）| `"card"`（无登录信息卡，如 Hitomi）。
  - `dialogWidth`：`"sm"`（440px）| `"md"`（560px）| `"lg"`（680px）。
  - `accentColor`：品牌强调色（作用于 `--auth-accent` 图标底色、状态卡左侧色条与徽章）。
  - `badgeStyle`：`"tonal"` | `"outlined"` | `"filled"`。
  - `showStatusCard`：是否展示顶部实时状态卡片；`customClass`：可选自定义样式钩子。
- 统一管理接口：`GET/POST /api/providers/:id/admin/:action` 直接路由至对应 Provider 的 `admin_action`（POST 自动附带最新 `settings`），同时完全兼容既有 `/api/admin/{nh,jm}/*` 路由。

### 7.2 展示分区自排序接口

- `POST /api/providers/order`（管理员）：接受 `{ "order": ["ex", "ht", "jm", "nh", "eh"] }`，持久化至 `config.json` 的 `providers.order`，并在 `GET /api/providers` 与 `GET /api/preferences` 中按此顺序返回。
- 前端支持在 **来源站点管理卡片** 及 **主页右上角 `.site-switch`** 直接拖拽排序；`.site-switch` 左右两端半药丸圆角动态绑定在首个/末个**可见**按钮（`.is-first` / `.is-last`），不绑定任何特定站点 ID。

---

## 8. 插件分发、测试与构建流程

- **正式版 (`stable`)**：`https://raw.githubusercontent.com/AndyZhang32767/eh-web/main/plugin`
- **Beta (`beta`)**：`https://raw.githubusercontent.com/AndyZhang32767/eh-web/dev-v2/plugin`
- **本地安装位置**：`%LOCALAPPDATA%\Eh-web\plugin\<id>\`

```powershell
# 1. 重建 JM 协议库 jcon.dll（仅需在修改私有 jm/ 源码时执行）
powershell -ExecutionPolicy Bypass -File jm/build.ps1

# 2. 校验插件 JS 语法并同步 plugin/*/manifest.json 与 plugin/index.json 的 SHA-256 及文件大小
powershell -ExecutionPolicy Bypass -File scripts/update-plugin-index.ps1

# 3. 运行全部 Rust 单元测试与 UTD/搜索/调度/DLL 集成测试
cargo test --offline --manifest-path backend/Cargo.toml

# 4. 打包纯净 Windows x64 单文件 EXE（不含 /plugin 与 jcon.dll）
powershell -ExecutionPolicy Bypass -File desktop/package.ps1
```
