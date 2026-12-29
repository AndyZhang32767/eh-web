use super::relevance::{RankableWork, RankedWorkResult};
use crate::{App, gallery_index::UgiWorkCluster, models::GallerySummary};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::{LazyLock, Mutex};

pub fn settings(v: &Value) -> Value {
    let mut result = json!({"eh":4.0,"ex":4.0,"nh":200,"jm":200,"color":true,"minimum":0.9,"chroma":15,"ratio":0.1,"rate":0.01});
    for (key, max) in [
        ("eh", 5.),
        ("ex", 5.),
        ("nh", 1e12),
        ("jm", 1e12),
        ("minimum", 1.),
        ("chroma", 255.),
        ("ratio", 1.),
        ("rate", 0.05),
    ] {
        if let Some(n) = v[key].as_f64() {
            result[key] = json!(n.clamp(if key == "rate" { 0.01 } else { 0. }, max));
        }
    }
    result["color"] = json!(v["color"].as_bool().unwrap_or(true));
    result
}

pub fn popularity(g: &GallerySummary) -> Option<f64> {
    let keys = match g.provider_id.as_str() {
        "nh" | "nhentai" => return g.favorites.map(|n| n as f64),
        "jm" | "jmcomic" => ["likes", "likeCount", "likesCount"],
        _ => return None,
    };
    keys.iter()
        .find_map(|k| g.extra.get(*k)?.as_f64())
        .filter(|n| *n >= 0.)
}

fn metric(site: &str, rating: Option<f64>, count: Option<f64>, p: &Value) -> Option<(f64, f64)> {
    let (value, key) = match site {
        "eh" | "e-hentai" => (rating?, "eh"),
        "ex" | "exhentai" => (rating?, "ex"),
        "nh" | "nhentai" => (count?, "nh"),
        "jm" | "jmcomic" => (count?, "jm"),
        _ => return None,
    };
    if !value.is_finite() || value < 0. || (matches!(key, "eh" | "ex") && value > 5.) {
        return None;
    }
    let min = p[key]
        .as_f64()
        .unwrap_or(if rating.is_some() && matches!(key, "eh" | "ex") {
            4.
        } else {
            200.
        });
    let stars = if matches!(key, "nh" | "jm") {
        (4. + (value.max(1.) / min.max(1.)).log10()).min(5.)
    } else {
        value
    };
    Some((value - min, stars))
}

pub fn score(cl: &UgiWorkCluster, cfg: &Value) -> Option<f64> {
    score_with_policy(cl, &cfg["search"]["admission"])
}

fn score_with_policy(cl: &UgiWorkCluster, p: &Value) -> Option<f64> {
    let g = &cl.representative;
    if let Some((margin, stars)) = metric(&g.provider_id, g.rating, popularity(g), p) {
        return (margin >= 0.).then_some(stars);
    }
    cl.editions
        .iter()
        .flat_map(|ed| &ed.galleries)
        .filter_map(|e| {
            metric(
                &e.provider_id,
                e.rating,
                g.extra
                    .get("editionPopularity")
                    .and_then(|v| v.get(&e.provider_id))
                    .and_then(Value::as_f64),
                p,
            )
        })
        .filter(|(margin, _)| *margin >= 0.)
        .map(|(_, stars)| stars)
        .reduce(f64::max)
}

/// Hold lower-quality candidates locally until every provider and the current
/// display buffer are exhausted. Missing metrics never count as numeric zero.
#[derive(Clone, Debug, Default)]
pub(super) struct SearchTiers {
    queues: [VecDeque<RankableWork>; 3],
    pub level: usize,
    pub failed: bool,
}

