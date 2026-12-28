# EH Web Provider SDK 开发指南

本文档说明 EH Web 的 Provider 模块化架构、统一数据模型、能力声明规范以及新增来源站点的完整步骤。

## 1. 架构总览

```text
backend/src/
├── models/mod.rs            # 统一数据模型 (ProviderMetadata, ProviderCapabilities, SearchQuery/Result, Gallery, Page, ...)
├── providers/
│   ├── mod.rs               # 静态注册入口 build_default_registry()
│   ├── traits.rs            # Provider Trait、BoxFuture、ProviderContext
│   ├── capabilities.rs      # 结构化能力声明 (Catalog/Search/Auth/Network/Reader/Favorites/Community/Download/LinkParser)
│   ├── registry.rs          # ProviderManager：注册、启停、权重、权限、健康检测、链接识别、图片代理头、统一调度
│   ├── eh/                  # E-Hentai (eh) & ExHentai (ex) — 共享协议层，独立站点身份/主题/权限/健康状态
│   ├── nh/                  # Nhentai (nh)
│   ├── jm/                  # 18comic / JMComic (jm)
│   └── hitomi/              # Hitomi.la (ht)
└── search/
    ├── mod.rs               # 统一搜索层入口
    ├── query.rs             # 查询标准化与跨站点标签映射适配
    ├── pagination.rs        # 多站点独立游标 FederatedCursor
    ├── ranking.rs           # 中心化搜索权重、WRRF (Weighted Reciprocal Rank Fusion) 与标题去重
    └── federated.rs         # 并发联邦搜索、局部超时与错误隔离
```

### 主程序与 Provider 的职责边界

- **主程序统一负责**：下载队列与本地文件校验、阅读历史与进度、本地资源库、图片/封面/路径缓存、用户账号与站点可见权限、双表登录会话、标签翻译词库与跨站映射、搜索权重与 WRRF 排序聚合、分享链接、SSL/远程访问、界面与三语国际化。
- **Provider 仅负责**：目标站点的协议解析、数据模型转换、能力声明、品牌元信息、连接健康探测、原站链接识别、图片域名白名单与请求头（Referer/UA）、以及可选的站点专属认证或后台保活任务。

## 2. 暴露的 Provider API

| 接口 | 方法 | 权限 | 说明 |
|---|---|---|---|
| `/api/providers` | `GET` | 已登录（`?all=1` 仅管理员含停用项） | 返回所有可见 Provider 的 `metadata`、`capabilities`、`enabled`、`searchWeight` |
| `/api/providers/health` | `GET` | 管理员 | 并发探测所有注册 Provider 的连接状态与延迟 |
| `/api/providers/:id/toggle` | `POST` | 管理员 | 启用或停用指定 Provider（至少保留 1 个启用） |
| `/api/providers/weights` | `POST` | 管理员 | 设置各 Provider 在统一搜索中的权重（`0.0` – `10.0`） |
| `/api/providers/parse-link` | `POST` | 已登录 | 调用各 Provider 的 `parse_link` 识别原站链接或作品 ID |
| `/api/search/federated` | `GET` | 已登录 | 预留的并发多站点联邦搜索接口（支持 `providers`、`q`、`cursor`、`timeoutMs`、`dedup`） |

前端通过 [public/providers.js](../public/providers.js) 在登录后自动拉取 `/api/providers`，动态驱动：
- 顶部站点切换器（PC 浏览器标签条 / 移动端 M3 按钮组）
- 品牌图标、站点名称、默认配色主题（`theme.js`）
- 导航栏入口与文案（首页/热门/订阅或随机/收藏）
- 搜索与进阶筛选面板（分类/类型、语言/地区、排序、评分、页数范围、额外选项、语法提示）
- 画廊详情功能入口（收藏夹弹窗 vs 一键收藏、评分、评论、章节、默认缩略图标签页）
- 管理页「来源站点管理」与普通用户可见分组权限选项

## 3. 新增来源站点示例

新增一个来源站点只需两步：编写实现 `Provider` Trait 的模块 + 在 `build_default_registry()` 中注册。

### 步骤 1：创建 `backend/src/providers/example/mod.rs`

