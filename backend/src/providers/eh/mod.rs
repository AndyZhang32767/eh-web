//! E-Hentai (`eh`) & ExHentai (`ex`) Providers.
//!
//! Both providers share the underlying HTML/API protocol in `client.rs` and `parser.rs`,
//! while retaining completely independent site IDs, metadata, brand themes, auth/health
//! checks, permissions, and search states.

pub(crate) mod client;
pub(crate) mod parser;

use crate::models::{
    Category, Gallery, GallerySummary, HealthStatus, ImageFetchSpec, Page, ParsedLink,
    ProviderCapabilities, ProviderConfig, ProviderHealth, ProviderMetadata, ProviderNavLabels,
    ProviderNetworkConfig, ProviderTheme, SearchQuery, SearchResult,
};
use crate::providers::capabilities::{
    AuthCapabilities, CatalogCapabilities, CommunityCapabilities, DownloadCapabilities,
    FavoritesCapabilities, LinkParserCapabilities, NetworkCapabilities, ReaderCapabilities,
    SearchCapabilities, SelectOption, SubscriptionCapabilities, TagOperatorSupport,
    TagSearchCapabilities,
};
use crate::providers::traits::{BoxFuture, Provider, ProviderContext};
use crate::{Query, Result, cached_regex, q, tags, width};
use serde_json::{Value, json};
use std::time::Instant;
use url::Url;

pub struct EhFamilyProvider {
    ex: bool,
}

impl EhFamilyProvider {
    pub fn eh() -> Self {
        Self { ex: false }
    }

    pub fn ex() -> Self {
        Self { ex: true }
    }

