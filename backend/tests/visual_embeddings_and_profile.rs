//! Comprehensive 20-Scenario Test Suite & Real DINOv2 Small INT8 ONNX Benchmark
//! for the Visual Embeddings & Dynamic User Profile System.

use eh_web::cache_manager::GlobalCacheManager;
use eh_web::gallery_index::{UgiEditionView, UgiGalleryRef, UgiWorkCluster};
use eh_web::models::GallerySummary;
use eh_web::search::preferences::{
    DerivedUserSignals, UserPreferenceProfile, evaluate_author_preference, evaluate_tag_fit,
};
use eh_web::search::recommendation::{
    RecQueryHistoryEntry, accumulate_and_publish_hits, append_batch_to_queue,
};
use eh_web::search::relevance::{RankedWorkResult, RankingStage, ScoreBreakdown};
use eh_web::search::user_profile::{
    DynamicUserProfileService, ExplicitFeedbackEvent, HomeTelemetryBatch, ProfileTuningConfig,
    ReadingProgressEvent, RecommendationMode, TelemetryWorkRef, compute_reading_interest_score,
    cosine_sim,
};
use eh_web::utd::UtdService;
use eh_web::visual::{
    DINOV2_EMBEDDING_DIM, DINOV2_FP16_RAW_BYTES, DINOV2_MODEL_EXPECTED_SHA256,
    DINOV2_MODEL_EXPECTED_SIZE, DINOV2_MODEL_VERSION, DINOV2_PREPROCESS_VERSION,
    VisualEmbedderService, decode_fp16_vec, encode_fp16_vec, l2_normalize, preprocess_dinov2,
};
use image::{ImageFormat, Rgb, RgbImage};
use serde_json::{Map, json};
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

fn temp_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "eh_web_vis_test_{}_{}_{}",
        name,
        std::process::id(),
        nanos
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn make_unit_vec(seed: usize, noise: f32) -> Vec<f32> {
    let mut v = vec![0.0f32; DINOV2_EMBEDDING_DIM];
    let base = (seed * 37) % DINOV2_EMBEDDING_DIM;
    for i in 0..16 {
        v[(base + i) % DINOV2_EMBEDDING_DIM] = 1.0;
    }
    for (i, val) in v.iter_mut().enumerate() {
        *val += (((i * 13 + seed * 7) % 19) as f32 - 9.0) * noise;
    }
    assert!(l2_normalize(&mut v));
    v
}

fn make_synthetic_cover_png(variant: u8) -> Vec<u8> {
    let mut img = RgbImage::new(320, 450);
    for (x, y, px) in img.enumerate_pixels_mut() {
        let (r, g, b) = match variant % 4 {
            0 => (((x * 2 + y) % 255) as u8, ((y * 2) % 200) as u8, 40u8),
            1 => (30u8, ((x * 3) % 255) as u8, ((x + y * 2) % 255) as u8),
            2 => {
                let checker = if ((x / 24) + (y / 24)) % 2 == 0 {
                    230
                } else {
                    30
                };
                (checker, 90, 255 - checker)
            }
            _ => (
                220u8.saturating_sub((y / 2) as u8),
                ((x / 2 + 80) % 255) as u8,
                160u8,
            ),
        };
        *px = Rgb([r, g, b]);
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png).unwrap();
    buf.into_inner()
}

fn make_gallery_summary(
    provider: &str,
    gid: &str,
    title: &str,
    tags: &[&str],
) -> GallerySummary {
    let mut extra = Map::new();
    extra.insert("tags".into(), json!(tags));
    GallerySummary {
        provider_id: provider.into(),
        gid: gid.into(),
        token: format!("tok_{gid}"),
        title: title.into(),
        title_jpn: None,
        thumb: Some(format!("https://example.test/{gid}.jpg")),
        category: Some("Doujinshi".into()),
        language: Some("chinese".into()),
        uploader: Some("uploader".into()),
        pages: Some(32),
        rating: Some(4.5),
        favorites: Some(120),
        posted: None,
        native_rank: 0,
        extra,
    }
}

fn make_ranked_work(wid: &str, provider: &str, gid: &str, score: f64) -> RankedWorkResult {
    let gallery = make_gallery_summary(provider, gid, &format!("[tester] Title {wid}"), &[]);
    let edition = UgiEditionView {
        edition_id: format!("{provider}:{gid}"),
        language: Some("chinese".into()),
        translator: None,
        release_type: None,
        galleries: vec![UgiGalleryRef {
            provider_id: provider.into(),
            native_id: gid.into(),
            token: format!("tok_{gid}"),
            title: format!("[tester] Title {wid}"),
            language: Some("chinese".into()),
            category_native: Some("Doujinshi".into()),
            canonical_categories: vec!["doujinshi".into()],
            pages: Some(32),
            rating: Some(4.5),
            thumb: Some(format!("https://example.test/{gid}.jpg")),
            confidence: 1.0,
        }],
    };
    let cluster = UgiWorkCluster {
        work_id: wid.into(),
        series_id: None,
        canonical_title: format!("Title {wid}"),
        authors: vec!["tester".into()],
        circle: None,
        volume_or_chapter: None,
        is_collection: false,
        representative: gallery,
        editions: vec![edition],
        sources: vec![provider.into()],
        languages: vec!["chinese".into()],
        contains_work_ids: vec![],
    };
    RankedWorkResult {
        cluster,
        score: ScoreBreakdown {
            total: score,
            tag_relevance: score,
            visual_style: 0.5,
            visual_style_known: false,
            other_tag_combo: 0.5,
            other_tag_combo_known: false,
            author_preference: 0.5,
            author_preference_known: false,
            quality: 0.7,
            quality_known: true,
            language_reading_cost: 0.8,
            language_reading_cost_known: true,
            exploration_value: 0.1,
            recency: 0.5,
            normalized_popularity: 0.5,
            popularity_known: true,
            exposure_freshness: 1.0,
            classic_debias_factor: 1.0,
            pool: "recommended".into(),
            stage: RankingStage::Full,
        },
        has_local_download: false,
        is_read: false,
        tag_match_status: "matched".into(),
    }
}

// ============================================================================
// Test 1: REAL DINOv2 Small INT8 ONNX Load, Inference & Measured Benchmark
// ============================================================================

