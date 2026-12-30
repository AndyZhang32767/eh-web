//! Verification Tests for Dynamic Visual Preference Profile Visualization
//! (384-d PCA, Procrustes alignment, polarity invariance, TF-IDF cluster tags,
//! measured impact points, causal zero-future-leakage timeline, user isolation,
//! cache POP immunity) + JM favorites count propagation.

use eh_web::cache_manager::GlobalCacheManager;
use eh_web::gallery_index::UgiService;
use eh_web::models::GallerySummary;
use eh_web::search::user_profile::{
    DynamicUserProfileService, ExplicitFeedbackEvent, HomeTelemetryBatch, ProfileTuningConfig,
    ReadingProgressEvent, TelemetryWorkRef,
};
use eh_web::utd::UtdService;
use eh_web::visual::{DINOV2_EMBEDDING_DIM, DINOV2_MODEL_VERSION, DINOV2_PREPROCESS_VERSION, l2_normalize};
use serde_json::json;
use std::sync::Arc;

fn cluster_vec(cluster_id: usize, jitter: f32) -> Vec<f32> {
    let mut v = vec![0.0f32; DINOV2_EMBEDDING_DIM];
    let start = (cluster_id * 48) % DINOV2_EMBEDDING_DIM;
    for i in 0..24 {
        v[(start + i) % DINOV2_EMBEDDING_DIM] = 1.0;
    }
    for (i, slot) in v.iter_mut().enumerate() {
        *slot += (((i * 11 + cluster_id * 7) % 13) as f32 - 6.0) * jitter;
    }
    assert!(l2_normalize(&mut v));
    v
}

#[test]
fn viz_degrades_cleanly_when_empty_or_insufficient_samples() {
    let dir = tempfile::tempdir().unwrap();
    let utd = UtdService::open_dir(dir.path().to_path_buf());
    let ugi = UgiService::open_dir(dir.path().to_path_buf());
    let svc = DynamicUserProfileService::open_dir(dir.path().to_path_buf());
    let cfg = ProfileTuningConfig::default();

    // 0 samples -> empty, NO fake coordinates
    let v0 = svc.visualization("alice", &utd, &ugi, "zh-CN", false).unwrap();
    assert_eq!(v0.status, "empty");
    assert!(v0.projection.is_none());
    assert!(v0.samples.is_empty());

    // 2 samples (< 3 minimum) -> insufficient_samples, NO fake coordinates
    for i in 0..2 {
        svc.record_explicit_feedback(
            "alice",
            ExplicitFeedbackEvent {
                event_id: Some(format!("e_{i}")),
                work_id: format!("eh:{i}"),
                action: "like".into(),
                tags: vec!["female:schoolgirl".into()],
                authors: vec!["art1".into()],
                language: Some("chinese".into()),
                pages: Some(28),
                embedding: Some(cluster_vec(i, 0.01)),
            },
            &cfg,
        )
        .unwrap();
    }
    let v2 = svc.visualization("alice", &utd, &ugi, "zh-CN", false).unwrap();
    assert_eq!(v2.status, "insufficient_samples");
    assert!(v2.projection.is_none());
    assert!(v2.samples.is_empty());
    assert_eq!(v2.stats.embedded_sample_count, 2);
}