impl SearchTiers {
    pub fn collect(
        &mut self,
        works: Vec<RankableWork>,
        cfg: &Value,
        exact: bool,
    ) -> Vec<RankableWork> {
        if exact {
            return works;
        }
        let mut policy = settings(&cfg["search"]["admission"]);
        let mut ready = Vec::new();
        let mut waiting = Vec::new();
        for work in works {
            if eligible(&work.cluster, cfg) {
                ready.push(work);
            } else {
                waiting.push(work);
            }
        }
        for (level, likes, stars) in [(1, 100., 3.), (2, 0., 0.)] {
            for (key, limit) in [("jm", likes), ("eh", stars), ("ex", stars)] {
                policy[key] = json!(policy[key].as_f64().unwrap_or(limit).min(limit));
            }
            let mut rest = Vec::new();
            for mut work in waiting {
                if let Some(score) = score_with_policy(&work.cluster, &policy) {
                    work.raw_rating = Some(score);
                    self.queues[level].push_back(work);
                } else {
                    rest.push(work);
                }
            }
            waiting = rest;
        }
        ready
    }

    pub fn has_more(&self) -> bool {
        !self.failed && self.queues.iter().any(|q| !q.is_empty())
    }

    pub fn take(&mut self, upstream: bool, buffered: bool, limit: usize) -> Vec<RankableWork> {
        if upstream || buffered || !self.has_more() {
            return Vec::new();
        }
        while self.queues[self.level].is_empty() {
            self.level += 1;
        }
        let queue = &mut self.queues[self.level];
        queue.drain(..limit.min(queue.len())).collect()
    }
}

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
static RECALLED: AtomicU64 = AtomicU64::new(0);
static BELOW: AtomicU64 = AtomicU64::new(0);
static MISSING: AtomicU64 = AtomicU64::new(0);
static LOOKUPS: AtomicU64 = AtomicU64::new(0);
static HITS: AtomicU64 = AtomicU64::new(0);
static COLOR: AtomicU64 = AtomicU64::new(0);
static GRAY: AtomicU64 = AtomicU64::new(0);
static UNKNOWN: AtomicU64 = AtomicU64::new(0);
static OUTPUT: AtomicU64 = AtomicU64::new(0);
static MONO: AtomicU64 = AtomicU64::new(0);
static EXPLORE: AtomicU64 = AtomicU64::new(0);
static FILTER_MS: AtomicU64 = AtomicU64::new(0);
static FIRST_MS: AtomicU64 = AtomicU64::new(0);
pub fn first(ms: u64) {
    FIRST_MS.store(ms, Relaxed);
}
pub fn stats() -> Value {
    let total = OUTPUT.load(Relaxed) as f64;
    json!({"recalled":RECALLED.load(Relaxed),"below":BELOW.load(Relaxed),"missing":MISSING.load(Relaxed),
        "color":COLOR.load(Relaxed),"gray":GRAY.load(Relaxed),"unknown":UNKNOWN.load(Relaxed),
        "hitPct":100.*HITS.load(Relaxed) as f64/LOOKUPS.load(Relaxed).max(1) as f64,
        "colorPct":if total>0. {100.-100.*MONO.load(Relaxed) as f64/total} else {0.},
        "explorePct":100.*EXPLORE.load(Relaxed) as f64/total.max(1.),
        "filterMs":FILTER_MS.load(Relaxed),"firstMs":FIRST_MS.load(Relaxed)})
}
pub fn eligible(cl: &UgiWorkCluster, cfg: &Value) -> bool {
    RECALLED.fetch_add(1, Relaxed);
    if score(cl, cfg).is_some() {
        return true;
    }
    let g = &cl.representative;
    let known =
        metric(
            &g.provider_id,
            g.rating,
            popularity(g),
            &cfg["search"]["admission"],
        )
        .is_some()
            || cl.editions.iter().flat_map(|ed| &ed.galleries).any(|e| {
                metric(&e.provider_id, e.rating, None, &cfg["search"]["admission"]).is_some()
            });
    (if known { &BELOW } else { &MISSING }).fetch_add(1, Relaxed);
    false
}

fn sample(img: &image::DynamicImage, n: u32, threshold: u8) -> f64 {
    use image::GenericImageView;
    let mut hits = 0;
    for y in 0..n {
        for x in 0..n {
            let [r, g, b, a] = img
                .get_pixel(
                    ((2 * x + 1) as u64 * img.width() as u64 / (2 * n) as u64) as u32,
                    ((2 * y + 1) as u64 * img.height() as u64 / (2 * n) as u64) as u32,
                )
                .0;
            if a >= 128 && r.max(g).max(b) - r.min(g).min(b) > threshold {
                hits += 1;
            }
        }
    }
    hits as f64 / (n * n) as f64
}

