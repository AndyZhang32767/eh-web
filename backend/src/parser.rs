use super::*;
use scraper::{ElementRef, Html, Selector};
use std::collections::HashSet;

fn cached_selector(selector: &str) -> &'static Selector {
    static CACHE: OnceLock<Mutex<HashMap<String, &'static Selector>>> = OnceLock::new();
    let mut cache = CACHE.get_or_init(Default::default).lock().unwrap();
    if let Some(&sel) = cache.get(selector) {
        return sel;
    }
    let sel: &'static Selector =
        Box::leak(Box::new(Selector::parse(selector).expect("valid selector")));
    cache.insert(selector.to_owned(), sel);
    sel
}
fn select<'a>(root: ElementRef<'a>, selector: &str) -> impl Iterator<Item = ElementRef<'a>> {
    root.select(cached_selector(selector))
}
fn first<'a>(root: ElementRef<'a>, selector: &str) -> Option<ElementRef<'a>> {
    root.select(cached_selector(selector)).next()
}
fn attr<'a>(root: ElementRef<'a>, selector: &str, key: &str) -> Option<&'a str> {
    first(root, selector)?.attr(key)
}
fn text(el: ElementRef<'_>) -> String {
    el.text()
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn field(root: ElementRef<'_>, selector: &str) -> String {
    first(root, selector).map(text).unwrap_or_default()
}
fn capture<'a>(pattern: &'static str, source: &'a str) -> Option<&'a str> {
    Some(
        cached_regex(pattern)
            .captures(source)?
            .get(1)?
            .as_str(),
    )
}

pub(super) struct Listing {
    pub items: Vec<(u64, String)>,
    pub fields: Value,
}
pub(super) fn list(html: &str) -> Listing {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    let mut seen = HashSet::new();
    let re = cached_regex(r"https?://(?:e-|ex)hentai\.org/g/(\d+)/([0-9a-f]{10})/");
    let items: Vec<_> = select(root, "a[href]")
        .filter_map(|a| {
            let m = re.captures(a.attr("href")?)?;
            let gid = m[1].parse().ok()?;
            seen.insert(gid).then(|| (gid, m[2].to_owned()))
        })
        .collect();
    let cursor = |key: &str| {
        let href = attr(root, &format!("#u{key}"), "href")
            .or_else(|| attr(root, &format!("#d{key}"), "href"))?;
        Url::parse("https://e-hentai.org/")
            .ok()?
            .join(href)
            .ok()?
            .query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    };
    let fav_cats: Vec<_> = select(root, ".nosel .fp")
        .take(10)
        .enumerate()
        .filter_map(|(index, e)| {
            let name = select(e, "div").last().map(text).unwrap_or_default();
            (!name.is_empty()).then(|| json!({"index":index,"name":name,"count":field(e,"div")}))
        })
        .collect();
    let mut notice = first(root, ".searchtext").map(text);
    if items.is_empty()
        && (field(root, ".itg, #iw")
            .to_lowercase()
            .contains("no hits found")
            || html.to_lowercase().contains("no unfiltered results"))
    {
        notice = Some("No hits found".into());
    }
    Listing {
        items,
        fields: json!({"next":cursor("next"),"prev":cursor("prev"),"favCats":fav_cats,"notice":notice}),
    }
}
fn sprite(style: &str) -> Value {
    let Some(url) = capture(r"url\(([^)]+)\)", style) else {
        return Value::Null;
    };
    let re = cached_regex(r"\)\s*(-?\d+)(?:px)?\s+(-?\d+)(?:px)?");
    let pos = re.captures(style);
    let position = |i: usize| {
        pos.as_ref()
            .and_then(|p| p[i].parse::<i32>().ok())
            .unwrap_or(0)
    };
    json!({"url":url.replace(['\'','"'],""),"x":position(1),"y":position(2),
        "w":capture(r"width:\s*(\d+)px",style).and_then(|v|v.parse::<u32>().ok()),
        "h":capture(r"height:\s*(\d+)px",style).and_then(|v|v.parse::<u32>().ok())})
}
pub(super) fn gallery(html: &str) -> Result<Value> {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    if first(root, "#gn").is_none() {
        let msg = field(root, ".d p");
        return Err(error(
            502,
            if msg.is_empty() {
                let body = field(root, "body");
                if body.is_empty() {
                    "Gallery not found".into()
                } else {
                    body.chars().take(200).collect()
                }
            } else {
                msg
            },
        ));
    }
    let info: HashMap<_, _> = select(root, "#gdd tr")
        .filter_map(|tr| {
            let key = field(tr, ".gdt1").trim_end_matches(':').to_owned();
            (!key.is_empty()).then(|| (key, field(tr, ".gdt2")))
        })
        .collect();
    let tags: Vec<_> = select(root, "#taglist tr")
        .map(|tr| {
            let namespace = field(tr, ".tc").trim_end_matches(':').to_owned();
            let tags: Vec<_> = select(tr, "td")
                .last()
                .into_iter()
                .flat_map(|td| select(td, "div"))
                .filter_map(|e| {
                    let name = text(e);
                    (!name.is_empty())
                        .then(|| json!({"name":name,"weak":e.value().classes().any(|c|c=="gtw")}))
                })
                .collect();
            json!({"namespace":if namespace.is_empty(){"misc"}else{&namespace},"tags":tags})
        })
        .collect();
    let re = cached_regex(r"/s/([0-9a-f]{10})/\d+-(\d+)");
    let thumbs:Vec<_>=select(root,"#gdt a[href]").filter_map(|a| {
        let m=re.captures(a.attr("href")?)?;
        let page=m[2].parse::<u64>().ok()?;
        let div=first(a,"div[style]");
        let img=first(a,"img");
        let image=if let Some(style)=div.and_then(|e|e.attr("style")) {sprite(style)}
            else if let Some(url)=img.and_then(|e|e.attr("src")) {json!({"url":url,"x":0,"y":0,"w":null,"h":null})}
            else {Value::Null};
        Some(json!({"page":page,"ptoken":&m[1],"title":div.and_then(|e|e.attr("title")).or_else(||img.and_then(|e|e.attr("title"))).unwrap_or_default(),"sprite":image}))
    }).collect();
    let page_count = select(root, "table.ptt td a")
        .filter_map(|e| text(e).parse::<u64>().ok())
        .max()
        .unwrap_or(1);
    let current = field(root, "table.ptt td.ptds a")
        .parse::<u64>()
        .unwrap_or(1)
        .saturating_sub(1);
    let br = cached_regex(r"(?i)<br\s*/?>");
    let comments:Vec<_>=select(root,"#cdiv .c1").map(|e|{
        let body=first(e,".c6").map(|e|e.inner_html()).unwrap_or_default();
        let doc=Html::parse_fragment(&br.replace_all(&body,"\n"));
        json!({"head":field(e,".c3"),"score":field(e,".c5 span"),"text":doc.root_element().text().collect::<String>().trim()})
    }).collect();
    let cover = attr(root, "#gd1 div", "style")
        .and_then(|s| capture(r"url\(([^)]+)\)", s))
        .or_else(|| attr(root, "#gd1 img", "src"));
    let fav = field(root, "#favoritelink");
    let favorited = !fav.is_empty() && !fav.to_lowercase().contains("add to favorites");
    let pages = info
        .get("Length")
        .and_then(|s| capture(r"(\d+)\s+pages?", s))
        .and_then(|n| n.parse().ok())
        .unwrap_or(thumbs.len());
    let uploader = field(root, "#gdn a");
    Ok(
        json!({"title":field(root,"#gn"),"titleJpn":field(root,"#gj"),"category":field(root,"#gdc"),
        "uploader":if uploader.is_empty(){field(root,"#gdn")}else{uploader},"cover":cover,"info":info,"pages":pages,
        "rating":capture(r"var average_rating = ([\d.]+)",html).and_then(|v|v.parse::<f64>().ok()),
        "ratingCount":field(root,"#rating_count").parse::<u64>().unwrap_or(0),"favorited":favorited,
        "favoriteName":favorited.then_some(fav),"tags":tags,"thumbs":thumbs,"detailPageCount":page_count,"detailPage":current,"comments":comments}),
    )
}
pub(super) fn page(html: &str) -> Result<Value> {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    let src = attr(root, "#img", "src")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            let message = field(root, "body").chars().take(300).collect::<String>();
            error(
                502,
                if message.is_empty() {
                    "Image not found".into()
                } else {
                    message
                },
            )
        })?;
    let handler = attr(root, "#loadfail", "onclick")
        .or_else(|| attr(root, "a[onclick*='nl(']", "onclick"))
        .unwrap_or_default();
    let re = cached_regex(r#"\bnl\s*\(\s*(?:'([\w-]+)'|"([\w-]+)")\s*\)"#);
    let key = |source| {
        re.captures(source)
            .and_then(|c| c.get(1).or_else(|| c.get(2)))
            .map(|m| m.as_str())
    };
    Ok(
        json!({"src":src,"nl":key(handler).or_else(||key(html)),"info":field(root,"#i4 div"),"original":attr(root,"a[href*='/fullimg']","href")}),
    )
}
pub(super) fn rating_auth(html: &str) -> Option<(u64, &str)> {
    let uid = capture(r#"\bvar\s+apiuid\s*=\s*["']?(\d+)"#, html)?
        .parse()
        .ok()?;
    let key = capture(r#"\bvar\s+apikey\s*=\s*["']([\w-]+)["']"#, html)?;
    (uid > 0).then_some((uid, key))
}

pub(super) fn favorites(html: &str) -> Value {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    let cats: Vec<_> = select(root, "input[name='favcat']")
        .map(|e| {
            // Stop before the common container holding every category.
            let label = e
                .ancestors()
                .filter_map(ElementRef::wrap)
                .take_while(|row| select(*row, "input[name='favcat']").nth(1).is_none())
                .map(text)
                .find(|name| !name.is_empty())
                .unwrap_or_default();
            json!({"value":e.attr("value"),"name":label,"checked":e.attr("checked").is_some()})
        })
        .collect();
    json!({"cats":cats,"note":first(root,"textarea[name='favnote']").map(|e|e.text().collect::<String>()).unwrap_or_default()})
}

pub(super) fn my_tags(html: &str) -> Result<Value> {
    let doc = Html::parse_document(html);
    let root = doc.root_element();
    let outer = first(root, "#usertags_outer")
        .ok_or_else(|| error(502, "无法读取站点「我的标签」，请检查站点账号和访问权限"))?;
    let sets: Vec<_> = select(root, "#tagset_outer select option")
        .filter_map(|e| {
            let id = e.attr("value")?;
            matches(r"^\d+$", id)
                .then(|| json!({"id":id,"name":text(e),"selected":e.attr("selected").is_some()}))
        })
        .collect();
    let tags:Vec<_>=outer.child_elements().filter_map(|e|{
        let id=e.attr("id")?.strip_prefix("usertag_")?;
        if !matches(r"^[1-9]\d*$",id) {return None}
        let key=attr(e,&format!("#tagpreview_{id}"),"title")?;
        let color=first(e,&format!("#tagcolor_{id}"));
        Some(json!({"id":id,"key":key,"watched":attr(e,&format!("#tagwatch_{id}"),"checked").is_some(),
            "hidden":attr(e,&format!("#taghide_{id}"),"checked").is_some(),
            "color":color.and_then(|e|e.attr("value").filter(|v|!v.is_empty()).or_else(||e.attr("placeholder"))).unwrap_or_default(),
            "weight":attr(e,&format!("#tagweight_{id}"),"value").and_then(|v|v.parse::<i32>().ok()).unwrap_or(10)}))
    }).collect();
    Ok(json!({"sets":sets,"tags":tags,"message":field(root,"#msg, div.d p")}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorite_names_are_scoped_to_one_row() {
        let data = favorites(r#"<div><div><span><input name="favcat" value="0"></span>First</div>
            <div><input name="favcat" value="1" checked>Second</div></div>"#);
        assert_eq!(data["cats"][0]["name"], "First");
        assert_eq!(data["cats"][1]["name"], "Second");
        assert_eq!(data["cats"][1]["checked"], true);
    }

    #[test]
    fn rating_requires_a_logged_in_user() {
        assert_eq!(rating_auth("var apiuid = 12; var apikey = 'abc';"), Some((12, "abc")));
        assert_eq!(rating_auth("var apiuid = 0; var apikey = 'abc';"), None);
    }

    #[test]
    fn listing_preserves_order_and_extracts_cursor() {
        let parsed = list(
            r#"
            <a href="https://e-hentai.org/g/123/aaaaaaaaaa/">one</a>
            <a href="https://e-hentai.org/g/123/aaaaaaaaaa/">duplicate</a>
            <a href="https://e-hentai.org/g/456/bbbbbbbbbb/">two</a>
            <a id="unext" href="/?f_search=a&amp;next=456">next</a>
        "#,
        );
        assert_eq!(
            parsed.items,
            vec![(123, "aaaaaaaaaa".into()), (456, "bbbbbbbbbb".into())]
        );
        assert_eq!(parsed.fields["next"], "456");
    }

    #[test]
    fn gallery_keeps_sprite_offsets_pagination_and_comment_breaks() {
        let data = gallery(r#"
            <h1 id="gn">Test &amp; gallery</h1>
            <table id="gdd"><tr><td class="gdt1">Length:</td><td class="gdt2">42 pages</td></tr></table>
            <div id="gdt"><a href="/s/aaaaaaaaaa/123-1"><div title="Page 1"
                style="width:200px;height:280px;background:url(https://s.hath.network/t.webp) -200px 0"></div></a></div>
            <table class="ptt"><tr><td class="ptds"><a>2</a></td><td><a>3</a></td></tr></table>
            <div id="cdiv"><div class="c1"><div class="c6">one<br>two</div></div></div>
        "#).unwrap();
        assert_eq!(data["title"], "Test & gallery");
        assert_eq!(data["pages"], 42);
        assert_eq!(data["thumbs"][0]["sprite"]["x"], -200);
        assert_eq!(data["detailPage"], 1);
        assert_eq!(data["detailPageCount"], 3);
        assert_eq!(data["comments"][0]["text"], "one\ntwo");
    }

    #[test]
    fn image_page_uses_display_image_and_prioritizes_reload_button() {
        let data = page(
            r#"
            <script>var sample = "nl('unrelated')";</script>
            <img id="img" src="https://img.hath.network/display.jpg">
            <a id="loadfail" onclick="return nl('actual-key')">Reload</a>
            <a href="/fullimg/123">Original</a>
        "#,
        )
        .unwrap();
        assert_eq!(data["src"], "https://img.hath.network/display.jpg");
        assert_eq!(data["original"], "/fullimg/123");
        assert_eq!(data["nl"], "actual-key");
    }
}
