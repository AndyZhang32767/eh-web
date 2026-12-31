//! 17-Scenario Comprehensive Test Suite for Decoupled History Backfill, Metadata Enrichment,
//! UTD Standardization, UGI Dedup, Async Checkpoint Recovery, Multi-User Isolation, and
//! Dynamic Visual Preference Profile Protection (Section 11).

use eh_web::gallery_index::cover_url_key;
use eh_web::models::{
    Gallery, GallerySummary, HealthStatus, Page, ProviderCapabilities, ProviderError,
    ProviderErrorKind, ProviderHealth, ProviderMetadata, ProviderNavLabels, ProviderTheme,
    SearchQuery, SearchResult,
};
use eh_web::providers::traits::{BoxFuture, Provider, ProviderContext};
use eh_web::search::history_import::{HistoryImportManager, HistoryImportStatus};
use eh_web::search::user_profile::{
    DynamicUserProfileService, ExplicitFeedbackEvent, FeedbackSourceReliability,
    HistoricalProfileSeedItem, HomeTelemetryBatch, ProfileTuningConfig, ReadingProgressEvent,
    TelemetryWorkRef,
};
use eh_web::visual::{
    DINOV2_EMBEDDING_DIM, DINOV2_MODEL_VERSION, DINOV2_PREPROCESS_VERSION, l2_normalize,
};
use eh_web::{App, Error, Query, new_test_app_in_dir};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

fn unit_vec(seed: usize, jitter: f32) -> Vec<f32> {
    let mut v = vec![0.0f32; DINOV2_EMBEDDING_DIM];
    let base = (seed * 29) % DINOV2_EMBEDDING_DIM;
    for i in 0..24 {
        v[(base + i) % DINOV2_EMBEDDING_DIM] = 1.0 + ((i as f32) * 0.03) + jitter;
    }
    v[(seed * 7 + 3) % DINOV2_EMBEDDING_DIM] += 0.35;
    assert!(l2_normalize(&mut v));
    v
}

fn seed_embedding_in_cache(app: &App, thumb_url: &str, vec: Vec<f32>) {
    let cid = cover_url_key(thumb_url);
    assert!(app.cache_mgr.put_visual_embedding(
        &cid,
        DINOV2_MODEL_VERSION,
        DINOV2_PREPROCESS_VERSION,
        vec,
        0,
        768 * 1024 * 1024,
    ));
}

async fn wait_for_import_done(app: &App, scope: &str) -> HistoryImportStatus {
    for _ in 0..200 {
        let st = app.history_import.status(scope);
        if matches!(st.status.as_str(), "completed" | "cancelled" | "failed" | "paused") {
            return st;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    app.history_import.status(scope)
}

#[derive(Clone, Default)]
struct MockGalleryRecord {
    title: String,
    thumb: Option<String>,
    tags: Vec<String>,
    authors: Vec<String>,
    language: Option<String>,
    category: Option<String>,
    pages: Option<u64>,
    fail_detail: bool,
    delay_ms: u64,
}

struct MockBackfillProvider {
    id: String,
    records: Mutex<HashMap<String, MockGalleryRecord>>,
    preview_calls: AtomicUsize,
    gallery_calls: AtomicUsize,
}

impl MockBackfillProvider {
    fn new(id: &str) -> Self {
        Self {
            id: id.to_owned(),
            records: Mutex::new(HashMap::new()),
            preview_calls: AtomicUsize::new(0),
            gallery_calls: AtomicUsize::new(0),
        }
    }

    fn insert(&self, gid: &str, rec: MockGalleryRecord) {
        self.records.lock().unwrap().insert(gid.to_owned(), rec);
    }
}

impl Provider for MockBackfillProvider {
    fn id(&self) -> &str {
        &self.id
    }

    fn metadata(&self) -> ProviderMetadata {
        ProviderMetadata {
            id: self.id.clone(),
            short_name: self.id.to_uppercase(),
            name: format!("Mock {}", self.id),
            icon: String::new(),
            favicon: String::new(),
            version: "1.0.0".into(),
            homepage: "https://example.test".into(),
            theme: ProviderTheme {
                default_theme: "modern-dark".into(),
                accent_color: "#4f8df7".into(),
                surface_tint: None,
                classic_theme: None,
            },
            nav: ProviderNavLabels {
                home: "Home".into(),
                popular: "Popular".into(),
                watched: "Watched".into(),
                favorites: "Favorites".into(),
                watched_href: "#/list".into(),
            },
            search_bucket: self.id.clone(),
            search_placeholder: String::new(),
        }
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::default()
    }

    fn health<'a>(&'a self, _ctx: &'a ProviderContext) -> BoxFuture<'a, ProviderHealth> {
        let id = self.id.clone();
        Box::pin(async move {
            ProviderHealth {
                provider_id: id,
                status: HealthStatus::Healthy,
                ok: true,
                authenticated: None,
                latency_ms: Some(1),
                message: "ok".into(),
                error: None,
                details: Default::default(),
            }
        })
    }

    fn valid_gallery(&self, gid: &str, _token: &str) -> bool {
        !gid.trim().is_empty()
    }

    fn search<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _query: &'a SearchQuery,
    ) -> BoxFuture<'a, std::result::Result<SearchResult, Error>> {
        let id = self.id.clone();
        Box::pin(async move { Ok(SearchResult::from_legacy_value(&id, json!({"items": []}))) })
    }

    fn preview<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        gid: &'a str,
        _query: &'a Query,
    ) -> BoxFuture<'a, std::result::Result<GallerySummary, Error>> {
        self.preview_calls.fetch_add(1, Ordering::SeqCst);
        let rec = self.records.lock().unwrap().get(gid).cloned();
        let id = self.id.clone();
        let gid_owned = gid.to_owned();
        Box::pin(async move {
            let Some(r) = rec else {
                return Err(ProviderError::new(&id, ProviderErrorKind::NotFound, 404, "not found").into_app_error());
            };
            if r.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(r.delay_ms)).await;
            }
            if r.fail_detail {
                return Err(ProviderError::new(&id, ProviderErrorKind::Upstream, 502, "simulated upstream preview failure").into_app_error());
            }
            Ok(GallerySummary::from_legacy_value(
                &id,
                0,
                json!({
                    "gid": gid_owned,
                    "token": format!("tok_{gid_owned}"),
                    "title": r.title,
                    "thumb": r.thumb,
                    "category": r.category,
                    "language": r.language,
                    "pages": r.pages,
                }),
            ))
        })
    }

    fn gallery<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        _page: u64,
    ) -> BoxFuture<'a, std::result::Result<Gallery, Error>> {
        self.gallery_calls.fetch_add(1, Ordering::SeqCst);
        let rec = self.records.lock().unwrap().get(gid).cloned();
        let id = self.id.clone();
        let gid_owned = gid.to_owned();
        let token_owned = token.to_owned();
        Box::pin(async move {
            let Some(r) = rec else {
                return Err(ProviderError::new(&id, ProviderErrorKind::NotFound, 404, "not found").into_app_error());
            };
            if r.delay_ms > 0 {
                tokio::time::sleep(Duration::from_millis(r.delay_ms)).await;
            }
            if r.fail_detail {
                return Err(ProviderError::new(&id, ProviderErrorKind::Upstream, 502, "simulated upstream detail failure").into_app_error());
            }
            Ok(Gallery::from_legacy_value(
                &id,
                &gid_owned,
                &token_owned,
                json!({
                    "gid": gid_owned,
                    "token": token_owned,
                    "title": r.title,
                    "cover": r.thumb,
                    "category": r.category,
                    "language": r.language,
                    "pages": r.pages,
                    "tags": r.tags,
                    "authors": r.authors,
                }),
            ))
        })
    }

    fn page<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _gid: &'a str,
        _token: &'a str,
        _page: &'a str,
        _query: &'a Query,
    ) -> BoxFuture<'a, std::result::Result<Page, Error>> {
        let id = self.id.clone();
        Box::pin(async move {
            Err(ProviderError::new(id, ProviderErrorKind::NotFound, 404, "not implemented").into_app_error())
        })
    }
}

/// Scenario 1: Reading history exists while user profile starts with 0 visual vectors.
#[tokio::test]
async fn scenario_01_history_with_zero_embeddings() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    assert_eq!(app.user_profiles.get("u1").representative_samples.len(), 0);

    let mut entries = Vec::new();
    for i in 0..4usize {
        let thumb = format!("https://img.test/s1_{i}.jpg");
        seed_embedding_in_cache(&app, &thumb, unit_vec(i, 0.02));
        entries.push(json!({
            "site": "eh",
            "gid": format!("100{i}"),
            "token": format!("t{i}"),
            "title": format!("[Artist{i}] Work {i}"),
            "thumb": thumb,
            "page": 25,
            "total": 30,
            "time": 1_700_000_000_000u64 + (i as u64) * 60_000,
            "tags": [format!("female:tag{i}")],
        }));
    }

    let start_st = app.history_import.start(app.clone(), "u1", entries, None).unwrap();
    assert_eq!(start_st.total, 4);
    let done = wait_for_import_done(&app, "u1").await;
    assert_eq!(done.status, "completed");
    assert_eq!(done.processed, 4);
    assert_eq!(done.embeddings_reused, 4);
    assert_eq!(done.samples_added, 4);
    assert!(done.viz_revision >= 1, "should bump vizRevision once >= 3 valid vectors arrive");

    let viz = app.user_profiles.visualization("u1", &app.utd, &app.ugi, "zh-CN", false).unwrap();
    assert_eq!(viz.status, "ready");
    assert_eq!(viz.samples.len(), 4);
}

