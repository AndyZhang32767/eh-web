//! Comprehensive Tests for UGI Cover Image Matching, Fixed Anchor Fingerprints,
//! Scan-Order vs Eviction-Order Separation, and Proportional Per-Category Dynamic Cache Queues.
//!
//! Covers all 15 + 7 required test scenarios:
//!  1. JP -> CN text replacement & typography change cover matching
//!  2. Watermark, local crop, JPEG recompression, and resize cover matching (4x4 pHash + ORB + RANSAC)
//!  3. 75% match threshold & exact 12/16 vs 11/16 boundary + blank/solid-color rejection
//!  4. Same art style / palette but different artwork rejection (zero false positive)
//!  5. Identical cover on different volumes/chapters/collections strictly kept separate
//!  6. Multiple matching Works -> deterministic First Match Wins (`scan_seq ASC`) + parallel batch commit
//!  7. No transitive merging (C matches A & B -> C joins A, A and B stay separate)
//!  8. Exact 176-byte basic feature caching & deduplicated extraction (zero recompute)
//!  9. Persisted UGI fingerprint remains matchable after original cover image is deleted/evicted
//! 10. Fixed Anchor Fingerprint never drifts or gets overwritten by newer/higher-res sources
//! 11. Match hit refreshes Work to MRU front of `ugi` Pop Queue & promotes on unique hits;
//!     re-scanning same gallery does NOT create fake heat
//! 12. Eviction Order (MRU move) strictly separated from Scan Order (First Match Wins unchanged)
//! 13. Atomic concurrent cover matching & queue updates
//! 14. Removal of old 64 MB UGI cap + dynamic 55/20/2/12/8/3% capacity borrowing below 95%
//! 15. Per-category independent Pop Queues + over-quota-first Global Pop Out (95% -> 85%)
//!     + concurrent atomic reservations + business identity integrity after cache cleanup

use eh_web::cache_manager::{
    GlobalCacheManager, QUOTA_COVER, QUOTA_IMAGE, QUOTA_PATH, QUOTA_SEARCH, QUOTA_UGI,
    QUOTA_VISUAL, QueueTier, ugi_work_cache_key,
};
use eh_web::gallery_index::fingerprint::{
    BASIC_FINGERPRINT_RAW_BYTES, BasicCoverFingerprint, DEFAULT_COVER_MATCH_THRESHOLD,
    FINGERPRINT_ALGO_VERSION, OrbFeatureCache, compare_basic_fingerprints, compare_covers_with_orb,
    extract_basic_fingerprint, standardize_cover_bytes,
};
use eh_web::gallery_index::{CoverScanInput, UgiService};
use eh_web::utd::UtdService;
use image::{DynamicImage, ImageFormat, Rgb, RgbImage};
use std::io::Cursor;
use std::sync::Arc;

/// Generates a rich, high-detail synthetic cover artwork (`256 x 256` RGB) with distinct
/// per-block geometric structures, diagonal shading, checker accents, and character silhouettes
/// parameterized by `seed` (so different seeds produce same-palette/same-style distinct artworks!).
fn make_synthetic_cover(seed: u64, w: u32, h: u32) -> RgbImage {
    let mut img = RgbImage::new(w, h);
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(1337);
    let mut next_u32 = || -> u32 {
        s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (s >> 32) as u32
    };

    // Generate 16 distinct per-cell frequencies & phases (gives strong texture + sharp corners for ORB!)
    let mut cell_params = [(0u32, 0u32, 0u32, 0u32); 16];
    for slot in &mut cell_params {
        *slot = (
            (next_u32() % 5) + 2,
            (next_u32() % 5) + 2,
            next_u32() % 64,
            next_u32() % 4,
        );
    }

    for y in 0..h {
        let ny = (y as f64) / (h as f64);
        let by = ((y * 4) / h).min(3) as usize;
        for x in 0..w {
            let nx = (x as f64) / (w as f64);
            let bx = ((x * 4) / w).min(3) as usize;
            let (fx, fy, phase, shape) = cell_params[by * 4 + bx];
            let lx = ((x * 4) % w) as f64 / (w as f64); // 0..1 inside block
            let ly = ((y * 4) % h) as f64 / (h as f64);

            // Sharp local corner patterns + waves (same warm manga palette across all seeds!)
            let wave = ((lx * (fx as f64) * 6.28 + phase as f64).sin()
                * (ly * (fy as f64) * 6.28).cos()
                * 55.0) as i32;
            let corner_box = match shape {
                0 => if lx > 0.2 && lx < 0.55 && ly > 0.2 && ly < 0.65 { 75 } else { -35 },
                1 => if (lx - 0.5).hypot(ly - 0.5) < 0.28 { 80 } else { -30 },
                2 => if (lx + ly) > 0.85 && (lx - ly).abs() < 0.35 { 70 } else { -25 },
                _ => if ((x / 9) + (y / 9) + phase) % 3 == 0 { 65 } else { -35 },
            };
            let base_r = (145 + wave + corner_box + (nx * 35.0) as i32).clamp(10, 245) as u8;
            let base_g = (120 + wave / 2 + corner_box + (ny * 35.0) as i32).clamp(10, 245) as u8;
            let base_b = (135 - wave / 2 + corner_box / 2).clamp(10, 245) as u8;
            img.put_pixel(x, y, Rgb([base_r, base_g, base_b]));
        }
    }
    img
}