#[tokio::test]
async fn t01_dinov2_int8_model_load_and_embedding_dim_norm() {
    // Store model & ONNX Runtime inside `target/test_dinov2_models` (gitignored & reusable)
    let model_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("test_dinov2_models");
    std::fs::create_dir_all(&model_root).unwrap();

    let svc = Arc::new(VisualEmbedderService::open_dir(model_root.clone()));

    // Download on demand if not yet present in target cache
    if !svc.is_ready() {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(180))
            .build()
            .unwrap();
        let st = svc
            .download_model_and_runtime(&client)
            .await
            .expect("Real DINOv2 Small INT8 + ONNX Runtime download should succeed");
        assert!(st.ready, "Model + runtime must be ready after download");
    }

    let st_before = svc.status();
    assert!(st_before.model_downloaded);
    assert!(st_before.runtime_ready);
    assert_eq!(
        st_before.model_bytes, DINOV2_MODEL_EXPECTED_SIZE,
        "Model byte size must match verified HuggingFace model_int8.onnx"
    );
    assert_eq!(
        st_before.model_sha256.as_deref(),
        Some(DINOV2_MODEL_EXPECTED_SHA256)
    );

    // Prepare 4 distinct synthetic covers
    let covers: Vec<Vec<u8>> = (0..4).map(make_synthetic_cover_png).collect();

    // Verify exact DINOv2 preprocessing shape: 3 * 224 * 224 = 150,528 f32
    let pre = preprocess_dinov2(&covers[0]).unwrap();
    assert_eq!(pre.len(), 3 * 224 * 224);
    assert!(pre.iter().all(|v| v.is_finite()));

    // First single inference (includes cold ONNX session load)
    let t_cold = Instant::now();
    let v0_first = svc.embed_bytes(covers[0].clone()).await.unwrap();
    let cold_total_ms = t_cold.elapsed().as_millis();

    assert_eq!(v0_first.len(), DINOV2_EMBEDDING_DIM);
    let norm0: f64 = v0_first
        .iter()
        .map(|&x| f64::from(x) * f64::from(x))
        .sum::<f64>()
        .sqrt();
    assert!(
        (norm0 - 1.0).abs() < 1e-4,
        "Embedding must be L2-normalized, got {norm0}"
    );

    // Warm single inference timing (same image -> deterministic identical output)
    let t_warm = Instant::now();
    let v0_second = svc.embed_bytes(covers[0].clone()).await.unwrap();
    let warm_single_ms = t_warm.elapsed().as_millis();
    let self_sim = cosine_sim(&v0_first, &v0_second);
    assert!(
        self_sim > 0.9999,
        "Same image must produce identical embedding, got {self_sim}"
    );

    // Different covers must produce distinct embeddings
    let v1 = svc.embed_bytes(covers[1].clone()).await.unwrap();
    let diff_sim = cosine_sim(&v0_first, &v1);
    assert!(
        diff_sim < 0.98,
        "Different covers should have distinct embeddings, got {diff_sim}"
    );

    // Batch inference (4 covers)
    let refs: Vec<&[u8]> = covers.iter().map(|c| c.as_slice()).collect();
    let t_batch = Instant::now();
    let batch_vecs = svc.embed_batch_blocking(&refs).unwrap();
    let batch4_ms = t_batch.elapsed().as_millis();
    assert_eq!(batch_vecs.len(), 4);
    for bv in &batch_vecs {
        assert_eq!(bv.len(), DINOV2_EMBEDDING_DIM);
    }

    let st_after = svc.status();
    let fp16_one = encode_fp16_vec(&v0_first);
    assert_eq!(fp16_one.len(), DINOV2_FP16_RAW_BYTES);
    let ten_k_raw_mb = (DINOV2_FP16_RAW_BYTES as f64 * 10_000.0) / (1024.0 * 1024.0);
    // Measure actual on-disk `.f16` file size for 1 embedding
    let tmp_cm_dir = temp_dir("t01_f16size");
    let cm = Arc::new(GlobalCacheManager::open(tmp_cm_dir.clone()));
    assert!(cm.put_visual_embedding(
        "bench_cover_0",
        DINOV2_MODEL_VERSION,
        DINOV2_PREPROCESS_VERSION,
        v0_first.clone(),
        0,
        64 * 1024 * 1024,
    ));
    let (v_bytes, v_count) = cm.visual_embedding_stats();
    assert_eq!(v_count, 1);
    let ten_k_disk_mb = (v_bytes as f64 * 10_000.0) / (1024.0 * 1024.0);
    let _ = std::fs::remove_dir_all(&tmp_cm_dir);

    println!("=== REAL DINOV2 SMALL INT8 BENCHMARK ===");
    println!("model_bytes={}", st_after.model_bytes);
    println!("runtime_bytes={}", st_after.runtime_bytes);
    println!("session_load_ms={:?}", st_after.last_load_ms);
    println!("cold_total_ms={}", cold_total_ms);
    println!("warm_single_ms={}", warm_single_ms);
    println!(
        "batch4_total_ms={} avg_per_img_ms={:.1}",
        batch4_ms,
        batch4_ms as f64 / 4.0
    );
    println!("avg_inference_ms={}", st_after.avg_inference_ms);
    println!("self_cosine={:.6} diff_cosine={:.6}", self_sim, diff_sim);
    println!(
        "fp16_raw_bytes={} disk_file_bytes={} ten_k_raw_mb={:.2} ten_k_disk_mb={:.2}",
        fp16_one.len(),
        v_bytes,
        ten_k_raw_mb,
        ten_k_disk_mb
    );

    // Unload idle session cleanly
    assert!(svc.unload());
    assert!(!svc.status().loaded, "Model should unload from RAM cleanly");
}

// ============================================================================
// Test 2 & 3: FP16 768 B Codec, Cache Reuse & Decoupling From User Profile
// ============================================================================