/// Scenario 2: History entry already has cover URL (`thumb`) but lacks `tags` -> MUST still call
/// Provider preview/detail to backfill tags, authors, language, category & total pages!
#[tokio::test]
async fn scenario_02_cover_present_but_tags_missing() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let mock = std::sync::Arc::new(MockBackfillProvider::new("mocksite"));
    mock.insert(
        "2001",
        MockGalleryRecord {
            title: "[Mizuryu] School Days".into(),
            thumb: Some("https://img.test/s2_cover.jpg".into()),
            tags: vec!["female:schoolgirl".into(), "other:full color".into()],
            authors: vec!["mizuryu".into()],
            language: Some("chinese".into()),
            category: Some("Doujinshi".into()),
            pages: Some(32),
            ..Default::default()
        },
    );
    app.providers.register_arc(mock.clone());

    let thumb = "https://img.test/s2_cover.jpg";
    seed_embedding_in_cache(&app, thumb, unit_vec(1, 0.01));

    // History ALREADY has `thumb`, but `tags` is empty & `total` is missing!
    let entries = vec![json!({
        "site": "mocksite",
        "gid": "2001",
        "token": "tok_2001",
        "title": "School Days",
        "thumb": thumb,
        "page": 24,
        "time": 1_700_001_000_000u64,
        "tags": []
    })];

    app.history_import.start(app.clone(), "u2", entries, None).unwrap();
    let done = wait_for_import_done(&app, "u2").await;
    assert_eq!(done.status, "completed");
    assert_eq!(done.metadata_enriched, 1);
    assert!(mock.gallery_calls.load(Ordering::SeqCst) >= 1, "MUST fetch Provider detail even when thumb is already present!");

    let prof = app.user_profiles.get("u2");
    assert_eq!(prof.representative_samples.len(), 1);
    let s = &prof.representative_samples[0];
    assert!(s.tags.contains(&"female:schoolgirl".to_owned()));
    assert!(s.tags.contains(&"other:full color".to_owned()));
    assert_eq!(s.pages, Some(32));
    assert_eq!(s.category.as_deref(), Some("Doujinshi"));
    assert_eq!(s.language.as_deref(), Some("chinese"));
    assert!(s.embedding.is_some());
}

/// Scenario 3: History entry has tags but NO cover URL -> Provider resolves missing cover, then
/// embedding is extracted/reused cleanly.
#[tokio::test]
async fn scenario_03_tags_present_but_cover_missing() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let mock = std::sync::Arc::new(MockBackfillProvider::new("mockcover"));
    let resolved_thumb = "https://img.test/s3_resolved.jpg";
    mock.insert(
        "3001",
        MockGalleryRecord {
            title: "[Art3] Elf Forest".into(),
            thumb: Some(resolved_thumb.into()),
            tags: vec!["female:elf".into()],
            authors: vec!["art3".into()],
            language: Some("chinese".into()),
            category: Some("Manga".into()),
            pages: Some(28),
            ..Default::default()
        },
    );
    app.providers.register_arc(mock);
    seed_embedding_in_cache(&app, resolved_thumb, unit_vec(2, 0.01));

    let entries = vec![json!({
        "site": "mockcover",
        "gid": "3001",
        "token": "tok_3001",
        "title": "[Art3] Elf Forest",
        "thumb": "",
        "page": 22,
        "total": 28,
        "time": 1_700_002_000_000u64,
        "tags": ["female:elf"]
    })];

    app.history_import.start(app.clone(), "u3", entries, None).unwrap();
    let done = wait_for_import_done(&app, "u3").await;
    assert_eq!(done.status, "completed");
    assert_eq!(done.metadata_enriched, 1);
    assert_eq!(done.embeddings_reused, 1);

    let prof = app.user_profiles.get("u3");
    assert_eq!(prof.representative_samples.len(), 1);
    assert_eq!(prof.representative_samples[0].cover_url.as_deref(), Some(resolved_thumb));
    assert!(prof.representative_samples[0].embedding.is_some());
}

/// Scenario 4: Incremental backfill when partial embeddings & explicit feedback already exist.
#[tokio::test]
async fn scenario_04_incremental_backfill_preserves_existing_vectors() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let cfg = ProfileTuningConfig::default();

    // Pre-existing explicit like + favorite + sample missing embedding
    app.user_profiles
        .record_explicit_feedback(
            "u4",
            ExplicitFeedbackEvent {
                event_id: Some("like_existing".into()),
                work_id: "eh:99001".into(),
                action: "like".into(),
                tags: vec!["female:existing_favorite".into()],
                authors: vec!["fav_author".into()],
                language: Some("chinese".into()),
                pages: Some(30),
                embedding: Some(unit_vec(0, 0.0)),
            },
            &cfg,
        )
        .unwrap();
    // Sample that exists in profile WITHOUT embedding yet (will be enriched in place!)
    let wid_partial = app
        .ugi
        .register_protected_gallery(&app.utd, "eh", "4001", "t4001", "Partial Work", Some(26), Some("chinese"))
        .unwrap();
    app.user_profiles
        .record_reading_progress(
            "u4",
            ReadingProgressEvent {
                event_id: Some("rt_4001".into()),
                work_id: wid_partial.clone(),
                total_pages: 26,
                viewed_pages: (1..=22).collect(),
                active_exit: true,
                tags: vec!["female:partial".into()],
                authors: vec![],
                language: Some("chinese".into()),
                embedding: None,
            },
            &cfg,
        )
        .unwrap();

    let thumb_partial = "https://img.test/s4_partial.jpg";
    let thumb_new = "https://img.test/s4_new.jpg";
    seed_embedding_in_cache(&app, thumb_partial, unit_vec(4, 0.01));
    seed_embedding_in_cache(&app, thumb_new, unit_vec(5, 0.01));

    let entries = vec![
        json!({
            "site": "eh", "gid": "4001", "token": "t4001", "workId": wid_partial,
            "title": "Partial Work", "thumb": thumb_partial, "page": 22, "total": 26,
            "time": 1_700_003_000_000u64, "tags": ["female:partial"]
        }),
        json!({
            "site": "eh", "gid": "4002", "token": "t4002",
            "title": "Brand New History Work", "thumb": thumb_new, "page": 24, "total": 28,
            "time": 1_700_003_060_000u64, "tags": ["female:new_hist"]
        }),
    ];

    app.history_import.start(app.clone(), "u4", entries, None).unwrap();
    let done = wait_for_import_done(&app, "u4").await;
    assert_eq!(done.status, "completed");
    assert_eq!(done.samples_enriched, 1, "existing sample without embedding should be enriched in place");
    assert_eq!(done.samples_added, 1, "new history work should be added incrementally");

    let prof = app.user_profiles.get("u4");
    assert_eq!(prof.interest_counts.likes, 1, "explicit likes MUST be preserved");
    assert!(prof.tag_weights.contains_key("female:existing_favorite"));
    assert_eq!(prof.valid_sample_count, 2, "must not double-count enriched existing work");
    let enriched = prof.representative_samples.iter().find(|s| s.work_id == wid_partial).unwrap();
    assert!(enriched.embedding.is_some());
}

/// Scenario 5: Repeated backfill of identical history entries is strictly idempotent.
#[tokio::test]
async fn scenario_05_repeated_backfill_is_strictly_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let thumb = "https://img.test/s5.jpg";
    seed_embedding_in_cache(&app, thumb, unit_vec(5, 0.01));
    let entries = vec![json!({
        "site": "eh", "gid": "5001", "token": "t5", "title": "Repeat Book",
        "thumb": thumb, "page": 25, "total": 30, "time": 1_700_004_000_000u64,
        "tags": ["female:idempotent_tag"]
    })];

    app.history_import.start(app.clone(), "u5", entries.clone(), None).unwrap();
    let first = wait_for_import_done(&app, "u5").await;
    assert_eq!(first.samples_added, 1);
    let after_first = app.user_profiles.get("u5");

    // Second identical run MUST skip duplicates and NEVER inflate counts or weights!
    app.history_import.start(app.clone(), "u5", entries, None).unwrap();
    let second = wait_for_import_done(&app, "u5").await;
    assert_eq!(second.status, "completed");
    assert_eq!(second.skipped, 1);
    assert_eq!(second.samples_added, 0);

    let after_second = app.user_profiles.get("u5");
    assert_eq!(after_second.valid_sample_count, after_first.valid_sample_count);
    assert_eq!(
        after_second.tag_weights["female:idempotent_tag"].weight,
        after_first.tag_weights["female:idempotent_tag"].weight
    );
}