fn detect(img: &image::DynamicImage, threshold: u8, min: f64) -> (f64, u32) {
    let ratio = sample(img, 8, threshold);
    if (ratio - min).abs() <= 0.04 {
        (sample(img, 16, threshold), 256)
    } else {
        (ratio, 64)
    }
}

type ColorCache = HashMap<(String, u8, u64), (f64, u32)>;
static COLORS: LazyLock<Mutex<ColorCache>> = LazyLock::new(Default::default);

fn store(key: (String, u8, u64), result: (f64, u32)) {
    let mut cache = COLORS.lock().unwrap();
    if cache.len() >= 50000 {
        if let Some(oldest) = cache.keys().next().cloned() {
            cache.remove(&oldest);
        }
    }
    cache.insert(key, result);
}

// The UGI decoder already holds an oriented RGB image on a fingerprint miss.
pub(crate) fn remember(sha: &[u8], img: &image::DynamicImage) {
    store(
        (hex::encode(sha), 15, 0.1f64.to_bits()),
        detect(img, 15, 0.1),
    );
}

pub async fn inspect(app: &App, items: &mut Vec<RankedWorkResult>, p: &Value) {
    if !p["color"].as_bool().unwrap_or(true) {
        return;
    }
    let start = std::time::Instant::now();
    let threshold = p["chroma"].as_f64().unwrap_or(15.) as u8;
    let min = p["ratio"].as_f64().unwrap_or(0.1);
    let base_conc = app.config()["search"]["maxConcurrency"]
        .as_u64()
        .unwrap_or(3)
        .clamp(1, 8) as usize;
    let concurrency = (base_conc * 3).clamp(8, 12);
    let timeout =
        std::time::Duration::from_millis(p["timeoutMs"].as_u64().unwrap_or(4000).min(4500));
    let jobs = stream::iter(std::mem::take(items))
        .map(|mut item| async move {
            let g = &mut item.cluster.representative;
            // Fast path: reuse persisted color ratio when threshold matches, re-evaluating against `min`.
            if g.extra.get("colorDetectionVersion").and_then(Value::as_u64) == Some(1)
                && g.extra
                    .get("colorThreshold")
                    .and_then(Value::as_u64)
                    .unwrap_or(15)
                    == u64::from(threshold)
                && let Some(ratio) = g.extra.get("coverColorRatio").and_then(Value::as_f64)
            {
                g.extra.insert(
                    "coverColorType".into(),
                    json!(if ratio >= min { "color" } else { "grayscale" }),
                );
                return Some(item);
            }
            LOOKUPS.fetch_add(1, Relaxed);
            let url = g.thumb.as_deref()?;
            if !(url.starts_with("https://") || url.starts_with("http://")) {
                return None;
            }
            let identity = crate::gallery_index::cover_url_key(url);
            let key = (identity, threshold, min.to_bits());
            // Fast lock-free cache check before acquiring per-cover async serialization mutex.
            let fast_hit = COLORS.lock().unwrap().get(&key).copied();
            let (ratio, count) = if let Some(hit) = fast_hit {
                HITS.fetch_add(1, Relaxed);
                hit
            } else {
                // Serialize misses for identical covers across concurrent sessions.
                static LOCKS: LazyLock<Vec<tokio::sync::Mutex<()>>> =
                    LazyLock::new(|| (0..256).map(|_| tokio::sync::Mutex::new(())).collect());
                let _guard = LOCKS[key
                    .0
                    .bytes()
                    .fold(0u8, |a, b| a.wrapping_mul(31).wrapping_add(b))
                    as usize]
                    .lock()
                    .await;
                let by_url = COLORS.lock().unwrap().get(&key).copied();
                let cached = by_url.or_else(|| {
                    let sha = app.ugi.get_cover_url_fingerprint(url)?.sha256_hex();
                    COLORS
                        .lock()
                        .unwrap()
                        .get(&(sha, threshold, min.to_bits()))
                        .copied()
                });
                if let Some(hit) = cached {
                    HITS.fetch_add(1, Relaxed);
                    hit
                } else {
                    let (bytes, _) = tokio::time::timeout(
                        timeout,
                        crate::providers::eh::client::fetch_cover_bytes(app, url),
                    )
                    .await
                    .ok()?
                    .ok()?;
                    tokio::task::spawn_blocking(move || {
                        use sha2::{Digest, Sha256};
                        let content_key = (
                            hex::encode(Sha256::digest(&bytes)),
                            threshold,
                            min.to_bits(),
                        );
                        if let Some(hit) = COLORS.lock().unwrap().get(&content_key).copied() {
                            HITS.fetch_add(1, Relaxed);
                            return Some(hit);
                        }
                        let img = crate::gallery_index::fingerprint::decode_cover(&bytes)?;
                        let result = detect(&img, threshold, min);
                        store(content_key, result);
                        Some(result)
                    })
                    .await
                    .ok()??
                }
            };
            store(key, (ratio, count));
            (if ratio >= min { &COLOR } else { &GRAY }).fetch_add(1, Relaxed);
            g.extra.insert(
                "coverColorType".into(),
                json!(if ratio >= min { "color" } else { "grayscale" }),
            );
            g.extra.insert("coverColorRatio".into(), json!(ratio));
            g.extra.insert("colorSampleCount".into(), json!(count));
            g.extra.insert("colorThreshold".into(), json!(threshold));
            g.extra.insert("colorDetectionVersion".into(), json!(1));
            Some(item)
        })
        .buffered(concurrency);
    futures_util::pin_mut!(jobs);
    while let Some(result) = jobs.next().await {
        if let Some(item) = result {
            items.push(item);
        } else {
            UNKNOWN.fetch_add(1, Relaxed);
        }
    }
    FILTER_MS.fetch_add(start.elapsed().as_millis() as u64, Relaxed);
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Budget {
    total: usize,
    gray: usize,
    explore: usize,
}
impl Budget {
    pub fn preview(&mut self, item: &RankedWorkResult, p: &Value) -> bool {
        self.check(item, p, false)
    }
    pub fn allows(self, item: &RankedWorkResult, p: &Value) -> bool {
        let mut copy = self;
        copy.check(item, p, false)
    }
    pub fn accept(&mut self, item: &RankedWorkResult, p: &Value) -> bool {
        self.check(item, p, true)
    }
    fn check(&mut self, item: &RankedWorkResult, p: &Value, record: bool) -> bool {
        if p["bypass"] == true {
            return true;
        }
        let gray = if p["color"].as_bool().unwrap_or(true) {
            match item
                .cluster
                .representative
                .extra
                .get("coverColorType")
                .and_then(Value::as_str)
            {
                Some("grayscale") => true,
                Some("color") => false,
                _ => return false,
            }
        } else {
            false
        };
        let explore = matches!(
            item.score.pool.as_str(),
            "recent" | "long_tail" | "new_exploration" | "high_quality_long_tail"
        );
        self.take(gray, explore, p, record)
    }
    fn take(&mut self, gray: bool, explore: bool, p: &Value, record: bool) -> bool {
        let next = (self.total + 1) as f64;
        if gray
            && (self.gray + 1) as f64 > next * (1. - p["minimum"].as_f64().unwrap_or(0.9)) + 1e-9
        {
            return false;
        }
        if explore && (self.explore + 1) as f64 > next * p["rate"].as_f64().unwrap_or(0.01) + 1e-9 {
            return false;
        }
        if record {
            OUTPUT.fetch_add(1, Relaxed);
            MONO.fetch_add(gray as u64, Relaxed);
            EXPLORE.fetch_add(explore as u64, Relaxed);
        }
        self.total += 1;
        self.gray += gray as usize;
        self.explore += explore as usize;
        true
    }
}

pub async fn screen_queue(app: &App, items: &mut Vec<RankedWorkResult>) {
    let cfg = app.config();
    let p = settings(&cfg["search"]["admission"]);
    items.retain(|i| eligible(&i.cluster, &cfg));
    inspect(app, items, &p).await;
    let mut budget = Budget::default();
    items.retain(|i| budget.accept(i, &p));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tiers_wait_for_all_providers_and_buffers() {
        fn work(site: &str, id: &str, value: Value) -> RankableWork {
            let card = GallerySummary::from_legacy_value(site, 0, value);
            let cl = serde_json::from_value(json!({
                "workId":id, "canonicalTitle":id, "authors":[], "isCollection":false,
                "representative":card, "editions":[], "sources":[], "languages":[], "containsWorkIds":[]
            })).unwrap();
            RankableWork::basic(cl, 1.)
        }
        let mut tiers = SearchTiers::default();
        let cfg = Value::Null;
        let first = tiers.collect(vec![
            work("jm", "high", json!({"likes":200})),
            work("jm", "mid", json!({"likes":100})),
            work("jm", "low", json!({"likes":0})),
            work("jm", "unknown", json!({"likes":null})),
        ], &cfg, false);
        assert_eq!(first.len(), 1);
        let mut cursor = crate::search::FederatedCursor::new();
        cursor.set("jm", None);
        cursor.set("eh", Some("next".into()));
        assert!(tiers.take(cursor.has_more(), false, 10).is_empty());
        let last = tiers.collect(vec![
            work("eh", "top", json!({"rating":4.0})),
            work("eh", "middle", json!({"rating":3.0})),
            work("ex", "bottom", json!({"rating":0.0})),
        ], &cfg, false);
        assert_eq!(last.len(), 1);
        cursor.set("eh", None);
        assert!(tiers.take(cursor.has_more(), true, 10).is_empty());
        assert_eq!(tiers.level, 0);
        let mut failed = tiers.clone();
        failed.failed = true;
        assert!(failed.take(false, false, 10).is_empty());
        assert_eq!(tiers.take(false, false, 1)[0].cluster.work_id, "mid");
        assert_eq!(tiers.take(false, false, 10)[0].cluster.work_id, "middle");
        assert_eq!(tiers.level, 1);
        let low = tiers.take(false, false, 10);
        assert_eq!(tiers.level, 2);
        assert_eq!(low.len(), 2);
        assert_eq!(low[0].cluster.work_id, "low");
        assert_eq!(low[1].cluster.work_id, "bottom");
        assert!(!tiers.has_more());
    }

    #[test]
    fn merged_quality_uses_one_source() {
        let mut cl:UgiWorkCluster=serde_json::from_value(json!({
            "workId":"w","canonicalTitle":"title","authors":[],"isCollection":false,
            "representative":GallerySummary::from_legacy_value("hitomi",0,json!({"gid":"9","title":"title"})),
            "editions":[{"editionId":"ed","galleries":[
                {"providerId":"eh","nativeId":"1","token":"","title":"a","canonicalCategories":[],"rating":3.2,"confidence":1.0},
                {"providerId":"ex","nativeId":"2","token":"","title":"b","canonicalCategories":[],"rating":4.2,"confidence":1.0}
            ]}],"sources":[],"languages":[],"containsWorkIds":[]
        })).unwrap();
        assert_eq!(score(&cl, &Value::Null), Some(4.2));
        cl.editions[0].galleries[1].rating = None;
        assert_eq!(score(&cl, &Value::Null), None);
        cl.representative.provider_id = "jm".into();
        cl.representative.extra.insert("likes".into(), json!(199));
        cl.editions[0].galleries[0].rating = Some(5.);
        assert_eq!(score(&cl, &Value::Null), None);
    }
    #[test]
    fn shared_cover_cache() {
        let img = image::DynamicImage::new_rgb8(32, 32);
        let key = ([9; 32], 15u8, 0.1f64.to_bits());
        remember(&key.0, &img);
        assert_eq!(
            COLORS
                .lock()
                .unwrap()
                .get(&(hex::encode(key.0), key.1, key.2)),
            Some(&(0., 64))
        );
    }
    #[test]
    fn cumulative_limits() {
        let mut budget = Budget::default();
        let p = settings(&Value::Null);
        for page in 0..20 {
            for offset in 1..=13 {
                let rank = page * 13 + offset;
                assert_eq!(budget.take(true, true, &p, false), rank % 100 == 0);
                if rank % 100 != 0 && !budget.take(true, false, &p, false) {
                    assert!(budget.take(false, false, &p, false));
                }
                assert!(budget.gray * 10 <= budget.total && budget.explore * 100 <= budget.total);
            }
        }
        assert_eq!((budget.total, budget.gray, budget.explore), (260, 26, 2));
    }
    #[test]
    fn native_fields() {
        let parse = |site: &str, obj| GallerySummary::from_legacy_value(site, 0, obj);
        assert_eq!(
            popularity(&parse("nh", json!({"favorites":201,"views":99999}))),
            Some(201.)
        );
        assert_eq!(
            popularity(&parse("jm", json!({"favorites":9999,"views":99999}))),
            None
        );
        assert_eq!(
            popularity(&parse("jm", json!({"likes":3,"views":99999}))),
            Some(3.)
        );
        assert_eq!(popularity(&parse("nh", json!({"views":99999}))), None);
    }
    #[test]
    fn provider_limits() {
        let p = settings(&Value::Null);
        assert!(metric("eh", Some(3.99), Some(99999.), &p).unwrap().0 < 0.);
        assert!(metric("ex", Some(4.), None, &p).unwrap().0 >= 0.);
        for site in ["nh", "jm"] {
            assert!(metric(site, None, Some(199.), &p).unwrap().0 < 0.);
            assert!(metric(site, None, Some(200.), &p).unwrap().0 >= 0.);
            assert!(metric(site, None, None, &p).is_none());
        }
    }
    #[test]
    fn concurrent_output() {
        let state = std::sync::Arc::new(Mutex::new(Budget::default()));
        let handles: Vec<_> = (0..8)
            .map(|_| {
                let state = state.clone();
                std::thread::spawn(move || {
                    let p = settings(&Value::Null);
                    for _ in 0..50 {
                        let mut b = state.lock().unwrap();
                        if !b.take(true, true, &p, false) && !b.take(true, false, &p, false) {
                            assert!(b.take(false, false, &p, false));
                        }
                        assert!(b.gray * 10 <= b.total && b.explore * 100 <= b.total);
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.join().unwrap();
        }
        let b = state.lock().unwrap();
        assert_eq!((b.total, b.gray, b.explore), (400, 40, 4));
    }
    #[test]
    fn cache_concurrency() {
        let threads: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(|| {
                    let img = image::DynamicImage::new_rgb8(16, 16);
                    for id in 20..40 {
                        remember(&[id; 32], &img);
                        assert_eq!(
                            COLORS.lock().unwrap().get(&(
                                hex::encode([id; 32]),
                                15,
                                0.1f64.to_bits()
                            )),
                            Some(&(0., 64))
                        );
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
    }
    #[test]
    fn rgb_and_jpeg() {
        use image::{DynamicImage, Rgba, RgbaImage};
        let mut img = RgbaImage::from_pixel(64, 64, Rgba([255, 255, 255, 255]));
        for (x, y, p) in img.enumerate_pixels_mut() {
            if x < 8 {
                *p = Rgba([230, 25, 20, 255]);
            } else if y < 32 {
                *p = Rgba([120, 124, 118, 255]);
            }
        }
        assert!(detect(&DynamicImage::ImageRgba8(img.clone()), 15, 0.1).0 >= 0.1);
        for p in img.pixels_mut() {
            if p[0] == 230 {
                *p = Rgba([120, 122, 119, 255]);
            }
        }
        assert_eq!(
            detect(&DynamicImage::ImageRgba8(img.clone()), 15, 0.1).0,
            0.
        );
        let transparent = RgbaImage::from_pixel(32, 32, Rgba([200, 0, 0, 0]));
        assert_eq!(
            detect(&DynamicImage::ImageRgba8(transparent), 15, 0.1).0,
            0.
        );
        let mut bytes = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 65)
            .encode_image(&DynamicImage::ImageRgba8(img).to_rgb8())
            .unwrap();
        let gray = image::load_from_memory(&bytes).unwrap();
        assert_eq!(detect(&gray, 15, 0.1).0, 0.);
    }
}
