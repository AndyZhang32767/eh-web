pub(crate) use eh_plugin_sdk::*;

mod client;

fn manifest() -> Value {
    json!({
        "id": "jm",
        "tagTranslationMode": "none",
        "tokenBoundToGid": true,
        "metadata": {
            "id": "jm",
            "shortName": "JM",
            "name": "18comic",
            "icon": "api/plugins/jm/assets/jm-icon.jpg",
            "favicon": "api/plugins/jm/assets/jm-icon.jpg",
            "version": env!("CARGO_PKG_VERSION"),
            "homepage": "https://18comic.vip",
            "theme": {
                "defaultTheme": "jm-classic",
                "accentColor": "#ff8c00",
                "surfaceTint": "#212121",
                "classicTheme": "jm-classic"
            },
            "nav": {
                "home": "首页",
                "popular": "每周",
                "watched": "推荐",
                "favorites": "收藏",
                "watchedHref": "#/list?type=watched"
            },
            "searchBucket": "jm",
            "searchPlaceholder": "标题或关键词（+并且 -排除）"
        },
        "capabilities": {
            "catalog": {
                "home": true,
                "popular": true,
                "watched": true,
                "random": false,
                "related": false,
                "categories": [
                    { "id": "0", "label": "全部" },
                    { "id": "doujin", "label": "同人" },
                    { "id": "single", "label": "单本" },
                    { "id": "short", "label": "短篇" },
                    { "id": "another", "label": "其他" },
                    { "id": "hanman", "label": "韩漫" },
                    { "id": "meiman", "label": "美漫" },
                    { "id": "doujin_cosplay", "label": "Cosplay" },
                    { "id": "3D", "label": "3D" }
                ],
                "categoryParam": "cats",
                "singleCategory": true,
                "categoryLabel": "18comic 分类",
                "subToolbars": true
            },
            "search": {
                "keyword": true,
                "tags": true,
                "multiTag": true,
                "excludeTags": true,
                "orTags": true,
                "tagSuggest": false,
                "tagMapping": true,
                "syntaxMode": "jm",
                "languages": [],
                "sorts": [
                    { "value": "mr", "label": "最新上传" },
                    { "value": "mv", "label": "最多浏览" },
                    { "value": "mv_t", "label": "今日热门" },
                    { "value": "mv_w", "label": "本周热门" },
                    { "value": "mv_m", "label": "本月热门" },
                    { "value": "mp", "label": "最多图片" },
                    { "value": "tf", "label": "最多喜欢" }
                ],
                "splitPopularSort": false,
                "popularRanges": [],
                "minRating": false,
                "pageRange": false,
                "extraFlags": [],
                "filtersOnPopular": false,
                "totalCount": true,
                "nativeRanking": true,
                "cursorPagination": true,
                "hint": "多条件语法：+词条 = 并且（包含搜尋），-词条 = 排除搜尋，无符号 = 我都要搜尋（包含）",
                "searchGuide": false,
                "panelTitle": "分类与排序"
            },
            "auth": {
                "supported": true,
                "required": false,
                "kind": "username_password",
                "accountGroup": "jm",
                "supportsWebLogin": false,
                "supportsCookieImport": false,
                "supportsRefresh": false
            },
            "network": {
                "supportsProxy": true,
                "supportsNodes": true,
                "defaultTimeoutSecs": 30,
                "maxRetries": 2
            },
            "reader": {
                "chapters": true,
                "resolutions": false,
                "reloadToken": false,
                "descrambledImages": true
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
                "likes": true
            },
            "download": {
                "supported": true,
                "multiChapter": true,
                "tokenIsChapterOrGid": true
            },
            "linkParser": {
                "supported": true,
                "hosts": ["18comic.vip", "18comic.org"]
            }
        },
        "config": {
            "enabled": true,
            "searchWeight": 1.0,
            "network": {
                "timeoutSecs": 30,
                "maxRetries": 2,
                "supportsProxy": true,
                "supportsNodes": true
            },
            "defaults": {
                "username": "",
                "loginUsername": "",
                "password": "",
                "uid": "",
                "avs": "",
                "apiDomain": "",
                "imgCdn": "",
                "autoKeepAlive": false
            }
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
            if let Some(caps) = cached_regex(r"(?i)^(?:jm)?([1-9]\d{0,9})$").captures(input) {
                return Ok(json!({
                    "providerId": "jm",
                    "gid": &caps[1],
                    "token": null,
                    "isChapter": false
                }));
            }
            let candidate = if input.starts_with("http://") || input.starts_with("https://") {
                input.to_owned()
            } else {
                format!("https://{input}")
            };
            let parsed = Url::parse(&candidate).ok().and_then(|u| {
                let host = u.host_str()?.trim_start_matches("www.").to_ascii_lowercase();
                let host_re = cached_regex(
                    r"(?:^|\.)(?:18comic|18jm|jm-?comic|jmtt|jm18|jm365|jm)[0-9]*\.[a-z]+$",
                );
                if !host_re.is_match(&host) {
                    return None;
                }
                let caps = cached_regex(r"^/(album|photo)/([1-9]\d{0,9})(?:/|$)").captures(u.path())?;
                Some(json!({
                    "providerId": "jm",
                    "gid": &caps[2],
                    "token": null,
                    "isChapter": &caps[1] == "photo"
                }))
            });
            Ok(parsed.unwrap_or(Value::Null))
        }
        "matches_image_host" => Ok(json!({
            "matched": client::allowed_image_host(&app, string(&params["host"]))
        })),
        "image_fetch_spec" => Ok(json!({
            "referer": client::referer_for(&app),
            "userAgent": client::user_agent(),
            "extraHeaders": [
                ["X-Requested-With", "com.JMComic3.app"],
                ["Accept", "image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8"]
            ]
        })),
        "descramble_segments" => {
            let query = query_from_value(&params["query"]);
            let aid: u64 = q(&query, "jm_aid").parse().unwrap_or(0);
            let img = q(&query, "jm_img");
            let sid: u64 = q(&query, "jm_sid").parse().unwrap_or(0);
            let n = if aid > 0 && !img.is_empty() {
                client::scramble_num(aid, img, sid)
            } else {
                0
            };
            Ok(json!({ "segments": n }))
        }
        "search" => {
            let query = query_from_value(&params["raw"]);
            client::list(&app, query).await
        }
        "preview" => {
            let query = query_from_value(&params["query"]);
            client::preview(&app, string(&params["gid"]), q(&query, "photo") == "1").await
        }
        "gallery" => client::gallery(&app, string(&params["gid"]), string(&params["token"])).await,
        "page" => {
            let mut data = client::page(
                &app,
                string(&params["gid"]),
                string(&params["token"]),
                string(&params["page"]),
            )
            .await?;
            let aid = data["jm"]["aid"].as_u64().unwrap_or(0);
            let img = string(&data["jm"]["img"]).to_owned();
            let sid = data["jm"]["sid"].as_u64().unwrap_or(0);
            let descramble = if aid > 0 && !img.is_empty() {
                client::scramble_num(aid, &img, sid)
            } else {
                0
            };
            data["descrambleSegments"] = json!(descramble);
            Ok(data)
        }
        "chapter_page_count" => {
            let count = client::chapter_page_count(&app, string(&params["chapterId"])).await?;
            Ok(json!({ "pages": count }))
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
        "cloud_history" => Ok(json!(client::watch_list(&app).await)),
        "health" | "auth_status" => {
            let mut st = client::status(&app).await;
            st["apiDomain"] = json!(client::api_domain(&app));
            Ok(st)
        }
        "settings_summary" => {
            let c = app.config();
            let jm_avs = string(&c["jm"]["avs"]);
            Ok(json!({
                "loggedIn": !jm_avs.is_empty(),
                "username": c["jm"]["username"],
                "uid": c["jm"]["uid"],
                "apiDomain": client::api_domain(&app),
                "imgCdn": client::img_cdn_setting(&app),
                "autoKeepAlive": c["jm"]["autoKeepAlive"].as_bool().unwrap_or(false),
                "hasSavedPassword": !string(&c["jm"]["password"]).is_empty(),
                "keepAlive": client::keep_alive_info(),
                "apiLines": client::preset_api_lines(),
                "imgCdns": client::preset_img_cdns(),
            }))
        }
        "admin_action" => {
            let action = string(&params["action"]);
            let query = query_from_value(&params["query"]);
            let body = &params["body"];
            match action {
                "status" => Ok(client::status(&app).await),
                "lines" => Ok(client::lines(&app, q(&query, "refresh") == "1").await),
                "login" => {
                    client::login(&app, string(&body["username"]), string(&body["password"])).await?;
                    Ok(json!({"ok": true}))
                }
                "logout" => {
                    client::logout(&app)?;
                    Ok(json!({"ok": true}))
                }
                "settings" => {
                    client::save_settings(&app, body)?;
                    Ok(json!({"ok": true}))
                }
                "tcping" => Ok(client::run_tcping_now(&app).await),
                _ => Err(error(404, "Not found")),
            }
        }
        "tick" => {
            client::keep_alive_tick(&app).await;
            Ok(json!({"ok": true}))
        }
        _ => Err(error(400, format!("Unsupported plugin method: {method}"))),
    }
}

export_plugin!(manifest: manifest, invoke: invoke);