/// Scenario 6: Same work across multiple platforms unified by UGI Work ID (no duplicate learning).
#[tokio::test]
async fn scenario_06_same_work_across_multiple_platforms_deduped_by_ugi() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let thumb_eh = "https://img.test/s6_eh.jpg";
    let thumb_nh = "https://img.test/s6_nh.jpg";
    seed_embedding_in_cache(&app, thumb_eh, unit_vec(6, 0.01));
    seed_embedding_in_cache(&app, thumb_nh, unit_vec(6, 0.01));

    let entries = vec![
        json!({
            "site": "eh", "gid": "6001", "token": "t6a",
            "title": "[AuthorSix] Shared Cross Platform Title [Chinese]",
            "thumb": thumb_eh, "page": 24, "total": 28,
            "time": 1_700_005_000_000u64, "tags": ["female:cross_tag"]
        }),
        json!({
            "site": "nh", "gid": "6002", "token": "t6b",
            "title": "[AuthorSix] Shared Cross Platform Title [Chinese]",
            "thumb": thumb_nh, "page": 26, "total": 28,
            "time": 1_700_005_060_000u64, "tags": ["female:cross_tag"]
        }),
    ];

    app.history_import.start(app.clone(), "u6", entries, None).unwrap();
    let done = wait_for_import_done(&app, "u6").await;
    assert_eq!(done.status, "completed");

    let wid_eh = app.ugi.lookup_work_id("eh", "6001").unwrap();
    let wid_nh = app.ugi.lookup_work_id("nh", "6002").unwrap();
    assert_eq!(wid_eh, wid_nh, "UGI must unify cross-platform editions into one Work ID");

    let prof = app.user_profiles.get("u6");
    assert_eq!(prof.valid_sample_count, 1, "cross-platform versions of the same work must NOT double-count valid_sample_count");
    assert_eq!(prof.representative_samples.len(), 1);
}

/// Scenario 7: Legacy history missing total pages or reading progress -> UNKNOWN reliability,
/// neutral weight (0.0), preserved for visual/metadata without false pos/neg feedback.
#[tokio::test]
async fn scenario_07_legacy_history_missing_total_or_progress_is_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let t1 = "https://img.test/s7_nototal.jpg";
    let t2 = "https://img.test/s7_nopage.jpg";
    seed_embedding_in_cache(&app, t1, unit_vec(7, 0.01));
    seed_embedding_in_cache(&app, t2, unit_vec(8, 0.01));

    let entries = vec![
        json!({
            "site": "eh", "gid": "7001", "token": "t7a", "title": "Legacy No Total",
            "thumb": t1, "page": 3, "time": 1_700_006_000_000u64, "tags": ["female:legacy_a"]
        }),
        json!({
            "site": "eh", "gid": "7002", "token": "t7b", "title": "Legacy No Page",
            "thumb": t2, "total": 30, "time": 1_700_006_060_000u64, "tags": ["female:legacy_b"]
        }),
    ];

    app.history_import.start(app.clone(), "u7", entries, None).unwrap();
    let done = wait_for_import_done(&app, "u7").await;
    assert_eq!(done.status, "completed");

    let prof = app.user_profiles.get("u7");
    assert_eq!(prof.valid_sample_count, 0, "UNKNOWN progress must not count as mature positive sample");
    assert_eq!(prof.representative_samples.len(), 2, "visual & metadata samples still retained");
    for s in &prof.representative_samples {
        assert_eq!(s.source_reliability, FeedbackSourceReliability::Unknown);
        assert_eq!(s.weight, 0.0, "UNKNOWN progress must not create strong pos/neg feedback");
        assert!(s.embedding.is_some());
    }
    assert!(prof.negative_centers.is_empty(), "must not misclassify missing-total page=3 as negative exit");
}

/// Scenario 8: Short work (< 21 pages) completion uses existing short-work positive rule and
/// does NOT inflate the 21-page maturity `valid_sample_count`.
#[tokio::test]
async fn scenario_08_short_work_completion() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let thumb = "https://img.test/s8_short.jpg";
    seed_embedding_in_cache(&app, thumb, unit_vec(9, 0.01));

    let entries = vec![json!({
        "site": "eh", "gid": "8001", "token": "t8", "title": "Short 10p Doujin",
        "thumb": thumb, "page": 10, "total": 10, "time": 1_700_007_000_000u64,
        "tags": ["female:short_tag"]
    })];

    app.history_import.start(app.clone(), "u8", entries, None).unwrap();
    let done = wait_for_import_done(&app, "u8").await;
    assert_eq!(done.status, "completed");

    let prof = app.user_profiles.get("u8");
    assert_eq!(prof.valid_sample_count, 0, "short works do not count toward 21-page maturity");
    assert_eq!(prof.interest_counts.short_read_completions, 1);
    assert_eq!(prof.representative_samples.len(), 1);
    assert_eq!(prof.representative_samples[0].kind, "short_complete");
    assert!(prof.representative_samples[0].weight > 0.0);
    // 0.35 * 0.6 confidence = 0.21
    assert!((prof.representative_samples[0].weight - 0.21).abs() < 0.01);
}

/// Scenario 9: Partial cover/detail failures never abort the job; failed items are tracked and
/// cleanly retried by `retry_failed`.
#[tokio::test]
async fn scenario_09_partial_provider_or_cover_failure_continues_and_retries() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let mock = std::sync::Arc::new(MockBackfillProvider::new("mockfail"));
    mock.insert(
        "9002",
        MockGalleryRecord {
            title: "Flaky Work".into(),
            thumb: Some("https://img.test/s9_flaky.jpg".into()),
            tags: vec!["female:recovered".into()],
            pages: Some(25),
            fail_detail: true,
            ..Default::default()
        },
    );
    app.providers.register_arc(mock.clone());

    let t_ok1 = "https://img.test/s9_ok1.jpg";
    let t_ok2 = "https://img.test/s9_ok2.jpg";
    seed_embedding_in_cache(&app, t_ok1, unit_vec(10, 0.01));
    seed_embedding_in_cache(&app, t_ok2, unit_vec(11, 0.01));

    let entries = vec![
        json!({
            "site": "eh", "gid": "9001", "token": "t1", "title": "OK 1",
            "thumb": t_ok1, "page": 22, "total": 25, "time": 1_700_008_000_000u64, "tags": ["female:ok1"]
        }),
        json!({
            "site": "mockfail", "gid": "9002", "token": "t2", "title": "Flaky Work",
            "thumb": "", "page": 22, "total": 25, "time": 1_700_008_060_000u64, "tags": []
        }),
        json!({
            "site": "eh", "gid": "9003", "token": "t3", "title": "OK 2",
            "thumb": t_ok2, "page": 22, "total": 25, "time": 1_700_008_120_000u64, "tags": ["female:ok2"]
        }),
    ];

    app.history_import.start(app.clone(), "u9", entries, None).unwrap();
    let done = wait_for_import_done(&app, "u9").await;
    assert_eq!(done.status, "completed");
    assert_eq!(done.processed, 3);
    assert_eq!(done.failed, 1);
    assert_eq!(done.failed_retryable, 1);
    assert_eq!(done.embeddings_reused, 2);

    // Now heal the flaky provider & seed its cover embedding, then invoke `retry_failed`!
    mock.records.lock().unwrap().get_mut("9002").unwrap().fail_detail = false;
    seed_embedding_in_cache(&app, "https://img.test/s9_flaky.jpg", unit_vec(12, 0.01));

    let retry_start = app.history_import.retry_failed(app.clone(), "u9").unwrap();
    assert_eq!(retry_start.total, 1, "retry-failed must only reprocess failed entries");
    let retry_done = wait_for_import_done(&app, "u9").await;
    assert_eq!(retry_done.status, "completed");
    assert_eq!(retry_done.failed, 0);
    assert_eq!(retry_done.embeddings_reused, 1);

    let prof = app.user_profiles.get("u9");
    let emb_cnt = prof.representative_samples.iter().filter(|s| s.embedding.is_some()).count();
    assert_eq!(emb_cnt, 3);
}

/// Scenario 10: Pause, resume, cancel, and simulated server-restart checkpoint recovery.
#[tokio::test]
async fn scenario_10_pause_resume_cancel_and_restart_checkpoint_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let mock = std::sync::Arc::new(MockBackfillProvider::new("mockslow"));
    let mut entries = Vec::new();
    for i in 0..9usize {
        let gid = format!("1000{i}");
        let thumb = format!("https://img.test/s10_{i}.jpg");
        seed_embedding_in_cache(&app, &thumb, unit_vec(i + 20, 0.01));
        mock.insert(
            &gid,
            MockGalleryRecord {
                title: format!("Slow Work {i}"),
                thumb: Some(thumb),
                tags: vec![format!("female:slow{i}")],
                pages: Some(26),
                delay_ms: 45,
                ..Default::default()
            },
        );
        entries.push(json!({
            "site": "mockslow", "gid": gid, "token": format!("t{i}"),
            "title": format!("Slow Work {i}"), "thumb": "",
            "page": 22, "total": 26, "time": 1_700_009_000_000u64 + (i as u64) * 10_000,
        }));
    }
    app.providers.register_arc(mock);

    app.history_import.start(app.clone(), "u10", entries, None).unwrap();
    tokio::time::sleep(Duration::from_millis(65)).await;
    let paused = app.history_import.pause("u10").unwrap();
    assert_eq!(paused.status, "paused");
    tokio::time::sleep(Duration::from_millis(80)).await;

    // Simulate server restart: freshly opened HistoryImportManager recovers paused checkpoint from disk!
    let recovered_mgr = std::sync::Arc::new(HistoryImportManager::open_dir(dir.path().to_path_buf()));
    let rec_status = recovered_mgr.status("u10");
    assert_eq!(rec_status.status, "paused");
    assert_eq!(rec_status.total, 9);

    // Resume from checkpoint and let it finish cleanly
    app.history_import.resume(app.clone(), "u10").unwrap();
    let done = wait_for_import_done(&app, "u10").await;
    assert_eq!(done.status, "completed");
    assert_eq!(done.processed, 9);

    // Test cancel on a separate user preserves committed samples
    let cancel_entries: Vec<Value> = (0..6usize)
        .map(|i| {
            let gid = format!("1000{i}");
            json!({
                "site": "mockslow", "gid": gid, "token": format!("t{i}"),
                "title": format!("Slow Work {i}"), "thumb": "",
                "page": 22, "total": 26, "time": 1_700_010_000_000u64 + (i as u64) * 10_000,
            })
        })
        .collect();
    app.history_import.start(app.clone(), "u10_cancel", cancel_entries, None).unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let cancelled = app.history_import.cancel("u10_cancel").unwrap();
    assert_eq!(cancelled.status, "cancelled");
}

