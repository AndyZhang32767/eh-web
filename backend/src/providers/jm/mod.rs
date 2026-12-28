//! 18comic / JMComic (`jm`) Provider.

pub(crate) mod client;

use crate::models::{
    Category, Gallery, GallerySummary, HealthStatus, ImageFetchSpec, Page, ParsedLink,
    ProviderCapabilities, ProviderConfig, ProviderHealth, ProviderMetadata, ProviderNavLabels,
    ProviderNetworkConfig, ProviderTheme, SearchQuery, SearchResult,
};
use crate::providers::capabilities::{
    AuthCapabilities, CatalogCapabilities, CommunityCapabilities, DownloadCapabilities,
    FavoritesCapabilities, LinkParserCapabilities, NetworkCapabilities, ReaderCapabilities,
    SearchCapabilities, SelectOption, SubscriptionCapabilities,
};
use crate::providers::traits::{BoxFuture, Provider, ProviderContext};
use crate::{Query, Result, cached_regex, q, string};
use serde_json::{Value, json};
use std::time::Instant;
use url::Url;

pub struct JmProvider;

impl JmProvider {
    fn categories() -> Vec<Category> {
        [
            ("0", "全部"),
            ("doujin", "同人"),
            ("single", "单本"),
            ("short", "短篇"),
            ("another", "其他"),
            ("hanman", "韩漫"),
            ("meiman", "美漫"),
            ("doujin_cosplay", "Cosplay"),
            ("3D", "3D"),
        ]
        .into_iter()
        .map(|(id, label)| Category {
            id: id.into(),
            label: label.into(),
            css_class: None,
        })
        .collect()
    }
}

