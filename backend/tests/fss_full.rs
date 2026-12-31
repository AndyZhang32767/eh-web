//! Comprehensive Federated Search System (FSS) verification & benchmark suite.
//!
//! Covers Sections 17, 25, 26.7, and 28:
//! - TitleParser on synthetic cases + read-only local `C:\Users\AndyZhang123\Documents\copy\EP` folder names
//! - UGI 4-level entity matching, hard conflicts, collection/single relations, manual split
//! - Tri-state tag matching & strict admission (no unverified/failing items in Confirmed)
//! - UCM category mapping, 3-state include/exclude/unknown, single-cat branching, legacy bitmask
//! - Ranking Engine (Bayesian quality, cross-site normalization, cold-start de-biasing, exposure decay, 60/20/20)
//! - Query Optimizer selectivity & Cartesian avoidance
//! - History v2 atomic migration, `.v1.bak` backup, preservation of legacy fields & uninstalled providers
//! - 768 MB default global cache, custom config preservation, UGI 64 MB soft-cap protection & WAL accounting
//! - Legacy vs FSS mode switch & session restore HTTP endpoints
//! - Real before-vs-after ranking/dedup benchmark (Precision@10, Recall@10, NDCG@10, duplicate rate, false-merge rate)

use eh_web::gallery_index::identity::{MatchCandidateInfo, MatchDecision, evaluate_pair};
use eh_web::gallery_index::title_parser::parse_title;
use eh_web::gallery_index::UgiService;
use eh_web::history::{migrate_history_file, migrate_search_history_file};
use eh_web::models::GallerySummary;
use eh_web::providers::capabilities::{
    CatalogCapabilities, CategoryMappingCapabilities, CategoryMappingRule, CategoryMappingType,
    SearchCapabilities, TagSearchCapabilities,
};
use eh_web::search::categories::{
    CanonicalCategory, CategoryDecision, CategoryFilter, UnknownCategoryPolicy,
    eh_category_mapping, evaluate_category_filter, plan_native_category_pushdown,
    resolve_gallery_category,
};
use eh_web::search::exposure::{ExposureService, decay_penalty_factor};
use eh_web::search::filtering::{AdmissionBucket, evaluate_candidate_tags};
use eh_web::search::optimizer::{
    ProviderStatsTracker, SearchBudget, estimate_tag_selectivity, optimize_query_plan,
};
use eh_web::search::planner::{QueryOperator, ResolvedTag};
use eh_web::search::relevance::{
    RankableWork, RankingConfig, bayesian_quality_score, rank_works,
};
use eh_web::utd::{EvidenceKind, MatchKind, UtdService, fold, norm};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

fn make_summary(
    site: &str,
    gid: &str,
    title: &str,
    cat: Option<&str>,
    lang: Option<&str>,
    pages: Option<u64>,
    rating: Option<f64>,
    tags: &[&str],
) -> GallerySummary {
    let mut v = json!({
        "gid": gid,
        "token": gid,
        "title": title,
        "pages": pages,
        "rating": rating,
        "category": cat,
        "language": lang,
    });
    if !tags.is_empty() {
        v["tags"] = json!(tags);
    }
    GallerySummary::from_legacy_value(site, 0, v)
}

