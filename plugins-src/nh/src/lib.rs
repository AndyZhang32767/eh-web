pub(crate) use eh_plugin_sdk::*;

mod client;

fn manifest() -> Value {
    json!({
        "id": "nh",
        "tagTranslationMode": "nh",
        "tokenBoundToGid": false,
        "metadata": {
            "id": "nh",
            "shortName": "NH",
            "name": "Nhentai",
            "icon": "api/plugins/nh/assets/nh.svg",
            "favicon": "api/plugins/nh/assets/nh-favicon.png",
            "version": env!("CARGO_PKG_VERSION"),
            "homepage": "https://nhentai.net",
            "theme": {
                "defaultTheme": "nh-classic",
                "accentColor": "#ed2553",
                "surfaceTint": "#1f1f1f",
                "classicTheme": "nh-classic"
            },
            "nav": {
                "home": "首页",
                "popular": "热门",
                "watched": "随机",
                "favorites": "收藏",
                "watchedHref": "#/random"
            },
            "searchBucket": "nh",
            "searchPlaceholder": "标题或中文标签"
        },
        "capabilities": {
            "catalog": {
                "home": true,
                "popular": true,
                "watched": false,
                "random": true,
                "related": false,
                "categories": [],
                "singleCategory": false,
                "subToolbars": false
            },
            "search": {
                "keyword": true,
                "tags": true,
                "multiTag": true,
                "excludeTags": true,
                "orTags": false,
                "tagSuggest": true,
                "tagMapping": true,
                "syntaxMode": "eh",
                "languages": [
                    { "value": "cn", "label": "中文", "cssClass": "country-chip l-cn" },
                    { "value": "jp", "label": "日本", "cssClass": "country-chip l-jp" },
                    { "value": "us", "label": "英语", "cssClass": "country-chip l-us" }
                ],
                "languageParam": "countries",
                "languageUi": "chips",
                "languageLabel": "指定国家/地区",
                "sorts": [
                    { "value": "date", "label": "最新上传" },
                    { "value": "popular", "label": "按热门排序" }
                ],
                "splitPopularSort": true,
                "popularRanges": [
                    { "value": "popular", "label": "全部时间" },
                    { "value": "popular-today", "label": "今日" },
                    { "value": "popular-week", "label": "本周" },
                    { "value": "popular-month", "label": "本月" }
                ],
                "minRating": false,
                "pageRange": false,
                "extraFlags": [],
                "filtersOnPopular": false,
                "totalCount": true,
                "nativeRanking": true,
                "cursorPagination": true,
                "searchGuide": true,
                "panelTitle": "国家/地区与排序"
            },
            "auth": {
                "supported": true,
                "required": false,
                "kind": "api_key",
                "accountGroup": "nh",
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
                "cloudSync": true,
                "categories": false,
                "localOnly": false
            },
            "subscription": {
                "supported": false,
                "authors": false,
                "tags": false,
                "adminOnly": false
            },
            "community": {
                "comments": true,
                "commentsEndpoint": true,
                "rating": false,
                "likes": false
            },
            "download": {
                "supported": true,
                "multiChapter": false,
                "tokenIsChapterOrGid": false
            },
            "linkParser": {
                "supported": true,
                "hosts": ["nhentai.net"]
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
            "defaults": { "apiKey": "", "username": "", "userId": null }
        }
    })
}

fn mask_value(raw: &str) -> String {
    let v: Vec<_> = raw.chars().collect();
    if v.is_empty() {
        return String::new();
    }
    format!(
        "{}…{}",
        v.iter().take(4).collect::<String>(),
        v[v.len().saturating_sub(2)..].iter().collect::<String>()
    )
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
                if host != "nhentai.net" {
                    return None;
                }
                let caps = cached_regex(r"^/g/([1-9]\d{0,9})(?:/|$)").captures(u.path())?;
                Some(json!({
                    "providerId": "nh",
                    "gid": &caps[1],
                    "token": null,
                    "isChapter": false
                }))
            });
            Ok(parsed.unwrap_or(Value::Null))
        }
        "matches_image_host" => Ok(json!({
            "matched": domain(string(&params["host"]), "nhentai.net")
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
        "random" => client::random(&app).await,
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
            let gid = string(&params["gid"]);
            let token = string(&params["token"]);
            if !client::valid_gallery(gid, token) {
                return Err(error(400, "Invalid gallery"));
            }
            let page = params["page"].as_u64().unwrap_or(1);
            client::comments(&app, gid, page).await
        }
        "favorite" => {
            let body = if params["body"].is_null() {
                None
            } else {
                Some(&params["body"])
            };
            client::favorite(&app, string(&params["gid"]), string(&params["token"]), body).await
        }
        "health" | "auth_status" => Ok(client::status(&app).await),
        "settings_summary" => {
            let cfg = app.config();
            let nh_key = string(&cfg["nh"]["apiKey"]);
            Ok(json!({
                "loggedIn": !nh_key.is_empty(),
                "username": cfg["nh"]["username"],
                "userId": cfg["nh"]["userId"],
                "apiKey": mask_value(nh_key),
            }))
        }
        "admin_action" => {
            let action = string(&params["action"]);
            let body = &params["body"];
            match action {
                "status" => Ok(client::status(&app).await),
                "login" => {
                    client::login(&app, string(&body["apiKey"])).await?;
                    Ok(json!({"ok": true}))
                }
                "logout" => {
                    client::logout(&app)?;
                    Ok(json!({"ok": true}))
                }
                _ => Err(error(404, "Not found")),
            }
        }
        _ => Err(error(400, format!("Unsupported plugin method: {method}"))),
    }
}

export_plugin!(manifest: manifest, invoke: invoke);