    fn site_id(&self) -> &'static str {
        if self.ex { "ex" } else { "eh" }
    }

    fn categories() -> Vec<Category> {
        [
            ("doujinshi", "Doujinshi"),
            ("manga", "Manga"),
            ("artistcg", "Artist CG"),
            ("gamecg", "Game CG"),
            ("western", "Western"),
            ("nonh", "Non-H"),
            ("imageset", "Image Set"),
            ("cosplay", "Cosplay"),
            ("asianporn", "Asian Porn"),
            ("misc", "Misc"),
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

impl Provider for EhFamilyProvider {
    fn id(&self) -> &'static str {
        self.site_id()
    }

    fn metadata(&self) -> ProviderMetadata {
        if self.ex {
            ProviderMetadata {
                id: "ex".into(),
                short_name: "EX".into(),
                name: "ExHentai".into(),
                icon: "app.ico".into(),
                favicon: "eh-favicon.ico".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                homepage: "https://exhentai.org".into(),
                theme: ProviderTheme {
                    default_theme: "ex-classic".into(),
                    accent_color: "#9090b8".into(),
                    surface_tint: Some("#34353b".into()),
                    classic_theme: Some("ex-classic".into()),
                },
                nav: ProviderNavLabels {
                    home: "首页".into(),
                    popular: "热门".into(),
                    watched: "订阅".into(),
                    favorites: "收藏".into(),
                    watched_href: "#/list?type=watched".into(),
                },
                search_bucket: "eh".into(),
                search_placeholder: "标题或中文标签".into(),
            }
        } else {
            ProviderMetadata {
                id: "eh".into(),
                short_name: "EH".into(),
                name: "E-Hentai".into(),
                icon: "app.ico".into(),
                favicon: "eh-favicon.ico".into(),
                version: env!("CARGO_PKG_VERSION").into(),
                homepage: "https://e-hentai.org".into(),
                theme: ProviderTheme {
                    default_theme: "eh-classic".into(),
                    accent_color: "#8c3b3b".into(),
                    surface_tint: Some("#e2e0d2".into()),
                    classic_theme: Some("eh-classic".into()),
                },
                nav: ProviderNavLabels {
                    home: "首页".into(),
                    popular: "热门".into(),
                    watched: "订阅".into(),
                    favorites: "收藏".into(),
                    watched_href: "#/list?type=watched".into(),
                },
                search_bucket: "eh".into(),
                search_placeholder: "标题或中文标签".into(),
            }
        }
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            catalog: CatalogCapabilities {
                home: true,
                popular: true,
                watched: true,
                random: false,
                related: false,
                categories: Self::categories(),
                category_param: Some("cats".into()),
                single_category: false,
                category_label: Some("画廊分类".into()),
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
                languages: Vec::new(),
                language_param: None,
                language_ui: None,
                language_label: None,
                sorts: Vec::new(),
                split_popular_sort: false,
                popular_ranges: Vec::new(),
                min_rating: true,
                page_range: true,
                extra_flags: vec![
                    SelectOption::new("torrents", "仅有种子的画廊"),
                    SelectOption::new("expunged", "仅已撤下的画廊"),
                    SelectOption::new("ignoreLanguage", "忽略默认语言筛选"),
                    SelectOption::new("ignoreUploader", "忽略默认上传者筛选"),
                    SelectOption::new("ignoreTags", "忽略默认标签筛选"),
                ],
                filters_on_popular: false,
                total_count: false,
                native_ranking: true,
                cursor_pagination: true,
                hint: None,
                search_guide: true,
                panel_title: Some("分类与筛选".into()),
                tag_search: Some({
                    let mut ts = TagSearchCapabilities::specified("eh");
                    ts.operators = TagOperatorSupport {
                        and: true,
                        or: true,
                        exclude: true,
                        exact: true,
                        and_prefix: None,
                        or_prefix: Some("~".into()),
                        exclude_prefix: "-".into(),
                        max_branches: 4,
                        max_terms_per_concept: 4,
                    };
                    ts
                }),
            },
            auth: AuthCapabilities {
                supported: true,
                required: self.ex,
                kind: "cookies_or_password".into(),
                account_group: Some("eh".into()),
                supports_web_login: true,
                supports_cookie_import: true,
                supports_refresh: true,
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
                resolutions: true,
                reload_token: true,
                descrambled_images: false,
            },
            favorites: FavoritesCapabilities {
                supported: true,
                cloud_sync: true,
                categories: true,
                local_only: false,
            },
            subscription: SubscriptionCapabilities {
                supported: true,
                authors: true,
                tags: true,
                admin_only: true,
            },
            community: CommunityCapabilities {
                comments: true,
                comments_endpoint: false,
                rating: true,
                likes: false,
            },
            download: DownloadCapabilities {
                supported: true,
                multi_chapter: false,
                token_is_chapter_or_gid: false,
            },
            link_parser: LinkParserCapabilities {
                supported: true,
                hosts: vec![if self.ex {
                    "exhentai.org".into()
                } else {
                    "e-hentai.org".into()
                }],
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
        let site = self.site_id();
        let ex = self.ex;
        Box::pin(async move {
            let start = Instant::now();
            let raw = client::status(&ctx.app).await;
            let latency_ms = start.elapsed().as_millis() as u64;
            let logged_in = raw["loggedIn"].as_bool().unwrap_or(false);
            let sub = &raw[site];
            let ok = sub["ok"].as_bool().unwrap_or(false);
            let msg = sub["message"]
                .as_str()
                .unwrap_or(if ok { "连接正常" } else { "无法访问" })
                .to_owned();
            let status = if ok {
                HealthStatus::Healthy
            } else if ex && !logged_in {
                HealthStatus::Unauthenticated
            } else {
                HealthStatus::Offline
            };
            let mut details = serde_json::Map::new();
            details.insert("loggedIn".into(), json!(logged_in));
            if let Some(u) = raw["username"].as_str().filter(|s| !s.is_empty()) {
                details.insert("username".into(), json!(u));
            }
            ProviderHealth {
                provider_id: site.into(),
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
        let expected = if self.ex { "exhentai.org" } else { "e-hentai.org" };
        if host != expected {
            return None;
        }
        let re = cached_regex(r"(?i)^/g/([1-9]\d{0,15})/([a-f0-9]{10})(?:/|$)");
        let caps = re.captures(u.path())?;
        Some(ParsedLink {
            provider_id: self.site_id().into(),
            gid: caps[1].to_owned(),
            token: Some(caps[2].to_ascii_lowercase()),
            is_chapter: false,
        })
    }

    fn matches_image_host(&self, _ctx: &ProviderContext, host: &str) -> bool {
        if self.ex {
            client::domain(host, "exhentai.org")
        } else {
            client::domain(host, "ehgt.org")
                || client::domain(host, "e-hentai.org")
                || client::domain(host, "hath.network")
        }
    }

    fn image_fetch_spec(&self, _ctx: &ProviderContext, _url: &Url) -> ImageFetchSpec {
        ImageFetchSpec {
            referer: Some(if self.ex {
                "https://exhentai.org/".into()
            } else {
                "https://e-hentai.org/".into()
            }),
            ..Default::default()
        }
    }

    fn search<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        query: &'a SearchQuery,
    ) -> BoxFuture<'a, Result<SearchResult>> {
        let site = self.site_id();
        let raw = query.raw.clone();
        Box::pin(async move {
            let value = client::list(&ctx.app, site, raw).await?;
            Ok(SearchResult::from_legacy_value(site, value))
        })
    }

    fn preview<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        query: &'a Query,
    ) -> BoxFuture<'a, Result<GallerySummary>> {
        let site = self.site_id();
        let token = q(query, "token").to_owned();
        let gid_owned = gid.to_owned();
        Box::pin(async move {
            let g = client::gallery(&ctx.app, site, &gid_owned, &token, 0).await?;
            let card = json!({
                "gid": gid_owned,
                "token": token,
                "title": g["title"],
                "titleJpn": g["titleJpn"],
                "thumb": g["cover"],
                "category": g["category"],
                "pages": g["pages"],
                "uploader": g["uploader"],
                "rating": g["rating"],
            });
            Ok(GallerySummary::from_legacy_value(site, 0, card))
        })
    }

    fn gallery<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        page: u64,
    ) -> BoxFuture<'a, Result<Gallery>> {
        let site = self.site_id();
        Box::pin(async move {
            let mut data = client::gallery(&ctx.app, site, gid, token, page).await?;
            tags::translate_gallery(&ctx.app, &mut data);
            Ok(Gallery::from_legacy_value(site, gid, token, data))
        })
    }

    fn page<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        page: &'a str,
        query: &'a Query,
    ) -> BoxFuture<'a, Result<Page>> {
        let site = self.site_id();
        let nl = q(query, "nl").to_owned();
        let w = width(q(query, "width").parse().ok()).unwrap_or(0);
        Box::pin(async move {
            let data = client::page(&ctx.app, site, gid, token, page, &nl, w).await?;
            Ok(Page::from_legacy_value(site, 0, data))
        })
    }

    fn favorite<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        body: Option<&'a Value>,
    ) -> BoxFuture<'a, Result<Value>> {
        let site = self.site_id();
        Box::pin(async move { client::favorite(&ctx.app, site, gid, token, body).await })
    }

    fn rate<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        body: &'a Value,
    ) -> BoxFuture<'a, Result<Value>> {
        let site = self.site_id();
        Box::pin(async move { client::rate(&ctx.app, site, gid, token, body).await })
    }

    fn my_tags<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        set: &'a str,
        body: Option<&'a Value>,
    ) -> BoxFuture<'a, Result<Value>> {
        let site = self.site_id();
        Box::pin(async move { client::my_tags(&ctx.app, site, set, body).await })
    }
}