#[test]
fn viz_pca_shared_basis_polarity_invariance_procrustes_stability_and_tfidf() {
    let dir = tempfile::tempdir().unwrap();
    let utd = UtdService::open_dir(dir.path().to_path_buf());
    let ugi = UgiService::open_dir(dir.path().to_path_buf());
    let cm = Arc::new(GlobalCacheManager::open(dir.path().to_path_buf()));
    let svc = DynamicUserProfileService::open_dir(dir.path().to_path_buf());
    let cfg = ProfileTuningConfig::default();

    // Cluster 0 (school / slice_of_life) + shared generic tag "common_tag"
    for i in 0..4 {
        let emb = cluster_vec(0, 0.015 + i as f32 * 0.002);
        cm.put_visual_embedding(
            &format!("c0_{i}"),
            DINOV2_MODEL_VERSION,
            DINOV2_PREPROCESS_VERSION,
            emb.clone(),
            0,
            32 * 1024 * 1024,
        );
        svc.record_explicit_feedback(
            "u_viz",
            ExplicitFeedbackEvent {
                event_id: Some(format!("c0_{i}")),
                work_id: format!("eh:10{i}"),
                action: "favorite".into(),
                tags: vec!["other:common_tag".into(), "female:schoolgirl".into(), "other:slice_of_life".into()],
                authors: vec!["author_school".into()],
                language: Some("chinese".into()),
                pages: Some(32),
                embedding: Some(emb),
            },
            &cfg,
        )
        .unwrap();
        svc.annotate_work_metadata("u_viz", &format!("eh:10{i}"), Some(&format!("School Book {i}")), Some("eh"));
    }

    // Cluster 1 (fantasy / elf) + same generic tag "common_tag"
    for i in 0..4 {
        let emb = cluster_vec(3, 0.015 + i as f32 * 0.002);
        svc.record_explicit_feedback(
            "u_viz",
            ExplicitFeedbackEvent {
                event_id: Some(format!("c1_{i}")),
                work_id: format!("nh:20{i}"),
                action: "like".into(),
                tags: vec!["other:common_tag".into(), "female:elf".into(), "other:fantasy".into()],
                authors: vec!["author_fantasy".into()],
                language: Some("chinese".into()),
                pages: Some(40),
                embedding: Some(emb),
            },
            &cfg,
        )
        .unwrap();
        svc.annotate_work_metadata("u_viz", &format!("nh:20{i}"), Some(&format!("Fantasy Book {i}")), Some("nh"));
    }

    // Negative feedback sample using a distinct cluster 2 vector
    let neg_emb = cluster_vec(6, 0.01);
    svc.record_explicit_feedback(
        "u_viz",
        ExplicitFeedbackEvent {
            event_id: Some("neg_0".into()),
            work_id: "jm:300".into(),
            action: "dislike".into(),
            tags: vec!["other:disliked_theme".into()],
            authors: vec!["bad_art".into()],
            language: None,
            pages: Some(20),
            embedding: Some(neg_emb.clone()),
        },
        &cfg,
    )
    .unwrap();

    // First visualization fits stable PCA basis v1
    let viz1 = svc.visualization("u_viz", &utd, &ugi, "zh-CN", false).unwrap();
    assert_eq!(viz1.status, "ready");
    let proj1 = viz1.projection.as_ref().unwrap();
    assert_eq!(proj1.version, 1);
    assert!(proj1.explained_variance_ratio[0] >= proj1.explained_variance_ratio[1]);
    assert!(proj1.total_explained_variance > 0.5 && proj1.total_explained_variance <= 1.0);
    assert!((proj1.total_explained_variance + proj1.info_loss_ratio - 1.0).abs() < 1e-3);
    assert_eq!(viz1.samples.len(), 9);

    // Visually similar items (c0_0 & c0_1) MUST be much closer in 2D than dissimilar (c0_0 & c1_0)!
    let p_c0_0 = viz1.samples.iter().find(|s| s.event_id == "c0_0").unwrap();
    let p_c0_1 = viz1.samples.iter().find(|s| s.event_id == "c0_1").unwrap();
    let p_c1_0 = viz1.samples.iter().find(|s| s.event_id == "c1_0").unwrap();
    let p_neg = viz1.samples.iter().find(|s| s.event_id == "neg_0").unwrap();
    let d_same = ((p_c0_0.x - p_c0_1.x).powi(2) + (p_c0_0.y - p_c0_1.y).powi(2)).sqrt();
    let d_diff = ((p_c0_0.x - p_c1_0.x).powi(2) + (p_c0_0.y - p_c1_0.y).powi(2)).sqrt();
    assert!(
        d_same < d_diff * 0.35,
        "Same visual cluster distance ({d_same:.4}) must be much smaller than cross-cluster ({d_diff:.4})"
    );
    assert_eq!(p_c0_0.title, "School Book 0");
    assert_eq!(p_c0_0.source, "eh");
    assert!(p_c0_0.impact_measured, "Newly recorded events must have measured pre/post impact");
    assert_eq!(p_neg.polarity, "negative");

    // Polarity invariance: adding an IDENTICAL embedding as POSITIVE feedback must project to the EXACT same (x, y)!
    let neg_x_before = p_neg.x;
    let neg_y_before = p_neg.y;
    svc.record_explicit_feedback(
        "u_viz",
        ExplicitFeedbackEvent {
            event_id: Some("pos_same_emb".into()),
            work_id: "jm:301".into(),
            action: "like".into(),
            tags: vec!["other:same_visual_pos".into()],
            authors: vec![],
            language: None,
            pages: Some(24),
            embedding: Some(neg_emb),
        },
        &cfg,
    )
    .unwrap();

    // Reuse existing PCA basis v1 (coordinates of existing points MUST stay identical!)
    let viz2 = svc.visualization("u_viz", &utd, &ugi, "zh-CN", false).unwrap();
    assert_eq!(viz2.projection.as_ref().unwrap().version, 1, "New sample must reuse existing PCA basis");
    let p_c0_0_after = viz2.samples.iter().find(|s| s.event_id == "c0_0").unwrap();
    let p_pos_same = viz2.samples.iter().find(|s| s.event_id == "pos_same_emb").unwrap();
    assert!((p_c0_0_after.x - p_c0_0.x).abs() < 1e-9 && (p_c0_0_after.y - p_c0_0.y).abs() < 1e-9);
    assert!(
        (p_pos_same.x - neg_x_before).abs() < 1e-9 && (p_pos_same.y - neg_y_before).abs() < 1e-9,
        "Feedback polarity must NEVER shift a sample's projected coordinates!"
    );

    // Procrustes refit keeps orientation aligned without 180-degree flips!
    let viz_refit = svc.visualization("u_viz", &utd, &ugi, "zh-CN", true).unwrap();
    let proj_refit = viz_refit.projection.as_ref().unwrap();
    assert_eq!(proj_refit.version, 2);
    assert!(proj_refit.procrustes_aligned);
    let p_c0_refit = viz_refit.samples.iter().find(|s| s.event_id == "c0_0").unwrap();
    let p_c1_refit = viz_refit.samples.iter().find(|s| s.event_id == "c1_0").unwrap();
    // Vector direction from cluster 0 to cluster 1 should keep positive dot product after Procrustes alignment!
    let old_dx = p_c1_0.x - p_c0_0.x;
    let old_dy = p_c1_0.y - p_c0_0.y;
    let new_dx = p_c1_refit.x - p_c0_refit.x;
    let new_dy = p_c1_refit.y - p_c0_refit.y;
    assert!(
        old_dx * new_dx + old_dy * new_dy > 0.0,
        "Procrustes alignment must preserve 2D orientation across PCA refits"
    );

    // TF-IDF discriminative cluster tags: cluster-specific tags must outrank generic `common_tag`!
    let pos_clusters: Vec<_> = viz_refit
        .clusters
        .iter()
        .filter(|c| c.kind == "positive_long" && !c.representative_tags.is_empty())
        .collect();
    assert!(pos_clusters.len() >= 2);
    for cl in &pos_clusters {
        assert_ne!(
            cl.representative_tags[0].raw, "other:common_tag",
            "TF-IDF must prioritize cluster-discriminative tags over generic shared tags"
        );
    }

    // Key impact points exist & cache POP must NEVER change coordinates or delete profile snapshots!
    assert!(viz_refit.samples.iter().any(|s| s.is_key_impact));
    cm.clear_all();
    let viz_after_pop = svc.visualization("u_viz", &utd, &ugi, "zh-CN", false).unwrap();
    let p_c0_pop = viz_after_pop.samples.iter().find(|s| s.event_id == "c0_0").unwrap();
    assert!((p_c0_pop.x - p_c0_refit.x).abs() < 1e-9 && (p_c0_pop.y - p_c0_refit.y).abs() < 1e-9);

    // Strict per-user isolation: another user sees empty profile!
    let other_viz = svc.visualization("other_user", &utd, &ugi, "zh-CN", false).unwrap();
    assert_eq!(other_viz.status, "empty");

    // Trigger calibration & drift milestone markers and verify causal timeline includes them!
    let _ = svc.recalibrate_now("u_viz", true).unwrap();
    let mut cfg_fast = cfg.clone();
    cfg_fast.maturity_sample_count = 1;
    let _ = svc.record_reading_progress(
        "u_viz",
        ReadingProgressEvent {
            event_id: Some("mat_1".into()),
            work_id: "eh:999".into(),
            total_pages: 30,
            viewed_pages: (1..=20).collect(),
            active_exit: true,
            tags: vec!["female:elf".into()],
            authors: vec![],
            language: None,
            embedding: Some(cluster_vec(3, 0.005)),
        },
        &cfg_fast,
    );
    let impressions: Vec<_> = (0..100)
        .map(|i| TelemetryWorkRef {
            work_id: format!("w_tel_{i}"),
            visual_matched: true,
            tag_matched: false,
            embedding: None,
        })
        .collect();
    let _ = svc.record_home_telemetry(
        "u_viz",
        HomeTelemetryBatch {
            session_id: "s_drift".into(),
            valid_interaction: true,
            impressions,
            clicks: vec![],
        },
        &cfg_fast,
    );
    let viz_tl = svc.visualization("u_viz", &utd, &ugi, "zh-CN", false).unwrap();
    assert!(viz_tl.timeline.iter().any(|f| f.marker.as_deref() == Some("deep_calibration")));
    assert!(viz_tl.timeline.iter().any(|f| f.marker.as_deref() == Some("drift_warning")));
    println!(
        "VIZ_STATS: samples={} snapshots={} storage_bytes={} explained={:.2}%",
        viz_tl.stats.embedded_sample_count,
        viz_tl.stats.snapshot_count,
        viz_tl.stats.storage_bytes,
        viz_tl.projection.as_ref().unwrap().total_explained_variance * 100.0
    );
}