fn encode_png(img: &RgbImage) -> Vec<u8> {
    let mut buf = Cursor::new(Vec::new());
    DynamicImage::ImageRgb8(img.clone())
        .write_to(&mut buf, ImageFormat::Png)
        .unwrap();
    buf.into_inner()
}

fn encode_jpeg(img: &RgbImage, quality: u8) -> Vec<u8> {
    let mut buf = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, quality)
        .encode_image(img)
        .unwrap();
    buf
}

/// Simulates Japanese vs Chinese title/typesetting replacement inside top banner + speech bubble
/// (modifies ~3 of 16 blocks, leaving ~13/16 = 81% of artwork intact).
fn overlay_text_blocks(base: &RgbImage, variant: u8) -> RgbImage {
    let mut out = base.clone();
    let (w, h) = out.dimensions();
    // Overwrite top-left 2 blocks (title logo area) with white box + high-contrast text bars
    for y in 6..(h / 4 - 4) {
        for x in 6..(w / 2 - 4) {
            let stroke = if variant == 0 {
                // Japanese-style vertical strokes
                ((x % 11) < 3) && ((y % 13) < 9)
            } else {
                // Chinese-style horizontal blocky strokes
                ((y % 10) < 3) && ((x % 14) < 10)
            };
            let px = if stroke { Rgb([20, 20, 25]) } else { Rgb([245, 242, 238]) };
            out.put_pixel(x, y, px);
        }
    }
    // Overwrite a speech bubble in 1 lower-right block
    for y in (h * 3 / 4 + 8)..(h - 10) {
        for x in (w * 3 / 4 + 8)..(w - 10) {
            let stroke = if variant == 0 { (x + y) % 7 == 0 } else { (x * 2 + y) % 9 < 3 };
            out.put_pixel(x, y, if stroke { Rgb([15, 15, 15]) } else { Rgb([250, 250, 250]) });
        }
    }
    out
}

/// Replaces exactly `num_blocks` out of 16 4x4 grid blocks with completely unrelated texture
/// (for exact 12/16 = 75% vs 11/16 = 68.75% boundary verification!).
fn replace_exact_blocks(base: &RgbImage, other: &RgbImage, num_blocks: usize) -> RgbImage {
    let mut out = base.clone();
    let (w, h) = out.dimensions();
    let bw = w / 4;
    let bh = h / 4;
    for idx in 0..num_blocks.min(16) {
        let bx = (idx % 4) as u32;
        let by = (idx / 4) as u32;
        for y in (by * bh)..((by + 1) * bh) {
            for x in (bx * bw)..((bx + 1) * bw) {
                out.put_pixel(x, y, *other.get_pixel(x, y));
            }
        }
    }
    out
}

/// Adds a semi-transparent diagonal watermark strip across the cover.
fn add_watermark(base: &RgbImage) -> RgbImage {
    let mut out = base.clone();
    let (w, h) = out.dimensions();
    for y in 0..h {
        for x in 0..w {
            if ((x as i32) - (y as i32)).abs() < 12 && (x % 6 < 3) {
                let p = out.get_pixel(x, y).0;
                out.put_pixel(
                    x,
                    y,
                    Rgb([
                        ((u16::from(p[0]) * 6 + 255 * 4) / 10) as u8,
                        ((u16::from(p[1]) * 6 + 255 * 4) / 10) as u8,
                        ((u16::from(p[2]) * 6 + 255 * 4) / 10) as u8,
                    ]),
                );
            }
        }
    }
    out
}

