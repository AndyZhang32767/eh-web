use crate::*;
use super::parser;
use reqwest::{RequestBuilder, Response as Upstream};
use std::{collections::HashSet, time::Duration};

const LOGIN: &str = "https://forums.e-hentai.org/index.php?act=Login&CODE=01";
fn base(site: &str) -> &'static str {
    if site == "ex" {
        "https://exhentai.org"
    } else {
        "https://e-hentai.org"
    }
}
fn url(s: &str) -> Result<Url> {
    Url::parse(s).map_err(|e| error(400, e.to_string()))
}
fn join(base: &Url, path: &str) -> Result<Url> {
    base.join(path).map_err(|e| error(502, e.to_string()))
}
pub(crate) fn domain(host: &str, root: &str) -> bool {
    host == root || host.strip_suffix(root).is_some_and(|s| s.ends_with('.'))
}
fn cookie_host(u: &Url) -> bool {
    u.scheme() == "https"
        && u.host_str()
            .is_some_and(|host| domain(host, "e-hentai.org") || domain(host, "exhentai.org"))
}
fn cookie_fields(reply: &Upstream) -> Query {
    reply
        .headers()
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| {
            let (key, val) = v.to_str().ok()?.split(';').next()?.split_once('=')?;
            Some((key.trim().to_owned(), val.trim().to_owned()))
        })
        .collect()
}
fn request(app: &App, method: Method, u: Url, extra: Option<&Query>) -> Result<RequestBuilder> {
    let mut req = app
        .client()?
        .request(method, u.clone())
        .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9");
    if let Some(extra) = extra.filter(|_| cookie_host(&u)) {
        let cfg = app.config();
        let mut jar = Query::from([("nw".into(), "1".into())]);
        if let Some(cookies) = cfg["cookies"].as_object() {
            for (k, v) in cookies {
                if ["ipb_member_id", "ipb_pass_hash", "igneous", "sk", "uconfig"]
                    .contains(&k.as_str())
                {
                    jar.insert(k.clone(), string(v).to_owned());
                }
            }
        }
        jar.extend(extra.clone());
        let cookie = jar
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        if !cookie.is_empty() {
            req = req.header(header::COOKIE, cookie);
        }
    }
    Ok(req)
}
fn location(res: &Upstream) -> Option<&str> {
    res.status()
        .is_redirection()
        .then(|| res.headers().get(header::LOCATION)?.to_str().ok())
        .flatten()
}
async fn follow(
    app: &App,
    mut u: Url,
    mut jar: Query,
    timeout: Duration,
) -> Result<(Upstream, Query)> {
    let mut got = Query::new();
    for i in 0..6 {
        let reply = request(app, Method::GET, u.clone(), Some(&jar))?
            .timeout(timeout)
            .send()
            .await?;
        got.extend(cookie_fields(&reply));
        jar.extend(got.clone());
        if let Some(loc) = location(&reply) {
            u = join(&u, loc)?;
            if !cookie_host(&u) {
                return Err(error(502, "Unexpected upstream redirect"));
            }
            if i > 0
                && u.host_str() == Some("exhentai.org")
                && u.query_pairs().any(|(k, v)| k == "poni" && v == "no")
            {
                return Err(error(
                    403,
                    "No ExHentai access: log in on the admin page with an account that has EX access.",
                ));
            }
        } else {
            return Ok((reply, got));
        }
    }
    Err(error(403, "Too many redirects (ExHentai access denied?)"))
}
fn check_html(body: &str, site: &str) -> Result<()> {
    let lower = body.to_lowercase();
    if site == "ex" && body.trim().is_empty() {
        return Err(error(403, "ExHentai returned an empty page: no access"));
    }
    if lower.contains("your ip address has been temporarily banned") {
        return Err(error(429, "Your IP address has been temporarily banned"));
    }
    if lower.contains("this page requires you to log on") {
        return Err(error(401, "E-Hentai requires login for this page."));
    }
    Ok(())
}
fn cloudflare(reply: &Upstream) -> bool {
    reply.status() == 403
        && reply
            .headers()
            .get("cf-mitigated")
            .is_some_and(|v| v == "challenge")
}
async fn html(app: &App, u: Url, site: &str, jar: Query) -> Result<String> {
    let (reply, _) = follow(app, u, jar, Duration::from_secs(30)).await?;
    if cloudflare(&reply) {
        return Err(error(
            403,
            "Blocked by a Cloudflare challenge. Try another proxy node.",
        ));
    }
    let status = reply.status();
    if !status.is_success() && status != 404 {
        return Err(error(status.as_u16(), format!("Upstream HTTP {status}")));
    }
    let body = reply.text().await?;
    check_html(&body, site)?;
    Ok(body)
}
pub(crate) fn set_cookies(app: &App, body: &Value) -> Result<()> {
    let mut value = cookies();
    for k in ["ipb_member_id", "ipb_pass_hash", "igneous", "sk"] {
        let v = string(&body[k]).trim();
        if !v
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        {
            return Err(error(400, format!("Invalid characters in {k}")));
        }
        value[k] = json!(v);
    }
    app.update(|config| {
        if config["cookies"]["ipb_member_id"] != value["ipb_member_id"] {
            config["username"] = json!("");
        }
        config["cookies"] = value;
        Ok(())
    })
}
pub(crate) async fn login(app: &App, username: &str, password: &str) -> Result<String> {
    let reply = request(app, Method::POST, url(LOGIN)?, None)?
        .header(
            header::REFERER,
            "https://forums.e-hentai.org/index.php?act=Login",
        )
        .form(&[
            ("referer", "https://forums.e-hentai.org/index.php?"),
            ("b", ""),
            ("bt", ""),
            ("UserName", username),
            ("PassWord", password),
            ("CookieDate", "1"),
        ])
        .send()
        .await?;
    if cloudflare(&reply) {
        return Err(error(
            403,
            "The E-Hentai forum login is behind a Cloudflare challenge. Use Cookie 登录 or switch proxy nodes.",
        ));
    }
    let got = cookie_fields(&reply);
    let member = q(&got, "ipb_member_id");
    let pass = q(&got, "ipb_pass_hash");
    if member.is_empty() || pass.is_empty() {
        let body = reply.text().await?;
        let re = cached_regex(r#"<span class="postcolor">([^<]+)</span>|(?s:<div class="errorwrap">.*?<p>([^<]+)</p>)"#);
        let detail = re
            .captures(&body)
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .map(|m| m.as_str().trim());
        return Err(error(
            400,
            if body.to_lowercase().contains("captcha") {
                "Login requires a captcha. Use Cookie 登录."
            } else {
                detail.unwrap_or("Login failed")
            },
        ));
    }
    app.patch(json!({"cookies":{"ipb_member_id":member,"ipb_pass_hash":pass,"igneous":"","sk":""},"username":username}))?;
    Ok(member.to_owned())
}
pub(crate) async fn refresh(app: &App) -> Value {
    let member = app.config()["cookies"]["ipb_member_id"].clone();
    if string(&member).is_empty() {
        return json!({"ok":false,"reason":"not logged in"});
    }
    let result =
        async {
            let (reply, jar) = follow(
                app,
                url(base("ex"))?,
                Query::from([("igneous".into(), String::new())]),
                Duration::from_secs(30),
            )
            .await?;
            let body = reply.text().await?;
            let igneous = q(&jar, "igneous");
            let valid = !igneous.is_empty() && igneous != "mystery";
            app.update(|cfg| {
                if cfg["cookies"]["ipb_member_id"] != member {
                    return Err(error(409, "Account changed"));
                }
                if valid {
                    cfg["cookies"]["igneous"] = json!(igneous);
                }
                let sk = q(&jar, "sk");
                if !sk.is_empty() {
                    cfg["cookies"]["sk"] = json!(sk);
                }
                Ok(valid
                    || (!string(&cfg["cookies"]["igneous"]).is_empty() && !body.trim().is_empty()))
            })
        }
        .await;
    match result {
        Ok(true) => json!({"ok":true,"reason":null}),
        Ok(false) => {
            json!({"ok":false,"reason":"No ExHentai access for this account (igneous not issued)"})
        }
        Err(e) => json!({"ok":false,"reason":e.1}),
    }
}
pub(crate) async fn status(app: &App) -> Value {
    async fn probe(app: &App, site: &str) -> Result<Value> {
        let timeout = Duration::from_secs(45);
        let (reply, _) = follow(app, url(base(site))?, Query::new(), timeout).await?;
        let status = reply.status();
        if site == "ex" && reply.text().await?.trim().is_empty() {
            return Err(error(403, "无权限 (空白页)"));
        }
        Ok(json!({"ok":status.is_success(),"status":status.as_u16()}))
    }
    let cfg = app.config();
    let member = string(&cfg["cookies"]["ipb_member_id"]);
    let check = |site| async move {
        tokio::time::timeout(Duration::from_secs(45), probe(app, site))
            .await
            .unwrap_or_else(|_| Err(error(504, "连接超时（45 秒）")))
    };
    let (eh, ex) = tokio::join!(check("eh"), check("ex"));
    let info = |v: Result<Value>| v.unwrap_or_else(|e| json!({"ok":false,"error":e.1}));
    json!({"loggedIn":!member.is_empty() && !string(&cfg["cookies"]["ipb_pass_hash"]).is_empty(),"username":cfg["username"],
        "memberId":(!member.is_empty()).then_some(member),"eh":info(eh),"ex":info(ex),"hasIgneous":!string(&cfg["cookies"]["igneous"]).is_empty()})
}
pub(crate) fn valid_gallery(gid: &str, token: &str) -> bool {
    matches(r"^\d+$", gid) && matches(r"^[0-9a-f]{10}$", token)
}
fn list_url(site: &str, query: &Query) -> Result<Url> {
    let kind = q(query, "type");
    let tag = q(query, "tag");
    let min = q(query, "minPages");
    let max = q(query, "maxPages");
    let rating = q(query, "minRating");
    let flags = [
        ("torrents", "f_sto"),
        ("expunged", "f_sh"),
        ("ignoreLanguage", "f_sfl"),
        ("ignoreUploader", "f_sfu"),
        ("ignoreTags", "f_sft"),
    ];
    let advanced = !min.is_empty()
        || !max.is_empty()
        || !rating.is_empty()
        || flags.iter().any(|(key, _)| q(query, key) == "1");
    let cats = q(query, "cats");
    let normal = matches!(kind, "" | "home" | "watched" | "tag");
    let tag_search = kind == "tag" && !tag.is_empty() && (!cats.is_empty() || advanced);
    let path = match kind {
        "popular" => "/popular",
        "watched" => "/watched",
        "favorites" => "/favorites.php",
        _ => "/",
    };
    let mut u = url(&format!("{}{path}", base(site)))?;
    if kind == "tag" && !tag.is_empty() && !tag_search {
        u.path_segments_mut()
            .unwrap()
            .pop_if_empty()
            .push("tag")
            .push(&tag.replace(' ', "+"));
    }
    let mut pairs: Vec<(&str, String)> = Vec::new();
    let fav = q(query, "favcat");
    if kind == "favorites" && !fav.is_empty() && fav != "all" {
        pairs.push(("favcat", fav.to_owned()));
    }
    let search = q(query, "search");
    if !search.is_empty() {
        pairs.push(("f_search", search.to_owned()));
    } else if tag_search {
        let (ns, name) = tag.split_once(':').unwrap_or(("tag", tag));
        pairs.push((
            "f_search",
            format!("{ns}:\"{}$\"", name.replace(['"', '$'], "")),
        ));
    }
    if normal && !cats.is_empty() {
        let selected: HashSet<_> = cats.split(',').collect();
        let mask = [
            "misc",
            "doujinshi",
            "manga",
            "artistcg",
            "gamecg",
            "imageset",
            "cosplay",
            "asianporn",
            "nonh",
            "western",
        ]
        .into_iter()
        .enumerate()
        .filter(|(_, c)| selected.contains(c))
        .fold(0, |n, (i, _)| n | (1 << i));
        if mask > 0 {
            pairs.push(("f_cats", (1023 & !mask).to_string()));
        }
    }
    if normal && advanced {
        pairs.push(("advsearch", "1".into()));
        for (key, parameter) in flags {
            if q(query, key) == "1" {
                pairs.push((parameter, "on".into()));
            }
        }
        if !rating.is_empty() {
            pairs.extend([("f_sr", "on".into()), ("f_srdd", rating.to_owned())]);
        }
        if !min.is_empty() || !max.is_empty() {
            pairs.extend([
                ("f_sp", "on".into()),
                ("f_spf", min.to_owned()),
                ("f_spt", max.to_owned()),
            ]);
        }
    }
    for key in ["next", "prev"] {
        if !q(query, key).is_empty() {
            pairs.push((key, q(query, key).into()));
        }
    }
    if !pairs.is_empty() {
        u.query_pairs_mut().extend_pairs(pairs);
    }
    Ok(u)
}
pub(crate) async fn list(app: &App, site: &str, mut query: Query) -> Result<Value> {
    let page = |key| -> Result<Option<u32>> {
        let value = q(&query, key);
        if value.is_empty() {
            return Ok(None);
        }
        if !matches(r"^[1-9]\d{0,4}$", value) {
            return Err(error(
                400,
                "请输入有效的页数范围，最少页数应小于或等于最多页数",
            ));
        }
        Ok(value.parse().ok())
    };
    if let (Some(min), Some(max)) = (page("minPages")?, page("maxPages")?)
        && min > max
    {
        return Err(error(
            400,
            "请输入有效的页数范围，最少页数应小于或等于最多页数",
        ));
    }
    let rating = q(&query, "minRating");
    if !rating.is_empty() && !matches(r"^[2-5]$", rating) {
        return Err(error(400, "最低评分须为 2 到 5 星"));
    }
    // Keep standalone tag pages; mixed queries use one f_search, not a /tag path as well.
    let search = q(&query, "search");
    let tag = q(&query, "tag");
    if !search.is_empty() || (!tag.is_empty() && q(&query, "type") != "tag") {
        let parts = tags::resolve_parts(app, search, tag).await;
        query.remove("tag");
        query.insert("search".into(), parts.combined());
    }
    let parser::Listing { items, mut fields } =
        parser::list(&html(app, list_url(site, &query)?, site, Query::new()).await?);
    let mut galleries = HashMap::new();
    for batch in items.chunks(25) {
        let api = if site == "ex" {
            "https://exhentai.org/api.php"
        } else {
            "https://api.e-hentai.org/api.php"
        };
        let reply = request(app, Method::POST, url(api)?, Some(&Query::new()))?
            .json(&json!({"method":"gdata","gidlist":batch,"namespace":1}))
            .send()
            .await?;
        let result: Value = reply.json().await?;
        let metadata = result["gmetadata"].as_array().ok_or_else(|| {
            error(
                502,
                if result["error"].is_string() {
                    string(&result["error"])
                } else {
                    "Invalid API response"
                },
            )
        })?;
        for g in metadata.iter().filter(|v| v["error"].is_null()) {
            let Some(gid) = g["gid"].as_u64() else {
                continue;
            };
            let number = |key: &str| {
                g[key]
                    .as_u64()
                    .or_else(|| string(&g[key]).parse::<u64>().ok())
            };
            let posted = number("posted").and_then(|n| n.checked_mul(1000));
            galleries.insert(gid,json!({"gid":gid,"token":g["token"],"title":html_escape::decode_html_entities(string(&g["title"])),
                "titleJpn":html_escape::decode_html_entities(string(&g["title_jpn"])),"category":g["category"],"thumb":g["thumb"],
                "uploader":g["uploader"],"posted":posted,"pages":number("filecount"),"rating":g["rating"].as_f64().or_else(||string(&g["rating"]).parse().ok()),
                "tags":g["tags"].as_array().cloned().unwrap_or_default(),"expunged":g["expunged"]}));
        }
    }
    fields["galleries"] = json!(
        items
            .into_iter()
            .filter_map(|(gid, _)| galleries.remove(&gid))
            .collect::<Vec<_>>()
    );
    Ok(fields)
}
pub(crate) async fn gallery(
    app: &App,
    site: &str,
    gid: &str,
    token: &str,
    page: u64,
) -> Result<Value> {
    if !valid_gallery(gid, token) {
        return Err(error(400, "Invalid gallery id"));
    }
    parser::gallery(
        &html(
            app,
            url(&format!("{}/g/{gid}/{token}/?p={page}&hc=1", base(site)))?,
            site,
            Query::new(),
        )
        .await?,
    )
}
pub(crate) async fn rate(
    app: &App,
    site: &str,
    gid: &str,
    token: &str,
    body: &Value,
) -> Result<Value> {
    if !matches!(site, "eh" | "ex") || !valid_gallery(gid, token) {
        return Err(error(400, "Invalid gallery"));
    }
    let id = gid.parse::<u64>().map_err(|_| error(400, "Invalid gid"))?;
    let rating = body["rating"]
        .as_u64()
        .filter(|v| (1..=10).contains(v))
        .ok_or_else(|| error(400, "Invalid rating"))?;
    let target = url(&format!("{}/g/{gid}/{token}/", base(site)))?;
    let page = html(app, target.clone(), site, Query::new()).await?;
    let (uid, key) =
        parser::rating_auth(&page).ok_or_else(|| error(403, "请先在管理页登录 EH 账号"))?;
    let endpoint = if site == "ex" {
        "https://exhentai.org/api.php"
    } else {
        "https://api.e-hentai.org/api.php"
    };
    let reply = request(app, Method::POST, url(endpoint)?, Some(&Query::new()))?
        .header(header::REFERER, target.as_str())
        .header(header::ORIGIN, base(site))
        .json(
            &json!({"method":"rategallery","gid":id,"token":token,"rating":rating,
            "apiuid":uid,"apikey":key}),
        )
        .send()
        .await?
        .error_for_status()?;
    let data: Value = reply.json().await?;
    if let Some(message) = data["error"].as_str() {
        return Err(error(502, message.to_owned()));
    }
    if data["rating_avg"].is_null() || data["rating_cnt"].is_null() {
        return Err(error(502, "评分失败"));
    }
    Ok(json!({"rating":data["rating_avg"],"ratingCount":data["rating_cnt"]}))
}

pub(crate) async fn page(
    app: &App,
    site: &str,
    gid: &str,
    token: &str,
    page: &str,
    nl: &str,
    width: u32,
) -> Result<Value> {
    if !valid_gallery(gid, token) || !matches(r"^\d+$", page) {
        return Err(error(400, "Invalid page id"));
    }
    let referer = url(&format!("{}/s/{token}/{gid}-{page}", base(site)))?;
    let mut target = referer.clone();
    if matches(r"^[\w-]+$", nl) {
        target.query_pairs_mut().append_pair("nl", nl);
    }
    let jar = if width == 0 {
        Query::new()
    } else {
        Query::from([("uconfig".into(), format!("xr_{width}"))])
    };
    let mut data = parser::page(&html(app, target.clone(), site, jar).await?)?;
    data["src"] = json!(join(&target, string(&data["src"]))?.as_str());
    data["referer"] = json!(referer.as_str());
    Ok(data)
}
pub(crate) async fn favorite(
    app: &App,
    site: &str,
    gid: &str,
    token: &str,
    body: Option<&Value>,
) -> Result<Value> {
    if !valid_gallery(gid, token) {
        return Err(error(400, "Invalid gallery id"));
    }
    let target = url(&format!(
        "{}/gallerypopups.php?gid={gid}&t={token}&act=addfav",
        base(site)
    ))?;
    let Some(body) = body else {
        return Ok(parser::favorites(
            &html(app, target, site, Query::new()).await?,
        ));
    };
    let cat = body["favcat"]
        .as_u64()
        .map(|n| n.to_string())
        .unwrap_or_else(|| string(&body["favcat"]).to_owned());
    if !matches(r"^(?:[0-9]|favdel)$", &cat) {
        return Err(error(400, "Invalid favcat"));
    }
    let note: String = string(&body["note"]).chars().take(200).collect();
    let reply = request(app, Method::POST, target.clone(), Some(&Query::new()))?
        .header(header::REFERER, target.as_str())
        .form(&[
            ("favcat", cat.as_str()),
            ("favnote", &note),
            ("apply", "Apply Changes"),
            ("update", "1"),
        ])
        .send()
        .await?;
    let status = reply.status();
    check_html(&reply.text().await?, site)?;
    if !status.is_success() && !status.is_redirection() {
        return Err(error(502, format!("Upstream HTTP {status}")));
    }
    Ok(json!({"ok":true}))
}
pub(crate) async fn my_tags(
    app: &App,
    site: &str,
    set: &str,
    body: Option<&Value>,
) -> Result<Value> {
    let cfg = app.config();
    if string(&cfg["cookies"]["ipb_member_id"]).is_empty()
        || string(&cfg["cookies"]["ipb_pass_hash"]).is_empty()
    {
        return Err(error(401, "请先在管理页登录 EH 账号"));
    }
    let mut target = url(&format!("{}/mytags", base(site)))?;
    if !set.is_empty() {
        if !matches(r"^\d{1,2}$", set) {
            return Err(error(400, "无效的标签组"));
        }
        target.query_pairs_mut().append_pair("tagset", set);
    }
    let mut added = None;
    let mut removed = None;
    let page = if let Some(body) = body {
        let mut fields = Query::from([("usertag_target".into(), "0".into())]);
        match string(&body["action"]) {
            "add" => {
                let key = tags::resolve_key(app, string(&body["key"]))
                    .await
                    .ok_or_else(|| {
                        error(
                            400,
                            "请选择联想中的标签，或输入可唯一匹配的中文标签或原始标签",
                        )
                    })?;
                let mode = string(&body["mode"]);
                let color = body["color"]
                    .as_str()
                    .filter(|s| s.is_empty() || matches(r"(?i)^#[a-f\d]{6}$", s));
                let weight = body["weight"].as_i64().filter(|n| (-99..=99).contains(n));
                let (Some(color), Some(weight)) = (color, weight) else {
                    return Err(error(400, "请选择站点标签、有效颜色和 -99 至 99 的权重"));
                };
                if !matches!(mode, "flag" | "watch" | "hide") {
                    return Err(error(400, "请选择站点标签、有效颜色和 -99 至 99 的权重"));
                }
                fields.extend([
                    ("usertag_action".into(), "add".into()),
                    ("tagname_new".into(), key.clone()),
                    ("tagcolor_new".into(), color.into()),
                    ("tagweight_new".into(), weight.to_string()),
                ]);
                if mode != "flag" {
                    fields.insert(format!("tag{mode}_new"), "on".into());
                }
                added = Some((key, mode));
            }
            "remove" => {
                let id = string(&body["id"]);
                if !matches(r"^[1-9]\d{0,14}$", id) {
                    return Err(error(400, "无效的标签操作"));
                }
                for (k, v) in [
                    ("usertag_action", "mass"),
                    ("tagname_new", ""),
                    ("tagcolor_new", ""),
                    ("tagweight_new", "10"),
                    ("modify_usertags[]", id),
                ] {
                    fields.insert(k.into(), v.into());
                }
                removed = Some(id);
            }
            _ => return Err(error(400, "无效的标签操作")),
        }
        let reply = request(app, Method::POST, target.clone(), Some(&Query::new()))?
            .header(header::REFERER, target.as_str())
            .header(header::ORIGIN, base(site))
            .form(&fields)
            .send()
            .await?;
        if location(&reply).is_some() {
            html(app, target, site, Query::new()).await?
        } else {
            let status = reply.status();
            let page = reply.text().await?;
            check_html(&page, site)?;
            if !status.is_success() {
                return Err(error(status.as_u16(), format!("Upstream HTTP {status}")));
            }
            page
        }
    } else {
        html(app, target, site, Query::new()).await?
    };
    let mut result = parser::my_tags(&page)?;
    let rows = result["tags"].as_array().unwrap();
    let message = string(&result["message"]);
    if let Some((key, mode)) = added
        && !rows.iter().any(|v| {
            tags::canonical(string(&v["key"])).as_deref() == Some(&key)
                && v["watched"] == (mode == "watch")
                && v["hidden"] == (mode == "hide")
        })
    {
        return Err(error(
            422,
            if message.is_empty() {
                "站点未确认新增。请检查标签名称和标签组容量。"
            } else {
                message
            },
        ));
    }
    if let Some(id) = removed
        && rows.iter().any(|v| v["id"] == id)
    {
        return Err(error(
            422,
            if message.is_empty() {
                "站点未确认删除该标签"
            } else {
                message
            },
        ));
    }
    tags::translate_mine(app, &mut result);
    Ok(result)
}

fn allowed_image(u: &Url) -> bool {
    if !matches!(u.scheme(), "http" | "https") || !u.username().is_empty() || u.password().is_some()
    {
        return false;
    }
    match u.host() {
        Some(url::Host::Domain(host)) => [
            "ehgt.org",
            "e-hentai.org",
            "exhentai.org",
            "hath.network",
            "ehtracker.org",
        ]
        .iter()
        .any(|root| domain(host, root)),
        Some(url::Host::Ipv4(ip)) => {
            let [a, b, _, _] = ip.octets();
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && a != 0
                && a < 224
                && !(a == 100 && (64..=127).contains(&b))
        }
        _ => false,
    }
}
fn allowed_image_for(app: &App, u: &Url) -> bool {
    if allowed_image(u) {
        return true;
    }
    if !matches!(u.scheme(), "http" | "https") || !u.username().is_empty() || u.password().is_some()
    {
        return false;
    }
    matches!(
        u.host(),
        Some(url::Host::Domain(host)) if app.providers.is_allowed_image_host(app, host)
    )
}
pub(crate) async fn image(
    app: &App,
    source: &str,
    referer: Option<&str>,
    seconds: u64,
) -> Result<Upstream> {
    let mut target = url(source)?;

    for _ in 0..4 {
        if !allowed_image_for(app, &target) {
            return Err(error(400, "Image host not allowed"));
        }
        let spec = app.providers.image_fetch_spec(app, &target);
        let default_ref = spec.referer.as_deref().unwrap_or("https://e-hentai.org/");
        let mut req = request(app, Method::GET, target.clone(), Some(&Query::new()))?
            .header(header::REFERER, referer.unwrap_or(default_ref))
            .timeout(Duration::from_secs(seconds));
        if let Some(ua) = spec.user_agent {
            req = req.header(header::USER_AGENT, ua);
        }
        for (k, v) in spec.extra_headers {
            req = req.header(k.as_str(), v);
        }
        let reply = req.send().await?;
        if let Some(loc) = location(&reply) {
            target = join(&target, loc)?;
        } else {
            return Ok(reply);
        }
    }
    Err(error(502, "Too many image redirects"))
}
pub(crate) async fn bounded(mut reply: Upstream, limit: usize) -> Result<Vec<u8>> {
    if reply.content_length().is_some_and(|n| n > limit as u64) {
        return Err(error(502, "文件超过允许的大小"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = reply.chunk().await? {
        if bytes.len() + chunk.len() > limit {
            return Err(error(502, "文件超过允许的大小"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}
pub(crate) async fn image_response(app: &App, query: &Query) -> Result<Response> {
    let headers = [
        (header::CACHE_CONTROL, "private, max-age=86400"),
        (header::CONTENT_SECURITY_POLICY, "sandbox"),
    ];
    let cache_title = q(query, "cache_title").trim().to_owned();
    let cache_chapter = {
        let s = q(query, "cache_chapter").trim();
        (!s.is_empty()).then(|| s.to_owned())
    };
    let cache_page: u64 = q(query, "cache_page").parse().unwrap_or(0);
    let use_cache = !cache_title.is_empty() && cache_page > 0;
    let source_url = {
        let u = q(query, "u").trim();
        if !u.is_empty() { u } else { q(query, "url").trim() }
    }
    .to_owned();
    let use_cover_cache = !use_cache && q(query, "cache_kind") == "cover" && !source_url.is_empty();
    if use_cache {
        let app_c = app.clone();
        let t_c = cache_title.clone();
        let ch_c = cache_chapter.clone();
        if let Ok(Some((bytes, cached_mime))) =
            tokio::task::spawn_blocking(move || cache::read_page(&app_c, &t_c, ch_c.as_deref(), cache_page)).await
        {
            return Ok((headers, [(header::CONTENT_TYPE, cached_mime)], bytes).into_response());
        }
    } else if use_cover_cache {
        let (bytes, mime) = fetch_cover_bytes(app, &source_url).await?;
        return Ok((headers, [(header::CONTENT_TYPE, mime)], bytes).into_response());
    }

    let reply = image(app, &source_url, None, 60).await?;
    let mime = reply
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|h| h.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    let status = reply.status();
    if !status.is_success() || !mime.starts_with("image/") {
        let message = bounded(reply, 64 * 1024)
            .await
            .ok()
            .map(|b| {
                let re = cached_regex(r"<[^>]+>");
                re.replace_all(&String::from_utf8_lossy(&b), " ")
                    .trim()
                    .chars()
                    .take(200)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty());
        return Err(error(
            if status.is_success() {
                502
            } else {
                status.as_u16()
            },
            message.unwrap_or_else(|| format!("Upstream HTTP {status}")),
        ));
    }
    let width = width(q(query, "width").parse().ok()).unwrap_or(0);
    let descramble = app.providers.descramble_segments(app, query);
    if descramble > 1 || width > 0 {
        let bytes = images::jpeg_with_descramble(app, reply, width, descramble).await?;
        if use_cache {
            let app_c = app.clone();
            let bytes_c = bytes.clone();
            tokio::task::spawn_blocking(move || {
                cache::put_page(
                    &app_c,
                    &cache_title,
                    cache_chapter.as_deref(),
                    cache_page,
                    "image/jpeg",
                    &bytes_c,
                );
            });
        }
        return Ok((headers, [(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response());
    }
    if use_cache {
        let bytes = bounded(reply, 64 * 1024 * 1024).await?;
        let app_c = app.clone();
        let bytes_c = bytes.clone();
        let mime_c = mime.clone();
        tokio::task::spawn_blocking(move || {
            cache::put_page(
                &app_c,
                &cache_title,
                cache_chapter.as_deref(),
                cache_page,
                &mime_c,
                &bytes_c,
            );
        });
        return Ok((headers, [(header::CONTENT_TYPE, mime)], bytes).into_response());
    }
    let len = reply.content_length();
    let mut res = (
        headers,
        [(header::CONTENT_TYPE, mime)],
        Body::from_stream(reply.bytes_stream()),
    )
        .into_response();
    if let Some(n) = len {
        res.headers_mut().insert(header::CONTENT_LENGTH, n.into());
    }
    Ok(res)
}

struct InFlightCover {
    notify: tokio::sync::Notify,
    result: Mutex<Option<std::result::Result<(Vec<u8>, String), (u16, String)>>>,
}

static INFLIGHT_COVERS: std::sync::LazyLock<Mutex<HashMap<String, Arc<InFlightCover>>>> =
    std::sync::LazyLock::new(Default::default);

/// Fetches a cover image's raw bytes (preferring local cover cache; coalescing duplicate
/// concurrent requests via singleflight; writing back to disk asynchronously so callers never
/// block on disk I/O).
pub(crate) async fn fetch_cover_bytes(app: &App, url: &str) -> Result<(Vec<u8>, String)> {
    let url_trimmed = url.trim();
    if url_trimmed.is_empty() {
        return Err(error(400, "封面地址为空"));
    }
    let app_c = app.clone();
    let url_c = url_trimmed.to_owned();
    if let Ok(Some((bytes, cached_mime))) =
        tokio::task::spawn_blocking(move || cache::read_cover(&app_c, &url_c)).await
    {
        return Ok((bytes, cached_mime.to_owned()));
    }

    // Singleflight deduplication so concurrent browser + backend cover requests fetch only once!
    let (entry, is_leader) = {
        let mut map = INFLIGHT_COVERS.lock().unwrap();
        if let Some(existing) = map.get(url_trimmed) {
            (existing.clone(), false)
        } else {
            let created = Arc::new(InFlightCover {
                notify: tokio::sync::Notify::new(),
                result: Mutex::new(None),
            });
            map.insert(url_trimmed.to_owned(), created.clone());
            (created, true)
        }
    };

    if !is_leader {
        loop {
            let notified = entry.notify.notified();
            if let Some(res) = entry.result.lock().unwrap().clone() {
                return res.map_err(|(code, msg)| error(code, msg));
            }
            notified.await;
        }
    }

    let fetched: Result<(Vec<u8>, String)> = async {
        let reply = image(app, url_trimmed, None, 20).await?;
        let mime = reply
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .unwrap_or("image/jpeg")
            .to_owned();
        let status = reply.status();
        if !status.is_success() || !mime.starts_with("image/") {
            return Err(error(
                if status.is_success() { 502 } else { status.as_u16() },
                format!("获取封面失败：HTTP {status}"),
            ));
        }
        let bytes = bounded(reply, 16 * 1024 * 1024).await?;
        Ok((bytes, mime))
    }
    .await;

    let cached_res = match &fetched {
        Ok(pair) => Ok(pair.clone()),
        Err(e) => Err((e.0, e.1.clone())),
    };
    *entry.result.lock().unwrap() = Some(cached_res);
    entry.notify.notify_waiters();
    INFLIGHT_COVERS.lock().unwrap().remove(url_trimmed);

    if let Ok((ref bytes, ref mime)) = fetched {
        let app_c = app.clone();
        let url_c = url_trimmed.to_owned();
        let mime_c = mime.clone();
        let bytes_c = bytes.clone();
        tokio::task::spawn_blocking(move || {
            cache::put_cover(&app_c, &url_c, &mime_c, &bytes_c);
        });
    }
    fetched
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advanced_search_maps_filters_and_pagination() {
        let query = [
            ("type", "watched"),
            ("search", "example"),
            ("cats", "manga,artistcg"),
            ("minRating", "4"),
            ("minPages", "20"),
            ("maxPages", "80"),
            ("torrents", "1"),
            ("ignoreLanguage", "1"),
            ("next", "123"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let target = list_url("ex", &query).unwrap();
        assert_eq!(target.path(), "/watched");
        let params: Query = target.query_pairs().into_owned().collect();
        for (key, value) in [
            ("f_search", "example"),
            ("f_cats", "1011"),
            ("f_sr", "on"),
            ("f_srdd", "4"),
            ("f_spf", "20"),
            ("f_spt", "80"),
            ("f_sto", "on"),
            ("f_sfl", "on"),
            ("next", "123"),
        ] {
            assert_eq!(params[key], value);
        }
    }

    #[test]
    fn image_hosts_match_service_domains_and_public_ipv4_only() {
        for permitted in ["https://cdn.hath.network/a.jpg", "http://1.2.3.4/a.jpg"] {
            assert!(allowed_image(&url(permitted).unwrap()));
        }
        for denied in [
            "https://hath.network.example.com/a",
            "https://user@hath.network/a",
            "http://127.0.0.1/a",
            "http://192.168.2.1/a",
            "http://[::1]/a",
        ] {
            assert!(!allowed_image(&url(denied).unwrap()));
        }
    }
}