/// Scenario 11: Real-time reading learning runs concurrently during history backfill without loss.
#[tokio::test]
async fn scenario_11_realtime_reading_during_backfill_coexists_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let cfg = ProfileTuningConfig::default();

    let mut entries = Vec::new();
    for i in 0..4usize {
        let thumb = format!("https://img.test/s11_{i}.jpg");
        seed_embedding_in_cache(&app, &thumb, unit_vec(i + 30, 0.01));
        entries.push(json!({
            "site": "eh", "gid": format!("1100{i}"), "token": format!("t{i}"),
            "title": format!("Hist Book {i}"), "thumb": thumb,
            "page": 24, "total": 28, "time": 1_700_011_000_000u64 + (i as u64) * 10_000,
            "tags": ["female:hist_tag"]
        }));
    }

    app.history_import.start(app.clone(), "u11", entries, None).unwrap();
    // Concurrent realtime reader session while background import runs!
    app.user_profiles
        .record_reading_progress(
            "u11",
            ReadingProgressEvent {
                event_id: Some("rt_live_1".into()),
                work_id: "eh:live_999".into(),
                total_pages: 32,
                viewed_pages: (1..=26).collect(),
                active_exit: true,
                tags: vec!["female:realtime_tag".into()],
                authors: vec!["live_artist".into()],
                language: Some("chinese".into()),
                embedding: Some(unit_vec(40, 0.01)),
            },
            &cfg,
        )
        .unwrap();

    let done = wait_for_import_done(&app, "u11").await;
    assert_eq!(done.status, "completed");

    let prof = app.user_profiles.get("u11");
    assert!(prof.representative_samples.iter().any(|s| s.work_id == "eh:live_999" && s.source_reliability == FeedbackSourceReliability::Realtime));
    assert!(prof.representative_samples.iter().any(|s| s.source_reliability == FeedbackSourceReliability::HistoryEstimated));
    assert!(prof.tag_weights.contains_key("female:realtime_tag"));
    assert!(prof.tag_weights.contains_key("female:hist_tag"));
}

/// Scenario 12: Two independent users run history backfill concurrently with strict isolation.
#[tokio::test]
async fn scenario_12_two_users_concurrent_backfill_strictly_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());

    let ta = "https://img.test/s12_a.jpg";
    let tb = "https://img.test/s12_b.jpg";
    seed_embedding_in_cache(&app, ta, unit_vec(50, 0.01));
    seed_embedding_in_cache(&app, tb, unit_vec(55, 0.01));

    let alice_entries = vec![
        json!({
            "site": "eh", "gid": "12001", "token": "ta1", "title": "Alice EH Book",
            "thumb": ta, "page": 25, "total": 30, "time": 1_700_012_000_000u64, "tags": ["female:alice_only"]
        }),
        json!({
            "site": "nh", "gid": "12002", "token": "ta2", "title": "Alice Blocked NH",
            "thumb": tb, "page": 25, "total": 30, "time": 1_700_012_060_000u64, "tags": ["female:blocked_site"]
        }),
    ];
    let bob_entries = vec![json!({
        "site": "nh", "gid": "12003", "token": "tb1", "title": "Bob NH Book",
        "thumb": tb, "page": 25, "total": 30, "time": 1_700_012_000_000u64, "tags": ["female:bob_only"]
    })];

    // Alice is restricted to ["eh"]; Bob is restricted to ["nh"]
    app.history_import
        .start(app.clone(), "alice", alice_entries, Some(vec!["eh".into()]))
        .unwrap();
    app.history_import
        .start(app.clone(), "bob", bob_entries, Some(vec!["nh".into()]))
        .unwrap();

    let (da, db) = tokio::join!(
        wait_for_import_done(&app, "alice"),
        wait_for_import_done(&app, "bob")
    );
    assert_eq!(da.status, "completed");
    assert_eq!(db.status, "completed");
    assert_eq!(da.total, 1, "Alice's allowedSites filter must exclude nh");

    let pa = app.user_profiles.get("alice");
    let pb = app.user_profiles.get("bob");
    assert!(pa.tag_weights.contains_key("female:alice_only"));
    assert!(!pa.tag_weights.contains_key("female:bob_only"));
    assert!(!pa.tag_weights.contains_key("female:blocked_site"));
    assert!(pb.tag_weights.contains_key("female:bob_only"));
    assert!(!pb.tag_weights.contains_key("female:alice_only"));
}

/// Scenario 13: History backfill AND profile rebuild NEVER erase CTR windows, calibration records,
/// drift counters, or stable snapshots.
#[tokio::test]
async fn scenario_13_backfill_preserves_ctr_drift_and_calibration_records() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let mut cfg = ProfileTuningConfig::default();
    cfg.ctr_min_impressions = 10;

    // Settle a real positive CTR calibration window (10 impressions, 1 click = 10% >= 5%)
    let impressions: Vec<TelemetryWorkRef> = (0..10)
        .map(|i| TelemetryWorkRef {
            work_id: format!("w_ctr_{i}"),
            visual_matched: true,
            tag_matched: true,
            embedding: None,
        })
        .collect();
    let clicks = vec![TelemetryWorkRef {
        work_id: "w_ctr_0".into(),
        visual_matched: true,
        tag_matched: true,
        embedding: None,
    }];
    let (settled, _) = app
        .user_profiles
        .record_home_telemetry(
            "u13",
            HomeTelemetryBatch {
                session_id: "sess_ctr".into(),
                valid_interaction: true,
                impressions,
                clicks,
            },
            &cfg,
        )
        .unwrap();
    assert!(settled.is_some());
    assert!(app.user_profiles.get("u13").last_stable_snapshot.is_some());

    // Run incremental history backfill
    let thumb = "https://img.test/s13.jpg";
    seed_embedding_in_cache(&app, thumb, unit_vec(60, 0.01));
    let entries = vec![json!({
        "site": "eh", "gid": "13001", "token": "t13", "title": "CTR Preserve Book",
        "thumb": thumb, "page": 25, "total": 30, "time": 1_700_013_000_000u64, "tags": ["female:ctr_ok"]
    })];
    app.history_import.start(app.clone(), "u13", entries, None).unwrap();
    let done = wait_for_import_done(&app, "u13").await;
    assert_eq!(done.status, "completed");

    let after_bf = app.user_profiles.get("u13");
    assert_eq!(after_bf.ctr_stats.recent_windows.len(), 1);
    assert!(after_bf.ctr_stats.last_settled_ctr.is_some());
    assert!(after_bf.last_stable_snapshot.is_some());

    // Explicit rebuild from existing samples also preserves CTR & stable snapshot!
    let rebuilt = app.user_profiles.rebuild_profile_from_existing_samples("u13", &cfg).unwrap();
    assert_eq!(rebuilt.ctr_stats.recent_windows.len(), 1);
    assert!(rebuilt.ctr_stats.last_settled_ctr.is_some());
    assert!(rebuilt.last_stable_snapshot.is_some());
}

/// Scenario 14: Fewer than 3 valid embeddings NEVER fabricates fake PCA coordinates.
#[tokio::test]
async fn scenario_14_fewer_than_three_vectors_never_fabricates_pca() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    for i in 0..2usize {
        let thumb = format!("https://img.test/s14_{i}.jpg");
        seed_embedding_in_cache(&app, &thumb, unit_vec(70 + i, 0.01));
    }
    let entries = vec![
        json!({
            "site": "eh", "gid": "14001", "token": "t1", "title": "Only One",
            "thumb": "https://img.test/s14_0.jpg", "page": 25, "total": 30, "time": 1_700_014_000_000u64
        }),
        json!({
            "site": "eh", "gid": "14002", "token": "t2", "title": "Only Two",
            "thumb": "https://img.test/s14_1.jpg", "page": 25, "total": 30, "time": 1_700_014_060_000u64
        }),
    ];
    app.history_import.start(app.clone(), "u14", entries, None).unwrap();
    let done = wait_for_import_done(&app, "u14").await;
    assert_eq!(done.status, "completed");

    let viz = app.user_profiles.visualization("u14", &app.utd, &app.ugi, "zh-CN", false).unwrap();
    assert_eq!(viz.status, "insufficient_samples");
    assert!(viz.projection.is_none());
    assert!(viz.samples.is_empty());
    assert_eq!(viz.stats.embedded_sample_count, 2);
}

