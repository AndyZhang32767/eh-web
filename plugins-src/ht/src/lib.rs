pub(crate) use eh_plugin_sdk::*;

mod client;

fn manifest() -> Value {
    json!({
        "id": "ht",
        "tagTranslationMode": "hitomi",
        "tokenBoundToGid": true,
        "metadata": {
            "id": "ht",
            "shortName": "HT",
            "name": "Hitomi.la",
            "icon": "api/plugins/ht/assets/hitomi-icon.png",
            "favicon": "api/plugins/ht/assets/hitomi-icon.png",
            "version": env!("CARGO_PKG_VERSION"),
            "homepage": "https://hitomi.la",
            "theme": {
                "defaultTheme": "modern-dark",
                "accentColor": "#f2994a"
            },
            "nav": {
                "home": "Recent",
                "popular": "热门",
                "watched": "",
                "favorites": "收藏",
                "watchedHref": ""
            },
            "searchBucket": "ht",
            "searchPlaceholder": "标题或中文标签"
        },
        "capabilities": {
            "catalog": {
                "home": true,
                "popular": true,
                "watched": false,
                "random": false,
                "related": false,
                "categories": [
                    { "id": "doujinshi", "label": "Doujinshi", "cssClass": "c-doujinshi" },
                    { "id": "manga", "label": "Manga", "cssClass": "c-manga" },
                    { "id": "artistcg", "label": "Artist CG", "cssClass": "c-artistcg" },
                    { "id": "gamecg", "label": "Game CG", "cssClass": "c-gamecg" },
                    { "id": "imageset", "label": "Image Set", "cssClass": "c-imageset" },
                    { "id": "anime", "label": "Anime", "cssClass": "c-anime" }
                ],
                "categoryParam": "types",
                "singleCategory": false,
                "categoryLabel": "分类 (Type)",
                "subToolbars": false
            },
            "search": {
                "keyword": true,
                "tags": true,
                "multiTag": true,
                "excludeTags": true,
                "orTags": true,
                "tagSuggest": true,
                "tagMapping": true,
                "syntaxMode": "eh",
                "languages": [
                    { "value": "all", "label": "全部语言" },
                    { "value": "chinese", "label": "中文" },
                    { "value": "japanese", "label": "日语" },
                    { "value": "english", "label": "英语" },
                    { "value": "korean", "label": "韩语" }
                ],
                "languageParam": "lang",
                "languageUi": "select",
                "languageLabel": "语言",
                "sorts": [
                    { "value": "date", "label": "最新上传 (Recent)" },
                    { "value": "date-published", "label": "按发布时间" },
                    { "value": "popular-today", "label": "今日热门" },
                    { "value": "popular-week", "label": "本周热门" },
                    { "value": "popular-month", "label": "本月热门" },
                    { "value": "popular-year", "label": "今年热门" }
                ],
                "splitPopularSort": false,
                "popularRanges": [],
                "minRating": false,
                "pageRange": true,
                "extraFlags": [],
                "filtersOnPopular": true,
                "totalCount": true,
                "nativeRanking": true,
                "cursorPagination": true,
                "hint": "支持多标签交集（空格分隔）、OR（~标签 或 OR）、排除（-标签）、中文标签联想及标题关键词搜索。",
                "searchGuide": true,
                "panelTitle": "分类与进阶搜索"
            },
            "auth": {
                "supported": false,
                "required": false,
                "kind": "none",
                "supportsWebLogin": false,
                "supportsCookieImport": false,
                "supportsRefresh": false
            },
            "network": {
                "supportsProxy": true,
                "supportsNodes": false,
                "defaultTimeoutSecs": 30,
                "maxRetries": 2
            },
            "reader": {
                "chapters": false,
                "resolutions": false,
                "reloadToken": false,
                "descrambledImages": false
            },
            "favorites": {
                "supported": true,
                "cloudSync": false,
                "categories": false,
                "localOnly": true
            },
            "subscription": {
                "supported": false,
                "authors": false,
                "tags": false,
                "adminOnly": false
            },
            "community": {
                "comments": false,
                "commentsEndpoint": false,
                "rating": false,
                "likes": false
            },
            "download": {
                "supported": true,
                "multiChapter": false,
                "tokenIsChapterOrGid": true
            },
            "linkParser": {
                "supported": true,
                "hosts": ["hitomi.la"]
            }
        },
        "config": {
            "enabled": true,
            "searchWeight": 1.0,
            "network": {
                "timeoutSecs": 30,
                "maxRetries": 2,
                "supportsProxy": true,
                "supportsNodes": false
            },
            "defaults": {}
        }
    })
}

async fn invoke(method: String, app: App, params: Value) -> Result<Value> {
    match method.as_str() {
        "valid_gallery" => Ok(json!({
            "valid": client::valid_gallery(string(&params["gid"]), string(&params["token"]))
        })),
        "parse_link" => {
            let input = string(&params["input"]).trim();
            let candidate = if input.starts_with("http://") || input.starts_with("https://") {
                input.to_owned()
            } else {
                format!("https://{input}")
            };
            let parsed = Url::parse(&candidate).ok().and_then(|u| {
                let host = u.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
                if host != "hitomi.la" {
                    return None;
                }
                let caps = cached_regex(r"(?i)(?:^/(?:galleries|reader)/|-)([1-9]\d{0,9})\.html$")
                    .captures(u.path())?;
                Some(json!({
                    "providerId": "ht",
                    "gid": &caps[1],
                    "token": null,
                    "isChapter": false
                }))
            });
            Ok(parsed.unwrap_or(Value::Null))
        }
        "matches_image_host" => Ok(json!({
            "matched": client::allowed_image_host(string(&params["host"]))
        })),
        "image_fetch_spec" => Ok(json!({
            "referer": client::REFERER,
            "userAgent": null,
            "extraHeaders": []
        })),
        "search" => {
            let query = query_from_value(&params["raw"]);
            client::list(&app, query).await
        }
        "preview" => client::preview(&app, string(&params["gid"])).await,
        "gallery" => client::gallery(&app, string(&params["gid"]), string(&params["token"])).await,
        "page" => {
            client::page(
                &app,
                string(&params["gid"]),
                string(&params["token"]),
                string(&params["page"]),
            )
            .await
        }
        "comments" => {
            if !client::valid_gallery(string(&params["gid"]), string(&params["token"])) {
                return Err(error(400, "Invalid gallery"));
            }
            Ok(json!({ "comments": [], "more": false }))
        }
        "favorite" => {
            let body = if params["body"].is_null() {
                None
            } else {
                Some(&params["body"])
            };
            client::favorite(&app, string(&params["gid"]), string(&params["token"]), body).await
        }
        "health" => match client::health_probe(&app).await {
            Ok(msg) => Ok(json!({ "ok": true, "message": msg })),
            Err(e) => Ok(json!({ "ok": false, "message": e.1 })),
        },
        _ => Err(error(400, format!("Unsupported plugin method: {method}"))),
    }
}

export_plugin!(manifest: manifest, invoke: invoke);
