use axum::{Router, routing::get};
use eh_web::models::{GallerySummary, SearchCursor, SearchResult};
use eh_web::plugins::native_bridge::NativeLibrary;
use eh_web::providers::capabilities::{
    FallbackPolicy, SearchCapabilities, TagConversionRule, TagOperatorSupport,
    TagSearchCapabilities, TagSearchType,
};
use eh_web::search::{
    BranchFetchError, MultiBranchCursor, SchedulerConfig, SearchBranch, SearchBranchCursor,
    SearchScheduler, WrrfConfig, fuse_weighted_rrf, plan_query,
};
use eh_web::utd::{EvidenceKind, MatchKind, UtdService, fold, norm};
use rusqlite::Connection;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::watch;

/// Builds a realistic SQLite UTD v0.2.0 test database with all 5 tables:
/// `concept`, `alias`, `native`, `jm_term`, `jm_projection`.
fn build_fixture_utd_sqlite(path: &Path, version_tag: &str) -> String {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "
        CREATE TABLE concept(id TEXT PRIMARY KEY, ns TEXT, en TEXT, cn TEXT, tw TEXT);
        CREATE TABLE alias(term TEXT, folded TEXT, id TEXT, source TEXT, original TEXT);
        CREATE TABLE native(site TEXT, ns TEXT, name TEXT, id TEXT, kind TEXT);
        CREATE TABLE jm_term(ns TEXT, name TEXT, translation TEXT, spelling TEXT, label TEXT, sources TEXT,
                             PRIMARY KEY(ns, name, translation));
        CREATE TABLE jm_projection(id TEXT, ns TEXT, name TEXT, language TEXT, source TEXT,
                                   PRIMARY KEY(id, ns, name, language));
        CREATE INDEX lookup ON alias(term);
        CREATE INDEX simplified ON alias(folded);
        CREATE INDEX reverse_map ON native(site, ns, name);
        CREATE INDEX forward_map ON native(id, site);
        ",
    )
    .unwrap();

    // 1. Multilingual female tag (`big breasts` -> 巨乳 / 巨乳)
    conn.execute(
        "INSERT INTO concept VALUES('female:big breasts','female','big breasts','巨乳','巨乳')",
        [],
    )
    .unwrap();
    for (t, src, orig) in [
        ("big breasts", "ehtag", "big breasts"),
        ("巨乳", "zh-Hans", "巨乳"),
        ("爆乳", "utd:alias", "爆乳"),
    ] {
        conn.execute(
            "INSERT INTO alias VALUES(?1,?2,'female:big breasts',?3,?4)",
            rusqlite::params![norm(t), fold(t), src, orig],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO native VALUES('eh','female','big breasts','female:big breasts','source')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('nh','tag','big breasts','female:big breasts','projected')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('ht','female','big breasts','female:big breasts','projected')",
        [],
    )
    .unwrap();
    // 1->N JM native bindings (both `巨乳` reviewed and `大奶` translation!)
    conn.execute(
        "INSERT INTO native VALUES('jm','tag','巨乳','female:big breasts','reviewed')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('jm','tag','大奶','female:big breasts','translation')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO jm_term VALUES('tag','巨乳','巨乳',?1,?1,'[\"jm:reviewed\"]')",
        rusqlite::params![fold("巨乳")],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO jm_term VALUES('tag','大奶','巨乳',?1,?2,'[\"jm:dict\"]')",
        rusqlite::params![fold("大奶"), fold("巨乳")],
    )
    .unwrap();

    // 2. Traditional vs Simplified Parody (`parody:one piece` -> 海贼王 / 海賊王)
    conn.execute(
        "INSERT INTO concept VALUES('parody:one piece','parody','one piece','海贼王','海賊王')",
        [],
    )
    .unwrap();
    for (t, src, orig) in [
        ("one piece", "ehtag", "one piece"),
        ("海贼王", "zh-Hans", "海贼王"),
        ("海賊王", "zh-Hant", "海賊王"),
    ] {
        conn.execute(
            "INSERT INTO alias VALUES(?1,?2,'parody:one piece',?3,?4)",
            rusqlite::params![norm(t), fold(t), src, orig],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO native VALUES('eh','parody','one piece','parody:one piece','source')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('ht','series','one piece','parody:one piece','projected')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('nh','parody','one piece','parody:one piece','projected')",
        [],
    )
    .unwrap();

    // 3. Japanese artist (`artist:asanagi` -> 朝凪)
    conn.execute(
        "INSERT INTO concept VALUES('artist:asanagi','artist','asanagi','朝凪','朝凪')",
        [],
    )
    .unwrap();
    for (t, src, orig) in [
        ("asanagi", "ehtag", "asanagi"),
        ("朝凪", "ehpanda-ja", "朝凪"),
        ("あさなぎ", "ehpanda-ja", "あさなぎ"),
    ] {
        conn.execute(
            "INSERT INTO alias VALUES(?1,?2,'artist:asanagi',?3,?4)",
            rusqlite::params![norm(t), fold(t), src, orig],
        )
        .unwrap();
    }
    conn.execute(
        "INSERT INTO jm_projection VALUES('artist:asanagi','artist','朝凪','ja','utd:projection:ja:ehpanda')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('eh','artist','asanagi','artist:asanagi','source')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('nh','artist','asanagi','artist:asanagi','projected')",
        [],
    )
    .unwrap();

    // 4. Homonymous concepts: `character:sakura` vs `parody:sakura` vs `artist:sakura` (Many-to-one alias!)
    for (cid, ns, cn, tw) in [
        ("character:sakura", "character", "樱", "櫻"),
        ("parody:sakura", "parody", "樱", "櫻"),
        ("artist:sakura", "artist", "樱", "櫻"),
    ] {
        conn.execute(
            "INSERT INTO concept VALUES(?1,?2,'sakura',?3,?4)",
            rusqlite::params![cid, ns, cn, tw],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO alias VALUES('sakura','sakura',?1,'ehtag','sakura')",
            rusqlite::params![cid],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO alias VALUES('樱','樱',?1,'zh-Hans','樱')",
            rusqlite::params![cid],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO native VALUES('eh',?2,'sakura',?1,'source')",
            rusqlite::params![cid, ns],
        )
        .unwrap();
    }

    // 5. One-to-many mapping on `nh`: `other:glasses` maps to two NH tags (`glasses` + `megane`)
    conn.execute(
        "INSERT INTO concept VALUES('other:glasses','other','glasses','眼镜','眼鏡')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO alias VALUES('眼镜','眼镜','other:glasses','zh-Hans','眼镜')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO alias VALUES('眼鏡','眼镜','other:glasses','zh-Hant','眼鏡')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('nh','tag','glasses','other:glasses','projected')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('nh','tag','megane','other:glasses','translation')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('eh','other','glasses','other:glasses','source')",
        [],
    )
    .unwrap();

    // 6. Concept with NO mapping on `nh` (for missing-mapping fallback test)
    conn.execute(
        "INSERT INTO concept VALUES('reclass:misc','reclass','misc','杂项','雜項')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO alias VALUES('杂项','杂项','reclass:misc','zh-Hans','杂项')",
        [],
    )
    .unwrap();
    conn.execute(
        "INSERT INTO native VALUES('eh','reclass','misc','reclass:misc','source')",
        [],
    )
    .unwrap();

    // Tag version marker concept
    conn.execute(
        "INSERT INTO concept VALUES(?1,'other',?1,?1,?1)",
        rusqlite::params![format!("other:marker_{version_tag}")],
    )
    .unwrap();
    drop(conn);

    let bytes = std::fs::read(path).unwrap();
    let mut h = Sha256::new();
    h.update(&bytes);
    hex::encode(h.finalize())
}

// ============================================================================
// Tests 1 & 7: Multilingual resolution (CN/TW/EN/JA), 1->N, N->1, homonyms
// ============================================================================
#[test]
fn utd_resolves_multilingual_tags_and_preserves_homonymous_concepts() {
    let dir = tempfile::tempdir().unwrap();
    build_fixture_utd_sqlite(&dir.path().join("utd.sqlite"), "v1");
    let utd = UtdService::open_dir(dir.path().to_path_buf());
    assert!(utd.is_loaded());

    // Simplified Chinese
    let cn = utd.resolve("auto", "eh", "巨乳");
    assert_eq!(cn.status, MatchKind::Exact);
    assert_eq!(cn.concepts[0].id, "female:big breasts");

    // Traditional Chinese folded via TSCharacters.txt (`海賊王` -> `parody:one piece`, `眼鏡` -> `other:glasses`)
    let tw = utd.resolve("auto", "ht", "海賊王");
    assert_eq!(tw.concepts[0].id, "parody:one piece");
    assert_eq!(tw.concepts[0].targets[0].namespace, "series");
    assert_eq!(tw.concepts[0].targets[0].name, "one piece");
    assert_eq!(tw.concepts[0].targets[0].kind, EvidenceKind::Projected);

    // English
    let en = utd.resolve("auto", "nh", "big breasts");
    assert_eq!(en.concepts[0].id, "female:big breasts");
    assert_eq!(en.concepts[0].targets[0].namespace, "tag");

    // Japanese artist (`あさなぎ` -> `artist:asanagi`, with JA projection `朝凪`)
    let ja = utd.resolve("auto", "eh", "あさなぎ");
    assert_eq!(ja.concepts[0].id, "artist:asanagi");
    assert_eq!(ja.concepts[0].ja.as_deref(), Some("朝凪"));

    // Many-to-one homonym disambiguation: unqualified `樱` is ambiguous across 3 concepts,
    // while `character:樱`, `parody:樱`, `artist:樱` stay completely distinct!
    let amb = utd.resolve("auto", "eh", "樱");
    assert_eq!(amb.status, MatchKind::Ambiguous);
    assert_eq!(amb.concepts.len(), 3);

    let char_only = utd.resolve("auto", "eh", "character:樱");
    assert_eq!(char_only.concepts.len(), 1);
    assert_eq!(char_only.concepts[0].id, "character:sakura");

    let parody_only = utd.resolve("auto", "eh", "parody:樱");
    assert_eq!(parody_only.concepts.len(), 1);
    assert_eq!(parody_only.concepts[0].id, "parody:sakura");

    let artist_only = utd.resolve("auto", "eh", "artist:樱");
    assert_eq!(artist_only.concepts.len(), 1);
    assert_eq!(artist_only.concepts[0].id, "artist:sakura");

    // One-to-many: `眼镜` on `nh` yields BOTH `glasses` (projected) and `megane` (translation)
    let one_to_many = utd.resolve("auto", "nh", "眼镜");
    assert_eq!(one_to_many.concepts[0].targets.len(), 2);
}

// ============================================================================
// Test 2: UTD download, version update, SHA256 verification, and rollback
// ============================================================================
#[tokio::test]
async fn utd_downloads_updates_verifies_sha256_and_rolls_back_on_corruption() {
    let fixture_dir = tempfile::tempdir().unwrap();
    let v1_path = fixture_dir.path().join("v1.sqlite");
    let v2_path = fixture_dir.path().join("v2.sqlite");
    let v1_sha = build_fixture_utd_sqlite(&v1_path, "v1");
    let v2_sha = build_fixture_utd_sqlite(&v2_path, "v2");
    let v1_bytes = Arc::new(std::fs::read(&v1_path).unwrap());
    let v2_bytes = Arc::new(std::fs::read(&v2_path).unwrap());

    let corrupt_bytes = Arc::new(b"not a valid sqlite database file!".to_vec());
    let corrupt_sha = {
        let mut h = Sha256::new();
        h.update(&*corrupt_bytes);
        hex::encode(h.finalize())
    };

    let m_v1 = Arc::new(
        json!({ "version": "0.1.0", "concepts": 8, "files": { "utd.sqlite": v1_sha } }).to_string(),
    );
    let m_v2 = Arc::new(
        json!({ "version": "0.2.0", "concepts": 8, "files": { "utd.sqlite": v2_sha } }).to_string(),
    );
    let m_bad_sha = Arc::new(
        json!({ "version": "0.3.0", "concepts": 8, "files": { "utd.sqlite": "0".repeat(64) } })
            .to_string(),
    );
    let m_corrupt = Arc::new(
        json!({ "version": "0.4.0", "concepts": 8, "files": { "utd.sqlite": corrupt_sha } })
            .to_string(),
    );

    let app = Router::new()
        .route("/v1/manifest.json", get({ let m = m_v1.clone(); move || async move { (*m).clone() } }))
        .route("/v1/utd.sqlite", get({ let b = v1_bytes.clone(); move || async move { (*b).clone() } }))
        .route("/v2/manifest.json", get({ let m = m_v2.clone(); move || async move { (*m).clone() } }))
        .route("/v2/utd.sqlite", get({ let b = v2_bytes.clone(); move || async move { (*b).clone() } }))
        .route("/badsha/manifest.json", get({ let m = m_bad_sha.clone(); move || async move { (*m).clone() } }))
        .route("/badsha/utd.sqlite", get({ let b = v2_bytes.clone(); move || async move { (*b).clone() } }))
        .route("/corrupt/manifest.json", get({ let m = m_corrupt.clone(); move || async move { (*m).clone() } }))
        .route("/corrupt/utd.sqlite", get({ let b = corrupt_bytes.clone(); move || async move { (*b).clone() } }));

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let client = reqwest::Client::builder().no_proxy().build().unwrap();

    let live_dir = tempfile::tempdir().unwrap();
    let utd = UtdService::open_dir(live_dir.path().to_path_buf());
    assert!(!utd.is_loaded());

    // 1. First-time download (v0.1.0)
    let s1 = utd
        .download_and_install(&client, Some(&format!("{base}/v1")))
        .await
        .unwrap();
    assert_eq!(s1["version"], "0.1.0");
    assert!(utd.is_loaded());

    // 2. Remote version check sees v0.2.0 update available
    let chk = utd
        .check_remote_version(&client, Some(&format!("{base}/v2")))
        .await
        .unwrap();
    assert_eq!(chk["updateAvailable"], true);
    assert_eq!(chk["remoteVersion"], "0.2.0");

    // 3. Upgrade to v0.2.0 succeeds atomically
    let s2 = utd
        .download_and_install(&client, Some(&format!("{base}/v2")))
        .await
        .unwrap();
    assert_eq!(s2["version"], "0.2.0");

    // 4. SHA-256 mismatch is rejected and preserves working v0.2.0 DB!
    let err_sha = utd
        .download_and_install(&client, Some(&format!("{base}/badsha")))
        .await;
    assert!(err_sha.is_err());
    assert_eq!(utd.meta().unwrap().version, "0.2.0");
    assert!(utd.is_loaded());

    // 5. Corrupted SQLite (even with matching SHA-256) fails integrity check and preserves v0.2.0!
    let err_corrupt = utd
        .download_and_install(&client, Some(&format!("{base}/corrupt")))
        .await;
    assert!(err_corrupt.is_err());
    assert_eq!(utd.meta().unwrap().version, "0.2.0");
    assert_eq!(utd.resolve("auto", "eh", "巨乳").concepts[0].id, "female:big breasts");

    server.abort();
}

// ============================================================================
// Tests 3, 4, 5, 6, 8, 14: specified / detailed / fuzzy planning, operator preservation, legacy compat
// ============================================================================
#[test]
fn planner_handles_specified_detailed_fuzzy_operators_and_legacy_compat() {
    let dir = tempfile::tempdir().unwrap();
    build_fixture_utd_sqlite(&dir.path().join("utd.sqlite"), "v1");
    let utd = UtdService::open_dir(dir.path().to_path_buf());

    // --- Test 3: `specified` mode retains 1->N mappings without truncating to first ---
    let mut nh_caps = SearchCapabilities::default();
    let mut nh_ts = TagSearchCapabilities::specified("nh");
    nh_ts.operators.or = false; // NH has no native OR -> must generate 2 branches!
    nh_ts.fallback_policy = FallbackPolicy::KeepOriginal;
    nh_caps.tag_search = Some(nh_ts);

    let nh_plan = plan_query(&utd, "nh", &nh_caps, "other:眼镜", "auto").unwrap();
    assert_eq!(nh_plan.mode, TagSearchType::Specified);
    assert_eq!(nh_plan.branches.len(), 2);
    let nh_queries: Vec<&str> = nh_plan.branches.iter().map(|b| b.native_query.as_str()).collect();
    assert!(nh_queries.contains(&"tag:glasses"));
    assert!(nh_queries.contains(&"tag:megane"));

    let plain = plan_query(&utd, "nh", &nh_caps, "眼镜  big breasts", "auto").unwrap();
    assert!(plain.resolved_tags.is_empty());
    assert_eq!(plain.branches[0].native_query, "眼镜  big breasts");
    let mixed = plan_query(&utd, "nh", &nh_caps, "眼镜  Test other:glasses$", "auto").unwrap();
    assert_eq!(mixed.resolved_tags.len(), 1);
    assert_eq!(mixed.branches.len(), 2);
    assert!(mixed.branches.iter().all(|b| b.native_query.ends_with(" 眼镜  Test")));
    let terms = utd.resolve_eh_query_for_site("nh", "眼镜  Test other:glasses$");
    assert_eq!(terms.as_array().unwrap().len(), 1);
    assert_eq!(terms[0]["raw"], "other:glasses$");

    // Missing mapping on `nh` reports limitation & respects fallback policy (`ErrorOnMissing`)
    let mut strict_nh_caps = nh_caps.clone();
    strict_nh_caps.tag_search.as_mut().unwrap().fallback_policy = FallbackPolicy::ErrorOnMissing;
    let missing_err = plan_query(&utd, "nh", &strict_nh_caps, "reclass:杂项", "auto");
    assert!(missing_err.is_err());

    // --- Test 4: `detailed` mode regex conversion preserves AND / OR / Exclude ---
    let detailed_ts = TagSearchCapabilities {
        search_type: TagSearchType::Detailed,
        source: Some("eh".into()),
        rules: vec![
            TagConversionRule {
                namespace: "artist".into(),
                pattern: r"^artist:(.+)$".into(),
                replacement: "author:$1".into(),
                exclude: false,
                language: None,
                quote_spaces: true,
                escape_chars: None,
                prefix: None,
                suffix: None,
                exact_suffix: None,
            },
            TagConversionRule {
                namespace: "parody".into(),
                pattern: r"^parody:(.+)$".into(),
                replacement: "series:$1".into(),
                exclude: false,
                language: None,
                quote_spaces: true,
                escape_chars: None,
                prefix: None,
                suffix: None,
                exact_suffix: None,
            },
            TagConversionRule {
                namespace: "female".into(),
                pattern: r"^female:(.+)$".into(),
                replacement: "tag:$1".into(),
                exclude: false,
                language: None,
                quote_spaces: true,
                escape_chars: None,
                prefix: None,
                suffix: None,
                exact_suffix: None,
            },
        ],
        fallback_policy: FallbackPolicy::KeepOriginal,
        operators: TagOperatorSupport {
            and: true,
            or: true,
            exclude: true,
            exact: false,
            include_namespace: true,
            quote_spaces: true,
            and_prefix: None,
            or_prefix: Some("~".into()),
            exclude_prefix: "-".into(),
            max_branches: 4,
            max_terms_per_concept: 4,
        },
        language_preferences: HashMap::new(),
        concurrency: None,
    };
    let mut det_caps = SearchCapabilities::default();
    det_caps.tag_search = Some(detailed_ts);

    let det_plan = plan_query(&utd, "custom", &det_caps, "parody:海賊王 -female:巨乳 ~artist:朝凪", "auto").unwrap();
    assert_eq!(det_plan.mode, TagSearchType::Detailed);
    assert_eq!(det_plan.branches.len(), 1);
    let q = &det_plan.branches[0].native_query;
    assert!(q.contains(r#"series:"one piece""#), "got {q}");
    assert!(q.contains(r#"-tag:"big breasts""#), "got {q}");
    assert!(q.contains("~author:asanagi"), "got {q}");

    // --- Test 5: `detailed` invalid regex fails validation & uncovered namespace is explicitly reported ---
    let bad_detailed = TagSearchCapabilities {
        search_type: TagSearchType::Detailed,
        source: Some("eh".into()),
        rules: vec![TagConversionRule {
            namespace: "female".into(),
            pattern: r"^female:([unclosed".into(),
            replacement: "tag:$1".into(),
            exclude: false,
            language: None,
            quote_spaces: true,
            escape_chars: None,
            prefix: None,
            suffix: None,
            exact_suffix: None,
        }],
        fallback_policy: FallbackPolicy::KeepOriginal,
        operators: TagOperatorSupport::default(),
        language_preferences: HashMap::new(),
        concurrency: None,
    };
    assert!(bad_detailed.validate_and_compile().is_err());

    let uncovered_plan = plan_query(&utd, "custom", &det_caps, "reclass:杂项", "auto").unwrap();
    assert!(
        uncovered_plan
            .limitations
            .iter()
            .any(|m| m.contains("reclass")),
        "expected uncovered namespace warning, got {:?}",
        uncovered_plan.limitations
    );

    // --- Test 6 & 8: `fuzzy` multi-term extraction, priority, deduplication, AND/Exclude preservation ---
    let mut jm_caps = SearchCapabilities::default();
    jm_caps.syntax_mode = "jm".into();
    jm_caps.tag_search = Some(TagSearchCapabilities::fuzzy());

    // `big breasts` prioritizes bound JM terms (`巨乳` reviewed, `大奶` translation) first,
    // deduplicates `zh-CN` (`巨乳`), and does NOT pollute Chinese JM search with English fallback
    // when bound native terms already exist.
    let jm_single = plan_query(&utd, "jm", &jm_caps, r#"female:"big breasts$""#, "auto").unwrap();
    assert_eq!(jm_single.mode, TagSearchType::Fuzzy);
    let jm_qs: Vec<&str> = jm_single.branches.iter().map(|b| b.native_query.as_str()).collect();
    assert_eq!(jm_qs, vec!["巨乳", "大奶"]);

    // Artist prioritizes Japanese name (`朝凪`), parody uses Simplified + Traditional (`海贼王`, `海賊王`).
    // Combining `海贼王 artist:asanagi -眼镜` preserves AND (`+`) and Exclude (`-`) across every branch
    // while capping Cartesian combinations at `max_branches` (4).
    let jm_and = plan_query(&utd, "jm", &jm_caps, "parody:海贼王 artist:asanagi -other:眼镜", "auto").unwrap();
    assert!(jm_and.branches.len() >= 2 && jm_and.branches.len() <= 4);
    // Highest-priority branch uses Japanese artist name (`朝凪`) + Simplified parody (`海贼王`) + Exclude (`-眼镜`)
    assert!(jm_and.branches[0].native_query.contains("+朝凪"), "got {}", jm_and.branches[0].native_query);
    assert!(jm_and.branches.iter().any(|b| b.native_query.contains("+海贼王")));
    assert!(jm_and.branches.iter().any(|b| b.native_query.contains("+海賊王")));
    for b in &jm_and.branches {
        assert!(
            b.native_query.contains("+朝凪") || b.native_query.contains("+asanagi"),
            "got {}",
            b.native_query
        );
        assert!(b.native_query.contains("-眼镜"), "got {}", b.native_query);
    }

    // --- Test 14: Legacy plugin without `tagSearch` keeps running cleanly via compatibility mode ---
    let mut legacy_caps = SearchCapabilities::default();
    legacy_caps.syntax_mode = "jm".into();
    legacy_caps.tag_search = None;
    let legacy_plan = plan_query(&utd, "legacy_jm", &legacy_caps, "巨乳", "auto").unwrap();
    assert!(legacy_plan.legacy_compat);
    assert_eq!(legacy_plan.mode, TagSearchType::Specified);
    assert!(legacy_plan.resolved_tags.is_empty());
    assert_eq!(legacy_plan.branches[0].native_query, "巨乳");
}

// ============================================================================
// Tests 9, 10, 12, 13: Concurrent scheduler (>=1s stagger, max concurrency, cancel,
// 429 Retry-After, 403 abort, multi-branch dedup & pagination, WRRF single-provider fairness)
// ============================================================================
#[tokio::test]
async fn scheduler_enforces_1s_stagger_concurrency_cap_dedup_cancel_429_403_and_wrrf() {
    let scheduler = SearchScheduler::new();

    // --- Test 9 & 10a: First task starts immediately, subsequent tasks >= 1s apart, max concurrency <= 3 ---
    let start = Instant::now();
    let launch_times = Arc::new(std::sync::Mutex::new(Vec::<Duration>::new()));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));

    let branches: Vec<SearchBranch> = ["t1", "t2", "t3"]
        .into_iter()
        .enumerate()
        .map(|(i, q)| SearchBranch {
            branch_id: format!("b{i}"),
            native_query: q.into(),
            cursor: SearchBranchCursor {
                branch_id: format!("b{i}"),
                next: None,
                exhausted: false,
            },
            matched_terms: vec![q.into()],
            evidence: vec![EvidenceKind::Translation],
        })
        .collect();

    let lt = launch_times.clone();
    let act = active.clone();
    let pk = peak.clone();
    let fused = scheduler
        .execute_branches(
            "mock_jm",
            branches,
            None,
            SchedulerConfig {
                max_concurrency: 2,
                min_interval: Duration::from_secs(1),
                timeout: Duration::from_secs(10),
                cache_ttl: Duration::ZERO,
                max_retries_429: 1,
            },
            None,
            move |q, _cur| {
                let lt = lt.clone();
                let act = act.clone();
                let pk = pk.clone();
                async move {
                    lt.lock().unwrap().push(start.elapsed());
                    let cur = act.fetch_add(1, Ordering::SeqCst) + 1;
                    pk.fetch_max(cur, Ordering::SeqCst);
                    // Simulate slow upstream (1.3s) so task 2 launches BEFORE task 1 completes!
                    tokio::time::sleep(Duration::from_millis(1300)).await;
                    act.fetch_sub(1, Ordering::SeqCst);
                    // Return overlapping gallery `gid=100` across branches + unique gallery per branch
                    let mut res = SearchResult::from_legacy_value(
                        "mock_jm",
                        json!({
                            "galleries": [
                                { "gid": "100", "token": "100", "title": "Shared Hit Story" },
                                { "gid": format!("20{q}"), "token": format!("20{q}"), "title": format!("Unique {q}") }
                            ],
                            "next": "2"
                        }),
                    );
                    res.cursor = SearchCursor {
                        next: Some("2".into()),
                        prev: None,
                        page: None,
                    };
                    Ok(res)
                }
            },
        )
        .await
        .unwrap();

    let times = launch_times.lock().unwrap().clone();
    assert_eq!(times.len(), 3);
    // First task launches immediately (< 250ms)
    assert!(times[0] < Duration::from_millis(250), "t0={:?}", times[0]);
    // Second task launches >= 900ms after first AND while first (1300ms) is still running!
    assert!(times[1] >= Duration::from_millis(900), "t1={:?}", times[1]);
    // Third task launches >= 1850ms after first
    assert!(times[2] >= Duration::from_millis(1850), "t2={:?}", times[2]);
    // Max concurrency respected (<= 2)
    assert!(peak.load(Ordering::SeqCst) <= 2);

    // --- Test 12: Intra-provider deduplication merges matchedTerms & emits MultiBranchCursor ---
    assert_eq!(fused.result.galleries.len(), 4); // 1 shared + 3 unique = 4 (not 6!)
    let shared = fused
        .result
        .galleries
        .iter()
        .find(|g| g.gid == "100")
        .unwrap();
    let matched = shared.extra["matchedTerms"].as_array().unwrap();
    assert_eq!(matched.len(), 3);
    let encoded_cursor = fused.result.cursor.next.as_deref().unwrap();
    let decoded = MultiBranchCursor::decode(encoded_cursor).unwrap();
    assert_eq!(decoded.branches.len(), 3);
    assert_eq!(decoded.branches["b0"].next.as_deref(), Some("2"));

    // --- Test 13: WRRF treats multi-branch fused JM as ONE provider (weight not inflated) ---
    let eh_batch = vec![GallerySummary::from_legacy_value(
        "eh",
        0,
        json!({ "gid": "900", "token": "abc", "title": "Top EH Gallery" }),
    )];
    let ranked = fuse_weighted_rrf(
        &[
            ("eh".into(), 2.0, eh_batch),
            ("mock_jm".into(), 1.0, fused.result.galleries.clone()),
        ],
        WrrfConfig::default(),
    );
    assert_eq!(ranked[0].gallery.provider_id, "eh");

    // --- Test 10b: HTTP 403 immediately aborts remaining sibling tasks ---
    let calls_403 = Arc::new(AtomicUsize::new(0));
    let branches_403: Vec<SearchBranch> = ["a", "b", "c"]
        .into_iter()
        .enumerate()
        .map(|(i, q)| SearchBranch {
            branch_id: format!("f{i}"),
            native_query: q.into(),
            cursor: SearchBranchCursor {
                branch_id: format!("f{i}"),
                next: None,
                exhausted: false,
            },
            matched_terms: vec![q.into()],
            evidence: vec![],
        })
        .collect();
    let c403 = calls_403.clone();
    let res_403 = scheduler
        .execute_branches(
            "mock_403",
            branches_403,
            None,
            SchedulerConfig {
                max_concurrency: 3,
                min_interval: Duration::from_secs(1),
                timeout: Duration::from_secs(5),
                cache_ttl: Duration::ZERO,
                max_retries_429: 0,
            },
            None,
            move |_q, _cur| {
                let c403 = c403.clone();
                async move {
                    c403.fetch_add(1, Ordering::SeqCst);
                    Err(BranchFetchError::Forbidden {
                        message: "HTTP 403".into(),
                    })
                }
            },
        )
        .await;
    assert!(res_403.is_err());
    assert_eq!(calls_403.load(Ordering::SeqCst), 1);

    // --- Test 10c: External cancellation aborts queued tasks immediately ---
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let cancel_calls = Arc::new(AtomicUsize::new(0));
    let cc = cancel_calls.clone();
    let branches_cancel: Vec<SearchBranch> = ["x", "y"]
        .into_iter()
        .enumerate()
        .map(|(i, q)| SearchBranch {
            branch_id: format!("c{i}"),
            native_query: q.into(),
            cursor: SearchBranchCursor {
                branch_id: format!("c{i}"),
                next: None,
                exhausted: false,
            },
            matched_terms: vec![q.into()],
            evidence: vec![],
        })
        .collect();
    let cancel_task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = cancel_tx.send(true);
    });
    let _ = scheduler
        .execute_branches(
            "mock_cancel",
            branches_cancel,
            None,
            SchedulerConfig {
                max_concurrency: 3,
                min_interval: Duration::from_secs(1),
                timeout: Duration::from_secs(5),
                cache_ttl: Duration::ZERO,
                max_retries_429: 0,
            },
            Some(cancel_rx),
            move |_q, _cur| {
                let cc = cc.clone();
                async move {
                    cc.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    Ok(SearchResult::from_legacy_value("mock_cancel", json!({"galleries": []})))
                }
            },
        )
        .await;
    let _ = cancel_task.await;
    assert_eq!(cancel_calls.load(Ordering::SeqCst), 1);

    // --- Test 10d: HTTP 429 respects Retry-After backoff and retries successfully ---
    let attempts_429 = Arc::new(AtomicUsize::new(0));
    let a429 = attempts_429.clone();
    let t_429 = Instant::now();
    let res_429 = scheduler
        .execute_branches(
            "mock_429",
            vec![SearchBranch {
                branch_id: "r0".into(),
                native_query: "rate_limited".into(),
                cursor: SearchBranchCursor {
                    branch_id: "r0".into(),
                    next: None,
                    exhausted: false,
                },
                matched_terms: vec!["rate_limited".into()],
                evidence: vec![],
            }],
            None,
            SchedulerConfig {
                max_concurrency: 2,
                min_interval: Duration::from_secs(1),
                timeout: Duration::from_secs(10),
                cache_ttl: Duration::ZERO,
                max_retries_429: 2,
            },
            None,
            move |_q, _cur| {
                let a429 = a429.clone();
                async move {
                    let n = a429.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        Err(BranchFetchError::RateLimited {
                            retry_after_secs: 1,
                            message: "HTTP 429 Too Many Requests".into(),
                        })
                    } else {
                        Ok(SearchResult::from_legacy_value(
                            "mock_429",
                            json!({
                                "galleries": [
                                    { "gid": "429", "token": "429", "title": "Recovered After 429" }
                                ]
                            }),
                        ))
                    }
                }
            },
        )
        .await
        .unwrap();
    assert_eq!(attempts_429.load(Ordering::SeqCst), 2);
    assert!(t_429.elapsed() >= Duration::from_millis(900));
    assert_eq!(res_429.result.galleries.len(), 1);
    assert_eq!(res_429.result.galleries[0].gid, "429");

    // --- Test 10e: Singleflight coalesces concurrent identical queries into 1 upstream call ---
    let sf_calls = Arc::new(AtomicUsize::new(0));
    let sf_sched = Arc::new(SearchScheduler::new());
    let make_sf_branch = || {
        vec![SearchBranch {
            branch_id: "sf0".into(),
            native_query: "same_term".into(),
            cursor: SearchBranchCursor {
                branch_id: "sf0".into(),
                next: None,
                exhausted: false,
            },
            matched_terms: vec!["same_term".into()],
            evidence: vec![],
        }]
    };
    let cfg_sf = SchedulerConfig {
        max_concurrency: 3,
        min_interval: Duration::from_millis(10),
        timeout: Duration::from_secs(5),
        cache_ttl: Duration::from_secs(30),
        max_retries_429: 0,
    };
    let f1 = {
        let s = sf_sched.clone();
        let c = sf_calls.clone();
        let cfg = cfg_sf.clone();
        tokio::spawn(async move {
            s.execute_branches("mock_sf", make_sf_branch(), None, cfg, None, move |_q, _| {
                let c = c.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    Ok(SearchResult::from_legacy_value(
                        "mock_sf",
                        json!({ "galleries": [{ "gid": "777", "token": "777", "title": "Coalesced" }] }),
                    ))
                }
            })
            .await
            .unwrap()
        })
    };
    let f2 = {
        let s = sf_sched.clone();
        let c = sf_calls.clone();
        let cfg = cfg_sf.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            s.execute_branches("mock_sf", make_sf_branch(), None, cfg, None, move |_q, _| {
                let c = c.clone();
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    Ok(SearchResult::from_legacy_value(
                        "mock_sf",
                        json!({ "galleries": [{ "gid": "777", "token": "777", "title": "Coalesced" }] }),
                    ))
                }
            })
            .await
            .unwrap()
        })
    };
    let (r1, r2) = tokio::join!(f1, f2);
    assert_eq!(r1.unwrap().result.galleries[0].gid, "777");
    assert_eq!(r2.unwrap().result.galleries[0].gid, "777");
    assert_eq!(sf_calls.load(Ordering::SeqCst), 1);
}