// ============================================================================
// Tests 1, 2, 3, 4: JP->CN text swap, watermark/crop/compress/resize,
// 75% exact boundary + blank rejection, same-style different-artwork rejection
// ============================================================================
#[test]
fn cover_image_matching_handles_text_swap_watermark_crop_resize_75pct_boundary_and_rejects_false_matches() {
    let base = make_synthetic_cover(101, 256, 256);
    let other_same_style = make_synthetic_cover(202, 256, 256);
    let orb_cache = OrbFeatureCache::new();

    // Test 1: Japanese vs Chinese text replacement & different typography
    let jp_bytes = encode_png(&overlay_text_blocks(&base, 0));
    let cn_bytes = encode_png(&overlay_text_blocks(&base, 1));
    let fp_jp = extract_basic_fingerprint(&jp_bytes).unwrap();
    let fp_cn = extract_basic_fingerprint(&cn_bytes).unwrap();
    assert_eq!(fp_jp.to_raw_bytes().len(), BASIC_FINGERPRINT_RAW_BYTES);
    assert_eq!(BASIC_FINGERPRINT_RAW_BYTES, 176);
    let ev_text = compare_basic_fingerprints(&fp_jp, &fp_cn, DEFAULT_COVER_MATCH_THRESHOLD);
    assert!(
        ev_text.matched && ev_text.similarity >= 0.75,
        "JP vs CN text-swapped cover MUST match >= 75% (got {:.3}, matched_blocks={}/{})",
        ev_text.similarity,
        ev_text.matched_blocks,
        ev_text.valid_blocks_compared
    );

    // Test 2a: Watermark + JPEG recompression + Resize (256x256 -> 180x180 JPEG q65)
    let base_bytes = encode_png(&base);
    let watermarked = add_watermark(&base);
    let resized_wm = image::imageops::resize(&watermarked, 180, 180, image::imageops::FilterType::Triangle);
    let wm_jpg_bytes = encode_jpeg(&resized_wm, 65);
    let fp_base = extract_basic_fingerprint(&base_bytes).unwrap();
    let fp_wm = extract_basic_fingerprint(&wm_jpg_bytes).unwrap();
    let (gray_base, _, _) = standardize_cover_bytes(&base_bytes).unwrap();
    let (gray_wm, _, _) = standardize_cover_bytes(&wm_jpg_bytes).unwrap();
    let ev_wm = compare_covers_with_orb(
        &fp_base,
        Some(&gray_base),
        &fp_wm,
        Some(&gray_wm),
        Some(&orb_cache),
        DEFAULT_COVER_MATCH_THRESHOLD,
    );
    assert!(
        ev_wm.matched && ev_wm.similarity >= 0.75,
        "Watermarked + resized + JPEG-recompressed cover MUST match >= 75% (got {:.3})",
        ev_wm.similarity
    );

    // Test 2b: Local 10% border crop verified via CPU ORB + RANSAC geometric alignment!
    let cropped = image::imageops::crop_imm(&base, 24, 24, 208, 208).to_image();
    let crop_bytes = encode_jpeg(&cropped, 80);
    let fp_crop = extract_basic_fingerprint(&crop_bytes).unwrap();
    let (gray_crop, _, _) = standardize_cover_bytes(&crop_bytes).unwrap();
    let ev_crop = compare_covers_with_orb(
        &fp_base,
        Some(&gray_base),
        &fp_crop,
        Some(&gray_crop),
        Some(&orb_cache),
        DEFAULT_COVER_MATCH_THRESHOLD,
    );
    assert!(
        ev_crop.orb_verified && ev_crop.orb_inliers >= 10 && ev_crop.matched && ev_crop.similarity >= 0.75,
        "Locally cropped cover MUST be aligned & confirmed by ORB+RANSAC >= 75% (sim={:.3}, inliers={}, cells={}, aligned={:?})",
        ev_crop.similarity,
        ev_crop.orb_inliers,
        ev_crop.orb_inlier_cells,
        ev_crop.aligned_block_ratio
    );

    // Test 3a: Exact 75% boundary: 12/16 valid blocks identical (4 replaced) -> MATCH (>= 0.75)
    let twelve_of_16 = encode_png(&replace_exact_blocks(&base, &other_same_style, 4));
    let fp_12 = extract_basic_fingerprint(&twelve_of_16).unwrap();
    let ev_12 = compare_basic_fingerprints(&fp_base, &fp_12, 0.75);
    assert!(
        ev_12.matched && ev_12.block_match_ratio >= 0.75,
        "12/16 matching textured blocks MUST meet 75% threshold (got {:.4})",
        ev_12.block_match_ratio
    );
    // Raising threshold to 85% rejects the 75% pair cleanly
    let ev_12_strict = compare_basic_fingerprints(&fp_base, &fp_12, 0.85);
    assert!(!ev_12_strict.matched, "75% pair must fail when threshold is raised to 85%");

    // Test 3b: Below 75% boundary: 11/16 valid blocks identical (5 replaced -> 68.75%) -> NO MATCH
    let eleven_of_16 = encode_png(&replace_exact_blocks(&base, &other_same_style, 5));
    let fp_11 = extract_basic_fingerprint(&eleven_of_16).unwrap();
    let ev_11 = compare_basic_fingerprints(&fp_base, &fp_11, 0.75);
    assert!(
        !ev_11.matched && ev_11.similarity < 0.75,
        "11/16 matching textured blocks (68.75%) MUST be below 75% threshold (got {:.4})",
        ev_11.similarity
    );

    // Test 3c: Pure blank / solid-color covers MUST NEVER achieve high match score!
    let blank_a = encode_png(&RgbImage::from_pixel(256, 256, Rgb([240, 240, 240])));
    let blank_b = encode_png(&RgbImage::from_pixel(256, 256, Rgb([235, 235, 235])));
    let fp_ba = extract_basic_fingerprint(&blank_a).unwrap();
    let fp_bb = extract_basic_fingerprint(&blank_b).unwrap();
    let ev_blank = compare_basic_fingerprints(&fp_ba, &fp_bb, 0.75);
    assert!(!ev_blank.matched && ev_blank.similarity < 0.1, "Blank/solid images must never match");

    // Test 4: Same art style / palette but different artwork -> strictly rejected!
    let other_bytes = encode_png(&other_same_style);
    let fp_other = extract_basic_fingerprint(&other_bytes).unwrap();
    let (gray_other, _, _) = standardize_cover_bytes(&other_bytes).unwrap();
    let ev_diff = compare_covers_with_orb(
        &fp_base,
        Some(&gray_base),
        &fp_other,
        Some(&gray_other),
        Some(&orb_cache),
        0.75,
    );
    assert!(
        !ev_diff.matched && ev_diff.similarity < 0.50,
        "Same-style different artwork MUST NOT match (got {:.3})",
        ev_diff.similarity
    );

    // Round-trip 176-byte binary serialization verification
    let raw = fp_base.to_raw_bytes();
    let restored = BasicCoverFingerprint::from_raw_bytes(
        &raw,
        fp_base.valid_block_mask,
        FINGERPRINT_ALGO_VERSION,
        fp_base.width,
        fp_base.height,
    )
    .unwrap();
    assert_eq!(restored, fp_base);
}

