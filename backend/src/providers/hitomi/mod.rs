//! Hitomi.la (`ht`) Provider.

pub(crate) mod client;

use crate::models::{
    Category, Gallery, GallerySummary, HealthStatus, ImageFetchSpec, Page, ParsedLink,
    ProviderCapabilities, ProviderConfig, ProviderError, ProviderHealth, ProviderMetadata,
    ProviderNavLabels, ProviderNetworkConfig, ProviderTheme, SearchQuery, SearchResult,
};
use crate::providers::capabilities::{
    AuthCapabilities, CatalogCapabilities, CommunityCapabilities, DownloadCapabilities,
    FavoritesCapabilities, LinkParserCapabilities, NetworkCapabilities, ReaderCapabilities,
    SearchCapabilities, SelectOption, SubscriptionCapabilities,
};
use crate::providers::traits::{BoxFuture, Provider, ProviderContext};
use crate::{Query, Result, cached_regex};
use serde_json::{Value, json};
use std::time::Instant;
use url::Url;

pub struct HitomiProvider;

impl HitomiProvider {
    fn categories() -> Vec<Category> {
        [
            ("doujinshi", "Doujinshi"),
            ("manga", "Manga"),
            ("artistcg", "Artist CG"),
            ("gamecg", "Game CG"),
            ("imageset", "Image Set"),
            ("anime", "Anime"),
        ]
        .into_iter()
        .map(|(id, label)| Category {
            id: id.into(),
            label: label.into(),
            css_class: Some(format!("c-{id}")),
        })
        .collect()
    }
}

impl Provider for HitomiProvider {
    fn id(&self) -> &'static str {
        "ht"
    }

    fn metadata(&self) -> ProviderMetadata {
        ProviderMetadata {
            id: "ht".into(),
            short_name: "HT".into(),
            name: "Hitomi.la".into(),
            icon: "hitomi-icon.png".into(),
            favicon: "hitomi-icon.png".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            homepage: "https://hitomi.la".into(),
            theme: ProviderTheme {
                default_theme: "modern-dark".into(),
                accent_color: "#f2994a".into(),
                surface_tint: None,
                classic_theme: None,
            },
            nav: ProviderNavLabels {
                home: "Recent".into(),
                popular: "热门".into(),
                watched: "".into(),
                favorites: "收藏".into(),
                watched_href: "".into(),
            },
            search_bucket: "ht".into(),
            search_placeholder: "标题或中文标签".into(),
        }
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            catalog: CatalogCapabilities {
                home: true,
                popular: true,
                watched: false,
                random: false,
                related: false,
                categories: Self::categories(),
                category_param: Some("types".into()),
                single_category: false,
                category_label: Some("分类 (Type)".into()),
                sub_toolbars: false,
            },
            search: SearchCapabilities {
                keyword: true,
                tags: true,
                multi_tag: true,
                exclude_tags: true,
                or_tags: true,
                tag_suggest: true,
                tag_mapping: true,
                syntax_mode: "eh".into(),
                languages: vec![
                    SelectOption::new("all", "全部语言"),
                    SelectOption::new("chinese", "中文"),
                    SelectOption::new("japanese", "日语"),
                    SelectOption::new("english", "英语"),
                    SelectOption::new("korean", "韩语"),
                ],
                language_param: Some("lang".into()),
                language_ui: Some("select".into()),
                language_label: Some("语言".into()),
                sorts: vec![
                    SelectOption::new("date", "最新上传 (Recent)"),
                    SelectOption::new("date-published", "按发布时间"),
                    SelectOption::new("popular-today", "今日热门"),
                    SelectOption::new("popular-week", "本周热门"),
                    SelectOption::new("popular-month", "本月热门"),
                    SelectOption::new("popular-year", "今年热门"),
                ],
                split_popular_sort: false,
                popular_ranges: Vec::new(),
                min_rating: false,
                page_range: true,
                extra_flags: Vec::new(),
                filters_on_popular: true,
                total_count: true,
                native_ranking: true,
                cursor_pagination: true,
                hint: Some("支持多标签交集（空格分隔）、OR（~标签 或 OR）、排除（-标签）、中文标签联想及标题关键词搜索。".into()),
                search_guide: true,
                panel_title: Some("分类与进阶搜索".into()),
            },
            auth: AuthCapabilities {
                supported: false,
                required: false,
                kind: "none".into(),
                account_group: None,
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
                cloud_sync: false,
                categories: false,
                local_only: true,
            },
            subscription: SubscriptionCapabilities {
                supported: false,
                authors: false,
                tags: false,
                admin_only: false,
            },
            community: CommunityCapabilities {
                comments: false,
                comments_endpoint: false,
                rating: false,
                likes: false,
            },
            download: DownloadCapabilities {
                supported: true,
                multi_chapter: false,
                token_is_chapter_or_gid: true,
            },
            link_parser: LinkParserCapabilities {
                supported: true,
                hosts: vec!["hitomi.la".into()],
            },
        }
    }

    fn default_config(&self) -> ProviderConfig {
        ProviderConfig {
            enabled: true,
            search_weight: 1.0,
            network: ProviderNetworkConfig::default(),
            defaults: json!({}),
        }
    }

    fn health<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, ProviderHealth> {
        Box::pin(async move {
            let start = Instant::now();
            let result = client::health_probe(&ctx.app).await;
            let latency_ms = start.elapsed().as_millis() as u64;
            match result {
                Ok(msg) => ProviderHealth {
                    provider_id: "ht".into(),
                    status: HealthStatus::Healthy,
                    ok: true,
                    authenticated: None,
                    latency_ms: Some(latency_ms),
                    message: msg,
                    error: None,
                    details: Default::default(),
                },
                Err(err) => ProviderHealth {
                    provider_id: "ht".into(),
                    status: HealthStatus::Offline,
                    ok: false,
                    authenticated: None,
                    latency_ms: Some(latency_ms),
                    message: err.1.clone(),
                    error: Some(ProviderError::from_http_error("ht", &err)),
                    details: Default::default(),
                },
            }
        })
    }

    fn valid_gallery(&self, gid: &str, token: &str) -> bool {
        client::valid_gallery(gid, token)
    }

    fn token_bound_to_gid(&self) -> bool {
        true
    }

    fn parse_link(&self, input: &str) -> Option<ParsedLink> {
        let candidate = if input.starts_with("http://") || input.starts_with("https://") {
            input.to_owned()
        } else {
            format!("https://{input}")
        };
        let u = Url::parse(&candidate).ok()?;
        let host = u.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
        if host != "hitomi.la" {
            return None;
        }
        let re = cached_regex(r"(?i)(?:^/(?:galleries|reader)/|-)([1-9]\d{0,9})\.html$");
        let caps = re.captures(u.path())?;
        Some(ParsedLink {
            provider_id: "ht".into(),
            gid: caps[1].to_owned(),
            token: None,
            is_chapter: false,
        })
    }

    fn matches_image_host(&self, _ctx: &ProviderContext, host: &str) -> bool {
        client::allowed_image_host(host)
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
            Ok(SearchResult::from_legacy_value("ht", value))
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
            Ok(GallerySummary::from_legacy_value("ht", 0, value))
        })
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
            Ok(Gallery::from_legacy_value("ht", gid, token, data))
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
            Ok(Page::from_legacy_value("ht", 0, data))
        })
    }

    fn comments<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        _page: u64,
    ) -> BoxFuture<'a, Result<Value>> {
        let valid = client::valid_gallery(gid, token);
        Box::pin(async move {
            if !valid {
                return Err(crate::error(400, "Invalid gallery"));
            }
            Ok(json!({"comments": [], "more": false}))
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