```rust
use crate::models::{
    Category, Gallery, GallerySummary, HealthStatus, ImageFetchSpec, Page, ParsedLink,
    ProviderCapabilities, ProviderConfig, ProviderHealth, ProviderMetadata, ProviderNavLabels,
    ProviderTheme, SearchQuery, SearchResult,
};
use crate::providers::capabilities::*;
use crate::providers::traits::{BoxFuture, Provider, ProviderContext};
use crate::{Query, Result, cached_regex};
use serde_json::json;
use url::Url;

pub struct ExampleProvider;

impl Provider for ExampleProvider {
    fn id(&self) -> &'static str {
        "example"
    }

    fn metadata(&self) -> ProviderMetadata {
        ProviderMetadata {
            id: "example".into(),
            short_name: "EXM".into(),
            name: "Example Site".into(),
            icon: "app.ico".into(),
            favicon: "app.ico".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            homepage: "https://example.org".into(),
            theme: ProviderTheme {
                default_theme: "modern-dark".into(),
                accent_color: "#4a90e2".into(),
                surface_tint: None,
                classic_theme: None,
            },
            nav: ProviderNavLabels {
                home: "首页".into(),
                popular: "热门".into(),
                watched: "".into(),
                favorites: "收藏".into(),
                watched_href: "".into(),
            },
            search_bucket: "example".into(),
            search_placeholder: "标题或标签".into(),
        }
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            catalog: CatalogCapabilities {
                home: true,
                popular: true,
                categories: vec![Category {
                    id: "manga".into(),
                    label: "Manga".into(),
                    css_class: Some("c-manga".into()),
                }],
                category_param: Some("cats".into()),
                category_label: Some("分类".into()),
                ..Default::default()
            },
            search: SearchCapabilities {
                keyword: true,
                tags: true,
                multi_tag: true,
                exclude_tags: true,
                tag_suggest: true,
                tag_mapping: true,
                syntax_mode: "eh".into(),
                native_ranking: true,
                cursor_pagination: true,
                panel_title: Some("分类与筛选".into()),
                ..Default::default()
            },
            auth: AuthCapabilities {
                supported: false,
                kind: "none".into(),
                ..Default::default()
            },
            network: NetworkCapabilities {
                supports_proxy: true,
                default_timeout_secs: 30,
                max_retries: 2,
                ..Default::default()
            },
            favorites: FavoritesCapabilities {
                supported: true,
                local_only: true,
                ..Default::default()
            },
            download: DownloadCapabilities {
                supported: true,
                token_is_chapter_or_gid: true,
                ..Default::default()
            },
            link_parser: LinkParserCapabilities {
                supported: true,
                hosts: vec!["example.org".into()],
            },
            ..Default::default()
        }
    }

    fn health<'a>(&'a self, _ctx: &'a ProviderContext) -> BoxFuture<'a, ProviderHealth> {
        Box::pin(async {
            ProviderHealth {
                provider_id: "example".into(),
                status: HealthStatus::Healthy,
                ok: true,
                authenticated: None,
                latency_ms: Some(10),
                message: "连接正常".into(),
                error: None,
                details: Default::default(),
            }
        })
    }

    fn valid_gallery(&self, gid: &str, token: &str) -> bool {
        cached_regex(r"^[1-9]\d{0,9}$").is_match(gid) && (token.is_empty() || token == gid)
    }

    fn token_bound_to_gid(&self) -> bool {
        true
    }

    fn parse_link(&self, input: &str) -> Option<ParsedLink> {
        let u = Url::parse(input).ok()?;
        if u.host_str()? != "example.org" {
            return None;
        }
        let caps = cached_regex(r"^/g/([1-9]\d{0,9})").captures(u.path())?;
        Some(ParsedLink {
            provider_id: "example".into(),
            gid: caps[1].to_owned(),
            token: None,
            is_chapter: false,
        })
    }

    fn matches_image_host(&self, _ctx: &ProviderContext, host: &str) -> bool {
        host == "cdn.example.org"
    }

    fn image_fetch_spec(&self, _ctx: &ProviderContext, _url: &Url) -> ImageFetchSpec {
        ImageFetchSpec {
            referer: Some("https://example.org/".into()),
            ..Default::default()
        }
    }

    fn search<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _query: &'a SearchQuery,
    ) -> BoxFuture<'a, Result<SearchResult>> {
        Box::pin(async {
            Ok(SearchResult::from_legacy_value(
                "example",
                json!({ "galleries": [], "next": null, "prev": null }),
            ))
        })
    }

    fn preview<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        gid: &'a str,
        _query: &'a Query,
    ) -> BoxFuture<'a, Result<GallerySummary>> {
        let gid = gid.to_owned();
        Box::pin(async move {
            Ok(GallerySummary::from_legacy_value(
                "example",
                0,
                json!({ "gid": gid, "token": gid, "title": "Example" }),
            ))
        })
    }

    fn gallery<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        _page: u64,
    ) -> BoxFuture<'a, Result<Gallery>> {
        let (gid, token) = (gid.to_owned(), token.to_owned());
        Box::pin(async move {
            Ok(Gallery::from_legacy_value(
                "example",
                &gid,
                &token,
                json!({ "title": "Example", "pages": 0, "tags": [], "thumbs": [], "info": {} }),
            ))
        })
    }

    fn page<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _gid: &'a str,
        _token: &'a str,
        _page: &'a str,
        _query: &'a Query,
    ) -> BoxFuture<'a, Result<Page>> {
        Box::pin(async {
            Ok(Page::from_legacy_value(
                "example",
                0,
                json!({ "src": "https://cdn.example.org/1.webp" }),
            ))
        })
    }
}
```

### 步骤 2：在 `backend/src/providers/mod.rs` 注册

```rust
pub mod example;

pub fn build_default_registry() -> ProviderManager {
    let mut manager = ProviderManager::new();
    manager.register(eh::EhFamilyProvider::eh());
    manager.register(eh::EhFamilyProvider::ex());
    manager.register(nh::NhProvider);
    manager.register(jm::JmProvider);
    manager.register(hitomi::HitomiProvider);
    manager.register(example::ExampleProvider); // <-- 仅需注册即可接入全链路
    manager
}
```

注册完成后，无需修改下载器、阅读器、图片代理、历史记录、分享系统、用户权限逻辑或前端核心导航/筛选代码，新站点会自动获得完整的 UI 切换、筛选、阅读、下载、缓存、权限与搜索权重管理能力。

## 4. 兼容性说明

- `config.json` 完全向后兼容既有配置（`cookies`、`nh`、`jm`、`users`、`defaultSite`、`sessions`、`retainedSessions` 等字段保持不变），仅新增可选的 `providers.enabled` 与 `providers.weights` 对象。
- 所有既有 `/api/*` 路由和返回 JSON 结构保持 100% 兼容。
- 保持静态 Trait 注册与 Windows 单 EXE 打包流程不变（无 DLL/WASM 运行时依赖）。