// ============================================================================
// Tests 5, 6, 7, 8, 9, 10, 11, 12, 13:
// Chapter conflict guard, First Match Wins, No transitive merge, Fixed Anchor Fingerprint,
// Match Hit MRU Queue Refresh, Anti-Fake-Heat, Scan vs Eviction Separation,
// Cache-Eviction Survival & Atomic Concurrent Matching
// ============================================================================
#[test]
fn ugi_anchor_fingerprint_first_match_wins_queue_refresh_scan_eviction_separation_and_concurrency() {
    let dir = tempfile::tempdir().unwrap();
    let utd = UtdService::open_dir(dir.path().to_path_buf());
    let ugi = Arc::new(UgiService::open_dir(dir.path().to_path_buf()));
    let mgr = Arc::new(GlobalCacheManager::open(dir.path().join("cache")));

    let art_a = make_synthetic_cover(301, 256, 256);
    let art_b_raw = make_synthetic_cover(402, 256, 256);
    // Construct B so A vs B share only 9/16 blocks (56.25% < 75% -> distinct Works!)
    // Construct C so C shares 12/16 blocks with A (75% -> matches A!) AND 12/16 blocks with B (75% -> matches B!)
    // Layout: blocks 0..9 = shared by A, B, C; blocks 9..12 = shared by A & C only; blocks 12..15 = shared by B & C only; block 15 = unique
    let mut cover_b_img = art_a.clone();
    let (w, h) = (256u32, 256u32);
    let (bw, bh) = (w / 4, h / 4);
    for idx in 9..16usize {
        let bx = (idx % 4) as u32;
        let by = (idx / 4) as u32;
        for y in (by * bh)..((by + 1) * bh) {
            for x in (bx * bw)..((bx + 1) * bw) {
                cover_b_img.put_pixel(x, y, *art_b_raw.get_pixel(x, y));
            }
        }
    }
    let mut cover_c_img = art_a.clone();
    for idx in 12..15usize {
        let bx = (idx % 4) as u32;
        let by = (idx / 4) as u32;
        for y in (by * bh)..((by + 1) * bh) {
            for x in (bx * bw)..((bx + 1) * bw) {
                cover_c_img.put_pixel(x, y, *art_b_raw.get_pixel(x, y));
            }
        }
    }

    let bytes_a = encode_png(&art_a);
    let bytes_b = encode_png(&cover_b_img);
    let bytes_c = encode_png(&cover_c_img);

    // Sanity check pairwise similarities: A<->B < 75%, C<->A >= 75%, C<->B >= 75%
    let fpa = extract_basic_fingerprint(&bytes_a).unwrap();
    let fpb = extract_basic_fingerprint(&bytes_b).unwrap();
    let fpc = extract_basic_fingerprint(&bytes_c).unwrap();
    assert!(!compare_basic_fingerprints(&fpa, &fpb, 0.75).matched);
    assert!(compare_basic_fingerprints(&fpc, &fpa, 0.75).matched);
    assert!(compare_basic_fingerprints(&fpc, &fpb, 0.75).matched);

    // Register Work A (scan_seq = 1) and Work B (scan_seq = 2) with totally unrelated titles
    let out_a = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 1,
                provider_id: "eh".into(),
                native_id: "a1".into(),
                token: "ta".into(),
                title: "[AuthorAlpha] Japanese Original Title".into(),
                pages: Some(24),
                language: Some("japanese".into()),
                cover_url: Some("https://img.test/a1.png".into()),
                cover_bytes: Some(bytes_a.clone()),
                protected: false,
            },
            Some(0.75),
            Some(&mgr),
            None,
        )
        .unwrap();
    let out_b = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 2,
                provider_id: "nh".into(),
                native_id: "b1".into(),
                token: "tb".into(),
                title: "[AuthorBeta] Different Work B".into(),
                pages: Some(28),
                language: Some("english".into()),
                cover_url: Some("https://img.test/b1.png".into()),
                cover_bytes: Some(bytes_b.clone()),
                protected: false,
            },
            Some(0.75),
            Some(&mgr),
            None,
        )
        .unwrap();
    assert_ne!(out_a.work_id, out_b.work_id);
    assert!(out_a.scan_seq < out_b.scan_seq, "Work A must have lower scan_seq than Work B");

    let anchor_a_before = ugi.get_work_anchor_fingerprint(&out_a.work_id).unwrap();
    let anchor_b_before = ugi.get_work_anchor_fingerprint(&out_b.work_id).unwrap();

    // Test 11 & 12: Match a new gallery B2 against Work B -> moves Work B to MRU front of `ugi` queue
    // WITHOUT changing Scan Order!
    let b2_img = overlay_text_blocks(&cover_b_img, 1);
    let b2_highres = image::imageops::resize(&b2_img, 512, 512, image::imageops::FilterType::Triangle);
    let bytes_b2 = encode_png(&b2_highres);
    let out_b2 = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 3,
                provider_id: "jm".into(),
                native_id: "b2".into(),
                token: "tb2".into(),
                title: "完全不同的中文译名".into(),
                pages: Some(28),
                language: Some("chinese".into()),
                cover_url: None,
                cover_bytes: Some(bytes_b2.clone()),
                protected: false,
            },
            Some(0.75),
            Some(&mgr),
            None,
        )
        .unwrap();
    assert_eq!(out_b2.work_id, out_b.work_id, "B2 matches Work B despite completely different title/author");

    // Fixed Anchor Fingerprint: B2 had higher resolution (512x512) & different text, yet Work B's
    // Anchor Fingerprint MUST remain 100% bit-for-bit identical (zero drift)!
    assert_eq!(
        ugi.get_work_anchor_fingerprint(&out_b.work_id).unwrap(),
        anchor_b_before,
        "Work B Anchor Fingerprint MUST NOT be replaced or blended by higher-res matching source!"
    );

    // Queue Refresh: Work B was promoted/moved to MRU head!
    let key_b = ugi_work_cache_key(&out_b.work_id);
    let freq_b_after_hit = mgr.entry_decayed_freq(&key_b).unwrap();
    assert_eq!(
        mgr.entry_tier(&key_b),
        Some(QueueTier::Protected),
        "Genuine match hit promotes Work B to Protected queue (MRU front)"
    );
    assert_eq!(
        mgr.category_queue_order("ugi", QueueTier::Protected).first(),
        Some(&key_b),
        "Work B moved to MRU front of UGI queue"
    );

    // Anti-Fake-Heat: Re-scanning the EXACT SAME gallery `(jm, b2)` MUST NOT increase decayed_freq!
    let out_b2_rescan = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 4,
                provider_id: "jm".into(),
                native_id: "b2".into(),
                token: "tb2".into(),
                title: "完全不同的中文译名".into(),
                pages: Some(28),
                language: Some("chinese".into()),
                cover_url: None,
                cover_bytes: Some(bytes_b2),
                protected: false,
            },
            Some(0.75),
            Some(&mgr),
            None,
        )
        .unwrap();
    assert!(out_b2_rescan.reused_cached_fingerprint, "Duplicate scan reuses cached fingerprint without recomputing");
    assert!(
        (mgr.entry_decayed_freq(&key_b).unwrap() - freq_b_after_hit).abs() < 1e-9,
        "Re-scanning the same gallery MUST NOT inflate queue frequency / create fake heat!"
    );

    // Tests 6, 7 & 12: Now scan C (matches BOTH A and B >= 75%)!
    // Even though Work B is at the MRU front of the eviction queue, Scan Order is strictly
    // separated from Eviction Order: Work A (`scan_seq=1`) MUST win First Match Wins,
    // Work A and Work B MUST NOT be transitively merged, and Work A's anchor pHash stays unchanged!
    let out_c = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 5,
                provider_id: "ht".into(),
                native_id: "c1".into(),
                token: "tc".into(),
                title: "[OtherCircle] Unrelated Title C".into(),
                pages: Some(24),
                language: Some("chinese".into()),
                cover_url: None,
                cover_bytes: Some(bytes_c),
                protected: false,
            },
            Some(0.75),
            Some(&mgr),
            None,
        )
        .unwrap();
    assert_eq!(
        out_c.work_id, out_a.work_id,
        "First Match Wins must obey Scan Order (Work A), unaffected by Work B moving to MRU front!"
    );
    assert_eq!(
        ugi.lookup_work_id("nh", "b1").as_deref(),
        Some(out_b.work_id.as_str()),
        "No transitive merging: Work B remains an independent Work!"
    );
    assert_eq!(
        ugi.get_work_anchor_fingerprint(&out_a.work_id).unwrap(),
        anchor_a_before,
        "Work A Anchor Fingerprint remains strictly immutable after C matches it!"
    );

    // Test 5: Identical cover bytes on different chapter/volume -> MUST NOT merge!
    let vol1 = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 10,
                provider_id: "eh".into(),
                native_id: "v1".into(),
                token: "tv1".into(),
                title: "[SeriesAuthor] Shared Cover Series Vol. 1".into(),
                pages: Some(30),
                language: Some("japanese".into()),
                cover_url: None,
                cover_bytes: Some(bytes_a.clone()),
                protected: false,
            },
            Some(0.75),
            Some(&mgr),
            None,
        )
        .unwrap();
    let vol2 = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 11,
                provider_id: "nh".into(),
                native_id: "v2".into(),
                token: "tv2".into(),
                title: "[SeriesAuthor] Shared Cover Series Vol. 2".into(),
                pages: Some(30),
                language: Some("japanese".into()),
                cover_url: None,
                cover_bytes: Some(bytes_a.clone()),
                protected: false,
            },
            Some(0.75),
            Some(&mgr),
            None,
        )
        .unwrap();
    assert_ne!(vol1.work_id, out_a.work_id, "Vol. 1 conflicts with unnumbered Work A -> kept separate");
    assert_ne!(vol1.work_id, vol2.work_id, "Vol. 1 vs Vol. 2 with 100% identical cover MUST remain distinct Works!");

    // Test 8 & 9: Fingerprint persists & matches even after raw cover image is gone (zero cover bytes passed!)
    let url_cn = "https://img.test/cn_evicted.png";
    let cn_bytes_a = encode_png(&overlay_text_blocks(&art_a, 1));
    let (cached_fp, reused1) = ugi.cache_cover_url_fingerprint(url_cn, &cn_bytes_a).unwrap();
    assert!(!reused1);
    let (_, reused2) = ugi.cache_cover_url_fingerprint(url_cn, &cn_bytes_a).unwrap();
    assert!(reused2, "Second extraction on same URL reuses cached 176 B fingerprint");
    assert_eq!(cached_fp.to_raw_bytes().len(), 176);

    // Now match a new gallery passing ONLY `cover_url` (`cover_bytes: None`, simulating raw cover file evicted!)
    let out_after_evict = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 12,
                provider_id: "jm".into(),
                native_id: "a_evicted".into(),
                token: "tae".into(),
                title: "封面文件已淘汰后的纯指纹匹配".into(),
                pages: Some(24),
                language: Some("chinese".into()),
                cover_url: Some(url_cn.into()),
                cover_bytes: None,
                protected: false,
            },
            Some(0.75),
            Some(&mgr),
            None,
        )
        .unwrap();
    assert!(out_after_evict.reused_cached_fingerprint);
    assert_eq!(
        out_after_evict.work_id, out_a.work_id,
        "Persisted 176 B fingerprint MUST still match Work A even when original cover file is deleted!"
    );

    // Parallel batch commit with shuffled order still produces deterministic scan_order result
    let dir2 = tempfile::tempdir().unwrap();
    let ugi2 = UgiService::open_dir(dir2.path().to_path_buf());
    let batch = vec![
        CoverScanInput {
            scan_order: 30,
            provider_id: "ht".into(),
            native_id: "c_par".into(),
            token: "t".into(),
            title: "C".into(),
            pages: None,
            language: None,
            cover_url: None,
            cover_bytes: Some(encode_png(&cover_c_img)),
            protected: false,
        },
        CoverScanInput {
            scan_order: 20,
            provider_id: "nh".into(),
            native_id: "b_par".into(),
            token: "t".into(),
            title: "B".into(),
            pages: None,
            language: None,
            cover_url: None,
            cover_bytes: Some(bytes_b.clone()),
            protected: false,
        },
        CoverScanInput {
            scan_order: 10,
            provider_id: "eh".into(),
            native_id: "a_par".into(),
            token: "t".into(),
            title: "A".into(),
            pages: None,
            language: None,
            cover_url: None,
            cover_bytes: Some(bytes_a.clone()),
            protected: false,
        },
    ];
    let committed = ugi2.commit_cover_scan_batch(&utd, batch, Some(0.75), None, None);
    let wid_a = committed[0].2.as_ref().unwrap().work_id.clone();
    let wid_b = committed[1].2.as_ref().unwrap().work_id.clone();
    let wid_c = committed[2].2.as_ref().unwrap().work_id.clone();
    assert_ne!(wid_a, wid_b);
    assert_eq!(wid_c, wid_a, "Parallel batch commits deterministically by scan_order ASC -> C joins A");

    // Test 13: Concurrent multi-threaded matches + queue refreshes execute atomically!
    let mut handles = Vec::new();
    for t in 0..8usize {
        let ugi_t = ugi.clone();
        let mgr_t = mgr.clone();
        let utd_dir = dir.path().to_path_buf();
        let img_bytes = bytes_a.clone();
        handles.push(std::thread::spawn(move || {
            let utd_local = UtdService::open_dir(utd_dir);
            ugi_t
                .match_and_register_cover(
                    &utd_local,
                    &CoverScanInput {
                        scan_order: 100 + t as u64,
                        provider_id: format!("p{t}"),
                        native_id: format!("conc_{t}"),
                        token: "tok".into(),
                        title: format!("Concurrent Mirror {}", (b'A' + t as u8) as char),
                        pages: Some(24),
                        language: Some("chinese".into()),
                        cover_url: None,
                        cover_bytes: Some(img_bytes),
                        protected: false,
                    },
                    Some(0.75),
                    Some(&mgr_t),
                    None,
                )
                .unwrap()
        }));
    }
    for h in handles {
        let res = h.join().unwrap();
        assert_eq!(res.work_id, out_a.work_id, "All concurrent matches atomically resolve to Work A");
    }
}