/// Scenario 15: When all extractions fail or rebuild lacks valid vectors, existing profile is preserved!
#[tokio::test]
async fn scenario_15_all_failures_preserve_existing_profile() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let cfg = ProfileTuningConfig::default();

    // Seed an existing user profile with a valuable explicit preference
    app.user_profiles
        .record_explicit_feedback(
            "u15",
            ExplicitFeedbackEvent {
                event_id: Some("keep_me".into()),
                work_id: "eh:keep".into(),
                action: "like".into(),
                tags: vec!["female:keep_tag".into()],
                authors: vec!["keep_author".into()],
                language: Some("chinese".into()),
                pages: Some(30),
                embedding: Some(unit_vec(80, 0.01)),
            },
            &cfg,
        )
        .unwrap();

    // Backfill entries with NO covers and unregistered site -> all cover extractions fail
    let failing_entries = vec![json!({
        "site": "nonexistent_site", "gid": "15001", "token": "t",
        "title": "No Cover Book", "thumb": "", "page": 25, "total": 30, "time": 1_700_015_000_000u64
    })];
    app.history_import.start(app.clone(), "u15", failing_entries, None).unwrap();
    let done = wait_for_import_done(&app, "u15").await;
    assert_eq!(done.failed, 1);

    let after = app.user_profiles.get("u15");
    assert!(after.tag_weights.contains_key("female:keep_tag"), "existing profile MUST survive failed backfill");
    assert_eq!(after.interest_counts.likes, 1);

    // Also verify rebuild refuses to overwrite a profile that has 0 valid embeddings
    let svc = DynamicUserProfileService::open_dir(dir.path().to_path_buf());
    svc.record_explicit_feedback(
        "u15_novec",
        ExplicitFeedbackEvent {
            event_id: Some("nv_1".into()),
            work_id: "eh:nv".into(),
            action: "like".into(),
            tags: vec!["female:preserved_novec".into()],
            authors: vec![],
            language: None,
            pages: Some(20),
            embedding: None,
        },
        &cfg,
    )
    .unwrap();
    let err = svc.rebuild_profile_from_existing_samples("u15_novec", &cfg);
    assert!(err.is_err(), "rebuild without any valid vectors must fail safely");
    assert!(svc.get("u15_novec").tag_weights.contains_key("female:preserved_novec"));
}

/// Scenario 16: Historical trajectory is strictly chronological with zero future leakage and
/// marks `HISTORY_ESTIMATED` distinctly from `REALTIME`.
#[tokio::test]
async fn scenario_16_chronological_trajectory_and_causal_timeline() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());

    let t0 = 1_700_016_000_000u64;
    let thumbs = [
        "https://img.test/s16_0.jpg",
        "https://img.test/s16_1.jpg",
        "https://img.test/s16_2.jpg",
        "https://img.test/s16_3.jpg",
    ];
    for (i, t) in thumbs.iter().enumerate() {
        seed_embedding_in_cache(&app, t, unit_vec(90 + i * 2, 0.01));
    }

    // Deliberately provide NEWEST-FIRST history entries (like real history.json)!
    let entries = vec![
        json!({
            "site": "eh", "gid": "16003", "token": "t3", "title": "Latest Book",
            "thumb": thumbs[3], "page": 28, "total": 30, "time": t0 + 300_000,
            "tags": ["female:future_only_tag"]
        }),
        json!({
            "site": "eh", "gid": "16002", "token": "t2", "title": "Third Book",
            "thumb": thumbs[2], "page": 24, "total": 28, "time": t0 + 200_000,
            "tags": ["female:mid_tag"]
        }),
        json!({
            "site": "eh", "gid": "16001", "token": "t1", "title": "Second Book",
            "thumb": thumbs[1], "page": 22, "total": 26, "time": t0 + 100_000,
            "tags": ["female:early_tag"]
        }),
        json!({
            "site": "eh", "gid": "16000", "token": "t0", "title": "Oldest Book",
            "thumb": thumbs[0], "page": 24, "total": 26, "time": t0,
            "tags": ["female:early_tag"]
        }),
    ];

    app.history_import.start(app.clone(), "u16", entries, None).unwrap();
    let done = wait_for_import_done(&app, "u16").await;
    assert_eq!(done.status, "completed");

    let prof = app.user_profiles.get("u16");
    let sample_times: Vec<u64> = prof.representative_samples.iter().map(|s| s.timestamp_ms).collect();
    assert_eq!(sample_times, vec![t0, t0 + 100_000, t0 + 200_000, t0 + 300_000]);

    let viz = app.user_profiles.visualization("u16", &app.utd, &app.ugi, "zh-CN", false).unwrap();
    assert_eq!(viz.status, "ready");
    assert!(viz.timeline.len() >= 2);
    // Strict monotonic timestamps
    for win in viz.timeline.windows(2) {
        assert!(win[0].timestamp_ms <= win[1].timestamp_ms);
    }
    // Zero future leakage: first frame at t0 must NOT contain "future_only_tag"!
    let first_frame = &viz.timeline[0];
    assert!(
        !first_frame.top_tags.iter().any(|t| t.raw.contains("future_only_tag")),
        "earliest timeline frame must NEVER leak future tags"
    );
    assert_eq!(first_frame.source_reliability, FeedbackSourceReliability::HistoryEstimated);
    assert!(
        viz.trajectory
            .iter()
            .any(|n| n.source_reliability == FeedbackSourceReliability::HistoryEstimated)
    );
}

/// Scenario 17: Resuming after pause/checkpoint NEVER inflates interest weights compared to an
/// uninterrupted pass.
#[tokio::test]
async fn scenario_17_resume_never_inflates_interest_weights() {
    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let mock = std::sync::Arc::new(MockBackfillProvider::new("mockres"));
    let mut entries = Vec::new();
    for i in 0..6usize {
        let gid = format!("1700{i}");
        let thumb = format!("https://img.test/s17_{i}.jpg");
        seed_embedding_in_cache(&app, &thumb, unit_vec(110 + i, 0.01));
        mock.insert(
            &gid,
            MockGalleryRecord {
                title: format!("Resume Consistency {i}"),
                thumb: Some(thumb),
                tags: vec!["female:shared_consistency".into()],
                authors: vec!["steady_author".into()],
                pages: Some(30),
                delay_ms: 35,
                ..Default::default()
            },
        );
        entries.push(json!({
            "site": "mockres", "gid": gid, "token": format!("t{i}"),
            "title": format!("Resume Consistency {i}"), "thumb": "",
            "page": 25, "total": 30, "time": 1_700_017_000_000u64 + (i as u64) * 60_000,
        }));
    }
    app.providers.register_arc(mock);

    // Reference user: uninterrupted single pass
    app.history_import.start(app.clone(), "u17_ref", entries.clone(), None).unwrap();
    let ref_done = wait_for_import_done(&app, "u17_ref").await;
    assert_eq!(ref_done.status, "completed");

    // Resumed user: pause midway, resume, and even trigger an extra duplicate pass!
    app.history_import.start(app.clone(), "u17_res", entries.clone(), None).unwrap();
    tokio::time::sleep(Duration::from_millis(55)).await;
    app.history_import.pause("u17_res").unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    app.history_import.resume(app.clone(), "u17_res").unwrap();
    let res_done = wait_for_import_done(&app, "u17_res").await;
    assert_eq!(res_done.status, "completed");

    // Extra idempotent pass after resume
    app.history_import.start(app.clone(), "u17_res", entries, None).unwrap();
    let dup_done = wait_for_import_done(&app, "u17_res").await;
    assert_eq!(dup_done.skipped, 6);

    let pref = app.user_profiles.get("u17_ref");
    let pres = app.user_profiles.get("u17_res");
    assert_eq!(pres.valid_sample_count, pref.valid_sample_count);
    assert!(
        (pres.tag_weights["female:shared_consistency"].weight
            - pref.tag_weights["female:shared_consistency"].weight)
            .abs()
            < 1e-6,
        "resumed tag weight {} must equal uninterrupted reference {}",
        pres.tag_weights["female:shared_consistency"].weight,
        pref.tag_weights["female:shared_consistency"].weight
    );
    assert!(
        (pres.author_weights["steady_author"].weight
            - pref.author_weights["steady_author"].weight)
            .abs()
            < 1e-6
    );
}