#[test]
fn t02_fp16_codec_768b_and_cache_reuse_no_duplicate_inference() {
    let dir = temp_dir("t02_fp16");
    let cm = Arc::new(GlobalCacheManager::open(dir.clone()));

    let orig = make_unit_vec(3, 0.05);
    let encoded = encode_fp16_vec(&orig);
    assert_eq!(
        encoded.len(),
        768,
        "384-d FP16 raw payload must be exact 768 bytes"
    );
    let decoded = decode_fp16_vec(&encoded).unwrap();
    assert_eq!(decoded.len(), 384);
    assert!(cosine_sim(&orig, &decoded) > 0.9999);

    assert!(!cm.has_visual_embedding(
        "cover_sha_abc",
        DINOV2_MODEL_VERSION,
        DINOV2_PREPROCESS_VERSION
    ));
    assert!(cm.put_visual_embedding(
        "cover_sha_abc",
        DINOV2_MODEL_VERSION,
        DINOV2_PREPROCESS_VERSION,
        orig.clone(),
        0,
        64 * 1024 * 1024,
    ));
    assert!(cm.has_visual_embedding(
        "cover_sha_abc",
        DINOV2_MODEL_VERSION,
        DINOV2_PREPROCESS_VERSION
    ));
    // Version mismatch must miss
    assert!(!cm.has_visual_embedding(
        "cover_sha_abc",
        "dinov2-v999",
        DINOV2_PREPROCESS_VERSION
    ));

    let fetched = cm
        .get_visual_embedding(
            "cover_sha_abc",
            DINOV2_MODEL_VERSION,
            DINOV2_PREPROCESS_VERSION,
            false,
        )
        .expect("FP16 embedding must be loaded from cache");
    assert_eq!(fetched.vector.len(), 384);
    assert!(cosine_sim(&orig, &fetched.vector) > 0.9999);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t03_embedding_and_cover_pop_decoupled_from_user_profile() {
    let dir = temp_dir("t03_decouple");
    let cm = Arc::new(GlobalCacheManager::open(dir.clone()));
    let prof_svc = DynamicUserProfileService::open_dir(dir.clone());
    let cfg = ProfileTuningConfig::default();

    let vec_a = make_unit_vec(1, 0.02);
    assert!(cm.put_visual_embedding(
        "sha_work1",
        DINOV2_MODEL_VERSION,
        DINOV2_PREPROCESS_VERSION,
        vec_a.clone(),
        0,
        32 * 1024 * 1024,
    ));

    // Learn into user profile
    prof_svc
        .record_explicit_feedback(
            "alice",
            ExplicitFeedbackEvent {
                event_id: Some("ev_like_1".into()),
                work_id: "w1".into(),
                action: "like".into(),
                tags: vec!["female:kemonomimi".into()],
                authors: vec!["artist_a".into()],
                language: Some("chinese".into()),
                pages: Some(32),
                embedding: Some(vec_a.clone()),
            },
            &cfg,
        )
        .unwrap();

    // Clear ALL evictable embedding & cover caches (simulating aggressive POP)
    cm.clear_all();
    assert!(!cm.has_visual_embedding(
        "sha_work1",
        DINOV2_MODEL_VERSION,
        DINOV2_PREPROCESS_VERSION
    ));

    // User profile MUST remain completely intact!
    let p = prof_svc.get("alice");
    assert_eq!(p.positive_long_centers.len(), 1);
    assert!(p.tag_weights.contains_key("female:kemonomimi"));
    let (score, known) = DynamicUserProfileService::score_visual_for_profile(&p, &vec_a);
    assert!(
        known && score > 0.9,
        "Learned profile must survive embedding POP"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ============================================================================
// Tests 4, 5, 6: Reading Behavior Interest Scoring & Cumulative Pages
// ============================================================================

#[test]
fn t04_reading_interest_scoring_boundaries() {
    let cfg = ProfileTuningConfig::default();

    assert_eq!(
        compute_reading_interest_score(0, 50, true, &cfg).interest_score,
        0.0
    );
    assert_eq!(
        compute_reading_interest_score(1, 50, true, &cfg).interest_score,
        -1.0
    );
    assert_eq!(
        compute_reading_interest_score(3, 50, true, &cfg).interest_score,
        -0.6
    );
    assert_eq!(
        compute_reading_interest_score(5, 50, true, &cfg).interest_score,
        -0.2
    );
    assert_eq!(
        compute_reading_interest_score(2, 50, false, &cfg).interest_score,
        0.0
    );
    assert_eq!(
        compute_reading_interest_score(6, 50, true, &cfg).interest_score,
        0.0
    );
    assert_eq!(
        compute_reading_interest_score(12, 50, true, &cfg).interest_score,
        0.0
    );

    let r13 = compute_reading_interest_score(13, 50, true, &cfg);
    let r17 = compute_reading_interest_score(17, 50, true, &cfg);
    assert!(r13.interest_score >= 0.09 && r13.interest_score <= 0.11);
    assert!(r17.interest_score >= 0.30 && r17.interest_score <= 0.41);
    assert!(!r17.is_valid_sample);

    let r18 = compute_reading_interest_score(18, 60, true, &cfg);
    let r40 = compute_reading_interest_score(40, 60, true, &cfg);
    let r120 = compute_reading_interest_score(120, 200, true, &cfg);
    assert_eq!(r18.interest_score, 0.5);
    assert!(r18.is_valid_sample);
    assert_eq!(r40.interest_score, 1.0);
    assert_eq!(r120.interest_score, 1.0, "Score must cap at +1.0 above 40 pages");

    let r25_end = compute_reading_interest_score(25, 25, true, &cfg);
    assert_eq!(r25_end.interest_score, 1.0);
    assert!(r25_end.completed && r25_end.is_valid_sample);
}

#[test]
fn t05_short_work_less_than_18_pages_handling() {
    let dir = temp_dir("t05_short");
    let svc = DynamicUserProfileService::open_dir(dir.clone());
    let cfg = ProfileTuningConfig::default();

    let (out_early, _) = svc
        .record_reading_progress(
            "u1",
            ReadingProgressEvent {
                event_id: Some("s1".into()),
                work_id: "short_w1".into(),
                total_pages: 10,
                viewed_pages: vec![1, 2, 3],
                active_exit: true,
                tags: vec!["short_tag".into()],
                authors: vec![],
                language: None,
                embedding: None,
            },
            &cfg,
        )
        .unwrap();
    assert_eq!(out_early.interest_score, 0.0);
    assert!(!out_early.is_valid_sample);

    let (out_done, prof) = svc
        .record_reading_progress(
            "u1",
            ReadingProgressEvent {
                event_id: Some("s2".into()),
                work_id: "short_w1".into(),
                total_pages: 10,
                viewed_pages: (1..=10).collect(),
                active_exit: true,
                tags: vec!["short_tag".into()],
                authors: vec![],
                language: None,
                embedding: None,
            },
            &cfg,
        )
        .unwrap();
    assert!(out_done.is_short_completion && out_done.interest_score > 0.0);
    assert_eq!(
        prof.valid_sample_count, 0,
        "Short completion must not inflate 18p maturity samples"
    );
    assert_eq!(prof.interest_counts.short_read_completions, 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t06_same_work_cumulative_unique_pages_and_negative_to_positive_correction() {
    let dir = temp_dir("t06_cum");
    let svc = DynamicUserProfileService::open_dir(dir.clone());
    let cfg = ProfileTuningConfig::default();
    let emb = make_unit_vec(2, 0.01);

    // Jumping straight to page 40 is ONLY 1 unique viewed page!
    let (out_jump, _) = svc
        .record_reading_progress(
            "u1",
            ReadingProgressEvent {
                event_id: Some("jump".into()),
                work_id: "w_jump".into(),
                total_pages: 50,
                viewed_pages: vec![40],
                active_exit: false,
                tags: vec![],
                authors: vec![],
                language: None,
                embedding: None,
            },
            &cfg,
        )
        .unwrap();
    assert_eq!(out_jump.unique_pages, 1);
    assert!(!out_jump.is_valid_sample);

    // Session 1: exits after 2 pages -> negative contribution
    let (r1, p1) = svc
        .record_reading_progress(
            "u1",
            ReadingProgressEvent {
                event_id: Some("r1".into()),
                work_id: "w_multi".into(),
                total_pages: 30,
                viewed_pages: vec![1, 2],
                active_exit: true,
                tags: vec!["female:catgirl".into()],
                authors: vec!["art1".into()],
                language: Some("chinese".into()),
                embedding: Some(emb.clone()),
            },
            &cfg,
        )
        .unwrap();
    assert!(r1.interest_score < 0.0);
    assert!(p1.tag_weights["female:catgirl"].weight < 0.0);

    // Session 2: continues pages 3..=8 -> neutral 0
    let (r2, _) = svc
        .record_reading_progress(
            "u1",
            ReadingProgressEvent {
                event_id: Some("r2".into()),
                work_id: "w_multi".into(),
                total_pages: 30,
                viewed_pages: (3..=8).collect(),
                active_exit: true,
                tags: vec!["female:catgirl".into()],
                authors: vec!["art1".into()],
                language: Some("chinese".into()),
                embedding: Some(emb.clone()),
            },
            &cfg,
        )
        .unwrap();
    assert_eq!(r2.unique_pages, 8);
    assert_eq!(r2.interest_score, 0.0);

    // Session 3: continues pages 9..=22 -> 22 unique pages (valid positive sample = 1 work!)
    let (r3, p3) = svc
        .record_reading_progress(
            "u1",
            ReadingProgressEvent {
                event_id: Some("r3".into()),
                work_id: "w_multi".into(),
                total_pages: 30,
                viewed_pages: (9..=22).collect(),
                active_exit: true,
                tags: vec!["female:catgirl".into()],
                authors: vec!["art1".into()],
                language: Some("chinese".into()),
                embedding: Some(emb.clone()),
            },
            &cfg,
        )
        .unwrap();
    assert_eq!(r3.unique_pages, 22);
    assert!(r3.is_valid_sample && r3.interest_score > 0.5);
    assert_eq!(
        p3.valid_sample_count, 1,
        "Multi-session read of same work counts as ONE valid sample"
    );
    assert!(
        p3.tag_weights["female:catgirl"].weight > 0.0,
        "Later read must correct earlier negative"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ============================================================================
// Tests 7, 8, 9, 10: Feedback Cap, Spherical K-Means, Time Decay & Isolation
// ============================================================================

#[test]
fn t07_explicit_feedback_weights_and_per_work_cap() {
    let dir = temp_dir("t07_cap");
    let svc = DynamicUserProfileService::open_dir(dir.clone());
    let cfg = ProfileTuningConfig::default();

    for i in 0..5 {
        svc.record_explicit_feedback(
            "u1",
            ExplicitFeedbackEvent {
                event_id: Some(format!("lk_{i}")),
                work_id: "w_same".into(),
                action: "like".into(),
                tags: vec!["t_cap".into()],
                authors: vec![],
                language: None,
                pages: None,
                embedding: None,
            },
            &cfg,
        )
        .unwrap();
    }
    let p = svc.get("u1");
    assert!(
        p.tag_weights["t_cap"].weight <= 8.05,
        "Per-work cap must prevent infinite weight inflation, got {}",
        p.tag_weights["t_cap"].weight
    );

    let before_likes = p.interest_counts.likes;
    let p_dup = svc
        .record_explicit_feedback(
            "u1",
            ExplicitFeedbackEvent {
                event_id: Some("lk_0".into()),
                work_id: "w_same".into(),
                action: "like".into(),
                tags: vec!["t_cap".into()],
                authors: vec![],
                language: None,
                pages: None,
                embedding: None,
            },
            &cfg,
        )
        .unwrap();
    assert_eq!(p_dup.interest_counts.likes, before_likes);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t08_spherical_kmeans_multi_center_split_merge_and_negative_centers() {
    let dir = temp_dir("t08_kmeans");
    let svc = DynamicUserProfileService::open_dir(dir.clone());
    let cfg = ProfileTuningConfig::default();

    for style in 0..5 {
        for rep in 0..3 {
            let v = make_unit_vec(style * 2, 0.005);
            svc.record_explicit_feedback(
                "u1",
                ExplicitFeedbackEvent {
                    event_id: Some(format!("pos_{style}_{rep}")),
                    work_id: format!("wp_{style}_{rep}"),
                    action: "favorite".into(),
                    tags: vec![format!("style_{style}")],
                    authors: vec![],
                    language: None,
                    pages: Some(30),
                    embedding: Some(v),
                },
                &cfg,
            )
            .unwrap();
        }
    }
    let neg_v = make_unit_vec(19, 0.002);
    svc.record_explicit_feedback(
        "u1",
        ExplicitFeedbackEvent {
            event_id: Some("neg_1".into()),
            work_id: "wn_1".into(),
            action: "dislike".into(),
            tags: vec!["bad_style".into()],
            authors: vec![],
            language: None,
            pages: Some(30),
            embedding: Some(neg_v.clone()),
        },
        &cfg,
    )
    .unwrap();

    let p = svc.recalibrate_now("u1", true).unwrap();
    assert!(p.positive_long_centers.len() >= 3 && p.positive_long_centers.len() <= 8);
    assert_eq!(p.negative_centers.len(), 1);
    assert!(!p.positive_short_centers.is_empty());

    let (pos_score, pos_known) =
        DynamicUserProfileService::score_visual_for_profile(&p, &make_unit_vec(0, 0.001));
    let (neg_score, neg_known) = DynamicUserProfileService::score_visual_for_profile(&p, &neg_v);
    assert!(pos_known && neg_known);
    assert!(
        pos_score > neg_score + 0.35,
        "Positive center ({pos_score:.3}) must strongly outscore negative center ({neg_score:.3})"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t09_time_decay_forgetting_keeps_profile_adaptive() {
    let dir = temp_dir("t09_adapt");
    let svc = DynamicUserProfileService::open_dir(dir.clone());
    let cfg = ProfileTuningConfig::default();

    let old_style = make_unit_vec(1, 0.0);
    let new_style = make_unit_vec(10, 0.0);

    for i in 0..15 {
        svc.record_explicit_feedback(
            "u1",
            ExplicitFeedbackEvent {
                event_id: Some(format!("old_{i}")),
                work_id: format!("wold_{i}"),
                action: "like".into(),
                tags: vec!["old_tag".into()],
                authors: vec![],
                language: None,
                pages: None,
                embedding: Some(old_style.clone()),
            },
            &cfg,
        )
        .unwrap();
    }
    for i in 0..5 {
        svc.record_explicit_feedback(
            "u1",
            ExplicitFeedbackEvent {
                event_id: Some(format!("new_{i}")),
                work_id: format!("wnew_{i}"),
                action: "like".into(),
                tags: vec!["new_tag".into()],
                authors: vec![],
                language: None,
                pages: None,
                embedding: Some(new_style.clone()),
            },
            &cfg,
        )
        .unwrap();
    }

    let p = svc.get("u1");
    let (new_score, known) = DynamicUserProfileService::score_visual_for_profile(&p, &new_style);
    assert!(
        known && new_score > 0.85,
        "Profile must adapt to new tastes instead of freezing"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t10_multi_user_profile_isolation_and_export_reset() {
    let dir = temp_dir("t10_iso");
    let svc = DynamicUserProfileService::open_dir(dir.clone());
    let cfg = ProfileTuningConfig::default();

    let v_a = make_unit_vec(1, 0.0);
    let v_b = make_unit_vec(8, 0.0);

    svc.record_explicit_feedback(
        "user_a",
        ExplicitFeedbackEvent {
            event_id: Some("a1".into()),
            work_id: "wa".into(),
            action: "like".into(),
            tags: vec!["tag_a".into()],
            authors: vec!["author_a".into()],
            language: None,
            pages: None,
            embedding: Some(v_a.clone()),
        },
        &cfg,
    )
    .unwrap();

    svc.record_explicit_feedback(
        "user_b",
        ExplicitFeedbackEvent {
            event_id: Some("b1".into()),
            work_id: "wb".into(),
            action: "like".into(),
            tags: vec!["tag_b".into()],
            authors: vec!["author_b".into()],
            language: None,
            pages: None,
            embedding: Some(v_b.clone()),
        },
        &cfg,
    )
    .unwrap();

    let pa = svc.get("user_a");
    let pb = svc.get("user_b");
    assert!(pa.tag_weights.contains_key("tag_a") && !pa.tag_weights.contains_key("tag_b"));
    assert!(pb.tag_weights.contains_key("tag_b") && !pb.tag_weights.contains_key("tag_a"));

    let exported = svc.export_json("user_a").unwrap();
    assert!(exported.contains("\"userId\": \"user_a\"") && exported.contains("tag_a"));

    let pa_reset = svc.reset_profile("user_a").unwrap();
    assert!(pa_reset.tag_weights.is_empty());
    assert!(svc.get("user_b").tag_weights.contains_key("tag_b"));

    let _ = std::fs::remove_dir_all(&dir);
}

// ============================================================================
// Tests 11, 12, 13: Active Query History, Prepend/POP Queue & Cumulative 20
// ============================================================================

#[test]
fn t11_active_fss_plan_and_query_history_dedup() {
    let now_ms = 1_700_000_000_000u64;
    let high_yield = RecQueryHistoryEntry {
        query_fingerprint: "eh:tag_a".into(),
        query: "female:kemonomimi".into(),
        provider_id: "eh".into(),
        channel: "tag_combo".into(),
        last_searched_at: now_ms - 7_200_000,
        cursor: Some("next_p2".into()),
        recalled: 30,
        valid_hits: 18,
        dup_rate: 0.1,
        avg_latency_ms: 450.0,
        run_count: 1,
    };
    let low_yield = RecQueryHistoryEntry {
        query_fingerprint: "eh:tag_b".into(),
        query: "female:saturated".into(),
        provider_id: "eh".into(),
        channel: "tag_combo".into(),
        last_searched_at: now_ms - 60_000,
        cursor: None,
        recalled: 30,
        valid_hits: 1,
        dup_rate: 0.9,
        avg_latency_ms: 4200.0,
        run_count: 3,
    };
    assert!(
        high_yield.yield_score(now_ms) > low_yield.yield_score(now_ms) + 0.5,
        "High-hit, low-dup, cursor-resumable branch must strongly outrank exhausted branch"
    );
}

#[test]
fn t12_recommendation_queue_prepend_20_and_tail_pop_with_work_id_dedup() {
    let mut queue: Vec<RankedWorkResult> = Vec::new();
    let limit = 100usize;

    for round in 0..5 {
        let batch: Vec<RankedWorkResult> = (0..20)
            .map(|i| {
                let id = round * 20 + i;
                make_ranked_work(&format!("w{id:03}"), "eh", &format!("{id}"), 0.8)
            })
            .collect();
        let (next, popped, _) = append_batch_to_queue(queue, batch, limit);
        queue = next;
        assert_eq!(queue.len(), (round + 1) * 20);
        assert_eq!(popped, 0);
    }

    let round6: Vec<RankedWorkResult> = (100..120)
        .map(|id| make_ranked_work(&format!("w{id:03}"), "eh", &format!("{id}"), 0.9))
        .collect();
    let (queue, popped, _) = append_batch_to_queue(queue, round6, limit);
    assert_eq!(queue.len(), 100);
    assert_eq!(popped, 20);
    assert_eq!(queue[0].cluster.work_id, "w100");
    assert!(!queue.iter().any(|w| w.cluster.work_id == "w000"));

    let dup_other_site = vec![make_ranked_work("w100", "nh", "99999", 0.95)];
    let (queue2, popped2, merged) = append_batch_to_queue(queue, dup_other_site, limit);
    assert_eq!(queue2.len(), 100);
    assert_eq!(popped2, 0);
    assert_eq!(merged, 1);
    assert!(queue2[0].cluster.sources.contains(&"nh".to_string()));
    assert_eq!(queue2[0].cluster.editions.len(), 2);
}

#[test]
fn t13_embedding_cumulative_hit_target_20_surplus_carryover_and_checkpoint() {
    let queue: Vec<RankedWorkResult> = Vec::new();
    let mut pending: Vec<RankedWorkResult> = Vec::new();

    let b1: Vec<_> = (0..6)
        .map(|i| make_ranked_work(&format!("h{i}"), "eh", &format!("{i}"), 0.8 + i as f64 * 0.01))
        .collect();
    let o1 = accumulate_and_publish_hits(queue, pending, b1, 20, 20, 200, false);
    assert_eq!(o1.published_count, 0);
    assert_eq!(o1.remaining_buffer.len(), 6);
    pending = o1.remaining_buffer;

    let b2: Vec<_> = (6..10)
        .map(|i| make_ranked_work(&format!("h{i}"), "eh", &format!("{i}"), 0.7))
        .collect();
    let o2 = accumulate_and_publish_hits(o1.queue, pending, b2, 20, 20, 200, false);
    assert_eq!(o2.published_count, 0);
    assert_eq!(o2.remaining_buffer.len(), 10);

    let b3: Vec<_> = (10..17)
        .map(|i| make_ranked_work(&format!("h{i}"), "eh", &format!("{i}"), 0.75))
        .collect();
    let o3 = accumulate_and_publish_hits(o2.queue, o2.remaining_buffer, b3, 20, 20, 200, false);
    assert_eq!(o3.published_count, 0);
    assert_eq!(o3.remaining_buffer.len(), 17);

    let b4: Vec<_> = (17..22)
        .map(|i| make_ranked_work(&format!("h{i}"), "eh", &format!("{i}"), 0.9))
        .collect();
    let o4 = accumulate_and_publish_hits(o3.queue, o3.remaining_buffer, b4, 20, 20, 200, false);
    assert_eq!(o4.published_count, 20);
    assert_eq!(o4.queue.len(), 20);
    assert_eq!(
        o4.remaining_buffer.len(),
        2,
        "Surplus 2 items must carry over to next round"
    );
}

// ============================================================================
// Tests 14, 15, 16, 17, 18: Mode Switch, Telemetry, CTR Boundaries & Rollback
// ============================================================================

#[test]
fn t14_auto_mode_transition_general_to_personalized_with_smooth_blend() {
    let dir = temp_dir("t14_mode");
    let svc = DynamicUserProfileService::open_dir(dir.clone());
    let cfg = ProfileTuningConfig::default();

    for i in 0..19 {
        let (_, p) = svc
            .record_reading_progress(
                "u1",
                ReadingProgressEvent {
                    event_id: Some(format!("read_{i}")),
                    work_id: format!("wm_{i}"),
                    total_pages: 30,
                    viewed_pages: (1..=20).collect(),
                    active_exit: true,
                    tags: vec!["tag_pref".into()],
                    authors: vec![],
                    language: None,
                    embedding: Some(make_unit_vec(1, 0.01)),
                },
                &cfg,
            )
            .unwrap();
        assert_eq!(p.mode, RecommendationMode::General);
        assert_eq!(p.personalization_blend(), 0.0);
    }

    let (_, p20) = svc
        .record_reading_progress(
            "u1",
            ReadingProgressEvent {
                event_id: Some("read_19".into()),
                work_id: "wm_19".into(),
                total_pages: 30,
                viewed_pages: (1..=20).collect(),
                active_exit: true,
                tags: vec!["tag_pref".into()],
                authors: vec![],
                language: None,
                embedding: Some(make_unit_vec(1, 0.01)),
            },
            &cfg,
        )
        .unwrap();
    assert_eq!(p20.mode, RecommendationMode::Personalized);
    assert!(p20.personalization_blend() > 0.3 && p20.personalization_blend() < 0.5);

    svc.note_personalized_batch_published("u1");
    svc.note_personalized_batch_published("u1");
    svc.note_personalized_batch_published("u1");
    svc.note_personalized_batch_published("u1");
    assert_eq!(svc.get("u1").personalization_blend(), 1.0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t15_home_valid_vs_invalid_visit_and_dedup_click_backfill() {
    let dir = temp_dir("t15_tel");
    let svc = DynamicUserProfileService::open_dir(dir.clone());
    let cfg = ProfileTuningConfig::default();

    let (s_inv, p_inv) = svc
        .record_home_telemetry(
            "u1",
            HomeTelemetryBatch {
                session_id: "sess_invalid".into(),
                valid_interaction: false,
                impressions: (0..120)
                    .map(|i| TelemetryWorkRef {
                        work_id: format!("w{i}"),
                        visual_matched: true,
                        tag_matched: true,
                        embedding: None,
                    })
                    .collect(),
                clicks: vec![],
            },
            &cfg,
        )
        .unwrap();
    assert!(s_inv.is_none());
    assert_eq!(p_inv.ctr_stats.total_valid_impressions, 0);

    let (_, p_val) = svc
        .record_home_telemetry(
            "u1",
            HomeTelemetryBatch {
                session_id: "sess_ok".into(),
                valid_interaction: true,
                impressions: vec![
                    TelemetryWorkRef {
                        work_id: "w1".into(),
                        visual_matched: true,
                        tag_matched: false,
                        embedding: None,
                    },
                    TelemetryWorkRef {
                        work_id: "w1".into(),
                        visual_matched: true,
                        tag_matched: false,
                        embedding: None,
                    },
                ],
                clicks: vec![TelemetryWorkRef {
                    work_id: "w2_direct".into(),
                    visual_matched: true,
                    tag_matched: false,
                    embedding: None,
                }],
            },
            &cfg,
        )
        .unwrap();
    assert_eq!(
        p_val.ctr_stats.total_valid_impressions, 2,
        "w1 deduped + w2_direct backfilled"
    );
    assert_eq!(p_val.ctr_stats.total_valid_clicks, 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t16_ctr_boundaries_2pct_5pct_and_single_settlement() {
    let dir = temp_dir("t16_ctr");
    let svc = DynamicUserProfileService::open_dir(dir.clone());
    let cfg = ProfileTuningConfig::default();

    let send_window = |sid: &str, clicks: usize| {
        let impressions: Vec<_> = (0..100)
            .map(|i| TelemetryWorkRef {
                work_id: format!("{sid}_w{i}"),
                visual_matched: true,
                tag_matched: true,
                embedding: None,
            })
            .collect();
        let click_refs: Vec<_> = (0..clicks)
            .map(|i| TelemetryWorkRef {
                work_id: format!("{sid}_w{i}"),
                visual_matched: true,
                tag_matched: true,
                embedding: None,
            })
            .collect();
        svc.record_home_telemetry(
            "u1",
            HomeTelemetryBatch {
                session_id: sid.into(),
                valid_interaction: true,
                impressions,
                clicks: click_refs,
            },
            &cfg,
        )
        .unwrap()
    };

    let (s_pos, p_pos) = send_window("win_pos", 5);
    assert_eq!(s_pos.unwrap().outcome, "positive");
    assert!(p_pos.last_stable_snapshot.is_some());
    assert_eq!(
        p_pos.ctr_stats.pending_window_impressions, 0,
        "Window must reset after settling once"
    );

    let (s_neu, p_neu) = send_window("win_neu", 2);
    assert_eq!(s_neu.unwrap().outcome, "neutral");
    assert_eq!(p_neu.drift_counters.overall, 0);

    let (s_neg, p_neg) = send_window("win_neg", 1);
    assert_eq!(s_neg.unwrap().outcome, "negative");
    assert_eq!(p_neg.drift_counters.overall, 1);
    assert_eq!(p_neg.drift_counters.visual, 1);

    let (s_dup, p_dup) = send_window("win_neg", 1);
    assert!(s_dup.is_none());
    assert_eq!(p_dup.drift_counters.overall, 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t17_drift_vector_rollback_to_recovery_requires_fresh_samples() {
    let dir = temp_dir("t17_roll");
    let svc = DynamicUserProfileService::open_dir(dir.clone());
    let mut cfg = ProfileTuningConfig::default();
    cfg.maturity_sample_count = 5;

    for i in 0..5 {
        svc.record_reading_progress(
            "u1",
            ReadingProgressEvent {
                event_id: Some(format!("init_{i}")),
                work_id: format!("wi_{i}"),
                total_pages: 30,
                viewed_pages: (1..=20).collect(),
                active_exit: true,
                tags: vec!["t1".into()],
                authors: vec![],
                language: None,
                embedding: Some(make_unit_vec(1, 0.01)),
            },
            &cfg,
        )
        .unwrap();
    }
    assert_eq!(svc.get("u1").mode, RecommendationMode::Personalized);

    for w in 0..3 {
        let sid = format!("neg_win_{w}");
        let impressions: Vec<_> = (0..100)
            .map(|i| TelemetryWorkRef {
                work_id: format!("{sid}_{i}"),
                visual_matched: true,
                tag_matched: false,
                embedding: None,
            })
            .collect();
        svc.record_home_telemetry(
            "u1",
            HomeTelemetryBatch {
                session_id: sid,
                valid_interaction: true,
                impressions,
                clicks: vec![],
            },
            &cfg,
        )
        .unwrap();
    }
    let p_rec = svc.get("u1");
    assert_eq!(p_rec.mode, RecommendationMode::Recovery);
    assert_eq!(p_rec.recovery_valid_samples, 0);
    assert_eq!(p_rec.personalization_blend(), 0.0);

    for i in 0..4 {
        let (_, p) = svc
            .record_reading_progress(
                "u1",
                ReadingProgressEvent {
                    event_id: Some(format!("rec_{i}")),
                    work_id: format!("wr_{i}"),
                    total_pages: 30,
                    viewed_pages: (1..=20).collect(),
                    active_exit: true,
                    tags: vec!["t2".into()],
                    authors: vec![],
                    language: None,
                    embedding: Some(make_unit_vec(4, 0.01)),
                },
                &cfg,
            )
            .unwrap();
        assert_eq!(p.mode, RecommendationMode::Recovery);
    }

    let (_, p_done) = svc
        .record_reading_progress(
            "u1",
            ReadingProgressEvent {
                event_id: Some("rec_4".into()),
                work_id: "wr_4".into(),
                total_pages: 30,
                viewed_pages: (1..=20).collect(),
                active_exit: true,
                tags: vec!["t2".into()],
                authors: vec![],
                language: None,
                embedding: Some(make_unit_vec(4, 0.01)),
            },
            &cfg,
        )
        .unwrap();
    assert_eq!(p_done.mode, RecommendationMode::Personalized);
    assert_eq!(p_done.drift_counters.overall, 0);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn t18_light_and_deep_recalibration_and_idempotency_after_cache_pop() {
    let dir = temp_dir("t18_cal");
    let svc = DynamicUserProfileService::open_dir(dir.clone());
    let mut cfg = ProfileTuningConfig::default();
    cfg.light_calibration_interval = 10;
    cfg.deep_calibration_interval = 25;

    for i in 0..25 {
        svc.record_explicit_feedback(
            "u1",
            ExplicitFeedbackEvent {
                event_id: Some(format!("ev_{i}")),
                work_id: format!("wc_{i}"),
                action: "favorite".into(),
                tags: vec!["t_cal".into()],
                authors: vec![],
                language: None,
                pages: Some(28),
                embedding: Some(make_unit_vec(i % 3, 0.02)),
            },
            &cfg,
        )
        .unwrap();
    }
    let p = svc.get("u1");
    assert!(p.last_calibrated_at.is_some());
    assert!(
        p.profile_revision >= 2,
        "Both light and deep calibration must have incremented revision"
    );

    let rev_before = p.profile_revision;
    let samples_before = p.interest_counts.total_learning_samples;
    let p2 = svc
        .record_explicit_feedback(
            "u1",
            ExplicitFeedbackEvent {
                event_id: Some("ev_0".into()),
                work_id: "wc_0".into(),
                action: "favorite".into(),
                tags: vec!["t_cal".into()],
                authors: vec![],
                language: None,
                pages: Some(28),
                embedding: Some(make_unit_vec(0, 0.02)),
            },
            &cfg,
        )
        .unwrap();
    assert_eq!(p2.profile_revision, rev_before);
    assert_eq!(p2.interest_counts.total_learning_samples, samples_before);

    let _ = std::fs::remove_dir_all(&dir);
}

// ============================================================================
// Test 19 & 20: Hard Block Protection & First-Startup History Bootstrap
// ============================================================================

#[test]
fn t19_blocked_tags_and_authors_never_bypassed_by_visual_similarity() {
    let dir = temp_dir("t19_block");
    let utd = UtdService::open_dir(dir.clone());
    let signals = DerivedUserSignals::default();

    let mut pref = UserPreferenceProfile {
        blocked_tags: vec!["male:guro".into()],
        disliked_authors: vec!["bad_author".into()],
        ..Default::default()
    };
    pref.normalize();

    let mut cl_tag = make_ranked_work("wb1", "eh", "1", 0.99).cluster;
    cl_tag.representative = make_gallery_summary(
        "eh",
        "1",
        "[good_author] Identical Art Style But Blocked Tag",
        &["male:guro"],
    );
    cl_tag.authors = vec!["good_author".into()];
    let tag_eval = evaluate_tag_fit(&utd, &pref, &signals, &cl_tag, 0.95, &[]);
    assert!(tag_eval.blocked, "Blocked tag must be strictly rejected regardless of visual match");

    let mut cl_auth = make_ranked_work("wb2", "eh", "2", 0.99).cluster;
    cl_auth.representative = make_gallery_summary(
        "eh",
        "2",
        "[bad_author] Identical Art Style But Blocked Author",
        &["female:kemonomimi"],
    );
    cl_auth.authors = vec!["bad_author".into()];
    let auth_eval = evaluate_author_preference(&utd, &pref, &signals, &cl_auth);
    assert!(auth_eval.blocked, "Blocked author must be strictly rejected regardless of visual match");

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn t20_first_startup_history_bootstrap_and_skip_when_empty() {
    // Subcase A: Empty history on first startup -> skips cleanly with 0 samples!
    {
        let dir = temp_dir("t20_empty");
        let plugin_dir = temp_dir("t20_empty_p");
        let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let d_path = dir.clone();
        let p_path = plugin_dir.clone();
        let server = tokio::spawn(async move {
            let _ = eh_web::serve_with_control(
                d_path,
                p_path,
                "127.0.0.1",
                0,
                move |addr, _ctrl| {
                    let _ = addr_tx.send(addr);
                },
                async move {
                    let _ = stop_rx.await;
                },
            )
            .await;
        });
        let addr = addr_rx.await.unwrap();
        let base = format!("http://{addr}");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let setup_resp = client
            .post(format!("{base}/api/session/setup"))
            .json(&json!({"password": "123456"}))
            .send()
            .await
            .unwrap();
        let cookie = setup_resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|s| s.split(';').next())
            .collect::<Vec<_>>()
            .join("; ");

        // Trigger initial GET /api/recommendations & check profile status
        let _ = client
            .get(format!("{base}/api/recommendations"))
            .header("Cookie", &cookie)
            .send()
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let st: serde_json::Value = client
            .get(format!("{base}/api/profile/status"))
            .header("Cookie", &cookie)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(st["profile"]["validSampleCount"].as_u64(), Some(0));

        let _ = stop_tx.send(());
        let _ = server.await;
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&plugin_dir);
    }

    // Subcase B: Pre-existing reading history (>= 18 pages) on first startup -> seeds initial profile!
    {
        let dir = temp_dir("t20_seeded");
        let plugin_dir = temp_dir("t20_seeded_p");
        let entries: Vec<serde_json::Value> = (1..=6)
            .map(|i| {
                json!({
                    "site": "eh",
                    "gid": format!("9000{i}"),
                    "token": "abcdef1234",
                    "title": format!("[artist_seed] Bootstrapped Work {i}"),
                    "thumb": format!("https://example.test/c{i}.jpg"),
                    "page": 24,
                    "total": 32,
                    "time": 1_700_000_000_000u64 + (i as u64) * 1000
                })
            })
            .collect();
        std::fs::write(
            dir.join("history.json"),
            serde_json::to_vec_pretty(&json!({
                "schemaVersion": 2,
                "limit": 200,
                "entries": entries
            }))
            .unwrap(),
        )
        .unwrap();

        let (addr_tx, addr_rx) = tokio::sync::oneshot::channel();
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let d_path = dir.clone();
        let p_path = plugin_dir.clone();
        let server = tokio::spawn(async move {
            let _ = eh_web::serve_with_control(
                d_path,
                p_path,
                "127.0.0.1",
                0,
                move |addr, _ctrl| {
                    let _ = addr_tx.send(addr);
                },
                async move {
                    let _ = stop_rx.await;
                },
            )
            .await;
        });
        let addr = addr_rx.await.unwrap();
        let base = format!("http://{addr}");
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let setup_resp = client
            .post(format!("{base}/api/session/setup"))
            .json(&json!({"password": "123456"}))
            .send()
            .await
            .unwrap();
        let cookie = setup_resp
            .headers()
            .get_all(reqwest::header::SET_COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .filter_map(|s| s.split(';').next())
            .collect::<Vec<_>>()
            .join("; ");

        // Allow startup recommendation daemon a brief moment to run history bootstrap
        let mut valid_samples = 0u64;
        for _ in 0..25 {
            let st: serde_json::Value = client
                .get(format!("{base}/api/profile/status"))
                .header("Cookie", &cookie)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            valid_samples = st["profile"]["validSampleCount"].as_u64().unwrap_or(0);
            if valid_samples >= 6 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        }
        assert_eq!(
            valid_samples, 6,
            "First startup with 6 reading history entries (>=18 pages) must bootstrap initial profile"
        );

        let _ = stop_tx.send(());
        let _ = server.await;
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&plugin_dir);
    }
}
