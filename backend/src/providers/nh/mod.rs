//! Nhentai (`nh`) Provider.

pub(crate) mod client;

use crate::models::{
    Gallery, GallerySummary, HealthStatus, ImageFetchSpec, Page, ParsedLink, ProviderCapabilities,
    ProviderConfig, ProviderHealth, ProviderMetadata, ProviderNavLabels, ProviderNetworkConfig,
    ProviderTheme, SearchQuery, SearchResult,
};
use crate::providers::capabilities::{
    AuthCapabilities, CatalogCapabilities, CommunityCapabilities, DownloadCapabilities,
    FavoritesCapabilities, LinkParserCapabilities, NetworkCapabilities, ReaderCapabilities,
    SearchCapabilities, SelectOption, SubscriptionCapabilities,
};
use crate::providers::eh::client::domain;
use crate::providers::traits::{BoxFuture, Provider, ProviderContext};
use crate::{Query, Result, cached_regex};
use serde_json::{Value, json};
use std::time::Instant;
use url::Url;

pub struct NhProvider;

impl Provider for NhProvider {
    fn id(&self) -> &'static str {
        "nh"
    }

    fn metadata(&self) -> ProviderMetadata {
        ProviderMetadata {
            id: "nh".into(),
            short_name: "NH".into(),
            name: "Nhentai".into(),
            icon: "nh.svg".into(),
            favicon: "nh-favicon.png".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            homepage: "https://nhentai.net".into(),
            theme: ProviderTheme {
                default_theme: "nh-classic".into(),
                accent_color: "#ed2553".into(),
                surface_tint: Some("#1f1f1f".into()),
                classic_theme: Some("nh-classic".into()),
            },
            nav: ProviderNavLabels {
                home: "首页".into(),
                popular: "热门".into(),
                watched: "随机".into(),
                favorites: "收藏".into(),
                watched_href: "#/random".into(),
            },
            search_bucket: "nh".into(),
            search_placeholder: "标题或中文标签".into(),
        }
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            catalog: CatalogCapabilities {
                home: true,
                popular: true,
                watched: false,
                random: true,
                related: false,
                categories: Vec::new(),
                category_param: None,
                single_category: false,
                category_label: None,
                sub_toolbars: false,
            },
            search: SearchCapabilities {
                keyword: true,
                tags: true,
                multi_tag: true,
                exclude_tags: true,
                or_tags: false,
                tag_suggest: true,
                tag_mapping: true,
                syntax_mode: "eh".into(),
                languages: vec![
                    SelectOption::with_class("cn", "中文", "country-chip l-cn"),
                    SelectOption::with_class("jp", "日本", "country-chip l-jp"),
                    SelectOption::with_class("us", "英语", "country-chip l-us"),
                ],
                language_param: Some("countries".into()),
                language_ui: Some("chips".into()),
                language_label: Some("指定国家/地区".into()),
                sorts: vec![
                    SelectOption::new("date", "最新上传"),
                    SelectOption::new("popular", "按热门排序"),
                ],
                split_popular_sort: true,
                popular_ranges: vec![
                    SelectOption::new("popular", "全部时间"),
                    SelectOption::new("popular-today", "今日"),
                    SelectOption::new("popular-week", "本周"),
                    SelectOption::new("popular-month", "本月"),
                ],
                min_rating: false,
                page_range: false,
                extra_flags: Vec::new(),
                filters_on_popular: false,
                total_count: true,
                native_ranking: true,
                cursor_pagination: true,
                hint: None,
                search_guide: true,
                panel_title: Some("国家/地区与排序".into()),
            },
            auth: AuthCapabilities {
                supported: true,
                required: false,
                kind: "api_key".into(),
                account_group: Some("nh".into()),
                supports_web_login: false,
                supports_cookie_import: false,
                supports_refresh: false,
            },
            network: NetworkCapabilities {
                supports_proxy: true,
                supports_nodes: false,
                default_timeout_secs: 30,
                max_retries: 2,
                rate_limit_per_sec: None,
            },
            reader: ReaderCapabilities {
                chapters: false,
                resolutions: false,
                reload_token: false,
                descrambled_images: false,
            },
            favorites: FavoritesCapabilities {
                supported: true,
                cloud_sync: true,
                categories: false,
                local_only: false,
            },
            subscription: SubscriptionCapabilities {
                supported: false,
                authors: false,
                tags: false,
                admin_only: false,
            },
            community: CommunityCapabilities {
                comments: true,
                comments_endpoint: true,
                rating: false,
                likes: false,
            },
            download: DownloadCapabilities {
                supported: true,
                multi_chapter: false,
                token_is_chapter_or_gid: false,
            },
            link_parser: LinkParserCapabilities {
                supported: true,
                hosts: vec!["nhentai.net".into()],
            },
        }
    }

    fn default_config(&self) -> ProviderConfig {
        ProviderConfig {
            enabled: true,
            search_weight: 1.0,
            network: ProviderNetworkConfig::default(),
            defaults: json!({"apiKey": "", "username": "", "userId": null}),
        }
    }

    fn health<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, ProviderHealth> {
        Box::pin(async move {
            let start = Instant::now();
            let raw = client::status(&ctx.app).await;
            let latency_ms = start.elapsed().as_millis() as u64;
            let ok = raw["ok"].as_bool().unwrap_or(false);
            let logged_in = raw["loggedIn"].as_bool().unwrap_or(false);
            let msg = raw["message"]
                .as_str()
                .unwrap_or(if ok { "连接正常" } else { "无法访问" })
                .to_owned();
            let status = if ok {
                HealthStatus::Healthy
            } else {
                HealthStatus::Offline
            };
            let mut details = serde_json::Map::new();
            details.insert("loggedIn".into(), json!(logged_in));
            if let Some(u) = raw["username"].as_str().filter(|s| !s.is_empty()) {
                details.insert("username".into(), json!(u));
            }
            ProviderHealth {
                provider_id: "nh".into(),
                status,
                ok,
                authenticated: Some(logged_in),
                latency_ms: Some(latency_ms),
                message: msg,
                error: None,
                details,
            }
        })
    }

    fn auth_status<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, Value> {
        Box::pin(async move { client::status(&ctx.app).await })
    }

    fn valid_gallery(&self, gid: &str, token: &str) -> bool {
        client::valid_gallery(gid, token)
    }

    fn parse_link(&self, input: &str) -> Option<ParsedLink> {
        let candidate = if input.starts_with("http://") || input.starts_with("https://") {
            input.to_owned()
        } else {
            format!("https://{input}")
        };
        let u = Url::parse(&candidate).ok()?;
        let host = u.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
        if host != "nhentai.net" {
            return None;
        }
        let re = cached_regex(r"^/g/([1-9]\d{0,9})(?:/|$)");
        let caps = re.captures(u.path())?;
        Some(ParsedLink {
            provider_id: "nh".into(),
            gid: caps[1].to_owned(),
            token: None,
            is_chapter: false,
        })
    }

    fn matches_image_host(&self, _ctx: &ProviderContext, host: &str) -> bool {
        domain(host, "nhentai.net")
    }

    fn image_fetch_spec(&self, _ctx: &ProviderContext, _url: &Url) -> ImageFetchSpec {
        ImageFetchSpec {
            referer: Some(client::REFERER.into()),
            ..Default::default()
        }
    }

    fn search<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        query: &'a SearchQuery,
    ) -> BoxFuture<'a, Result<SearchResult>> {
        let raw = query.raw.clone();
        Box::pin(async move {
            let value = client::list(&ctx.app, raw).await?;
            Ok(SearchResult::from_legacy_value("nh", value))
        })
    }

    fn preview<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        _query: &'a Query,
    ) -> BoxFuture<'a, Result<GallerySummary>> {
        let gid_owned = gid.to_owned();
        Box::pin(async move {
            let value = client::preview(&ctx.app, &gid_owned).await?;
            Ok(GallerySummary::from_legacy_value("nh", 0, value))
        })
    }

    fn random<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move { client::random(&ctx.app).await })
    }

    fn gallery<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        _page: u64,
    ) -> BoxFuture<'a, Result<Gallery>> {
        Box::pin(async move {
            let data = client::gallery(&ctx.app, gid, token).await?;
            Ok(Gallery::from_legacy_value("nh", gid, token, data))
        })
    }

    fn page<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        page: &'a str,
        _query: &'a Query,
    ) -> BoxFuture<'a, Result<Page>> {
        Box::pin(async move {
            let data = client::page(&ctx.app, gid, token, page).await?;
            Ok(Page::from_legacy_value("nh", 0, data))
        })
    }

    fn comments<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        page: u64,
    ) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move {
            if !client::valid_gallery(gid, token) {
                return Err(crate::error(400, "Invalid gallery"));
            }
            client::comments(&ctx.app, gid, page).await
        })
    }

    fn favorite<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        body: Option<&'a Value>,
    ) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move { client::favorite(&ctx.app, gid, token, body).await })
    }
}