/// Bonus verification: Direct `ingest_history_backfill_item` with 1-to-many / duplicate UTD concepts
/// weights each concept at most once per work and preserves unknown native tags without penalty.
#[test]
fn utd_concept_dedup_and_unknown_tag_preservation() {
    let dir = tempfile::tempdir().unwrap();
    let svc = DynamicUserProfileService::open_dir(dir.path().to_path_buf());
    let cfg = ProfileTuningConfig::default();

    svc.ingest_history_backfill_item(
        "u_utd",
        HistoricalProfileSeedItem {
            event_id: "ev_utd_1".into(),
            work_id: "eh:utd1".into(),
            title: "UTD Dedup Book".into(),
            provider_id: "eh".into(),
            gallery_id: "utd1".into(),
            category: Some("Doujinshi".into()),
            cover_url: None,
            pages_viewed: Some(28),
            total_pages: Some(30),
            timestamp_ms: 1_700_018_000_000,
            tags: vec!["female:schoolgirl".into(), "女高中生".into(), "custom:unmapped_tag".into()],
            utd_concept_ids: vec!["C_SCHOOLGIRL".into(), "C_SCHOOLGIRL".into()],
            weighting_tags: vec!["female:schoolgirl".into(), "custom:unmapped_tag".into()],
            authors: vec!["art_x".into()],
            language: Some("chinese".into()),
            embedding: Some(unit_vec(120, 0.01)),
            allow_enrich_if_processed: false,
        },
        &cfg,
    )
    .unwrap();

    let p = svc.get("u_utd");
    assert_eq!(p.utd_concept_weights["C_SCHOOLGIRL"].count, 1, "same concept weighted at most once per work");
    assert!(p.tag_weights["custom:unmapped_tag"].weight > 0.0, "unknown native tag preserved neutrally without negative bias");
}

/// Regression Test A: Unified Provider Tag Parser handles real EH / NH / HT / JM grouped JSON
/// shapes + all 5 formats and rejects `[object Object]`, `null`, `undefined`, and broken tokens.
#[test]
fn provider_grouped_tag_json_shapes_for_eh_nh_ht_jm() {
    use eh_web::search::tag_normalize::{is_invalid_tag_token, parse_provider_tags_value};

    // Actual EH / EX grouped tag JSON (backend/src/providers/eh/parser.rs)
    let eh_tags = json!([
        {
            "namespace": "language",
            "translation": "语言",
            "tags": [
                { "name": "chinese", "translation": "汉语", "weak": false },
                { "name": "translated", "translation": "翻译", "weak": false }
            ]
        },
        {
            "namespace": "female",
            "translation": "女性",
            "tags": [
                { "name": "schoolgirl uniform", "translation": "女高中生制服", "weak": false }
            ]
        }
    ]);
    let parsed_eh = parse_provider_tags_value(&eh_tags);
    assert!(parsed_eh.contains(&"language:chinese".to_owned()));
    assert!(parsed_eh.contains(&"female:schoolgirl uniform".to_owned()));
    assert!(!parsed_eh.iter().any(|t| t.contains("[object")));

    // Actual NH grouped tag JSON (plugin/nh/plugin.js)
    let nh_tags = json!([
        { "namespace": "artist", "tags": [{ "name": "mizuryu kei", "ns": "artist" }] },
        { "namespace": "tag", "tags": [{ "name": "full color", "ns": "other" }] }
    ]);
    let parsed_nh = parse_provider_tags_value(&nh_tags);
    assert!(parsed_nh.contains(&"artist:mizuryu kei".to_owned()));
    assert!(parsed_nh.contains(&"other:full color".to_owned()));

    // Actual JM grouped tag JSON (plugin/jm/plugin.js)
    let jm_tags = json!([
        { "namespace": "tag", "translation": "标签", "tags": [{ "name": "中文" }, { "name": "全彩" }] },
        { "namespace": "artist", "translation": "作者", "tags": [{ "name": "测试作者" }] }
    ]);
    let parsed_jm = parse_provider_tags_value(&jm_tags);
    assert!(parsed_jm.contains(&"tag:中文".to_owned()));
    assert!(parsed_jm.contains(&"tag:全彩".to_owned()));
    assert!(parsed_jm.contains(&"artist:测试作者".to_owned()));

    // Normalized grouped and flat tag objects (plugin/ht/plugin.js)
    let ht_tags = json!([
        { "tag": "elf", "namespace": "female" },
        { "tag": "glasses", "ns": "male" },
        { "namespace": "language", "tags": [{ "name": "chinese" }] }
    ]);
    let parsed_ht = parse_provider_tags_value(&ht_tags);
    assert!(parsed_ht.contains(&"female:elf".to_owned()));
    assert!(parsed_ht.contains(&"male:glasses".to_owned()));
    assert!(parsed_ht.contains(&"language:chinese".to_owned()));

    // Format 3 (namespace-keyed map) + garbage rejection
    let dirty_mix = json!({
        "female": ["[object Object]", "null", "undefined", "", "kemonomimi", { "name": "maid" }],
        "other": ["[object Array]", "{\"bad\":1}", "story arc"]
    });
    let parsed_dirty = parse_provider_tags_value(&dirty_mix);
    assert_eq!(parsed_dirty, vec!["female:kemonomimi", "female:maid", "other:story arc"]);
    assert!(is_invalid_tag_token("[object Object]"));
    assert!(is_invalid_tag_token("[object object]"));
    assert!(is_invalid_tag_token("female:[object Object]"));
    assert!(is_invalid_tag_token("null"));
    assert!(is_invalid_tag_token("undefined"));
    assert!(is_invalid_tag_token("other:null"));
}

/// Provider whose `gallery()` returns REAL EH/NH-style grouped tag JSON (array of group objects).
struct GroupedTagMockProvider {
    id: String,
    grouped_tags_by_gid: HashMap<String, Value>,
}

impl Provider for GroupedTagMockProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn metadata(&self) -> ProviderMetadata {
        ProviderMetadata {
            id: self.id.clone(),
            short_name: self.id.to_uppercase(),
            name: format!("Grouped {}", self.id),
            icon: String::new(),
            favicon: String::new(),
            version: "1.0.0".into(),
            homepage: "https://example.test".into(),
            theme: ProviderTheme {
                default_theme: "modern-dark".into(),
                accent_color: "#4f8df7".into(),
                surface_tint: None,
                classic_theme: None,
            },
            nav: ProviderNavLabels {
                home: "Home".into(),
                popular: "Popular".into(),
                watched: "Watched".into(),
                favorites: "Favorites".into(),
                watched_href: "#/list".into(),
            },
            search_bucket: self.id.clone(),
            search_placeholder: String::new(),
        }
    }
    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::default()
    }
    fn health<'a>(&'a self, _ctx: &'a ProviderContext) -> BoxFuture<'a, ProviderHealth> {
        let id = self.id.clone();
        Box::pin(async move {
            ProviderHealth {
                provider_id: id,
                status: HealthStatus::Healthy,
                ok: true,
                authenticated: None,
                latency_ms: Some(1),
                message: "ok".into(),
                error: None,
                details: Default::default(),
            }
        })
    }
    fn valid_gallery(&self, gid: &str, _token: &str) -> bool {
        !gid.is_empty()
    }
    fn search<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _query: &'a SearchQuery,
    ) -> BoxFuture<'a, std::result::Result<SearchResult, Error>> {
        let id = self.id.clone();
        Box::pin(async move { Ok(SearchResult::from_legacy_value(&id, json!({"items": []}))) })
    }
    fn preview<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        gid: &'a str,
        _query: &'a Query,
    ) -> BoxFuture<'a, std::result::Result<GallerySummary, Error>> {
        let id = self.id.clone();
        let gid_s = gid.to_owned();
        Box::pin(async move {
            Ok(GallerySummary::from_legacy_value(
                &id,
                0,
                json!({ "gid": gid_s, "token": format!("tok_{gid_s}"), "title": format!("Book {gid_s}") }),
            ))
        })
    }
    fn gallery<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        gid: &'a str,
        token: &'a str,
        _page: u64,
    ) -> BoxFuture<'a, std::result::Result<Gallery, Error>> {
        let id = self.id.clone();
        let gid_s = gid.to_owned();
        let tok_s = token.to_owned();
        let tags_val = self.grouped_tags_by_gid.get(gid).cloned().unwrap_or_else(|| json!([]));
        Box::pin(async move {
            Ok(Gallery::from_legacy_value(
                &id,
                &gid_s,
                &tok_s,
                json!({
                    "gid": gid_s,
                    "token": tok_s,
                    "title": format!("Book {gid_s}"),
                    "pages": 28,
                    "tags": tags_val
                }),
            ))
        })
    }
    fn page<'a>(
        &'a self,
        _ctx: &'a ProviderContext,
        _gid: &'a str,
        _token: &'a str,
        _page: &'a str,
        _query: &'a Query,
    ) -> BoxFuture<'a, std::result::Result<Page, Error>> {
        let id = self.id.clone();
        Box::pin(async move {
            Err(ProviderError::new(id, ProviderErrorKind::NotFound, 404, "na").into_app_error())
        })
    }
}