// ============================================================================
// Tests 10, 11, 12, 13, 14, 15 (Cache):
// No 64 MB UGI cap, 55/20/2/12/8/3% Dynamic Borrowing, Independent Per-Category Pop Queues,
// Over-Quota-First Global Pop Out (95% -> 85%), Concurrent Reservations & Business Data Safety
// ============================================================================
#[test]
fn dynamic_proportional_quotas_borrowing_per_category_queues_over_quota_pop_out_and_protection() {
    let dir = tempfile::tempdir().unwrap();
    let mgr = Arc::new(GlobalCacheManager::open(dir.path().join("cache")));
    let utd = UtdService::open_dir(dir.path().to_path_buf());
    let ugi = UgiService::open_dir(dir.path().to_path_buf());

    // Verify default 6-category proportional soft quotas sum to 100%
    let quota_sum = QUOTA_IMAGE + QUOTA_COVER + QUOTA_PATH + QUOTA_UGI + QUOTA_VISUAL + QUOTA_SEARCH;
    assert!((quota_sum - 1.0).abs() < 1e-9);

    let max_bytes: u64 = 100 * 1024 * 1024; // 100 MB test budget (High = 95 MB, Low = 85 MB)

    // Test 10 & 11: Dynamic borrowing below High Watermark (95%)!
    // UGI (target 12% = 12 MB) and Cover (target 20% = 20 MB) BOTH exceed their soft ratios
    // (UGI borrows 20 MB, Cover borrows 35 MB, Image uses 30 MB -> total 85 MB < 95 MB)!
    // Zero forced eviction occurs because global space is still available!
    for i in 0..4 {
        mgr.register_write(&format!("ugi:wk:u{i}"), "ugi", 5 * 1024 * 1024, None, false, None);
    }
    for i in 0..7 {
        mgr.register_write(&format!("cov:c{i}"), "cover", 5 * 1024 * 1024, None, false, None);
    }
    for i in 0..6 {
        mgr.register_write(&format!("img:i{i}"), "image", 5 * 1024 * 1024, None, false, None);
    }
    // 85 MB < 95 MB High Watermark -> ZERO eviction even though UGI (20%) > 12% and Cover (35%) > 20%!
    let evicted_below_high = mgr.pop_out_to_target(0, max_bytes, None, &[]);
    assert!(
        evicted_below_high.is_empty(),
        "Categories MUST freely borrow unused space below 95% without forced eviction!"
    );

    // Test 12: Independent Per-Category Pop Queues: promoting an item in `cover` moves it to
    // `cover`'s Protected queue without affecting `image` or `ugi` queues!
    mgr.record_access("cov:c0", false);
    assert_eq!(mgr.entry_tier("cov:c0"), Some(QueueTier::Protected));
    assert_eq!(mgr.category_queue_order("cover", QueueTier::Protected), vec!["cov:c0"]);
    assert!(mgr.category_queue_order("image", QueueTier::Protected).is_empty());

    // Test 13: Now push total usage to 96 MB (>= 95% High Watermark) by adding 11 MB of `cover`
    // (Cover = 46 MB / 20 MB target = 2.30x over quota; UGI = 20 MB / 12 MB = 1.67x; Image = 30 MB / 55 MB = 0.55x under quota!)
    mgr.register_write("cov:c_extra1", "cover", 6 * 1024 * 1024, None, false, None);
    mgr.register_write("cov:c_extra2", "cover", 5 * 1024 * 1024, None, false, None);

    let evicted = mgr.pop_out_to_target(0, max_bytes, None, &[]);
    assert!(!evicted.is_empty(), "Crossing 95% High Watermark must trigger Global Pop Out down to <= 85%");
    // EVERY evicted object MUST come from the most over-quota category (`cover` at 2.3x, then `ugi` if still over),
    // and ZERO objects from under-quota `image` (0.55x)!
    assert!(
        evicted.iter().all(|e| e.cache_type != "image"),
        "Under-quota `image` category MUST NOT be evicted while over-quota `cover`/`ugi` have evictable items: {:?}",
        evicted
    );
    assert_eq!(
        evicted[0].cache_type, "cover",
        "Most over-quota category (`cover` 2.3x) MUST be evicted FIRST!"
    );
    assert!(
        mgr.has_entry("cov:c0"),
        "Protected high-value item in `cover` survives while Probation items are popped first!"
    );

    // Verify per-category diagnostics report accurate ratios, queue counts, and cumulative evictions
    let diag = mgr.diagnostics(85 * 1024 * 1024, 0, max_bytes, &[]);
    let cov_diag = diag.per_type.iter().find(|p| p.id == "cover").unwrap();
    assert!((cov_diag.target_ratio - QUOTA_COVER).abs() < 1e-9);
    assert!(cov_diag.evictions >= 1, "Cover category tracks its own cumulative eviction count");

    // Test 14: Concurrent atomic reservations never breach 100% Hard Limit!
    let cap_small = 10 * 1024 * 1024u64;
    let mgr_conc = Arc::new(GlobalCacheManager::open(dir.path().join("cache_conc")));
    let mut r_handles = Vec::new();
    for _ in 0..10 {
        let m = mgr_conc.clone();
        r_handles.push(std::thread::spawn(move || {
            let r = m.try_reserve(3 * 1024 * 1024, 0, cap_small);
            let ok = r.is_some();
            if let Some(res) = r {
                std::thread::sleep(std::time::Duration::from_millis(15));
                drop(res);
            }
            ok
        }));
    }
    let granted: usize = r_handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .filter(|&ok| ok)
        .count();
    assert!(granted <= 3, "At most 3 concurrent 3MB reservations fit in 10MB cap (got {granted})");
    assert_eq!(mgr_conc.reserved_bytes(), 0, "RAII drops release all reserved bytes cleanly");

    // Test 15: Clearing reclaimable UGI cache preserves all protected business Work identities & Anchor Fingerprints!
    let sample_cover = encode_png(&make_synthetic_cover(999, 256, 256));
    let prot_out = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 1,
                provider_id: "eh".into(),
                native_id: "prot_1".into(),
                token: "tp".into(),
                title: "[FavAuthor] Protected Favorite Book".into(),
                pages: Some(32),
                language: Some("chinese".into()),
                cover_url: Some("https://img.test/prot.png".into()),
                cover_bytes: Some(sample_cover.clone()),
                protected: true,
            },
            Some(0.75),
            None,
            None,
        )
        .unwrap();
    let temp_out = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 2,
                provider_id: "nh".into(),
                native_id: "temp_1".into(),
                token: "tt".into(),
                title: "[TempAuthor] Temporary Unprotected Book".into(),
                pages: Some(20),
                language: Some("japanese".into()),
                cover_url: Some("https://img.test/temp.png".into()),
                cover_bytes: Some(encode_png(&make_synthetic_cover(888, 256, 256))),
                protected: false,
            },
            Some(0.75),
            None,
            None,
        )
        .unwrap();
    let prot_anchor = ugi.get_work_anchor_fingerprint(&prot_out.work_id).unwrap();

    let stats_after = ugi.clear_reclaimable().unwrap();
    assert_eq!(stats_after.temporary_works, 0, "Temporary UGI works cleared");
    assert_eq!(stats_after.protected_works, 1, "Protected business Work strictly preserved");
    assert_eq!(
        ugi.lookup_work_id("eh", "prot_1").as_deref(),
        Some(prot_out.work_id.as_str())
    );
    assert_eq!(
        ugi.get_work_anchor_fingerprint(&prot_out.work_id),
        Some(prot_anchor),
        "Protected Work's fixed Anchor Fingerprint strictly survives cache cleanup!"
    );
    assert!(ugi.lookup_work_id("nh", "temp_1").is_none());
    assert!(!ugi.evict_work_cache_entry(&prot_out.work_id), "Pop Out refuses to evict protected Work");
    let _ = temp_out;
}