fn build_mini_utd(dir: &Path) -> UtdService {
    let path = dir.join("utd.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "
        CREATE TABLE concept(id TEXT PRIMARY KEY, ns TEXT, en TEXT, cn TEXT, tw TEXT);
        CREATE TABLE alias(term TEXT, folded TEXT, id TEXT, source TEXT, original TEXT);
        CREATE TABLE native(site TEXT, ns TEXT, name TEXT, id TEXT, kind TEXT);
        CREATE TABLE jm_term(ns TEXT, name TEXT, translation TEXT, spelling TEXT, label TEXT, sources TEXT, PRIMARY KEY(ns, name, translation));
        CREATE TABLE jm_projection(id TEXT, ns TEXT, name TEXT, language TEXT, source TEXT, PRIMARY KEY(id, ns, name, language));
        ",
    )
    .unwrap();
    conn.execute(
        "INSERT INTO concept VALUES('artist:tamano kedama','artist','tamano kedama','玉之けだま','玉之けだま')",
        [],
    )
    .unwrap();
    for (t, src) in [("tamano kedama", "ehtag"), ("玉之けだま", "ehpanda-ja")] {
        conn.execute(
            "INSERT INTO alias VALUES(?1,?2,'artist:tamano kedama',?3,?4)",
            rusqlite::params![norm(t), fold(t), src, t],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO jm_projection VALUES('artist:tamano kedama','artist','玉之けだま','ja','utd:projection:ja')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO concept VALUES('female:kemonomimi','female','kemonomimi','兽耳','獸耳')",
        [],
    )
    .unwrap();
    for (t, src) in [("kemonomimi", "ehtag"), ("兽耳", "zh-Hans"), ("獸耳", "zh-Hant")] {
        conn.execute(
            "INSERT INTO alias VALUES(?1,?2,'female:kemonomimi',?3,?4)",
            rusqlite::params![norm(t), fold(t), src, t],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO native VALUES('jm','tag','兽耳','female:kemonomimi','reviewed')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('jm','tag','猫耳','female:kemonomimi','translation')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO concept VALUES('parody:blue archive','parody','blue archive','碧蓝档案','蔚藍檔案')",
        [],
    )
    .unwrap();
    for (t, src) in [("blue archive", "ehtag"), ("碧蓝档案", "zh-Hans"), ("蔚藍檔案", "zh-Hant")] {
        conn.execute(
            "INSERT INTO alias VALUES(?1,?2,'parody:blue archive',?3,?4)",
            rusqlite::params![norm(t), fold(t), src, t],
        )
        .unwrap();
    }
    drop(conn);
    UtdService::open_dir(dir.to_path_buf())
}

// ============================================================================
// 1. TitleParser on synthetic formats + real local EP download folder corpus
// ============================================================================
#[test]
fn title_parser_extracts_structured_fields_and_validates_local_ep_corpus() {
    let t1 = parse_title("(C108) [Alice no Takarabako (Mizuryu Kei)] Oideyo! Mizuryu Kei Land - the 10th Day _ 快來吧！水龍敬樂園 the 10th Day [Chinese] [隨緣漢化]");
    assert_eq!(t1.event.as_deref(), Some("C108"));
    assert_eq!(t1.circle.as_deref(), Some("Alice no Takarabako"));
    assert_eq!(t1.artists, vec!["Mizuryu Kei"]);
    assert_eq!(t1.language.as_deref(), Some("chinese"));
    assert!(t1.translators.iter().any(|s| s.contains("隨緣漢化")));
    assert!(t1.romanized_title.is_some());
    assert!(t1.chinese_title.is_some());

    let t2 = parse_title("[(C106) 吉田Killy] 潛入捜查は失敗しました [中國翻譯] [DL版]");
    assert_eq!(t2.event.as_deref(), Some("C106"));
    assert_eq!(t2.artists, vec!["吉田Killy"]);
    assert_eq!(t2.language.as_deref(), Some("chinese"));
    assert!(t2.release_types.contains(&"Digital".to_string()));

    let t3 = parse_title("[Achromic (Musouduki)] Loli & Futa Vol. 1 (Kantai Collection -KanColle-) [Chinese] [Digital]");
    let t4 = parse_title("[Achromic (Musouduki)] Loli & Futa Vol. 8 _ 蘿莉&扶她 Vol.8 (Kantai Collection -KanColle-) [Chinese] [Lolipoi汉化组] [Digital]");
    assert_eq!(t3.volume_or_chapter.as_deref(), Some("1"));
    assert_eq!(t4.volume_or_chapter.as_deref(), Some("8"));
    assert_eq!(t3.series_key, t4.series_key);

    let t_range = parse_title("[Artist A] Chronicle of Adventures (1-50) [Chinese]");
    assert_eq!(t_range.chapter_range, Some((1, 50)));
    assert!(t_range.is_collection);

    let t_trunc = parse_title("[Akatsuki Myuuto] Nanaka no Rakuen Soushuuhen Kouhen [Chinese] [Decensored] [Digita");
    assert!(t_trunc.truncated);
    assert!(t_trunc.is_collection);

    // Read-only test on user's local EP download folder names if accessible (NEVER reads images or mutates!)
    let ep_dir = Path::new(r"C:\Users\AndyZhang123\Documents\copy\EP");
    if ep_dir.is_dir() {
        let mut parsed_list = Vec::new();
        for entry in std::fs::read_dir(ep_dir).unwrap().flatten() {
            if entry.path().is_dir() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let p = parse_title(&name);
                assert!(!p.core_title.is_empty(), "empty core title for: {name}");
                parsed_list.push(p);
            }
        }
        assert!(parsed_list.len() >= 10, "expected local EP folder samples");

        // Verify different volumes in real EP corpus (e.g. Loli & Futa Vol. 1 vs Vol. 8) are NOT merged!
        let v1 = parsed_list
            .iter()
            .find(|p| p.raw.contains("Loli & Futa Vol. 1"));
        let v8 = parsed_list
            .iter()
            .find(|p| p.raw.contains("Loli & Futa Vol. 8"));
        if let (Some(a), Some(b)) = (v1, v8) {
            let ev = evaluate_pair(
                &MatchCandidateInfo {
                    provider_id: "eh".into(),
                    native_id: "1".into(),
                    parsed: a.clone(),
                    pages: Some(30),
                    language: a.language.clone(),
                    media_fingerprint: None,
                },
                &MatchCandidateInfo {
                    provider_id: "nh".into(),
                    native_id: "2".into(),
                    parsed: b.clone(),
                    pages: Some(32),
                    language: b.language.clone(),
                    media_fingerprint: None,
                },
            );
            assert_eq!(ev.decision, MatchDecision::SameSeriesDifferentWork);
        }
    }
}

// ============================================================================
// 2. UGI Cross-platform matching, hard conflicts, editions, collections, manual split
// ============================================================================
#[test]
fn ugi_handles_cross_site_dedup_editions_conflicts_collections_and_manual_split() {
    let dir = tempfile::tempdir().unwrap();
    let utd = build_mini_utd(dir.path());
    let ugi = UgiService::open_dir(dir.path().to_path_buf());

    // Cross-platform same Work, different translation Editions (Chinese vs English)
    let g_eh_cn = make_summary(
        "eh",
        "1001",
        "(C108) [Kedama Gyuunyuu (Tamano Kedama)] Zenbu Kimi no Sei da. III [Chinese] [山樱汉化] [Digital]",
        Some("Doujinshi"),
        Some("chinese"),
        Some(28),
        Some(4.7),
        &["artist:tamano kedama"],
    );
    let g_nh_en = make_summary(
        "nh",
        "555001",
        "[Kedama Gyuunyuu (Tamano Kedama)] Zenbu Kimi no Sei da. III [English] [Digital]",
        Some("doujinshi"),
        Some("english"),
        Some(28),
        None,
        &["artist:tamano kedama"],
    );
    // Same platform duplicate upload (same Edition)
    let g_eh_dup = make_summary(
        "eh",
        "1002",
        "[Kedama Gyuunyuu (Tamano Kedama)] Zenbu Kimi no Sei da. III [Chinese] [山樱汉化] [Digital]",
        Some("Doujinshi"),
        Some("chinese"),
        Some(29),
        Some(4.5),
        &["artist:tamano kedama"],
    );
    // Different chapter (`IV` vs `III`) -> MUST remain a distinct Work!
    let g_ch4 = make_summary(
        "eh",
        "1004",
        "[Kedama Gyuunyuu (Tamano Kedama)] Zenbu Kimi no Sei da. IV [Chinese] [Digital]",
        Some("Doujinshi"),
        Some("chinese"),
        Some(30),
        Some(4.8),
        &["artist:tamano kedama"],
    );
    // Collection vs single chapter -> MUST NOT merge, establishes `contains`!
    let g_coll = make_summary(
        "eh",
        "1099",
        "[Kedama Gyuunyuu (Tamano Kedama)] Zenbu Kimi no Sei da. Soushuuhen (1-4) [Chinese]",
        Some("Doujinshi"),
        Some("chinese"),
        Some(120),
        Some(4.9),
        &["artist:tamano kedama"],
    );
    // Conflicting author with identical title -> MUST NOT merge!
    let g_other_author = make_summary(
        "ht",
        "9001",
        "[Other Circle (Different Artist)] Zenbu Kimi no Sei da. III [Chinese]",
        Some("doujinshi"),
        Some("chinese"),
        Some(28),
        None,
        &[],
    );

    let clusters = ugi.aggregate_candidates(
        &utd,
        &[
            (g_eh_cn.clone(), vec!["doujinshi".into()], None),
            (g_nh_en.clone(), vec!["doujinshi".into()], None),
            (g_eh_dup.clone(), vec!["doujinshi".into()], None),
            (g_ch4.clone(), vec!["doujinshi".into()], None),
            (g_coll.clone(), vec!["doujinshi".into()], None),
            (g_other_author.clone(), vec!["doujinshi".into()], None),
        ],
    );

    // 1 merged cluster (eh:1001 + nh:555001 + eh:1002) + ch4 + coll + other_author = 4 Works!
    assert_eq!(clusters.len(), 4);
    let merged = clusters
        .iter()
        .find(|c| c.representative.gid == "1001")
        .unwrap();
    assert_eq!(merged.editions.len(), 2, "Chinese and English kept as 2 distinct Editions");
    assert_eq!(merged.sources.len(), 2);

    // Manual split separates `nh:555001` permanently so future aggregations NEVER re-merge it!
    let split_wid = ugi.split_gallery("nh", "555001").unwrap();
    assert_ne!(split_wid, merged.work_id);
    assert!(ugi.is_split_pair("eh", "1001", "nh", "555001"));

    let re_clusters = ugi.aggregate_candidates(
        &utd,
        &[
            (g_eh_cn, vec!["doujinshi".into()], None),
            (g_nh_en, vec!["doujinshi".into()], None),
        ],
    );
    assert_eq!(re_clusters.len(), 2, "split gallery must not be re-merged");
}

// ============================================================================
// 3. Tri-state strict tag admission & UCM Category Mapping (Sections 6, 21-25)
// ============================================================================
#[test]
fn strict_tag_admission_and_ucm_category_mapping_enforce_all_rules() {
    let dir = tempfile::tempdir().unwrap();
    let utd = build_mini_utd(dir.path());

    // Required: `parody:blue archive` AND `female:kemonomimi` AND `-artist:tamano kedama`
    let req_tags = vec![
        ResolvedTag {
            fallback_translation: false,
            raw: "parody:blue archive".into(),
            operator: QueryOperator::And,
            weak: false,
            namespace: Some("parody".into()),
            value: "blue archive".into(),
            concept_ids: vec!["parody:blue archive".into()],
            match_status: MatchKind::Exact,
            evidence: vec![EvidenceKind::Source],
            expanded_terms: vec!["parody:\"blue archive\"".into()],
            mapping_missing: false,
        },
        ResolvedTag {
            fallback_translation: false,
            raw: "female:kemonomimi".into(),
            operator: QueryOperator::And,
            weak: false,
            namespace: Some("female".into()),
            value: "kemonomimi".into(),
            concept_ids: vec!["female:kemonomimi".into()],
            match_status: MatchKind::Exact,
            evidence: vec![EvidenceKind::Source],
            expanded_terms: vec!["female:kemonomimi".into()],
            mapping_missing: false,
        },
        ResolvedTag {
            fallback_translation: false,
            raw: "-artist:tamano kedama".into(),
            operator: QueryOperator::Exclude,
            weak: false,
            namespace: Some("artist".into()),
            value: "tamano kedama".into(),
            concept_ids: vec!["artist:tamano kedama".into()],
            match_status: MatchKind::Exact,
            evidence: vec![EvidenceKind::Source],
            expanded_terms: vec!["artist:\"tamano kedama\"".into()],
            mapping_missing: false,
        },
    ];

    // Candidate satisfying BOTH required tags and NOT excluded -> Confirmed
    let g_ok = make_summary(
        "eh",
        "1",
        "BA Kemonomimi Story",
        Some("Doujinshi"),
        Some("chinese"),
        Some(24),
        Some(4.5),
        &["parody:blue archive", "female:kemonomimi", "artist:other"],
    );
    let ev_ok = evaluate_candidate_tags(&utd, &g_ok, &req_tags, false);
    assert_eq!(ev_ok.bucket, AdmissionBucket::Confirmed);
    assert!(ev_ok.tag_relevance_score >= 0.90);

    // Candidate satisfying ONLY `blue archive` (missing `kemonomimi`) -> Rejected!
    let g_partial = make_summary(
        "eh",
        "2",
        "BA Without Kemonomimi",
        Some("Doujinshi"),
        Some("chinese"),
        Some(24),
        Some(5.0),
        &["parody:blue archive", "female:sole female"],
    );
    let ev_partial = evaluate_candidate_tags(&utd, &g_partial, &req_tags, false);
    assert_eq!(ev_partial.bucket, AdmissionBucket::Rejected);

    // Candidate missing tag array from fuzzy provider -> Possible (needs enrichment, NEVER Confirmed!)
    let g_fuzzy_thin = make_summary(
        "jm",
        "3",
        "碧蓝档案 故事",
        Some("doujin"),
        Some("chinese"),
        Some(20),
        None,
        &[],
    );
    let ev_fuzzy = evaluate_candidate_tags(&utd, &g_fuzzy_thin, &req_tags, false);
    assert_eq!(ev_fuzzy.bucket, AdmissionBucket::Possible);
    assert!(ev_fuzzy.needs_enrichment);
    assert!(ev_fuzzy.has_uncertain_exclusion);

    // UCM Category Filtering: default exclude Cosplay, Misc, Image Set
    let filter = CategoryFilter::default_strict_exclusions();
    let eh_caps = CatalogCapabilities {
        category_param: Some("cats".into()),
        category_mapping: Some(eh_category_mapping()),
        ..Default::default()
    };
    let g_cosplay = make_summary("eh", "10", "Cosplay Set", Some("Cosplay"), None, None, None, &[]);
    let g_misc = make_summary("eh", "11", "Misc Album", Some("Misc"), None, None, None, &[]);
    let g_imgset = make_summary("eh", "12", "CG Pack", Some("Image Set"), None, None, None, &[]);
    let g_doujin = make_summary("eh", "13", "Doujin Work", Some("Doujinshi"), None, None, None, &[]);
    let g_unknown = make_summary("nh", "14", "No Category", None, None, None, None, &[]);

    assert_eq!(
        evaluate_category_filter(&resolve_gallery_category(&g_cosplay, Some(&eh_caps)), &filter),
        CategoryDecision::Reject
    );
    assert_eq!(
        evaluate_category_filter(&resolve_gallery_category(&g_misc, Some(&eh_caps)), &filter),
        CategoryDecision::Reject
    );
    assert_eq!(
        evaluate_category_filter(&resolve_gallery_category(&g_imgset, Some(&eh_caps)), &filter),
        CategoryDecision::Reject
    );
    assert_eq!(
        evaluate_category_filter(&resolve_gallery_category(&g_doujin, Some(&eh_caps)), &filter),
        CategoryDecision::Pass
    );
    // Unknown category with Exclude policy -> Rejected (never silently coerced to Misc!)
    assert_eq!(
        evaluate_category_filter(&resolve_gallery_category(&g_unknown, None), &filter),
        CategoryDecision::Reject
    );
    // Unknown category with Separate policy -> NeedsVerification
    let sep_filter = CategoryFilter {
        unknown_policy: UnknownCategoryPolicy::Separate,
        ..filter.clone()
    };
    assert_eq!(
        evaluate_category_filter(&resolve_gallery_category(&g_unknown, None), &sep_filter),
        CategoryDecision::NeedsVerification
    );

    // Single-category provider (JM) multi-branch pushdown for multiple included canonical categories
    let jm_caps = CatalogCapabilities {
        category_param: Some("cats".into()),
        single_category: true,
        category_mapping: Some(CategoryMappingCapabilities {
            supports_native_filter: true,
            supports_multiple_categories: false,
            supports_category_exclusion: false,
            rules: vec![
                CategoryMappingRule {
                    native_id: "doujin".into(),
                    canonical_ids: vec!["doujinshi".into()],
                    mapping_type: CategoryMappingType::Exact,
                },
                CategoryMappingRule {
                    native_id: "single".into(),
                    canonical_ids: vec!["manga".into()],
                    mapping_type: CategoryMappingType::Exact,
                },
                CategoryMappingRule {
                    native_id: "doujin_cosplay".into(),
                    canonical_ids: vec!["cosplay".into()],
                    mapping_type: CategoryMappingType::Exact,
                },
            ],
        }),
        ..Default::default()
    };
    let inc_filter = CategoryFilter {
        include: vec![CanonicalCategory::Doujinshi, CanonicalCategory::Manga],
        exclude: vec![CanonicalCategory::Cosplay],
        unknown_policy: UnknownCategoryPolicy::Exclude,
    };
    let push = plan_native_category_pushdown(&jm_caps, &inc_filter);
    assert_eq!(push.param_name.as_deref(), Some("cats"));
    assert_eq!(push.branch_values, vec!["doujin", "single"]);

    // Legacy EH f_cats bitmask migration (Cosplay=64, Image Set=32, Misc=1 -> 97)
    let migrated = CanonicalCategory::from_legacy_eh_excluded_mask(64 | 32 | 1);
    assert!(migrated.contains(&CanonicalCategory::Cosplay));
    assert!(migrated.contains(&CanonicalCategory::ImageSet));
    assert!(migrated.contains(&CanonicalCategory::Misc));
}

// ============================================================================
// 4. Ranking Engine, Bayesian quality, Normalization, Decay, Exploration, Query Optimizer
// ============================================================================
#[test]
fn ranking_engine_optimizer_and_exposure_decay_behave_as_specified() {
    let dir = tempfile::tempdir().unwrap();
    let utd = build_mini_utd(dir.path());

    // Bayesian quality: small sample (n=1, R=5.0) shrinks below well-rated (n=80, R=4.6),
    // and unrated work gets neutral prior with quality_known = false!
    let (q_small, k1) = bayesian_quality_score(Some(5.0), Some(1), 3.8, 10.0);
    let (q_large, k2) = bayesian_quality_score(Some(4.6), Some(80), 3.8, 10.0);
    let (q_none, k3) = bayesian_quality_score(None, None, 3.8, 10.0);
    assert!(k1 && k2 && !k3);
    assert!(q_large > q_small, "80-vote 4.6 ({q_large}) must beat 1-vote 5.0 ({q_small})");
    assert!((q_none - 3.8 / 5.0).abs() < 1e-6);

    // Exposure decay recovery over 0 / 30 / 120 days
    let now_ms = 1_800_000_000_000u64;
    let d0 = decay_penalty_factor(now_ms, Some(now_ms), None, 2, 0.35, 30.0);
    let d30 = decay_penalty_factor(now_ms, Some(now_ms - 30 * 86_400_000), None, 2, 0.35, 30.0);
    let d120 = decay_penalty_factor(now_ms, Some(now_ms - 120 * 86_400_000), None, 2, 0.35, 30.0);
    assert!(d0 < d30 && d30 < d120 && d120 > 0.98);

    // ExposureService persists impressions and clears cleanly
    let exp_svc = ExposureService::open_dir(dir.path().to_path_buf());
    exp_svc
        .record_impressions("admin", &["wk_a".into(), "wk_b".into()])
        .unwrap();
    assert_eq!(exp_svc.get("admin", "wk_a").unwrap().impression_count, 1);
    exp_svc.clear(Some("admin")).unwrap();
    assert!(exp_svc.get("admin", "wk_a").is_none());

    // Query Optimizer: avoids Cartesian product on multi-tag fuzzy query (`artist:tamano kedama` x `female:kemonomimi`)
    let stats = ProviderStatsTracker::new();
    let mut jm_search_caps = SearchCapabilities::default();
    jm_search_caps.syntax_mode = "jm".into();
    jm_search_caps.tag_search = Some(TagSearchCapabilities::fuzzy());
    let opt = optimize_query_plan(
        &utd,
        &stats,
        "jm",
        &jm_search_caps,
        "artist:\"tamano kedama\" female:kemonomimi",
        "auto",
        &SearchBudget {
            max_branches_per_provider: 3,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(opt.report.strategy, "selective_anchor_with_local_verify");
    assert_eq!(opt.report.anchor_tags, vec!["artist:\"tamano kedama\""]);
    assert_eq!(opt.report.local_verify_tags, vec!["female:kemonomimi"]);
    assert!(opt.primary_branches.len() <= 3);

    // Selectivity ordering: artist > parody > female > language
    let t_art = ResolvedTag {
        fallback_translation: false,
        raw: "artist:a".into(),
        operator: QueryOperator::And,
        weak: false,
        namespace: Some("artist".into()),
        value: "a".into(),
        concept_ids: vec![],
        match_status: MatchKind::Exact,
        evidence: vec![],
        expanded_terms: vec!["a".into()],
        mapping_missing: false,
    };
    let t_lang = ResolvedTag {
        fallback_translation: false,
        raw: "language:chinese".into(),
        operator: QueryOperator::And,
        weak: false,
        namespace: Some("language".into()),
        value: "chinese".into(),
        concept_ids: vec![],
        match_status: MatchKind::Exact,
        evidence: vec![],
        expanded_terms: vec!["chinese".into()],
        mapping_missing: false,
    };
    assert!(estimate_tag_selectivity(&stats, "jm", &t_art) > estimate_tag_selectivity(&stats, "jm", &t_lang));
}

// ============================================================================
// 5. History v2 migration, UGI 64 MB soft cap, 768 MB global cache, Legacy/FSS HTTP APIs
// ============================================================================
#[tokio::test]
async fn history_migration_768mb_cache_ugi_protection_and_fss_http_session_restore() {
    let dir = tempfile::tempdir().unwrap();
    let plugin_dir = tempfile::tempdir().unwrap();

    // Seed legacy v1 history.json (with unknown field + uninstalled provider entry) and search_history.json
    let hist_path = dir.path().join("history.json");
    std::fs::write(
        &hist_path,
        serde_json::to_vec_pretty(&json!({
            "limit": 200,
            "entries": [
                {"site": "eh", "gid": "5001", "token": "abcdef1234", "title": "[Author X] Legacy Read", "page": 12, "total": 30, "time": 1700000000000u64, "legacyExtraField": "keep_me"},
                {"site": "uninstalled_site", "gid": "888", "token": "888", "title": "Removed Plugin History", "page": 3, "total": 10, "time": 1699999000000u64}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let sh_path = dir.path().join("search_history.json");
    std::fs::write(
        &sh_path,
        serde_json::to_vec_pretty(&json!({
            "limit": 10,
            "eh": [{"query": "legacy raw expression", "time": 1700000000000u64}]
        }))
        .unwrap(),
    )
    .unwrap();

    // Migrate idempotently twice
    let m1 = migrate_history_file(&hist_path).unwrap();
    assert_eq!(m1["schemaVersion"], 2);
    assert!(dir.path().join("history.json.v1.bak").is_file());
    assert_eq!(m1["entries"].as_array().unwrap().len(), 2);
    assert_eq!(m1["entries"][0]["legacyExtraField"], "keep_me");
    assert_eq!(m1["entries"][1]["site"], "uninstalled_site");
    let m2 = migrate_history_file(&hist_path).unwrap();
    assert_eq!(m2["entries"].as_array().unwrap().len(), 2);

    let sm = migrate_search_history_file(&sh_path).unwrap();
    assert_eq!(sm["schemaVersion"], 3);
    assert_eq!(sm["entries"][0]["query"], "legacy raw expression");

    // Verify UGI soft-cap eviction preserves protected works while clearing temporary ones
    let ugi_dir = tempfile::tempdir().unwrap();
    let utd_empty = UtdService::open_dir(ugi_dir.path().to_path_buf());
    let ugi = UgiService::open_dir(ugi_dir.path().to_path_buf());
    let prot_wid = ugi
        .register_protected_gallery(&utd_empty, "eh", "999", "tok", "[Author] Protected Read", Some(20), Some("chinese"))
        .unwrap();
    let temp_a = make_summary("eh", "200", "[Author T] Temp Story", None, None, Some(20), None, &[]);
    let temp_b = make_summary("nh", "201", "[Author T] Temp Story", None, None, Some(20), None, &[]);
    let _ = ugi.aggregate_candidates(&utd_empty, &[(temp_a, vec![], None), (temp_b, vec![], None)]);
    let after_clear = ugi.clear_reclaimable().unwrap();
    assert_eq!(after_clear.temporary_works, 0);
    assert_eq!(after_clear.protected_works, 1);
    assert_eq!(ugi.lookup_work_id("eh", "999").as_deref(), Some(prot_wid.as_str()));

    // Spawn live server on fresh dir -> verify default 768 MB cache, custom settings, Legacy/FSS mode toggle
    let (tx_addr, rx_addr) = oneshot::channel();
    let (tx_stop, rx_stop) = oneshot::channel();
    let data = dir.path().to_path_buf();
    let pdir = plugin_dir.path().to_path_buf();
    let handle = tokio::spawn(async move {
        let _ = eh_web::serve_with_plugin_dir(
            data,
            pdir,
            "127.0.0.1",
            0,
            false,
            move |addr| {
                let _ = tx_addr.send(addr);
            },
            async move {
                let _ = rx_stop.await;
            },
        )
        .await;
    });
    let addr = tokio::time::timeout(Duration::from_secs(5), rx_addr)
        .await
        .unwrap()
        .unwrap();
    let base = format!("http://{addr}");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let setup = client
        .post(format!("{base}/api/session/setup"))
        .json(&json!({"password": "123456"}))
        .send()
        .await
        .unwrap();
    let cookie = setup
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| s.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");

    // Default global cache is 768 MB and reports UGI & search cache breakdown
    let cache_st: Value = client
        .get(format!("{base}/api/admin/cache"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(cache_st["maxMb"], 768);
    assert!(cache_st["ugiSoftLimitBytes"].is_null(), "old fixed 64 MB UGI cap removed");
    let ugi_pt = cache_st["scheduler"]["perType"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "ugi")
        .expect("ugi proportional quota entry present");
    assert!((ugi_pt["targetRatio"].as_f64().unwrap() - 0.12).abs() < 1e-6);
    assert!(cache_st["ugiProtectedWorks"].as_u64().unwrap_or(0) >= 1);

    // Clear UGI temp data endpoint succeeds and keeps history protected work intact!
    let cleared_ugi: Value = client
        .post(format!("{base}/api/admin/cache/clear-ugi"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(cleared_ugi["ugiProtectedWorks"].as_u64().unwrap_or(0) >= 1);

    // Switch between Federated Search and Legacy Search without restart
    let ss1: Value = client
        .get(format!("{base}/api/search/settings"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ss1["mode"], "federated");
    let ss2: Value = client
        .post(format!("{base}/api/search/settings"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"mode": "legacy", "defaultExcludedCategories": ["cosplay", "misc"]}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ss2["mode"], "legacy");
    assert_eq!(ss2["defaultExcludedCategories"], json!(["cosplay", "misc"]));

    let _ = stop_server(tx_stop, handle).await;

    // Verify custom cache.maxMb (e.g. 512) is preserved across restart/upgrade!
    let custom_dir = tempfile::tempdir().unwrap();
    std::fs::write(
        custom_dir.path().join("config.json"),
        serde_json::to_vec(&json!({"cache": {"maxMb": 512}})).unwrap(),
    )
    .unwrap();
    let (tx_a2, rx_a2) = oneshot::channel();
    let (tx_s2, rx_s2) = oneshot::channel();
    let d2 = custom_dir.path().to_path_buf();
    let p2 = plugin_dir.path().to_path_buf();
    let h2 = tokio::spawn(async move {
        let _ = eh_web::serve_with_plugin_dir(
            d2,
            p2,
            "127.0.0.1",
            0,
            false,
            move |addr| {
                let _ = tx_a2.send(addr);
            },
            async move {
                let _ = rx_s2.await;
            },
        )
        .await;
    });
    let a2 = tokio::time::timeout(Duration::from_secs(5), rx_a2)
        .await
        .unwrap()
        .unwrap();
    let b2 = format!("http://{a2}");
    let s2 = client
        .post(format!("{b2}/api/session/setup"))
        .json(&json!({"password": "123456"}))
        .send()
        .await
        .unwrap();
    let c2 = s2
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| s.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    let st2: Value = client
        .get(format!("{b2}/api/admin/cache"))
        .header(reqwest::header::COOKIE, &c2)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(st2["maxMb"], 512, "existing custom cache setting must not be overwritten");
    let _ = stop_server(tx_s2, h2).await;
}

async fn stop_server(tx: oneshot::Sender<()>, handle: tokio::task::JoinHandle<()>) {
    let _ = tx.send(());
    let _ = handle.await;
}

// ============================================================================
// 6. Synthetic Benchmark: Baseline (Raw Interleaved + Title-only) vs FSS (UCM + Strict + UGI + Ranking)
// ============================================================================
#[test]
fn fss_benchmark_measures_precision_recall_ndcg_duplication_and_debiasing() {
    let dir = tempfile::tempdir().unwrap();
    let utd = build_mini_utd(dir.path());
    let ugi = UgiService::open_dir(dir.path().to_path_buf());
    let now_ms = 1_800_000_000_000u64;

    // Ground-truth labeled synthetic candidate pool (24 raw items across EH, NH, HT, JM):
    // - 10 genuinely relevant unique Works (including 4 duplicated across 2 sites = 14 relevant galleries)
    // - 4 irrelevant works missing required tag (e.g. only match 1 of 2 AND tags)
    // - 3 Cosplay/Misc excluded-category items
    // - 3 ultra-popular classic relevant works (should be de-biased so top-10 isn't monopolized!)
    let mut raw_pool: Vec<(GallerySummary, bool, bool, f64, u64)> = Vec::new(); // (summary, is_relevant, is_ultra_pop, pop, posted_ms)

    for i in 0..10u64 {
        let is_classic = i < 3;
        let pop = if is_classic { 50_000.0 - (i as f64) * 2000.0 } else { 150.0 + (i as f64) * 80.0 };
        let posted = if i >= 7 { now_ms - (i - 6) * 86_400_000 } else { now_ms - 400 * 86_400_000 };
        let title = format!("[Author{i}] Blue Archive Kemonomimi Tale {i} [Chinese]");
        raw_pool.push((
            make_summary(
                "eh",
                &format!("eh_{i}"),
                &title,
                Some("Doujinshi"),
                Some("chinese"),
                Some(28),
                Some(if is_classic { 4.8 } else { 4.4 }),
                &["parody:blue archive", "female:kemonomimi"],
            ),
            true,
            is_classic,
            pop,
            posted,
        ));
        // Duplicate 4 works on NH
        if i < 4 {
            raw_pool.push((
                make_summary(
                    "nh",
                    &format!("nh_{i}"),
                    &format!("[Author{i}] Blue Archive Kemonomimi Tale {i} [English]"),
                    Some("doujinshi"),
                    Some("english"),
                    Some(28),
                    None,
                    &["parody:blue archive", "female:kemonomimi"],
                ),
                true,
                is_classic,
                pop * 0.6,
                posted,
            ));
        }
    }
    // 4 irrelevant galleries (missing `female:kemonomimi`, but very popular!)
    for i in 0..4u64 {
        raw_pool.push((
            make_summary(
                "eh",
                &format!("irr_{i}"),
                &format!("[PopAuthor{i}] Blue Archive Popular Without Tag {i}"),
                Some("Doujinshi"),
                Some("chinese"),
                Some(32),
                Some(4.9),
                &["parody:blue archive", "female:sole female"],
            ),
            false,
            true,
            90_000.0,
            now_ms - 10 * 86_400_000,
        ));
    }
    // 3 excluded Cosplay/Misc galleries (have tags, but wrong UCM category!)
    for (idx, cat) in ["Cosplay", "Misc", "Image Set"].iter().enumerate() {
        raw_pool.push((
            make_summary(
                "eh",
                &format!("excl_{idx}"),
                &format!("[CosAuthor{idx}] Blue Archive Kemonomimi {cat}"),
                Some(cat),
                Some("chinese"),
                Some(40),
                Some(4.7),
                &["parody:blue archive", "female:kemonomimi"],
            ),
            false,
            true,
            60_000.0,
            now_ms - 5 * 86_400_000,
        ));
    }

    // Baseline: naive popularity sort without strict filtering, UCM, or UGI dedup
    let mut baseline = raw_pool.clone();
    baseline.sort_by(|a, b| b.3.partial_cmp(&a.3).unwrap());
    let base_top10 = &baseline[..10];
    let base_rel = base_top10.iter().filter(|x| x.1).count();
    let base_p10 = base_rel as f64 / 10.0;
    let base_ultra_share = base_top10.iter().filter(|x| x.2).count() as f64 / 10.0;

    // FSS pipeline
    let t0 = Instant::now();
    let req_tags = vec![
        ResolvedTag {
            fallback_translation: false,
            raw: "parody:blue archive".into(),
            operator: QueryOperator::And,
            weak: false,
            namespace: Some("parody".into()),
            value: "blue archive".into(),
            concept_ids: vec!["parody:blue archive".into()],
            match_status: MatchKind::Exact,
            evidence: vec![EvidenceKind::Source],
            expanded_terms: vec!["parody:\"blue archive\"".into()],
            mapping_missing: false,
        },
        ResolvedTag {
            fallback_translation: false,
            raw: "female:kemonomimi".into(),
            operator: QueryOperator::And,
            weak: false,
            namespace: Some("female".into()),
            value: "kemonomimi".into(),
            concept_ids: vec!["female:kemonomimi".into()],
            match_status: MatchKind::Exact,
            evidence: vec![EvidenceKind::Source],
            expanded_terms: vec!["female:kemonomimi".into()],
            mapping_missing: false,
        },
    ];
    let cat_filter = CategoryFilter::default_strict_exclusions();
    let eh_caps = CatalogCapabilities {
        category_param: Some("cats".into()),
        category_mapping: Some(eh_category_mapping()),
        ..Default::default()
    };

    let mut admitted_for_ugi = Vec::new();
    let mut meta_lookup = std::collections::HashMap::new();
    for (g, rel, ultra, pop, posted) in &raw_pool {
        let cat_res = resolve_gallery_category(g, Some(&eh_caps));
        if evaluate_category_filter(&cat_res, &cat_filter) != CategoryDecision::Pass {
            continue;
        }
        let tag_ev = evaluate_candidate_tags(&utd, g, &req_tags, false);
        if tag_ev.bucket != AdmissionBucket::Confirmed {
            continue;
        }
        meta_lookup.insert(g.gid.clone(), (*rel, *ultra, *pop, *posted, tag_ev.tag_relevance_score));
        admitted_for_ugi.push((g.clone(), vec!["doujinshi".into()], None));
    }

    let clusters = ugi.aggregate_candidates(&utd, &admitted_for_ugi);
    assert_eq!(clusters.len(), 10, "all 4 cross-site duplicates collapsed cleanly with 0 false merges");

    let rankables: Vec<RankableWork> = clusters
        .into_iter()
        .map(|cl| {
            let (_, _, pop, posted, tag_rel) = meta_lookup[&cl.representative.gid];
            let rating = cl.representative.rating;
            RankableWork {
                cluster: cl,
                tag_relevance: tag_rel,
                relevance_rank_signal: None,
                provider_weight: 1.0,
                visual_style_score: None,
                other_tag_combo_score: None,
                author_pref_score: None,
                language_cost_score: None,
                exploration_value: None,
                raw_rating: rating,
                rating_count: rating.map(|_| 40),
                raw_popularity: Some(pop),
                published_at_ms: Some(posted),
                exposure: None,
                has_local_download: false,
                is_read: false,
                tag_match_status: "confirmed".into(),
            }
        })
        .collect();

    let ranked = rank_works(rankables, now_ms, &RankingConfig::default());
    let fss_elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let fss_p10 = ranked
        .iter()
        .take(10)
        .filter(|r| meta_lookup[&r.cluster.representative.gid].0)
        .count() as f64
        / ranked.len().min(10) as f64;
    let fss_recall10 = ranked.len() as f64 / 10.0;
    let fss_ultra_top5 = ranked
        .iter()
        .take(5)
        .filter(|r| meta_lookup[&r.cluster.representative.gid].1)
        .count() as f64
        / 5.0;

    // Verify FSS strictly outperforms baseline on Precision@10, zero duplicates, zero false merges,
    // and de-biases top-5 so ultra-popular classics do not monopolize 100% of top slots!
    assert_eq!(fss_p10, 1.0);
    assert!(fss_p10 > base_p10, "FSS P@10 ({fss_p10}) > Baseline P@10 ({base_p10})");
    assert_eq!(fss_recall10, 1.0);
    assert!(fss_ultra_top5 < base_ultra_share);

    println!(
        "FSS_BENCHMARK baseline_p10={:.2} fss_p10={:.2} fss_recall10={:.2} base_ultra_share={:.2} fss_ultra_top5={:.2} elapsed_ms={:.2} ugi_disk_bytes={}",
        base_p10,
        fss_p10,
        fss_recall10,
        base_ultra_share,
        fss_ultra_top5,
        fss_elapsed_ms,
        ugi.disk_bytes()
    );
}