/// Regression Test B: Corrupted legacy profiles with `[object Object]` & `-16` weights are repaired
/// cleanly by BOTH `repair_user_profile_tags` and incremental history backfill WITHOUT re-computing
/// embeddings, losing CTR/calibration, or inflating reading weights.
#[tokio::test]
async fn corrupt_object_object_tags_repaired_without_weight_inflation_or_embedding_loss() {
    use eh_web::search::history_import::repair_user_profile_tags;

    let dir = tempfile::tempdir().unwrap();
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let mut cfg = ProfileTuningConfig::default();
    cfg.ctr_min_impressions = 10;

    // Register real grouped-tag mock provider
    let mut grouped = HashMap::new();
    for i in 0..4usize {
        grouped.insert(
            format!("30{i}"),
            json!([
                {
                    "namespace": "female",
                    "translation": "女性",
                    "tags": [{ "name": if i < 3 { "schoolgirl" } else { "elf" }, "ns": "female" }]
                },
                {
                    "namespace": "other",
                    "tags": [{ "name": "full color" }]
                }
            ]),
        );
    }
    app.providers.register(GroupedTagMockProvider {
        id: "eh_grp".into(),
        grouped_tags_by_gid: grouped,
    });

    // Seed a real settled CTR window first
    let imps: Vec<TelemetryWorkRef> = (0..10)
        .map(|i| TelemetryWorkRef {
            work_id: format!("ctr_{i}"),
            visual_matched: true,
            tag_matched: true,
            embedding: None,
        })
        .collect();
    app.user_profiles
        .record_home_telemetry(
            "u_corrupt",
            HomeTelemetryBatch {
                session_id: "s_corrupt".into(),
                valid_interaction: true,
                impressions: imps,
                clicks: vec![TelemetryWorkRef {
                    work_id: "ctr_0".into(),
                    visual_matched: true,
                    tag_matched: true,
                    embedding: None,
                }],
            },
            &cfg,
        )
        .unwrap();

    // Inject a legacy corrupted profile on disk simulating the exact production bug:
    // `[object Object]` tags + negative weight `-16` + 4 valid DINOv2 embeddings!
    let prof_dir = dir.path().join("user_profiles");
    std::fs::create_dir_all(&prof_dir).unwrap();
    let mut prof = app.user_profiles.get("u_corrupt");
    prof.valid_sample_count = 3;
    prof.tag_weights.insert(
        "[object object]".into(),
        eh_web::search::user_profile::WeightedTerm {
            weight: -16.0,
            count: 20,
            last_updated_at: 1_700_020_000_000,
        },
    );
    for i in 0..4usize {
        let w = if i < 3 { 0.85 } else { -0.8 };
        prof.representative_samples.push(eh_web::search::user_profile::FeedbackSample {
            event_id: format!("hist_v2:eh_grp:30{i}:{}", 1_700_020_000_000u64 + (i as u64) * 60_000),
            work_id: format!("eh_grp:30{i}"),
            title: Some(format!("Corrupt Book {i}")),
            provider_id: Some("eh_grp".into()),
            gallery_id: Some(format!("30{i}")),
            category: None,
            cover_url: Some(format!("https://img.test/c{i}.jpg")),
            kind: "read".into(),
            source_reliability: FeedbackSourceReliability::HistoryEstimated,
            weight: w,
            half_life_days: 90.0,
            timestamp_ms: 1_700_020_000_000 + (i as u64) * 60_000,
            tags: vec!["[object Object]".into(), "null".into()],
            utd_concept_ids: vec![],
            authors: vec![],
            language: None,
            pages: Some(28),
            pages_viewed: Some(if i < 3 { 24 } else { 2 }),
            embedding: Some(unit_vec(140 + i * 3, 0.01)),
            embedding_model_version: Some(DINOV2_MODEL_VERSION.into()),
            embedding_preprocess_version: Some(DINOV2_PREPROCESS_VERSION.into()),
        });
    }
    std::fs::write(
        prof_dir.join("profile_u_corrupt.json"),
        serde_json::to_vec_pretty(&prof).unwrap(),
    )
    .unwrap();

    // Reload clean app over same directory to simulate loading corrupted user data from disk!
    let app2 = new_test_app_in_dir(dir.path().to_path_buf());
    app2.providers.register(GroupedTagMockProvider {
        id: "eh_grp".into(),
        grouped_tags_by_gid: HashMap::from([
            ("300".into(), json!([{ "namespace": "female", "tags": [{ "name": "schoolgirl" }] }, { "namespace": "other", "tags": [{ "name": "full color" }] }])),
            ("301".into(), json!([{ "namespace": "female", "tags": [{ "name": "schoolgirl" }] }])),
            ("302".into(), json!([{ "namespace": "female", "tags": [{ "name": "schoolgirl" }] }])),
            ("303".into(), json!([{ "namespace": "female", "tags": [{ "name": "elf" }] }])),
        ]),
    });

    // Even BEFORE repair, visualization MUST NEVER render `[object Object]` or put negative tag in `top_tags`!
    let pre_viz = app2
        .user_profiles
        .visualization("u_corrupt", &app2.utd, &app2.ugi, "zh-CN", false)
        .unwrap();
    assert!(pre_viz.tag_distribution.top_tags.is_empty());
    assert!(pre_viz.tag_distribution.negative_tags.is_empty());

    // Run dedicated repair pipeline (`POST /api/profile/repair-tags` backend)!
    let report = repair_user_profile_tags(&app2, None, "u_corrupt", &[]).await.unwrap();
    assert_eq!(report.samples_checked, 4);
    assert_eq!(report.samples_with_invalid_tags, 4);
    assert_eq!(report.invalid_tags_removed, 8);
    assert!(report.invalid_weight_keys_removed >= 1);
    assert_eq!(report.works_refetched, 4);
    assert_eq!(report.embeddings_preserved, 4);

    let repaired = app2.user_profiles.get("u_corrupt");
    assert_eq!(repaired.valid_sample_count, 3, "repair must NOT inflate valid_sample_count");
    assert_eq!(repaired.ctr_stats.recent_windows.len(), 1, "CTR history MUST be preserved");
    assert!(!repaired.tag_weights.contains_key("[object object]"));
    assert!(repaired.tag_weights["female:schoolgirl"].weight > 0.0);
    assert!(repaired.tag_weights["female:elf"].weight < 0.0);
    // All 4 DINOv2 embeddings preserved untouched!
    assert_eq!(repaired.representative_samples.iter().filter(|s| s.embedding.is_some()).count(), 4);

    // Positive vs negative tag distribution cleanly separated!
    let post_viz = app2
        .user_profiles
        .visualization("u_corrupt", &app2.utd, &app2.ugi, "zh-CN", false)
        .unwrap();
    assert_eq!(post_viz.status, "ready");
    assert!(post_viz.tag_distribution.top_tags.iter().all(|t| t.weight > 0.0));
    assert!(post_viz.tag_distribution.top_tags.iter().any(|t| t.raw == "female:schoolgirl"));
    assert!(post_viz.tag_distribution.negative_tags.iter().all(|t| t.weight < 0.0));
    assert!(post_viz.tag_distribution.negative_tags.iter().any(|t| t.raw == "female:elf"));

    // Verify history backfill ALSO repairs corrupt tags in place without inflating reading weights!
    let app3 = new_test_app_in_dir(dir.path().to_path_buf());
    app3.providers.register(GroupedTagMockProvider {
        id: "eh_grp".into(),
        grouped_tags_by_gid: HashMap::from([(
            "401".into(),
            json!([{ "namespace": "female", "tags": [{ "name": "maid" }] }]),
        )]),
    });
    let mut p3 = app3.user_profiles.get("u_bf_repair");
    p3.valid_sample_count = 1;
    p3.processed_event_ids.push("hist_v2:eh_grp:401:1700021000000".into());
    p3.representative_samples.push(eh_web::search::user_profile::FeedbackSample {
        event_id: "hist_v2:eh_grp:401:1700021000000".into(),
        work_id: "eh_grp:401".into(),
        title: Some("Book 401".into()),
        provider_id: Some("eh_grp".into()),
        gallery_id: Some("401".into()),
        category: None,
        cover_url: Some("https://img.test/401.jpg".into()),
        kind: "read".into(),
        source_reliability: FeedbackSourceReliability::HistoryEstimated,
        weight: 0.6,
        half_life_days: 90.0,
        timestamp_ms: 1_700_021_000_000,
        tags: vec!["[object Object]".into()],
        utd_concept_ids: vec![],
        authors: vec![],
        language: None,
        pages: Some(28),
        pages_viewed: Some(24),
        embedding: Some(unit_vec(160, 0.01)),
        embedding_model_version: Some(DINOV2_MODEL_VERSION.into()),
        embedding_preprocess_version: Some(DINOV2_PREPROCESS_VERSION.into()),
    });
    std::fs::write(
        dir.path().join("user_profiles").join("profile_u_bf_repair.json"),
        serde_json::to_vec_pretty(&p3).unwrap(),
    )
    .unwrap();
    let app4 = new_test_app_in_dir(dir.path().to_path_buf());
    app4.providers.register(GroupedTagMockProvider {
        id: "eh_grp".into(),
        grouped_tags_by_gid: HashMap::from([(
            "401".into(),
            json!([{ "namespace": "female", "tags": [{ "name": "maid" }] }]),
        )]),
    });
    app4.history_import
        .start(
            app4.clone(),
            "u_bf_repair",
            vec![json!({
                "site": "eh_grp", "gid": "401", "token": "tok_401", "workId": "eh_grp:401",
                "title": "Book 401", "thumb": "https://img.test/401.jpg",
                "page": 24, "total": 28, "time": 1_700_021_000_000u64, "tags": ["[object Object]"]
            })],
            None,
        )
        .unwrap();
    let bf_done = wait_for_import_done(&app4, "u_bf_repair").await;
    assert_eq!(bf_done.status, "completed");
    let fixed_p = app4.user_profiles.get("u_bf_repair");
    assert_eq!(fixed_p.valid_sample_count, 1, "backfill tag repair must NOT duplicate reading weight");
    assert_eq!(fixed_p.representative_samples[0].tags, vec!["female:maid".to_owned()]);
}