#[test]
fn page_diff_12_or_more_blocks_merge_and_continues_searching_subsequent_candidates() {
    use eh_web::models::GallerySummary;
    use eh_web::search::ranking::{WrrfConfig, fuse_weighted_rrf};
    use serde_json::Map;

    let dir = tempfile::tempdir().unwrap();
    let utd = UtdService::open_dir(dir.path().to_path_buf());
    let ugi = UgiService::open_dir(dir.path().to_path_buf());

    // 1. Cover Image Match (`match_and_register_cover`):
    //    Work A (20p) and Work B (35p) share the exact same cover artwork.
    //    Because |35 - 20| = 15 >= 12, Work B MUST NOT merge with Work A.
    //    Incoming Work C (33p) with the same cover skips Work A (|33 - 20| = 13 >= 12)
    //    and continues scanning in scan order to merge with Work B (|33 - 35| = 2 < 12)!
    let shared_cover = encode_png(&make_synthetic_cover(1234, 256, 256));
    let wa = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 1,
                provider_id: "eh".into(),
                native_id: "p20".into(),
                token: "t1".into(),
                title: "[PageAuthor] Same Cover Short Edition".into(),
                pages: Some(20),
                language: Some("japanese".into()),
                cover_url: None,
                cover_bytes: Some(shared_cover.clone()),
                protected: false,
            },
            Some(0.75),
            None,
            None,
        )
        .unwrap();
    let wb = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 2,
                provider_id: "nh".into(),
                native_id: "p35".into(),
                token: "t2".into(),
                title: "[PageAuthor] Same Cover Extended Edition".into(),
                pages: Some(35),
                language: Some("chinese".into()),
                cover_url: None,
                cover_bytes: Some(shared_cover.clone()),
                protected: false,
            },
            Some(0.75),
            None,
            None,
        )
        .unwrap();
    assert_ne!(wa.work_id, wb.work_id, "15-page diff (>=12) must block cover merge");

    let wc = ugi
        .match_and_register_cover(
            &utd,
            &CoverScanInput {
                scan_order: 3,
                provider_id: "jm".into(),
                native_id: "p33".into(),
                token: "t3".into(),
                title: "[PageAuthor] Same Cover Extended CN".into(),
                pages: Some(33),
                language: Some("chinese".into()),
                cover_url: None,
                cover_bytes: Some(shared_cover.clone()),
                protected: false,
            },
            Some(0.75),
            None,
            None,
        )
        .unwrap();
    assert_eq!(
        wc.work_id, wb.work_id,
        "Work C (33p) must skip Work A (20p, diff=13>=12) and continue matching Work B (35p, diff=2<12)"
    );

    // 2. Text/Metadata Aggregation (`aggregate_candidates`):
    //    Boundary check: diff == 12 does NOT merge; diff == 11 DOES merge; skips first incompatible cluster!
    let mk_g = |pid: &str, gid: &str, title: &str, pages: u64| GallerySummary {
        provider_id: pid.into(),
        gid: gid.into(),
        token: format!("tok_{gid}"),
        title: title.into(),
        title_jpn: None,
        thumb: None,
        category: Some("Doujinshi".into()),
        language: Some("chinese".into()),
        uploader: None,
        pages: Some(pages),
        rating: Some(4.5),
        favorites: Some(50),
        posted: None,
        native_rank: 0,
        extra: Map::new(),
    };

    let clusters = ugi.aggregate_candidates(
        &utd,
        &[
            (mk_g("eh", "m1", "[SameArtist] Identical Title Work", 20), vec![], None),
            (mk_g("nh", "m2", "[SameArtist] Identical Title Work", 32), vec![], None), // diff=12 -> separate!
            (mk_g("jm", "m3", "[SameArtist] Identical Title Work", 43), vec![], None), // vs 20p diff=23 (skip), vs 32p diff=11 -> merges with m2!
        ],
    );
    assert_eq!(clusters.len(), 2, "20p and 32p must stay separate (diff=12), while 43p skips 20p and merges with 32p (diff=11)");
    let c_short = clusters.iter().find(|c| c.representative.gid == "m1").unwrap();
    let c_long = clusters.iter().find(|c| c.representative.gid == "m2").unwrap();
    assert_eq!(c_short.sources, vec!["eh"]);
    assert!(c_long.sources.contains(&"nh".to_string()) && c_long.sources.contains(&"jm".to_string()));

    // 3. WRRF Title Dedup (`fuse_weighted_rrf`):
    let fused = fuse_weighted_rrf(
        &[
            ("eh".into(), 1.0, vec![mk_g("eh", "r1", "[SameArtist] WRRF Same Title", 20)]),
            ("nh".into(), 1.0, vec![mk_g("nh", "r2", "[SameArtist] WRRF Same Title", 36)]),
            ("jm".into(), 1.0, vec![mk_g("jm", "r3", "[SameArtist] WRRF Same Title", 34)]),
        ],
        WrrfConfig::default(),
    );
    assert_eq!(fused.len(), 2, "WRRF must not merge 20p with 36p (diff=16>=12), and 34p must continue to merge with 36p");
    let r_long = fused.iter().find(|x| x.gallery.gid == "r2").unwrap();
    assert!(r_long.sources.contains(&"nh".to_string()) && r_long.sources.contains(&"jm".to_string()));
}