impl Provider for JmProvider {
    fn id(&self) -> &'static str {
        "jm"
    }

    fn metadata(&self) -> ProviderMetadata {
        ProviderMetadata {
            id: "jm".into(),
            short_name: "JM".into(),
            name: "18comic".into(),
            icon: "jm-icon.jpg".into(),
            favicon: "jm-icon.jpg".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            homepage: "https://18comic.vip".into(),
            theme: ProviderTheme {
                default_theme: "jm-classic".into(),
                accent_color: "#ff8c00".into(),
                surface_tint: Some("#212121".into()),
                classic_theme: Some("jm-classic".into()),
            },
            nav: ProviderNavLabels {
                home: "首页".into(),
                popular: "每周".into(),
                watched: "推荐".into(),
                favorites: "收藏".into(),
                watched_href: "#/list?type=watched".into(),
            },
            search_bucket: "jm".into(),
            search_placeholder: "标题或关键词（+并且 -排除）".into(),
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
                single_category: true,
                category_label: Some("18comic 分类".into()),
                sub_toolbars: true,
            },
            search: SearchCapabilities {
                keyword: true,
                tags: true,
                multi_tag: true,
                exclude_tags: true,
                or_tags: true,
                tag_suggest: false,
                tag_mapping: true,
                syntax_mode: "jm".into(),
                languages: Vec::new(),
                language_param: None,
                language_ui: None,
                language_label: None,
                sorts: vec![
                    SelectOption::new("mr", "最新上传"),
                    SelectOption::new("mv", "最多浏览"),
                    SelectOption::new("mv_t", "今日热门"),
                    SelectOption::new("mv_w", "本周热门"),
                    SelectOption::new("mv_m", "本月热门"),
                    SelectOption::new("mp", "最多图片"),
                    SelectOption::new("tf", "最多喜欢"),
                ],
                split_popular_sort: false,
                popular_ranges: Vec::new(),
                min_rating: false,
                page_range: false,
                extra_flags: Vec::new(),
                filters_on_popular: false,
                total_count: true,
                native_ranking: true,
                cursor_pagination: true,
                hint: Some("多条件语法：+词条 = 并且（包含搜尋），-词条 = 排除搜尋，无符号 = 我都要搜尋（包含）".into()),
                search_guide: false,
                panel_title: Some("分类与排序".into()),
            },
            auth: AuthCapabilities {
                supported: true,
                required: false,
                kind: "username_password".into(),
                account_group: Some("jm".into()),
                supports_web_login: false,
                supports_cookie_import: false,
                supports_refresh: false,
            },
            network: NetworkCapabilities {
                supports_proxy: true,
                supports_nodes: true,
                default_timeout_secs: 30,
                max_retries: 2,
                rate_limit_per_sec: None,
            },
            reader: ReaderCapabilities {
                chapters: true,
                resolutions: false,
                reload_token: false,
                descrambled_images: true,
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
                likes: true,
            },
            download: DownloadCapabilities {
                supported: true,
                multi_chapter: true,
                token_is_chapter_or_gid: true,
            },
            link_parser: LinkParserCapabilities {
                supported: true,
                hosts: vec!["18comic.vip".into(), "18comic.org".into()],
            },
        }
    }

    fn default_config(&self) -> ProviderConfig {
        ProviderConfig {
            enabled: true,
            search_weight: 1.0,
            network: ProviderNetworkConfig {
                supports_nodes: true,
                ..Default::default()
            },
            defaults: json!({
                "username": "",
                "loginUsername": "",
                "password": "",
                "uid": "",
                "avs": "",
                "apiDomain": "",
                "imgCdn": "",
                "autoKeepAlive": false
            }),
        }
    }

    fn spawn_background_tasks(&self, ctx: &ProviderContext) -> Vec<tokio::task::JoinHandle<()>> {
        vec![tokio::spawn(client::keep_alive_worker(ctx.app.clone()))]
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
            details.insert("apiDomain".into(), json!(client::api_domain(&ctx.app)));
            if let Some(u) = raw["username"].as_str().filter(|s| !s.is_empty()) {
                details.insert("username".into(), json!(u));
            }
            ProviderHealth {
                provider_id: "jm".into(),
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

    fn token_bound_to_gid(&self) -> bool {
        true
    }

    fn parse_link(&self, input: &str) -> Option<ParsedLink> {
        let bare_re = cached_regex(r"(?i)^(?:jm)?([1-9]\d{0,9})$");
        if let Some(caps) = bare_re.captures(input) {
            return Some(ParsedLink {
                provider_id: "jm".into(),
                gid: caps[1].to_owned(),
                token: None,
                is_chapter: false,
            });
        }
        let candidate = if input.starts_with("http://") || input.starts_with("https://") {
            input.to_owned()
        } else {
            format!("https://{input}")
        };
        let u = Url::parse(&candidate).ok()?;
        let host = u.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
        let host_re = cached_regex(r"(?:^|\.)(?:18comic|18jm|jm-?comic|jmtt|jm18|jm365|jm)[0-9]*\.[a-z]+$");
        if !host_re.is_match(&host) {
            return None;
        }
        let path_re = cached_regex(r"^/(album|photo)/([1-9]\d{0,9})(?:/|$)");
        let caps = path_re.captures(u.path())?;
        Some(ParsedLink {
            provider_id: "jm".into(),
            gid: caps[2].to_owned(),
            token: None,
            is_chapter: &caps[1] == "photo",
        })
    }

    fn matches_image_host(&self, ctx: &ProviderContext, host: &str) -> bool {
        client::allowed_image_host(&ctx.app, host)
    }

    fn image_fetch_spec(&self, ctx: &ProviderContext, _url: &Url) -> ImageFetchSpec {
        ImageFetchSpec {
            referer: Some(client::referer_for(&ctx.app)),
            user_agent: Some(client::user_agent().to_owned()),
            extra_headers: vec![
                ("X-Requested-With".into(), "com.JMComic3.app".into()),
                (
                    "Accept".into(),
                    "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8".into(),
                ),
            ],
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
            Ok(SearchResult::from_legacy_value("jm", value))
        })
    }

    fn preview<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        gid: &'a str,
        query: &'a Query,
    ) -> BoxFuture<'a, Result<GallerySummary>> {
        let gid_owned = gid.to_owned();
        let is_photo = q(query, "photo") == "1";
        Box::pin(async move {
            let value = client::preview(&ctx.app, &gid_owned, is_photo).await?;
            Ok(GallerySummary::from_legacy_value("jm", 0, value))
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
            Ok(Gallery::from_legacy_value("jm", gid, token, data))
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
            let aid = data["jm"]["aid"].as_u64().unwrap_or(0);
            let img = string(&data["jm"]["img"]);
            let sid = data["jm"]["sid"].as_u64().unwrap_or(0);
            let descramble = if aid > 0 && !img.is_empty() {
                client::scramble_num(aid, img, sid)
            } else {
                0
            };
            Ok(Page::from_legacy_value("jm", descramble, data))
        })
    }

    fn chapter_page_count<'a>(
        &'a self,
        ctx: &'a ProviderContext,
        chapter_id: &'a str,
    ) -> BoxFuture<'a, Result<u64>> {
        Box::pin(async move { client::chapter_page_count(&ctx.app, chapter_id).await })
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

    fn cloud_history<'a>(&'a self, ctx: &'a ProviderContext) -> BoxFuture<'a, Vec<Value>> {
        Box::pin(async move { client::watch_list(&ctx.app).await })
    }
}