/// Regression Test C: Unified EH standard UTD translation (JM `中文` -> `language:chinese` ->
/// `汉语`/`漢語`/`chinese`), ambiguity guard, full-set TF-IDF (tag past index 8 still ranked!),
/// and language-switch invariance of Concept IDs, weights, and cluster rankings.
#[test]
fn eh_standard_utd_translation_full_set_tfidf_and_language_switch_invariance() {
    use eh_web::search::tag_normalize::resolve_tag_to_eh;
    use eh_web::utd::UtdService;

    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("utd.sqlite");
    {
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE concept(id TEXT PRIMARY KEY, ns TEXT, en TEXT, cn TEXT, tw TEXT);
             CREATE TABLE alias(term TEXT, folded TEXT, id TEXT, source TEXT, original TEXT);
             CREATE TABLE native(site TEXT, ns TEXT, name TEXT, id TEXT, kind TEXT);
             CREATE TABLE jm_term(ns TEXT, name TEXT, translation TEXT, spelling TEXT, label TEXT, sources TEXT,
                                  PRIMARY KEY(ns, name, translation));
             CREATE TABLE jm_projection(id TEXT, ns TEXT, name TEXT, language TEXT, source TEXT,
                                        PRIMARY KEY(id, ns, name, language));

             INSERT INTO concept VALUES
               ('language:chinese', 'language', 'chinese', '汉语', '漢語'),
               ('female:schoolgirl', 'female', 'schoolgirl', '女高中生', '女高中生'),
               ('other:full color', 'other', 'full color', '全彩', '全彩'),
               ('female:ambig_a', 'female', 'ambig_a', '歧义甲', '歧義甲'),
               ('male:ambig_b', 'male', 'ambig_b', '歧义乙', '歧義乙');

             INSERT INTO native VALUES
               ('eh', 'language', 'chinese', 'language:chinese', 'source'),
               ('jm', 'tag', '中文', 'language:chinese', 'reviewed'),
               ('eh', 'female', 'schoolgirl', 'female:schoolgirl', 'source'),
               ('nh', 'tag', 'schoolgirl', 'female:schoolgirl', 'reviewed'),
               ('eh', 'other', 'full color', 'other:full color', 'source'),
               ('ht', 'tag', 'full color', 'other:full color', 'reviewed');

             INSERT INTO alias VALUES
               ('中文', '中文', 'language:chinese', 'zh-Hans', '中文'),
               ('shared_ambig', 'shared_ambig', 'female:ambig_a', 'ehtag', 'shared_ambig'),
               ('shared_ambig', 'shared_ambig', 'male:ambig_b', 'ehtag', 'shared_ambig');",
        )
        .unwrap();
    }

    let utd = UtdService::open_dir(dir.path().to_path_buf());
    assert!(utd.is_loaded());

    // 1. JM `中文` -> UTD `language:chinese` -> EH `汉语` (zh-CN) / `漢語` (zh-TW) / `chinese` (en)
    let cn = resolve_tag_to_eh(&utd, None, "jm", "tag:中文", "zh-CN").unwrap();
    let tw = resolve_tag_to_eh(&utd, None, "jm", "tag:中文", "zh-TW").unwrap();
    let en = resolve_tag_to_eh(&utd, None, "jm", "tag:中文", "en").unwrap();
    assert!(cn.mapped);
    assert_eq!(cn.concept_id.as_deref(), Some("language:chinese"));
    assert_eq!(cn.canonical_key, "language:chinese");
    assert_eq!(tw.canonical_key, cn.canonical_key);
    assert_eq!(en.canonical_key, cn.canonical_key);
    assert_eq!(cn.label, "汉语");
    assert_eq!(tw.label, "漢語");
    assert_eq!(en.label, "chinese");

    // 2. Ambiguous tag MUST NOT default to picking the first concept!
    let amb = resolve_tag_to_eh(&utd, None, "eh", "shared_ambig", "zh-CN").unwrap();
    assert!(!amb.mapped);
    assert!(amb.ambiguous);
    assert!(amb.concept_id.is_none());

    // 3. Full-set TF-IDF verification: put 10 high-weight generic tags + 1 distinctive EH tag at index 10 (> 8)!
    let app = new_test_app_in_dir(dir.path().to_path_buf());
    let cfg = ProfileTuningConfig::default();
    let base_ts = 1_700_030_000_000u64;
    let generic_tags: Vec<String> = (0..10).map(|k| format!("other:common_{k}")).collect();

    // Cluster A (3 samples): 10 common tags + JM `tag:中文` + NH `tag:schoolgirl`
    for i in 0..3usize {
        let mut tags = generic_tags.clone();
        tags.push("tag:中文".into());
        tags.push("tag:schoolgirl".into());
        app.user_profiles
            .ingest_history_backfill_item(
                "u_eh_std",
                HistoricalProfileSeedItem {
                    event_id: format!("ev_a_{i}"),
                    work_id: format!("jm:50{i}"),
                    title: format!("JM Work A{i}"),
                    provider_id: "jm".into(),
                    gallery_id: format!("50{i}"),
                    category: None,
                    cover_url: None,
                    pages_viewed: Some(26),
                    total_pages: Some(30),
                    timestamp_ms: base_ts + (i as u64) * 60_000,
                    tags: tags.clone(),
                    utd_concept_ids: vec!["language:chinese".into(), "female:schoolgirl".into()],
                    weighting_tags: vec!["language:chinese".into(), "female:schoolgirl".into()],
                    authors: vec![],
                    language: Some("chinese".into()),
                    embedding: Some(unit_vec(1, 0.005 * (i as f32))),
                    allow_enrich_if_processed: false,
                },
                &cfg,
            )
            .unwrap();
    }
    // Cluster B (3 distant samples): same 10 common tags + HT `tag:full color` at index 10 (> 8!)
    for i in 0..3usize {
        let mut tags = generic_tags.clone();
        tags.push("tag:full color".into());
        app.user_profiles
            .ingest_history_backfill_item(
                "u_eh_std",
                HistoricalProfileSeedItem {
                    event_id: format!("ev_b_{i}"),
                    work_id: format!("ht:60{i}"),
                    title: format!("HT Work B{i}"),
                    provider_id: "ht".into(),
                    gallery_id: format!("60{i}"),
                    category: None,
                    cover_url: None,
                    pages_viewed: Some(26),
                    total_pages: Some(30),
                    timestamp_ms: base_ts + 300_000 + (i as u64) * 60_000,
                    tags: tags.clone(),
                    utd_concept_ids: vec!["other:full color".into()],
                    weighting_tags: vec!["other:full color".into()],
                    authors: vec![],
                    language: None,
                    embedding: Some(unit_vec(6, 0.005 * (i as f32))),
                    allow_enrich_if_processed: false,
                },
                &cfg,
            )
            .unwrap();
    }

    let viz_cn = app.user_profiles.visualization("u_eh_std", &utd, &app.ugi, "zh-CN", false).unwrap();
    let viz_tw = app.user_profiles.visualization("u_eh_std", &utd, &app.ugi, "zh-TW", false).unwrap();
    let viz_en = app.user_profiles.visualization("u_eh_std", &utd, &app.ugi, "en", false).unwrap();
    assert_eq!(viz_cn.status, "ready");

    // Verify JM `tag:中文` renders strictly with EH translations (`汉语` / `漢語` / `chinese`) across all views!
    let top_cn = viz_cn.tag_distribution.top_tags.iter().find(|t| t.canonical_key == "language:chinese").unwrap();
    let top_tw = viz_tw.tag_distribution.top_tags.iter().find(|t| t.canonical_key == "language:chinese").unwrap();
    let top_en = viz_en.tag_distribution.top_tags.iter().find(|t| t.canonical_key == "language:chinese").unwrap();
    assert_eq!(top_cn.label, "汉语");
    assert_eq!(top_tw.label, "漢語");
    assert_eq!(top_en.label, "chinese");
    assert_eq!(top_cn.weight, top_tw.weight, "language switch MUST NOT change tag weights");
    assert_eq!(top_cn.weight, top_en.weight);

    // Verify full-set TF-IDF surfaced `other:full color` (placed at index 10 > 8!) in Cluster B!
    let all_cluster_keys_cn: Vec<String> = viz_cn
        .clusters
        .iter()
        .flat_map(|c| c.representative_tags.iter().map(|t| t.canonical_key.clone()))
        .collect();
    let all_cluster_keys_en: Vec<String> = viz_en
        .clusters
        .iter()
        .flat_map(|c| c.representative_tags.iter().map(|t| t.canonical_key.clone()))
        .collect();
    assert!(
        all_cluster_keys_cn.contains(&"other:full color".to_owned()),
        "full-set TF-IDF must include tags beyond index 8! Got: {all_cluster_keys_cn:?}"
    );
    assert_eq!(
        all_cluster_keys_cn, all_cluster_keys_en,
        "language switch MUST NOT change cluster representative tag ordering!"
    );
    let fc_label_cn = viz_cn
        .clusters
        .iter()
        .flat_map(|c| &c.representative_tags)
        .find(|t| t.canonical_key == "other:full color")
        .unwrap();
    assert_eq!(fc_label_cn.label, "全彩");
}