#[test]
fn jm_likes_field_maps_into_gallery_summary_favorites() {
    let g_num = GallerySummary::from_legacy_value(
        "jm",
        0,
        json!({
            "gid": "555123",
            "token": "555123",
            "title": "JM Test Album",
            "rating": null,
            "likes": 1580
        }),
    );
    assert_eq!(g_num.favorites, Some(1580));
    assert_eq!(g_num.to_wire_value()["favorites"], json!(1580));

    let g_str = GallerySummary::from_legacy_value(
        "jm",
        1,
        json!({
            "gid": "555124",
            "token": "555124",
            "title": "JM String Likes",
            "likes": "2,340"
        }),
    );
    assert_eq!(g_str.favorites, Some(2340));
}

#[test]
fn rebuild_from_history_replays_oldest_to_newest_and_replaces_old_profile() {
    use eh_web::search::user_profile::HistoricalProfileSeedItem;

    let dir = tempfile::tempdir().unwrap();
    let utd = UtdService::open_dir(dir.path().to_path_buf());
    let ugi = UgiService::open_dir(dir.path().to_path_buf());
    let svc = DynamicUserProfileService::open_dir(dir.path().to_path_buf());
    let cfg = ProfileTuningConfig::default();

    // Seed an old profile with stale tag that MUST be replaced cleanly
    svc.record_explicit_feedback(
        "u_rebuild",
        ExplicitFeedbackEvent {
            event_id: Some("old_ev".into()),
            work_id: "eh:old".into(),
            action: "like".into(),
            tags: vec!["other:old_stale_tag".into()],
            authors: vec!["old_author".into()],
            language: None,
            pages: Some(30),
            embedding: Some(cluster_vec(7, 0.01)),
        },
        &cfg,
    )
    .unwrap();
    assert!(svc.get("u_rebuild").tag_weights.contains_key("other:old_stale_tag"));

    // Pass unsorted history items (newest first!) -> MUST replay strictly oldest -> newest!
    let base_ts = 1_700_000_000_000u64;
    let items = vec![
        HistoricalProfileSeedItem {
            event_id: "ev_newest".into(),
            work_id: "eh:newest".into(),
            title: "Newest Book".into(),
            provider_id: "eh".into(),
            gallery_id: "newest".into(),
            category: None,
            cover_url: None,
            pages_viewed: Some(26),
            total_pages: Some(30),
            timestamp_ms: base_ts + 300_000,
            tags: vec!["female:elf".into()],
            utd_concept_ids: vec![],
            weighting_tags: vec![],
            authors: vec!["new_art".into()],
            language: Some("chinese".into()),
            embedding: Some(cluster_vec(3, 0.01)),
            allow_enrich_if_processed: false,
        },
        HistoricalProfileSeedItem {
            event_id: "ev_middle".into(),
            work_id: "eh:middle_neutral".into(),
            title: "Middle Neutral Book".into(),
            provider_id: "eh".into(),
            gallery_id: "middle_neutral".into(),
            category: None,
            cover_url: None,
            pages_viewed: Some(16), // 14..18 -> neutral
            total_pages: Some(30),
            timestamp_ms: base_ts + 150_000,
            tags: vec!["other:neutral_tag".into()],
            utd_concept_ids: vec![],
            weighting_tags: vec![],
            authors: vec![],
            language: Some("chinese".into()),
            embedding: Some(cluster_vec(2, 0.01)),
            allow_enrich_if_processed: false,
        },
        HistoricalProfileSeedItem {
            event_id: "ev_oldest".into(),
            work_id: "eh:oldest".into(),
            title: "Oldest Book".into(),
            provider_id: "eh".into(),
            gallery_id: "oldest".into(),
            category: None,
            cover_url: None,
            pages_viewed: Some(24),
            total_pages: Some(28),
            timestamp_ms: base_ts,
            tags: vec!["female:schoolgirl".into()],
            utd_concept_ids: vec![],
            weighting_tags: vec![],
            authors: vec!["early_art".into()],
            language: Some("chinese".into()),
            embedding: Some(cluster_vec(0, 0.01)),
            allow_enrich_if_processed: false,
        },
        HistoricalProfileSeedItem {
            event_id: "ev_second".into(),
            work_id: "eh:second".into(),
            title: "Second Book".into(),
            provider_id: "nh".into(),
            gallery_id: "second".into(),
            category: None,
            cover_url: None,
            pages_viewed: Some(22),
            total_pages: Some(25),
            timestamp_ms: base_ts + 90_000,
            tags: vec!["female:schoolgirl".into()],
            utd_concept_ids: vec![],
            weighting_tags: vec![],
            authors: vec!["early_art".into()],
            language: Some("chinese".into()),
            embedding: Some(cluster_vec(0, 0.02)),
            allow_enrich_if_processed: false,
        },
    ];

    let replaced = svc
        .replace_from_chronological_history("u_rebuild", items, &cfg)
        .unwrap();

    // Old stale profile completely replaced!
    assert!(!replaced.tag_weights.contains_key("other:old_stale_tag"));
    assert!(replaced.tag_weights.contains_key("female:schoolgirl"));
    assert!(replaced.tag_weights.contains_key("female:elf"));
    assert_eq!(replaced.valid_sample_count, 4);
    assert_eq!(replaced.representative_samples.len(), 4);

    // Strictly oldest -> newest order!
    let times: Vec<u64> = replaced
        .representative_samples
        .iter()
        .map(|s| s.timestamp_ms)
        .collect();
    assert_eq!(
        times,
        vec![base_ts, base_ts + 90_000, base_ts + 150_000, base_ts + 300_000]
    );

    // Visualization builds cleanly right after replacement with real PCA & neutral dot preserved
    let viz = svc.visualization("u_rebuild", &utd, &ugi, "zh-CN", false).unwrap();
    assert_eq!(viz.status, "ready");
    assert_eq!(viz.samples.len(), 4);
    assert!(viz.samples.iter().any(|s| s.work_id == "eh:middle_neutral" && s.polarity == "neutral"));
    assert!(viz.timeline.len() >= 2);
    for w in viz.timeline.windows(2) {
        assert!(w[0].timestamp_ms <= w[1].timestamp_ms);
    }
}