// ============================================================================
// Test 11: Real jcon.dll ABI v2 multi-threaded thread-safety & context isolation
// ============================================================================
#[test]
fn loads_standard_ehp_native_plugin_dll_end_to_end() {
    let dll = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("plugin")
        .join("jm")
        .join("bin")
        .join("windows-x64")
        .join("jcon.dll");
    if !dll.is_file() {
        return;
    }
    let lib = NativeLibrary::load("jcon", &dll).expect("load jcon.dll via standard ABI");
    assert_eq!(lib.name(), "jcon");
    assert_eq!(lib.abi_version(), 1);
    assert_eq!(lib.invoke("abiVersion", "{}").unwrap(), "2");
    let ep = lib.invoke("endpoint", r#"{"kind":3}"#).unwrap();
    assert_eq!(ep, r#""/week/filter""#);
    let scr = lib
        .invoke(
            "scrambleNum",
            r#"{"photoId":250000,"filename":"00001.webp","scrambleId":220980}"#,
        )
        .unwrap();
    assert_eq!(scr, "10");
    assert!(lib.invoke("unknownOp", "{}").is_err());
}

#[test]
fn jcon_dll_v2_is_thread_safe_and_isolates_concurrent_request_contexts() {
    let dll_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("plugin")
        .join("jm")
        .join("bin")
        .join("windows-x64")
        .join("jcon.dll");
    let lib = Arc::new(NativeLibrary::load("jcon", &dll_path).expect("load jcon.dll"));
    assert_eq!(lib.invoke("abiVersion", "{}").unwrap(), "2");

    let mut handles = Vec::new();
    for tid in 0..16u64 {
        let lib = lib.clone();
        handles.push(std::thread::spawn(move || {
            let call = |op: &str, args: &serde_json::Value| {
                let raw = lib.invoke(op, &args.to_string()).unwrap();
                serde_json::from_str::<serde_json::Value>(&raw)
            };
            for iter in 0..100u64 {
                let ts = 1_705_486_000 + tid * 1000 + iter;
                let ver = format!("2.{}.{}", tid, iter % 10);
                let headers = call(
                        "buildHeadersVer",
                        &json!({ "ts": ts, "version": ver, "useContentSecret": iter % 2 == 0 }),
                    )
                    .unwrap();
                let expected_param = format!("{ts},{ver}");
                assert_eq!(headers["tokenparam"].as_str(), Some(expected_param.as_str()));
                assert_eq!(headers["token"].as_str().unwrap().len(), 32);

                let photo_id = 300_000 + tid * 100 + iter;
                let filename = format!("{:05}.webp", iter + 1);
                let path = call("mediaPath", &json!({ "kind": 2, "id": photo_id, "name": filename }))
                    .unwrap();
                assert_eq!(
                    path.as_str().unwrap(),
                    format!("/media/photos/{photo_id}/{filename}")
                );

                let segs = call(
                        "scrambleNum",
                        &json!({ "photoId": photo_id, "filename": filename, "scrambleId": 220980 }),
                    )
                    .unwrap()
                    .as_u64()
                    .unwrap();
                assert!((2..=20).contains(&segs) && segs % 2 == 0);
            }
        }));
    }
    for h in handles {
        h.join().expect("thread panicked");
    }
}

// ============================================================================
// Test 15: JM Fuzzy Full Cartesian Product (never cramming same-concept synonyms,
// emoji stripping, no literal quotes, untranslated fallback)
// ============================================================================
#[test]
fn jm_fuzzy_cartesian_expands_all_tag_variants_without_cramming_or_emoji() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = dir.path().join("utd.sqlite");
    build_fixture_utd_sqlite(&db_path, "v1");

    // Add real-world multi-JM-tag mappings including emoji (`眼镜👓`) & untranslated concept
    {
        let conn = Connection::open(&db_path).unwrap();
        // `female:glasses` -> 3 JM terms (`眼鏡`, `眼镜`, `眼镜👓`) -> cleans/dedups to `["眼鏡", "眼镜"]`
        conn.execute(
            "INSERT INTO concept VALUES('female:glasses','female','glasses','眼镜','眼鏡')",
            [],
        )
        .unwrap();
        for (t, src, orig) in [
            ("glasses", "ehtag", "glasses"),
            ("眼镜", "zh-Hans", "眼镜"),
            ("眼鏡", "zh-Hant", "眼鏡"),
        ] {
            conn.execute(
                "INSERT INTO alias VALUES(?1,?2,'female:glasses',?3,?4)",
                rusqlite::params![norm(t), fold(t), src, orig],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO native VALUES('eh','female','glasses','female:glasses','source')",
            [],
        )
        .unwrap();
        for (jm_name, kind) in [
            ("眼鏡", "reviewed"),
            ("眼镜", "translation"),
            ("眼镜👓", "projected"),
        ] {
            conn.execute(
                "INSERT INTO native VALUES('jm','tag',?1,'female:glasses',?2)",
                rusqlite::params![jm_name, kind],
            )
            .unwrap();
        }

        // `female:unmapped special` -> no JM term and no zh-CN -> falls back to `+unmapped special` (unquoted!)
        conn.execute(
            "INSERT INTO concept VALUES('female:unmapped special','female','unmapped special',NULL,NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO alias VALUES(?1,?2,'female:unmapped special','ehtag','unmapped special')",
            rusqlite::params![norm("unmapped special"), fold("unmapped special")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO native VALUES('eh','female','unmapped special','female:unmapped special','source')",
            [],
        )
        .unwrap();

        // `female:knee high` -> uncovered by JM, zh-CN translation has emoji + punctuation + tab
        conn.execute(
            "INSERT INTO concept VALUES('female:knee high','female','knee high','黑丝（过膝）\t🖤！/长筒',NULL)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO alias VALUES(?1,?2,'female:knee high','ehtag','knee high')",
            rusqlite::params![norm("knee high"), fold("knee high")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO native VALUES('eh','female','knee high','female:knee high','source')",
            [],
        )
        .unwrap();
    }

    let utd = UtdService::open_dir(dir.path().to_path_buf());
    let mut jm_caps = SearchCapabilities::default();
    jm_caps.syntax_mode = "jm".into();
    let mut jm_ts = TagSearchCapabilities::fuzzy();
    jm_ts.operators.max_branches = 12;
    jm_ts.operators.max_terms_per_concept = 4;
    jm_caps.tag_search = Some(jm_ts);

    // 1. Single EH tag with multiple JM tags -> 2 separate branches (emoji stripped & deduped, never crammed!)
    let single = plan_query(&utd, "jm", &jm_caps, "female:glasses", "eh").unwrap();
    let single_qs: Vec<&str> = single.branches.iter().map(|b| b.native_query.as_str()).collect();
    assert_eq!(single_qs, vec!["眼鏡", "眼镜"]);
    for q in &single_qs {
        assert!(!q.contains('👓'), "emoji must be stripped: {q}");
        assert!(!(q.contains("眼鏡") && q.contains("眼镜")), "must never cram same-concept synonyms: {q}");
    }

    // 2. Two multi-JM-tag concepts -> full 2 x 2 = 4 Cartesian product!
    let pair = plan_query(&utd, "jm", &jm_caps, "parody:\"one piece\" female:glasses", "eh").unwrap();
    let pair_qs: std::collections::HashSet<&str> =
        pair.branches.iter().map(|b| b.native_query.as_str()).collect();
    let expected_pair: std::collections::HashSet<&str> = [
        "+海贼王 +眼鏡",
        "+海贼王 +眼镜",
        "+海賊王 +眼鏡",
        "+海賊王 +眼镜",
    ]
    .into_iter()
    .collect();
    assert_eq!(pair_qs, expected_pair, "expected exact 2x2 Cartesian product");
    for q in &pair_qs {
        assert!(!(q.contains("海贼王") && q.contains("海賊王")), "crammed parody synonyms: {q}");
        assert!(!(q.contains("眼鏡") && q.contains("眼镜")), "crammed glasses synonyms: {q}");
    }

    // 3. Three multi-JM-tag concepts -> full 2 x 2 x 2 = 8 Cartesian product (within maxBranches=12)!
    let triple = plan_query(
        &utd,
        "jm",
        &jm_caps,
        "parody:\"one piece\" female:glasses female:\"big breasts\"",
        "eh",
    )
    .unwrap();
    let triple_qs: std::collections::HashSet<&str> =
        triple.branches.iter().map(|b| b.native_query.as_str()).collect();
    assert_eq!(triple_qs.len(), 8, "expected full 2x2x2=8 Cartesian branches, got {:?}", triple_qs);
    for p in ["海贼王", "海賊王"] {
        for g in ["眼鏡", "眼镜"] {
            for b in ["巨乳", "大奶"] {
                let combo = format!("+{p} +{g} +{b}");
                assert!(
                    triple_qs.contains(combo.as_str()),
                    "missing Cartesian combination {combo} in {:?}",
                    triple_qs
                );
            }
        }
    }

    // 4. Uncovered concepts strip emoji, punctuation & tabs and format as `+<TRANSLATION>` on JM
    let fallback = plan_query(&utd, "jm", &jm_caps, "female:\"unmapped special\"", "eh").unwrap();
    let fb_qs: Vec<&str> = fallback.branches.iter().map(|b| b.native_query.as_str()).collect();
    assert_eq!(fb_qs, vec!["+unmapped special"]);

    let uncovered_tr = plan_query(&utd, "jm", &jm_caps, "female:\"knee high\"", "eh").unwrap();
    let tr_qs: Vec<&str> = uncovered_tr.branches.iter().map(|b| b.native_query.as_str()).collect();
    assert_eq!(tr_qs, vec!["+黑丝过膝长筒"]);

    let combined_uncovered = plan_query(&utd, "jm", &jm_caps, "female:glasses female:\"knee high\"", "eh").unwrap();
    let comb_qs: std::collections::HashSet<&str> = combined_uncovered
        .branches
        .iter()
        .map(|b| b.native_query.as_str())
        .collect();
    assert_eq!(
        comb_qs,
        ["+眼鏡 +黑丝过膝长筒", "+眼镜 +黑丝过膝长筒"]
            .into_iter()
            .collect()
    );
}

// ============================================================================
// Test 16: End-to-End Unified Search with Mock JM Fuzzy Provider
// (Cartesian branch dispatch, dedup, preview+grouped tag enrichment -> confirmed,
// and soft-deadline partial fusion instead of 504 failure)
// ============================================================================
#[tokio::test]
async fn jm_fuzzy_unified_search_dispatches_cartesian_branches_dedups_enriches_and_handles_soft_deadline() {
    use eh_web::models::{
        Gallery, HealthStatus, Page, ProviderHealth, ProviderMetadata, ProviderNavLabels,
        ProviderTheme, SearchQuery,
    };
    use eh_web::providers::capabilities::{ProviderCapabilities, TagConcurrencyConfig};
    use eh_web::providers::traits::{Provider, ProviderContext};
    use serde_json::{Map, Value};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    struct MockJmProvider {
        received_queries: Arc<Mutex<Vec<String>>>,
        slow_branch_query: Arc<Mutex<Option<String>>>,
    }

    impl Provider for MockJmProvider {
        fn id(&self) -> &'static str {
            "jm"
        }
        fn metadata(&self) -> ProviderMetadata {
            ProviderMetadata {
                id: "jm".into(),
                short_name: "JM".into(),
                name: "Mock JM".into(),
                icon: "app.ico".into(),
                favicon: "app.ico".into(),
                version: "2.0.0pre5".into(),
                homepage: "https://mock.jm".into(),
                theme: ProviderTheme {
                    default_theme: "modern-dark".into(),
                    accent_color: "#f59e0b".into(),
                    surface_tint: None,
                    classic_theme: None,
                },
                nav: ProviderNavLabels {
                    home: "首页".into(),
                    popular: "热门".into(),
                    watched: "订阅".into(),
                    favorites: "收藏".into(),
                    watched_href: "#/list?type=watched".into(),
                },
                search_bucket: "jm".into(),
                search_placeholder: "mock jm".into(),
            }
        }
        fn capabilities(&self) -> ProviderCapabilities {
            let mut ts = TagSearchCapabilities::fuzzy();
            ts.operators.max_branches = 12;
            ts.operators.max_terms_per_concept = 4;
            ts.concurrency = Some(TagConcurrencyConfig {
                max_concurrency: 3,
                min_interval_ms: 40,
                timeout_ms: 10_000,
            });
            let mut sc = SearchCapabilities::default();
            sc.syntax_mode = "jm".into();
            sc.tag_search = Some(ts);
            let mut caps = ProviderCapabilities { search: sc, ..Default::default() };
            caps.community.popularity = Some(serde_json::from_value(json!({
                "field":"likes", "preview":true, "label":"Likes", "minimum":200, "relaxed":[100,0]
            })).unwrap());
            caps
        }
        fn health<'a>(
            &'a self,
            _ctx: &'a ProviderContext,
        ) -> Pin<Box<dyn Future<Output = ProviderHealth> + Send + 'a>> {
            Box::pin(async {
                ProviderHealth {
                    provider_id: "jm".into(),
                    status: HealthStatus::Healthy,
                    ok: true,
                    authenticated: Some(true),
                    latency_ms: Some(5),
                    message: "ok".into(),
                    error: None,
                    details: Map::new(),
                }
            })
        }
        fn valid_gallery(&self, gid: &str, _token: &str) -> bool {
            !gid.is_empty()
        }
        fn search<'a>(
            &'a self,
            ctx: &'a ProviderContext,
            query: &'a SearchQuery,
        ) -> Pin<Box<dyn Future<Output = std::result::Result<SearchResult, eh_web::Error>> + Send + 'a>>
        {
            // Like a plugin, the mock receives ONE original query. It owns its
            // native expansion and branch timeout; the host only merges cards.
            let plan = plan_query(&ctx.app.utd, self.id(), &self.capabilities().search, &query.text, "auto");
            let rec = self.received_queries.clone();
            let slow = self.slow_branch_query.clone();
            Box::pin(async move {
                let branches = plan?.branches;
                let slow = slow.lock().unwrap().clone();
                let mut galleries = Vec::new();
                let mk = |gid: &str, title: &str, rank: usize| GallerySummary {
                    provider_id: "jm".into(),
                    gid: gid.into(),
                    token: gid.into(),
                    title: title.into(),
                    title_jpn: None,
                    thumb: Some(format!("https://mock.jm/{gid}.jpg")),
                    category: Some("同人".into()),
                    language: None,
                    uploader: Some("author".into()),
                    pages: Some(24),
                    rating: Some(4.5),
                    favorites: Some(120),
                    posted: None,
                    native_rank: rank,
                    extra: Map::new(), // JM search cards provide neither likes nor tags.
                };
                for branch in branches {
                    let q = branch.native_query;
                    rec.lock().unwrap().push(q.clone());
                    if slow.as_deref() == Some(&q) && tokio::time::timeout(
                        Duration::from_millis(50), tokio::time::sleep(Duration::from_secs(10)),
                    ).await.is_err() {
                        continue;
                    }
                    let gid = match q.as_str() {
                        "+海贼王 +眼鏡" => "90011",
                        "+海贼王 +眼镜" => "90012",
                        "+海賊王 +眼鏡" => "90013",
                        "+海賊王 +眼镜" => "90014",
                        _ => "90099",
                    };
                    galleries.push(mk("90001", "Shared Work Across All JM Branches", 0));
                    galleries.push(mk(gid, &format!("Branch Work {gid}"), 1));
                }
                Ok(SearchResult {
                    provider_id: "jm".into(),
                    total: Some(galleries.len() as u64),
                    galleries,
                    cursor: SearchCursor::default(),
                    notice: None,
                    extra: Map::new(),
                })
            })
        }
        fn preview<'a>(
            &'a self,
            _ctx: &'a ProviderContext,
            gid: &'a str,
            _query: &'a eh_web::Query,
        ) -> Pin<Box<dyn Future<Output = std::result::Result<GallerySummary, eh_web::Error>> + Send + 'a>>
        {
            let gid = gid.to_owned();
            Box::pin(async move {
                let mut extra = Map::new();
                extra.insert("likes".into(), json!(220));
                // Alternate between flat string tags (preview style) and grouped tag objects (gallery style)
                if gid == "90011" || gid == "90013" {
                    extra.insert(
                        "tags".into(),
                        json!([
                            { "namespace": "parody", "tags": [{ "name": "海賊王", "ns": "parody" }] },
                            { "namespace": "tag", "tags": [{ "name": "眼鏡", "ns": "tag" }] }
                        ]),
                    );
                } else {
                    extra.insert("tags".into(), json!(["parody:海贼王", "tag:眼镜"]));
                }
                Ok(GallerySummary {
                    provider_id: "jm".into(),
                    gid: gid.clone(),
                    token: gid,
                    title: "Enriched JM Album".into(),
                    title_jpn: None,
                    thumb: None,
                    category: Some("同人".into()),
                    language: None,
                    uploader: Some("author".into()),
                    pages: Some(24),
                    rating: Some(4.5),
                    favorites: Some(120),
                    posted: None,
                    native_rank: 0,
                    extra,
                })
            })
        }
        fn gallery<'a>(
            &'a self,
            _ctx: &'a ProviderContext,
            gid: &'a str,
            token: &'a str,
            _page: u64,
        ) -> Pin<Box<dyn Future<Output = std::result::Result<Gallery, eh_web::Error>> + Send + 'a>>
        {
            let gid = gid.to_owned();
            let token = token.to_owned();
            Box::pin(async move {
                Ok(Gallery::from_legacy_value(
                    "jm",
                    &gid,
                    &token,
                    json!({ "gid": gid, "token": token, "title": "Mock JM", "pages": 24, "tags": [] }),
                ))
            })
        }
        fn page<'a>(
            &'a self,
            _ctx: &'a ProviderContext,
            _gid: &'a str,
            _ptoken: &'a str,
            _page_num: &'a str,
            _query: &'a eh_web::Query,
        ) -> Pin<Box<dyn Future<Output = std::result::Result<Page, eh_web::Error>> + Send + 'a>> {
            Box::pin(async {
                Ok(Page {
                    provider_id: "jm".into(),
                    src: String::new(),
                    raw_url: None,
                    referer: None,
                    reload_token: None,
                    descramble_segments: 0,
                    data: json!({}),
                })
            })
        }
    }

    let data_dir = tempfile::tempdir().unwrap();
    let plugin_dir = tempfile::tempdir().unwrap();
    let db_path = data_dir.path().join("utd.sqlite");
    build_fixture_utd_sqlite(&db_path, "v1");
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute(
            "INSERT INTO concept VALUES('female:glasses','female','glasses','眼镜','眼鏡')",
            [],
        )
        .unwrap();
        for (t, src, orig) in [
            ("glasses", "ehtag", "glasses"),
            ("眼镜", "zh-Hans", "眼镜"),
            ("眼鏡", "zh-Hant", "眼鏡"),
        ] {
            conn.execute(
                "INSERT INTO alias VALUES(?1,?2,'female:glasses',?3,?4)",
                rusqlite::params![norm(t), fold(t), src, orig],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO native VALUES('eh','female','glasses','female:glasses','source')",
            [],
        )
        .unwrap();
        for (jm_name, kind) in [("眼鏡", "reviewed"), ("眼镜", "translation")] {
            conn.execute(
                "INSERT INTO native VALUES('jm','tag',?1,'female:glasses',?2)",
                rusqlite::params![jm_name, kind],
            )
            .unwrap();
        }
    }

    let received = Arc::new(Mutex::new(Vec::new()));
    let slow_q = Arc::new(Mutex::new(None));
    let mock_jm = MockJmProvider {
        received_queries: received.clone(),
        slow_branch_query: slow_q.clone(),
    };

    let (tx_addr, rx_addr) = tokio::sync::oneshot::channel();
    let (tx_ctrl, rx_ctrl) = tokio::sync::oneshot::channel();
    let (tx_stop, rx_stop) = tokio::sync::oneshot::channel();
    let d_clone = data_dir.path().to_path_buf();
    let p_clone = plugin_dir.path().to_path_buf();
    let server = tokio::spawn(async move {
        let _ = eh_web::serve_with_control(
            d_clone,
            p_clone,
            "127.0.0.1",
            0,
            move |addr, ctrl| {
                let _ = tx_addr.send(addr);
                let _ = tx_ctrl.send(ctrl);
            },
            async move {
                let _ = rx_stop.await;
            },
        )
        .await;
    });
    let addr = rx_addr.await.unwrap();
    let ctrl = rx_ctrl.await.unwrap();
    ctrl.register_test_provider(mock_jm);
    let base = format!("http://{addr}");

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let setup = client
        .post(format!("{base}/api/session/setup"))
        .json(&json!({ "password": "123456" }))
        .send()
        .await
        .unwrap();
    assert_eq!(setup.status(), 200);
    let cookie: String = setup
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| s.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");

    // 1. Streaming unified search (`POST /api/search/sessions`) dispatches all 4 Cartesian branches,
    //    deduplicates `90001`, enriches via `preview` (both flat & grouped tags), and admits to `confirmed`!
    // This mock has no HTTP cover endpoint. Isolate query expansion and tag enrichment.
    let settings = client.post(format!("{base}/api/search/settings"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({"admission":{"color":false}}))
        .send().await.unwrap();
    assert!(settings.status().is_success());

    let start: Value = client
        .post(format!("{base}/api/search/sessions"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({
            "query": "parody:\"one piece\" female:glasses",
            "providers": ["jm"],
            "timeoutMs": 10000
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let sid = start["sessionId"].as_str().unwrap();
    let mut snap = start.clone();
    for _ in 0..40 {
        if snap["status"].as_str() == Some("completed") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        snap = client
            .get(format!("{base}/api/search/sessions/{sid}/snapshot"))
            .header(reqwest::header::COOKIE, &cookie)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    }
    assert_eq!(snap["status"].as_str(), Some("completed"));
    let dispatched: std::collections::HashSet<String> =
        received.lock().unwrap().iter().cloned().collect();
    let expected: std::collections::HashSet<String> = [
        "+海贼王 +眼鏡",
        "+海贼王 +眼镜",
        "+海賊王 +眼鏡",
        "+海賊王 +眼镜",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    assert_eq!(dispatched, expected, "must dispatch all 4 Cartesian branches separately");

    let confirmed = snap["confirmed"].as_array().unwrap();
    assert_eq!(
        confirmed.len(),
        5,
        "expected all 5 unique works (90001 deduped + 90011..90014) confirmed after enrichment, got {}",
        confirmed.len()
    );
    for work in confirmed {
        assert_eq!(work["cluster"]["representative"]["likes"], 220);
        assert_eq!(work["score"]["qualityKnown"], true);
        assert_eq!(work["score"]["popularityKnown"], true);
    }
    let unique_gids: std::collections::HashSet<&str> = confirmed
        .iter()
        .filter_map(|w| w["cluster"]["representative"]["gid"].as_str())
        .collect();
    assert_eq!(unique_gids.len(), 5, "zero duplicate gids allowed");

    // 2. Soft-deadline partial fusion: 1 straggler branch sleeps 10s, 3 branches finish fast ->
    //    The provider times out that branch and returns the other three to FSS.
    received.lock().unwrap().clear();
    *slow_q.lock().unwrap() = Some("+海賊王 +眼镜".to_owned());
    let fss: Value = client
        .post(format!("{base}/api/search/fss"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({
            "query": "parody:\"one piece\" female:glasses",
            "providers": ["jm"],
            "timeoutMs": 1800
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let jm_st = fss["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["providerId"] == "jm")
        .unwrap();
    assert_eq!(jm_st["ok"], true, "partial branches must succeed instead of 504: {jm_st}");
    assert!(
        fss["confirmed"].as_array().unwrap().len() >= 3,
        "must return fused results from completed branches: {}",
        fss["confirmed"].as_array().unwrap().len()
    );

    let _ = tx_stop.send(());
    let _ = server.await;
}

// ============================================================================
// Live Verification (ignored by default): Real UTD + Real JM Plugin + Real FSS
// Run via: cargo test --test utd_and_search live_verify_jm_unified_search -- --ignored --nocapture
// ============================================================================
#[tokio::test]
#[ignore]
async fn live_verify_jm_unified_search() {
    use eh_web::providers::capabilities::SearchCapabilities;
    use serde_json::Value;
    use tokio::sync::oneshot;

    let real_utd = PathBuf::from(r"C:\Users\AndyZhang123\AppData\Local\EH Web\data\utd.sqlite");
    assert!(real_utd.is_file(), "real utd.sqlite missing at {}", real_utd.display());

    let data_dir = tempfile::tempdir().unwrap();
    let plugin_dir = tempfile::tempdir().unwrap();

    // Copy real utd.sqlite (or hardlink if same volume) into isolated tempdir so user data is untouched
    let dst_utd = data_dir.path().join("utd.sqlite");
    if std::fs::hard_link(&real_utd, &dst_utd).is_err() {
        std::fs::copy(&real_utd, &dst_utd).unwrap();
    }

    // Copy updated repo plugin/jm into isolated plugin_dir
    let repo_jm = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("plugin")
        .join("jm");
    let dst_jm = plugin_dir.path().join("jm");
    std::fs::create_dir_all(dst_jm.join("assets")).unwrap();
    std::fs::create_dir_all(dst_jm.join("bin").join("windows-x64")).unwrap();
    std::fs::copy(repo_jm.join("manifest.json"), dst_jm.join("manifest.json")).unwrap();
    std::fs::copy(repo_jm.join("plugin.js"), dst_jm.join("plugin.js")).unwrap();
    std::fs::copy(
        repo_jm.join("bin").join("windows-x64").join("jcon.dll"),
        dst_jm.join("bin").join("windows-x64").join("jcon.dll"),
    )
    .unwrap();
    for entry in std::fs::read_dir(repo_jm.join("assets")).unwrap() {
        let p = entry.unwrap().path();
        if p.is_file() {
            std::fs::copy(&p, dst_jm.join("assets").join(p.file_name().unwrap())).unwrap();
        }
    }

    // Do not pre-write config.json; server initializes default config (proxy=http://127.0.0.1:10808)
    // and we configure jm.apiDomain via API after admin setup.

    // 1. Inspect real UTD + planner output for multi-JM-tag EH queries
    let utd = UtdService::open_dir(data_dir.path().to_path_buf());
    assert!(utd.is_loaded(), "real UTD failed to load");

    let (tx_addr, rx_addr) = oneshot::channel();
    let (tx_stop, rx_stop) = oneshot::channel();
    let d_clone = data_dir.path().to_path_buf();
    let p_clone = plugin_dir.path().to_path_buf();
    let server = tokio::spawn(async move {
        let _ = eh_web::serve_with_plugin_dir(
            d_clone,
            p_clone,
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
    let addr = tokio::time::timeout(Duration::from_secs(10), rx_addr)
        .await
        .expect("server start timeout")
        .expect("server addr");
    let base = format!("http://{addr}");
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(40))
        .build()
        .unwrap();

    let setup = client
        .post(format!("{base}/api/session/setup"))
        .json(&json!({ "password": "123456" }))
        .send()
        .await
        .unwrap();
    let setup_status = setup.status();
    let cookie: String = setup
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| s.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    let setup_body = setup.text().await.unwrap_or_default();
    assert_eq!(setup_status, 200, "setup failed: {setup_body}");

    // Configure JM apiDomain via provider config endpoint
    let jm_cfg = client
        .post(format!("{base}/api/providers/jm/config"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({ "apiDomain": "www.cdnbtd.me" }))
        .send()
        .await
        .unwrap();
    println!("POST /api/providers/jm/config -> HTTP {}", jm_cfg.status());

    // Fetch live JM capabilities from running server
    let provs: Value = client
        .get(format!("{base}/api/providers?all=1"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let jm_prov = provs["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "jm")
        .expect("jm provider loaded");
    let jm_caps: SearchCapabilities =
        serde_json::from_value(jm_prov["capabilities"]["search"].clone()).unwrap();

    println!("=== LIVE JM CAPABILITIES ===");
    println!("{}", serde_json::to_string_pretty(&jm_caps.tag_search).unwrap());

    // 2. Probe direct raw JM search syntax (legacy mode bypasses planner so we test exact 18comic syntax!)
    println!("\n=== RAW 18COMIC SYNTAX PROBE ===");
    for raw_q in [
        "眼镜",
        "眼鏡",
        "glasses",
        "+绝区零 +眼镜",
        "+絕區零 +眼鏡",
        "+zenless zone zero +glasses",
        "+巨乳 +全彩",
    ] {
        let resp = client
            .get(format!("{base}/api/list"))
            .query(&[("site", "jm"), ("search", raw_q), ("mode", "legacy")])
            .header(reqwest::header::COOKIE, &cookie)
            .send()
            .await
            .unwrap();
        let status = resp.status();
        let body: Value = resp.json().await.unwrap_or(json!({}));
        let count = body["galleries"].as_array().map(|a| a.len()).unwrap_or(0);
        let first_title = body["galleries"]
            .as_array()
            .and_then(|a| a.first())
            .and_then(|g| g["title"].as_str())
            .unwrap_or("-");
        println!("raw_q={raw_q:?} -> HTTP {status}, count={count}, first={first_title:?}");
        tokio::time::sleep(Duration::from_millis(1100)).await;
    }

    // 3. Test real Unified Search (streaming session) for multi-JM-tag EH queries
    let queries = [
        "female:glasses",
        "parody:\"zenless zone zero\"",
        "parody:\"zenless zone zero\" female:glasses",
        "female:\"big breasts\" other:\"full color\"",
    ];

    println!("\n=== REAL PLANNER + UNIFIED STREAMING SEARCH (JM) ===");
    for q in queries {
        let plan = plan_query(&utd, "jm", &jm_caps, q, "eh").unwrap();
        let branch_qs: Vec<&str> = plan.branches.iter().map(|b| b.native_query.as_str()).collect();
        println!("\n--- Query: {q} ---");
        println!("Planned branches ({}): {:?}", branch_qs.len(), branch_qs);
        println!("Limitations: {:?}", plan.limitations);

        let start: Value = client
            .post(format!("{base}/api/search/sessions"))
            .header(reqwest::header::COOKIE, &cookie)
            .json(&json!({
                "query": q,
                "providers": ["jm"],
                "timeoutMs": 25000
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let sid = start["sessionId"].as_str().expect("sessionId");
        let mut final_snap = start.clone();
        for _ in 0..70 {
            let status = final_snap["status"].as_str().unwrap_or("");
            if status == "completed" || status == "cancelled" || status == "failed" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
            final_snap = client
                .get(format!("{base}/api/search/sessions/{sid}/snapshot"))
                .header(reqwest::header::COOKIE, &cookie)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
        }
        let items = final_snap["confirmed"].as_array().cloned().unwrap_or_default();
        let possible = final_snap["possibleMatches"].as_array().cloned().unwrap_or_default();
        let pstatus = final_snap["providerStatuses"].as_array().cloned().unwrap_or_default();
        let mut gids = std::collections::HashSet::new();
        let mut dup_gids = 0usize;
        for it in &items {
            if let Some(g) = it["cluster"]["representative"]["gid"].as_str() {
                if !gids.insert(g.to_string()) {
                    dup_gids += 1;
                }
            }
        }
        println!(
            "Session status={:?}, confirmed={}, possible={}, dup_gids={}, providerStatuses={}",
            final_snap["status"].as_str(),
            items.len(),
            possible.len(),
            dup_gids,
            serde_json::to_string(&pstatus).unwrap()
        );
        for (i, it) in items.iter().take(5).enumerate() {
            let rep = &it["cluster"]["representative"];
            println!(
                "  confirmed[{i}]: gid={:?} title={:?} tags={:?}",
                rep["gid"].as_str(),
                rep["title"].as_str(),
                rep["tags"]
            );
        }
        for (i, it) in possible.iter().take(3).enumerate() {
            let rep = &it["cluster"]["representative"];
            println!(
                "  possible[{i}]:  gid={:?} title={:?} tags={:?}",
                rep["gid"].as_str(),
                rep["title"].as_str(),
                rep["tags"]
            );
        }
    }

    let _ = tx_stop.send(());
    let _ = server.await;
}

// ============================================================================
// Test 17: UTD 302 Redirect + v0.3.0 Schema (no jm_projection, with jm_observed)
// + Legacy Schema Compat + "全彩" EH/NH/JM Regression
// ============================================================================
#[tokio::test]
async fn utd_check_and_update_follow_redirects_and_support_v030_and_legacy_schemas() {
    let fixture_dir = tempfile::tempdir().unwrap();

    // 1. Legacy UTD (< v0.3.0): has `jm_projection`, no `jm_observed`
    let legacy_path = fixture_dir.path().join("legacy.sqlite");
    let _legacy_sha = build_fixture_utd_sqlite(&legacy_path, "legacy");
    let legacy_dir = tempfile::tempdir().unwrap();
    std::fs::copy(&legacy_path, legacy_dir.path().join("utd.sqlite")).unwrap();
    let legacy_utd = UtdService::open_dir(legacy_dir.path().to_path_buf());
    assert!(legacy_utd.is_loaded(), "legacy UTD DB with jm_projection must still open");
    let legacy_ja = legacy_utd.resolve("auto", "eh", "あさなぎ");
    assert_eq!(legacy_ja.concepts[0].ja.as_deref(), Some("朝凪"));

    // 2. UTD v0.3.0 schema: `concept`, `alias`, `native`, `jm_term`, `jm_observed` — NO `jm_projection`!
    let v030_path = fixture_dir.path().join("v030.sqlite");
    {
        let conn = Connection::open(&v030_path).unwrap();
        conn.execute_batch(
            "
            CREATE TABLE concept(id TEXT PRIMARY KEY, ns TEXT, en TEXT, cn TEXT, tw TEXT);
            CREATE TABLE alias(term TEXT, folded TEXT, id TEXT, source TEXT, original TEXT);
            CREATE TABLE native(site TEXT, ns TEXT, name TEXT, id TEXT, kind TEXT);
            CREATE TABLE jm_term(ns TEXT, name TEXT, translation TEXT, spelling TEXT, label TEXT, sources TEXT,
                                 PRIMARY KEY(ns, name, translation));
            CREATE TABLE jm_observed(ns TEXT, name TEXT, count INTEGER, PRIMARY KEY(ns, name));
            CREATE INDEX lookup ON alias(term);
            CREATE INDEX simplified ON alias(folded);
            CREATE INDEX reverse_map ON native(site, ns, name);
            CREATE INDEX forward_map ON native(id, site);
            ",
        )
        .unwrap();

        // `other:full color` (`全彩`) mapped across EH, NH, JM
        conn.execute(
            "INSERT INTO concept VALUES('other:full color','other','full color','全彩','全彩')",
            [],
        )
        .unwrap();
        for (t, src, orig) in [
            ("full color", "ehtag", "full color"),
            ("全彩", "zh-Hans", "全彩"),
        ] {
            conn.execute(
                "INSERT INTO alias VALUES(?1,?2,'other:full color',?3,?4)",
                rusqlite::params![norm(t), fold(t), src, orig],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO native VALUES('eh','other','full color','other:full color','source')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO native VALUES('nh','tag','full color','other:full color','projected')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO native VALUES('jm','tag','全彩','other:full color','reviewed')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO jm_term VALUES('tag','全彩','全彩',?1,?1,'[\"jm:reviewed\"]')",
            rusqlite::params![fold("全彩")],
        )
        .unwrap();
        conn.execute("INSERT INTO jm_observed VALUES('tag','全彩',5000)", [])
            .unwrap();

        // Artist with Japanese alias (no `jm_projection` table -> must fall back to `alias`!)
        conn.execute(
            "INSERT INTO concept VALUES('artist:asanagi','artist','asanagi','朝凪','朝凪')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO alias VALUES(?1,?2,'artist:asanagi','ehpanda:ja','朝凪')",
            rusqlite::params![norm("あさなぎ"), fold("あさなぎ")],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO native VALUES('eh','artist','asanagi','artist:asanagi','source')",
            [],
        )
        .unwrap();
    }
    let v030_bytes = Arc::new(std::fs::read(&v030_path).unwrap());
    let v030_sha = {
        let mut h = Sha256::new();
        h.update(&*v030_bytes);
        hex::encode(h.finalize())
    };
    let manifest = Arc::new(
        json!({ "version": "0.3.0", "concepts": 2, "files": { "utd.sqlite": v030_sha } }).to_string(),
    );

    let app = Router::new()
        .route(
            "/latest/manifest.json",
            get(|| async {
                (
                    axum::http::StatusCode::FOUND,
                    [(axum::http::header::LOCATION, "/assets/manifest.json")],
                )
            }),
        )
        .route(
            "/latest/utd.sqlite",
            get(|| async {
                (
                    axum::http::StatusCode::FOUND,
                    [(axum::http::header::LOCATION, "/assets/utd.sqlite")],
                )
            }),
        )
        .route(
            "/assets/manifest.json",
            get({
                let m = manifest.clone();
                move || async move { (*m).clone() }
            }),
        )
        .route(
            "/assets/utd.sqlite",
            get({
                let b = v030_bytes.clone();
                move || async move { (*b).clone() }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}/latest");

    // 3. No-redirect client fails with 302, while limited(10) redirect client succeeds
    let no_redir_client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let err_302 = legacy_utd
        .check_remote_version(&no_redir_client, Some(&base))
        .await
        .expect_err("no-redirect client should fail on 302");
    assert!(
        err_302.to_string().contains("302"),
        "expected 302 error, got {err_302}"
    );

    let redir_client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::limited(10))
        .build()
        .unwrap();
    let chk = legacy_utd
        .check_remote_version(&redir_client, Some(&base))
        .await
        .expect("redirect client must read manifest.json across 302");
    assert_eq!(chk["remoteVersion"], "0.3.0");
    assert_eq!(chk["updateAvailable"], true);

    // 4. Upgrade legacy DB -> v0.3.0 across 302 redirect succeeds & queries work without jm_projection
    let installed = legacy_utd
        .download_and_install(&redir_client, Some(&base))
        .await
        .expect("v0.3.0 without jm_projection must install cleanly");
    assert_eq!(installed["version"], "0.3.0");

    // Verify `alias` Japanese fallback still works without `jm_projection`
    let ja_fallback = legacy_utd.resolve("auto", "eh", "あさなぎ");
    assert_eq!(ja_fallback.concepts[0].ja.as_deref(), Some("朝凪"));

    // Regress "全彩" across EH, NH, JM
    let eh_res = legacy_utd.resolve("auto", "eh", "全彩");
    assert_eq!(eh_res.concepts[0].id, "other:full color");
    assert_eq!(eh_res.concepts[0].targets[0].namespace, "other");
    assert_eq!(eh_res.concepts[0].targets[0].name, "full color");

    let nh_res = legacy_utd.resolve("auto", "nh", "全彩");
    assert_eq!(nh_res.concepts[0].id, "other:full color");
    assert_eq!(nh_res.concepts[0].targets[0].namespace, "tag");
    assert_eq!(nh_res.concepts[0].targets[0].name, "full color");

    let jm_res = legacy_utd.resolve("auto", "jm", "全彩");
    assert_eq!(jm_res.concepts[0].id, "other:full color");
    assert!(jm_res.concepts[0].targets.iter().any(|t| t.name == "全彩"));

    server.abort();
}

// ============================================================================
// Live Verification (ignored by default): Real GitHub Release 302 Redirect,
// Real UTD v0.3.0 Install, Legacy DB Open, and "全彩" EH/NH/JM Regression
// Run via: cargo test --test utd_and_search live_verify_utd_v030 -- --ignored --nocapture
// ============================================================================
#[tokio::test]
#[ignore]
async fn live_verify_utd_v030_github_redirect_install_and_quancai() {
    use serde_json::Value;
    use tokio::sync::oneshot;

    // 1. Verify existing legacy UTD DB on disk still opens cleanly
    let real_legacy = PathBuf::from(r"C:\Users\AndyZhang123\AppData\Local\EH Web\data\utd.sqlite");
    if real_legacy.is_file() {
        let legacy_tmp = tempfile::tempdir().unwrap();
        let dst = legacy_tmp.path().join("utd.sqlite");
        if std::fs::hard_link(&real_legacy, &dst).is_err() {
            std::fs::copy(&real_legacy, &dst).unwrap();
        }
        let legacy_svc = UtdService::open_dir(legacy_tmp.path().to_path_buf());
        assert!(legacy_svc.is_loaded(), "existing legacy utd.sqlite must still open");
        let legacy_q = legacy_svc.resolve("auto", "eh", "全彩");
        println!(
            "Legacy DB open OK: concepts={}, 全彩 -> {:?}",
            legacy_svc.meta().map(|m| m.concepts).unwrap_or(0),
            legacy_q.concepts.first().map(|c| &c.id)
        );
    }

    // 2. Spin up isolated real server (default proxy http://127.0.0.1:10808) and hit REAL GitHub Release
    let data_dir = tempfile::tempdir().unwrap();
    let plugin_dir = tempfile::tempdir().unwrap();
    let (tx_addr, rx_addr) = oneshot::channel();
    let (tx_stop, rx_stop) = oneshot::channel();
    let d_clone = data_dir.path().to_path_buf();
    let p_clone = plugin_dir.path().to_path_buf();
    let server = tokio::spawn(async move {
        let _ = eh_web::serve_with_plugin_dir(
            d_clone,
            p_clone,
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
    let addr = tokio::time::timeout(Duration::from_secs(10), rx_addr)
        .await
        .expect("server start timeout")
        .expect("server addr");
    let base = format!("http://{addr}");
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(300))
        .build()
        .unwrap();

    let setup = client
        .post(format!("{base}/api/session/setup"))
        .json(&json!({ "password": "123456" }))
        .send()
        .await
        .unwrap();
    assert_eq!(setup.status(), 200);
    let cookie: String = setup
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| s.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");

    // 2a. GET /api/tags/utd/check (must follow GitHub Release 302 redirect and read manifest.json!)
    let chk_resp = client
        .get(format!("{base}/api/tags/utd/check"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .unwrap();
    let chk_status = chk_resp.status();
    let chk: Value = chk_resp.json().await.unwrap();
    println!("GET /api/tags/utd/check -> HTTP {chk_status}: {chk}");
    assert_eq!(chk_status, 200, "UTD check failed: {chk}");
    assert!(
        chk["remoteVersion"].as_str().is_some_and(|v| !v.is_empty()),
        "missing remoteVersion: {chk}"
    );

    // 2b. POST /api/tags/dictionary/update (downloads & installs real UTD v0.3.0!)
    let upd_resp = client
        .post(format!("{base}/api/tags/dictionary/update"))
        .header(reqwest::header::COOKIE, &cookie)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    let upd_status = upd_resp.status();
    let upd: Value = upd_resp.json().await.unwrap();
    println!("POST /api/tags/dictionary/update -> HTTP {upd_status}: {upd}");
    assert_eq!(upd_status, 200, "UTD v0.3.0 install failed: {upd}");
    assert_eq!(upd["loaded"], true);

    // 2c. Regress "全彩" across EH, NH, JM on freshly installed UTD v0.3.0
    for target in ["eh", "nh", "jm"] {
        let res: Value = client
            .get(format!("{base}/api/tags/utd/resolve"))
            .query(&[("from", "auto"), ("to", target), ("q", "全彩")])
            .header(reqwest::header::COOKIE, &cookie)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        println!("Resolve 全彩 -> {target}: {res}");
        assert!(
            !res["concepts"].as_array().unwrap().is_empty(),
            "expected concept for 全彩 on {target}"
        );
    }

    let _ = tx_stop.send(());
    let _ = server.await;
}
