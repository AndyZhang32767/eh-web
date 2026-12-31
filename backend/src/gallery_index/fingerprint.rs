//! CPU Cover Image Feature Extraction & Geometric Verification for UGI.
//!
//! Provides an independent image-matching channel alongside text matching without requiring
//! neural networks (CNN/DINOv2/OCR):
//! 1. SHA256 file fingerprint (32 B)
//! 2. Global 64-bit 2D-DCT pHash (8 B)
//! 3. Global 64-bit dHash (8 B)
//! 4. 4x4 grid block pHash (16 * 8 B = 128 B) -> exact 176 B raw feature payload
//! 5. On-demand CPU ORB (FAST-9 + Harris + Intensity Centroid + 256-bit Rotated BRIEF)
//!    + RANSAC 2D similarity geometric consistency verification & aligned block scoring.
//!
//! Designed to match covers across JP->CN text replacement, typography/watermark changes,
//! JPEG recompression, resizing, and partial cropping while strictly rejecting blank/solid
//! backgrounds, plain borders, and different artworks that merely share a visual style.

use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, GrayImage, ImageDecoder, Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Mutex;

pub const FINGERPRINT_ALGO_VERSION: u32 = 1;
pub const BASIC_FINGERPRINT_RAW_BYTES: usize = 176; // 32 + 8 + 8 + 128
pub const DEFAULT_COVER_MATCH_THRESHOLD: f64 = 0.75;

const CANON_SIZE: u32 = 256;
const GRID_DIM: usize = 4;
const BLOCK_COUNT: usize = GRID_DIM * GRID_DIM; // 16
const BLOCK_SIZE: u32 = CANON_SIZE / (GRID_DIM as u32); // 64
const MIN_BLOCK_STDDEV: f64 = 8.0;
const MIN_BLOCK_GRADIENT: f64 = 4.0;
const MIN_VALID_TEXTURE_BLOCKS: u32 = 6;
const MAX_ORB_KEYPOINTS: usize = 280;
const ORB_CACHE_MAX_ENTRIES: usize = 256;

/// Basic 176-byte cover feature payload persisted in UGI (zero cover image duplication).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BasicCoverFingerprint {
    pub sha256: [u8; 32],
    pub global_phash: u64,
    pub global_dhash: u64,
    pub block_phashes: [u64; BLOCK_COUNT],
    /// Bit `i` (0..16) is 1 iff block `i` has sufficient luminance variance & edge texture
    /// (prevents blank/solid-color areas or flat borders from inflating match scores).
    pub valid_block_mask: u16,
    pub algo_version: u32,
    pub width: u32,
    pub height: u32,
}

impl BasicCoverFingerprint {
    /// Serializes the exact 176-byte raw feature payload:
    /// `[sha256: 32 B][global_phash: 8 B][global_dhash: 8 B][block_phashes: 128 B]`.
    pub fn to_raw_bytes(&self) -> [u8; BASIC_FINGERPRINT_RAW_BYTES] {
        let mut out = [0u8; BASIC_FINGERPRINT_RAW_BYTES];
        out[0..32].copy_from_slice(&self.sha256);
        out[32..40].copy_from_slice(&self.global_phash.to_le_bytes());
        out[40..48].copy_from_slice(&self.global_dhash.to_le_bytes());
        for (i, h) in self.block_phashes.iter().enumerate() {
            let off = 48 + i * 8;
            out[off..off + 8].copy_from_slice(&h.to_le_bytes());
        }
        out
    }

    /// Deserializes the 176-byte raw feature payload alongside metadata columns.
    pub fn from_raw_bytes(
        raw: &[u8],
        valid_block_mask: u16,
        algo_version: u32,
        width: u32,
        height: u32,
    ) -> Option<Self> {
        if raw.len() != BASIC_FINGERPRINT_RAW_BYTES {
            return None;
        }
        let mut sha256 = [0u8; 32];
        sha256.copy_from_slice(&raw[0..32]);
        let global_phash = u64::from_le_bytes(raw[32..40].try_into().ok()?);
        let global_dhash = u64::from_le_bytes(raw[40..48].try_into().ok()?);
        let mut block_phashes = [0u64; BLOCK_COUNT];
        for (i, slot) in block_phashes.iter_mut().enumerate() {
            let off = 48 + i * 8;
            *slot = u64::from_le_bytes(raw[off..off + 8].try_into().ok()?);
        }
        Some(Self {
            sha256,
            global_phash,
            global_dhash,
            block_phashes,
            valid_block_mask,
            algo_version,
            width,
            height,
        })
    }

    pub fn sha256_hex(&self) -> String {
        hex::encode(self.sha256)
    }

    pub fn valid_block_count(&self) -> u32 {
        self.valid_block_mask.count_ones()
    }
}

/// On-demand CPU ORB keypoint + 256-bit rotated BRIEF descriptor.
#[derive(Clone, Debug)]
pub struct OrbKeypoint {
    pub x: f32,
    pub y: f32,
    pub angle: f32,
    pub response: f32,
    pub desc: [u64; 4], // 256-bit binary descriptor
}

#[derive(Clone, Debug)]
pub struct OrbDescriptorSet {
    pub sha256: [u8; 32],
    pub algo_version: u32,
    pub keypoints: Vec<OrbKeypoint>,
}

/// Bounded in-memory cache for on-demand ORB features (keyed by `(sha256, algo_version)`).
#[derive(Default)]
pub struct OrbFeatureCache {
    inner: Mutex<HashMap<([u8; 32], u32), (u64, OrbDescriptorSet)>>,
}

impl OrbFeatureCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get_or_extract(
        &self,
        sha256: [u8; 32],
        gray_256: &GrayImage,
    ) -> OrbDescriptorSet {
        let key = (sha256, FINGERPRINT_ALGO_VERSION);
        {
            let mut guard = self.inner.lock().unwrap();
            if let Some((last_used, set)) = guard.get_mut(&key) {
                *last_used = crate::now();
                return set.clone();
            }
        }
        let extracted = extract_orb_descriptors(sha256, gray_256);
        let mut guard = self.inner.lock().unwrap();
        while guard.len() >= ORB_CACHE_MAX_ENTRIES {
            if let Some(oldest) = guard
                .iter()
                .min_by_key(|(_, (ts, _))| *ts)
                .map(|(k, _)| *k)
            {
                guard.remove(&oldest);
            } else {
                break;
            }
        }
        guard.insert(key, (crate::now(), extracted.clone()));
        extracted
    }

    pub fn clear(&self) {
        self.inner.lock().unwrap().clear();
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverMatchEvidence {
    /// Final normalized content similarity in `[0.0, 1.0]`.
    pub similarity: f64,
    pub matched: bool,
    pub threshold: f64,
    pub exact_sha256: bool,
    pub global_phash_sim: f64,
    pub global_dhash_sim: f64,
    /// Raw 4x4 block match ratio over valid textured blocks (12/16 = 0.75).
    pub block_match_ratio: f64,
    pub valid_blocks_compared: u32,
    pub matched_blocks: u32,
    pub orb_verified: bool,
    pub orb_inliers: usize,
    pub orb_inlier_cells: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aligned_block_ratio: Option<f64>,
    pub algo_version: u32,
}

/// Decodes and standardizes a cover image (EXIF orientation, white alpha-flattening,
/// grayscale normalization, and canonical 256x256 sizing).
pub fn standardize_cover_bytes(bytes: &[u8]) -> Option<(GrayImage, u32, u32)> {
    standardize_with_samples(bytes,None)
}

pub(super) fn standardize_with_samples(bytes:&[u8],sha:Option<&[u8]>) -> Option<(GrayImage,u32,u32)> {
    let img=decode_cover(bytes)?;
    if let Some(hash)=sha {
        crate::search::admission::remember(hash,&img);
    }
    Some(to_standard_gray(img))
}

pub(crate) fn decode_cover(bytes:&[u8])->Option<DynamicImage>{
    if bytes.len() < 16 {
        return None;
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().ok()?;
    let (orig_w, orig_h) = decoder.dimensions();
    if orig_w < 16 || orig_h < 16 || u64::from(orig_w) * u64::from(orig_h) > 64_000_000 {
        return None;
    }
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).ok()?;
    if let Some(ori) = orientation {
        img.apply_orientation(ori);
    }
    Some(img)
}

fn to_standard_gray(img:DynamicImage)->(GrayImage,u32,u32){
    let (w,h)=img.dimensions();

    // Flatten alpha onto neutral white background before converting to luminance
    let rgba = img.into_rgba8();
    let rgb = RgbImage::from_fn(w, h, |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        if a == 255 {
            Rgb([r, g, b])
        } else {
            let blend = |v: u8| {
                ((u16::from(v) * u16::from(a) + 255 * (255 - u16::from(a)) + 127) / 255) as u8
            };
            Rgb([blend(r), blend(g), blend(b)])
        }
    });
    let gray = DynamicImage::ImageRgb8(rgb).into_luma8();
    let canon = image::imageops::resize(&gray, CANON_SIZE, CANON_SIZE, FilterType::Triangle);
    (canon, w, h)
}

/// Extracts the standardized 176-byte basic cover fingerprint from raw image bytes.
pub fn extract_basic_fingerprint(bytes: &[u8]) -> Option<BasicCoverFingerprint> {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let sha_digest = hasher.finalize();
    let mut sha256 = [0u8; 32];
    sha256.copy_from_slice(&sha_digest);

    let (canon, width, height) = standardize_cover_bytes(bytes)?;
    Some(extract_basic_from_gray(sha256, &canon, width, height))
}

/// Extracts the 176-byte basic fingerprint from an already standardized 256x256 grayscale cover.
pub fn extract_basic_from_gray(
    sha256: [u8; 32],
    canon: &GrayImage,
    width: u32,
    height: u32,
) -> BasicCoverFingerprint {
    let global_phash = compute_phash_64(canon);
    let global_dhash = compute_dhash_64(canon);

    let mut block_phashes = [0u64; BLOCK_COUNT];
    let mut valid_block_mask = 0u16;

    for by in 0..GRID_DIM {
        for bx in 0..GRID_DIM {
            let idx = by * GRID_DIM + bx;
            let x0 = (bx as u32) * BLOCK_SIZE;
            let y0 = (by as u32) * BLOCK_SIZE;
            let sub = image::imageops::crop_imm(canon, x0, y0, BLOCK_SIZE, BLOCK_SIZE).to_image();
            if block_has_valid_texture(&sub) {
                valid_block_mask |= 1u16 << idx;
            }
            block_phashes[idx] = compute_phash_64(&sub);
        }
    }

    BasicCoverFingerprint {
        sha256,
        global_phash,
        global_dhash,
        block_phashes,
        valid_block_mask,
        algo_version: FINGERPRINT_ALGO_VERSION,
        width,
        height,
    }
}

/// Checks whether a 64x64 block contains genuine visual texture rather than solid/blank fill.
fn block_has_valid_texture(sub: &GrayImage) -> bool {
    let (w, h) = sub.dimensions();
    let n = (w as usize) * (h as usize);
    if n == 0 {
        return false;
    }
    let mut sum = 0.0f64;
    let mut sum_sq = 0.0f64;
    for p in sub.pixels() {
        let v = p.0[0] as f64;
        sum += v;
        sum_sq += v * v;
    }
    let mean = sum / (n as f64);
    let var = (sum_sq / (n as f64) - mean * mean).max(0.0);
    let stddev = var.sqrt();
    if stddev < MIN_BLOCK_STDDEV {
        return false;
    }
    // Also verify non-trivial local gradient energy (rejects smooth uniform gradients/borders)
    let mut grad_sum = 0.0f64;
    let mut grad_cnt = 0usize;
    for y in 0..h.saturating_sub(1) {
        for x in 0..w.saturating_sub(1) {
            let v = sub.get_pixel(x, y).0[0] as f64;
            let gx = (sub.get_pixel(x + 1, y).0[0] as f64 - v).abs();
            let gy = (sub.get_pixel(x, y + 1).0[0] as f64 - v).abs();
            grad_sum += gx + gy;
            grad_cnt += 1;
        }
    }
    let mean_grad = if grad_cnt > 0 {
        grad_sum / (grad_cnt as f64)
    } else {
        0.0
    };
    mean_grad >= MIN_BLOCK_GRADIENT
}

/// 64-bit 2D-DCT perceptual hash (32x32 input -> top-left 8x8 low-frequency AC coefficients).
fn compute_phash_64(img: &GrayImage) -> u64 {
    let small = image::imageops::resize(img, 32, 32, FilterType::Triangle);
    let mut vals = [[0.0f64; 32]; 32];
    for y in 0..32 {
        for x in 0..32 {
            vals[y][x] = small.get_pixel(x as u32, y as u32).0[0] as f64;
        }
    }

    // Separable 1D DCT along rows (only need first 8 frequencies!)
    let mut cos_table = [[0.0f64; 32]; 8];
    for u in 0..8 {
        for x in 0..32 {
            cos_table[u][x] = (std::f64::consts::PI * ((2 * x + 1) as f64) * (u as f64) / 64.0).cos();
        }
    }

    let mut row_dct = [[0.0f64; 8]; 32];
    for y in 0..32 {
        for u in 0..8 {
            let mut acc = 0.0;
            for x in 0..32 {
                acc += vals[y][x] * cos_table[u][x];
            }
            row_dct[y][u] = acc;
        }
    }

    let mut dct_8x8 = [0.0f64; 64];
    for v in 0..8 {
        for u in 0..8 {
            let mut acc = 0.0;
            for y in 0..32 {
                acc += row_dct[y][u] * cos_table[v][y];
            }
            dct_8x8[v * 8 + u] = acc;
        }
    }

    // Use median of the 63 AC coefficients (excluding DC at index 0)
    let mut ac: Vec<f64> = dct_8x8[1..64].to_vec();
    ac.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let median = ac[ac.len() / 2];

    let mut hash = 0u64;
    for (i, &coeff) in dct_8x8.iter().enumerate() {
        if i == 0 {
            // Bit 0: set if DC energy above mid-gray baseline (kept subtle; AC bits dominate)
            if coeff > 0.0 {
                hash |= 1u64;
            }
        } else if coeff > median {
            hash |= 1u64 << i;
        }
    }
    hash
}

/// 64-bit horizontal difference hash (9x8 grayscale gradients).
fn compute_dhash_64(img: &GrayImage) -> u64 {
    let small = image::imageops::resize(img, 9, 8, FilterType::Triangle);
    let mut hash = 0u64;
    let mut bit = 0u32;
    for y in 0..8 {
        for x in 0..8 {
            let l = small.get_pixel(x, y).0[0];
            let r = small.get_pixel(x + 1, y).0[0];
            if l > r {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

#[inline]
pub fn hash_similarity(a: u64, b: u64) -> f64 {
    let dist = (a ^ b).count_ones() as f64;
    (1.0 - dist / 64.0).clamp(0.0, 1.0)
}

/// Fast candidate comparison using ONLY the persisted 176-byte basic fingerprints
/// (works even after the original cover image files have been evicted from cover cache!).
pub fn compare_basic_fingerprints(
    a: &BasicCoverFingerprint,
    b: &BasicCoverFingerprint,
    threshold: f64,
) -> CoverMatchEvidence {
    let threshold = threshold.clamp(0.50, 0.99);
    if a.sha256 == b.sha256 {
        return CoverMatchEvidence {
            similarity: 1.0,
            matched: true,
            threshold,
            exact_sha256: true,
            global_phash_sim: 1.0,
            global_dhash_sim: 1.0,
            block_match_ratio: 1.0,
            valid_blocks_compared: a.valid_block_count().max(b.valid_block_count()),
            matched_blocks: a.valid_block_count().max(b.valid_block_count()),
            orb_verified: false,
            orb_inliers: 0,
            orb_inlier_cells: 0,
            aligned_block_ratio: None,
            algo_version: FINGERPRINT_ALGO_VERSION,
        };
    }

    let g_phash = hash_similarity(a.global_phash, b.global_phash);
    let g_dhash = hash_similarity(a.global_dhash, b.global_dhash);

    // Evaluate ONLY textured blocks (union of valid masks). Blank == blank NEVER counts as a match!
    let union_mask = a.valid_block_mask | b.valid_block_mask;
    let both_mask = a.valid_block_mask & b.valid_block_mask;
    let valid_union = union_mask.count_ones();
    let valid_both = both_mask.count_ones();

    // Reject solid-color / blank / plain-border images that lack real visual texture
    if valid_union < MIN_VALID_TEXTURE_BLOCKS || valid_both < MIN_VALID_TEXTURE_BLOCKS {
        return CoverMatchEvidence {
            similarity: 0.0,
            matched: false,
            threshold,
            exact_sha256: false,
            global_phash_sim: g_phash,
            global_dhash_sim: g_dhash,
            block_match_ratio: 0.0,
            valid_blocks_compared: valid_union,
            matched_blocks: 0,
            orb_verified: false,
            orb_inliers: 0,
            orb_inlier_cells: 0,
            aligned_block_ratio: None,
            algo_version: FINGERPRINT_ALGO_VERSION,
        };
    }

    let mut matched_blocks = 0u32;
    let mut soft_credit = 0.0f64;
    for i in 0..BLOCK_COUNT {
        let bit = 1u16 << i;
        if (union_mask & bit) == 0 {
            continue;
        }
        if (both_mask & bit) == 0 {
            // One image has artwork here while the other is blank -> mismatch
            continue;
        }
        let dist = (a.block_phashes[i] ^ b.block_phashes[i]).count_ones();
        if dist <= 12 {
            // Strong block match (tolerates JPEG recompression, resize, light watermark)
            matched_blocks += 1;
            soft_credit += 1.0;
        } else if dist <= 18 {
            // Partial credit for moderately altered block (heavier watermark / edge text)
            soft_credit += (18 - dist) as f64 / 12.0;
        }
    }

    // Strict discrete ratio: 12/16 valid textured blocks = exact 0.7500!
    // Soft credit gives minor tolerance only when global pHash strongly corroborates.
    let discrete_ratio = (matched_blocks as f64) / (valid_union as f64);
    let soft_ratio = (soft_credit / (valid_union as f64)).clamp(0.0, 1.0);

    // Prevent false positives when global structure completely disagrees
    let similarity = if g_phash < 0.52 && discrete_ratio < 0.75 {
        (discrete_ratio * 0.6 + g_phash * 0.4).min(0.65)
    } else if g_phash >= 0.78 && soft_ratio > discrete_ratio {
        // Slight boost capped so 11/16 clean blocks with 5 totally replaced blocks stay below 0.75
        (discrete_ratio + (soft_ratio - discrete_ratio) * 0.35).min(1.0)
    } else {
        discrete_ratio
    };

    CoverMatchEvidence {
        similarity,
        matched: similarity + 1e-9 >= threshold,
        threshold,
        exact_sha256: false,
        global_phash_sim: g_phash,
        global_dhash_sim: g_dhash,
        block_match_ratio: discrete_ratio,
        valid_blocks_compared: valid_union,
        matched_blocks,
        orb_verified: false,
        orb_inliers: 0,
        orb_inlier_cells: 0,
        aligned_block_ratio: None,
        algo_version: FINGERPRINT_ALGO_VERSION,
    }
}

/// Checks whether a pair of basic fingerprints warrants on-demand ORB + RANSAC verification
/// (e.g., partial crop, heavy watermark, or borderline block match).
pub fn needs_orb_verification(ev: &CoverMatchEvidence) -> bool {
    if ev.exact_sha256 {
        return false;
    }
    if ev.valid_blocks_compared < MIN_VALID_TEXTURE_BLOCKS {
        return false;
    }
    // Recall for ORB verification if already borderline OR global pHash hints similarity OR partial crop
    !ev.matched && (ev.block_match_ratio >= 0.30 || ev.global_phash_sim >= 0.56 || ev.global_dhash_sim >= 0.58)
}

/// Full cover comparison combining 4x4 block pHash + on-demand CPU ORB + RANSAC geometric
/// consistency verification (handles local cropping, scaling, watermarks, and JP->CN text swap).
pub fn compare_covers_with_orb(
    fp_a: &BasicCoverFingerprint,
    gray_a: Option<&GrayImage>,
    fp_b: &BasicCoverFingerprint,
    gray_b: Option<&GrayImage>,
    orb_cache: Option<&OrbFeatureCache>,
    threshold: f64,
) -> CoverMatchEvidence {
    let mut ev = compare_basic_fingerprints(fp_a, fp_b, threshold);
    if ev.exact_sha256 || ev.valid_blocks_compared < MIN_VALID_TEXTURE_BLOCKS {
        return ev;
    }

    let (Some(ga), Some(gb)) = (gray_a, gray_b) else {
        return ev;
    };

    // Run ORB+RANSAC whenever basic match is not yet confirmed (handles local crops/watermarks)
    // OR when basic match is in the borderline [0.70, 0.85) band to confirm geometric consistency.
    let should_run_orb = !ev.matched || ev.similarity < 0.85;
    if !should_run_orb {
        return ev;
    }

    let orb_a = match orb_cache {
        Some(c) => c.get_or_extract(fp_a.sha256, ga),
        None => extract_orb_descriptors(fp_a.sha256, ga),
    };
    let orb_b = match orb_cache {
        Some(c) => c.get_or_extract(fp_b.sha256, gb),
        None => extract_orb_descriptors(fp_b.sha256, gb),
    };

    let Some(ransac) = verify_orb_ransac(&orb_a.keypoints, &orb_b.keypoints) else {
        // If basic pHash was already >= threshold (e.g. 12/16 clean blocks on low-corner art),
        // trust strong block match when global pHash corroborates; otherwise keep non-match.
        return ev;
    };

    ev.orb_verified = true;
    ev.orb_inliers = ransac.inliers;
    ev.orb_inlier_cells = ransac.inlier_cells;

    // Require meaningful geometric consensus distributed across the cover (blocks same-style false matches!)
    if ransac.inliers >= 10 && ransac.inlier_cells >= 5 {
        // Warp/sample image B into image A's frame using the RANSAC similarity transform
        // and evaluate aligned 4x4 block pHash on overlapping textured blocks!
        if let Some((aligned_ratio, aligned_matched, aligned_valid)) =
            evaluate_aligned_blocks(ga, gb, &ransac.transform)
        {
            ev.aligned_block_ratio = Some(aligned_ratio);
            // Only upgrade similarity when BOTH geometric consensus AND aligned pixel content agree!
            if aligned_valid >= MIN_VALID_TEXTURE_BLOCKS {
                // Blend aligned block content ratio with spatial RANSAC coverage bonus (capped cleanly)
                let geom_conf = ((ransac.inlier_cells as f64) / 10.0).min(1.0);
                let combined = (aligned_ratio * 0.90 + geom_conf * 0.10).min(1.0);
                if combined > ev.similarity {
                    ev.similarity = combined;
                    ev.matched_blocks = ev.matched_blocks.max(aligned_matched);
                }
            }
        }
    }

    ev.matched = ev.similarity + 1e-9 >= ev.threshold;
    ev
}

// ============================================================================
// CPU ORB (FAST-9 + Harris Score + Intensity Centroid + 256-bit Rotated BRIEF)
// ============================================================================

const FAST_CIRCLE: [(i32, i32); 16] = [
    (0, -3), (1, -3), (2, -2), (3, -1),
    (3, 0), (3, 1), (2, 2), (1, 3),
    (0, 3), (-1, 3), (-2, 2), (-3, 1),
    (-3, 0), (-3, -1), (-2, -2), (-1, -3),
];

/// Deterministic 256-pair BRIEF sampling pattern within [-12, 12] radius (generated via LCG).
fn brief_pattern() -> &'static [(i8, i8, i8, i8); 256] {
    static PAT: std::sync::OnceLock<[(i8, i8, i8, i8); 256]> = std::sync::OnceLock::new();
    PAT.get_or_init(|| {
        let mut arr = [(0i8, 0i8, 0i8, 0i8); 256];
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next_coord = || -> i8 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let v = ((seed >> 33) as i32 % 25) - 12;
            v as i8
        };
        for slot in &mut arr {
            let (x1, y1, mut x2, y2) = (next_coord(), next_coord(), next_coord(), next_coord());
            if x1 == x2 && y1 == y2 {
                x2 = (x2 + 3).clamp(-12, 12);
            }
            *slot = (x1, y1, x2, y2);
        }
        arr
    })
}

/// Box-smoothed grayscale (3x3) for noise-tolerant BRIEF intensity tests.
fn smooth_3x3(img: &GrayImage) -> Vec<u8> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    let raw = img.as_raw();
    let mut out = vec![0u8; w * h];
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let sum = u32::from(raw[(y - 1) * w + (x - 1)])
                + u32::from(raw[(y - 1) * w + x])
                + u32::from(raw[(y - 1) * w + (x + 1)])
                + u32::from(raw[y * w + (x - 1)])
                + u32::from(raw[y * w + x])
                + u32::from(raw[y * w + (x + 1)])
                + u32::from(raw[(y + 1) * w + (x - 1)])
                + u32::from(raw[(y + 1) * w + x])
                + u32::from(raw[(y + 1) * w + (x + 1)]);
            out[y * w + x] = (sum / 9) as u8;
        }
    }
    out
}

pub fn extract_orb_descriptors(sha256: [u8; 32], img: &GrayImage) -> OrbDescriptorSet {
    let (w, h) = (img.width() as i32, img.height() as i32);
    let margin = 15;
    if w <= margin * 2 || h <= margin * 2 {
        return OrbDescriptorSet {
            sha256,
            algo_version: FINGERPRINT_ALGO_VERSION,
            keypoints: Vec::new(),
        };
    }

    let raw = img.as_raw();
    let wu = w as usize;
    let fast_thresh: i32 = 16;

    // Step 1: FAST-9 corner detection + non-maximum suppression per 4x4 grid cell
    let mut candidates: Vec<(i32, i32, f32)> = Vec::new();
    for y in margin..(h - margin) {
        for x in margin..(w - margin) {
            let c = raw[(y as usize) * wu + (x as usize)] as i32;
            // Quick 4-cardinal rejection
            let p0 = raw[((y - 3) as usize) * wu + (x as usize)] as i32;
            let p8 = raw[((y + 3) as usize) * wu + (x as usize)] as i32;
            let p4 = raw[(y as usize) * wu + ((x + 3) as usize)] as i32;
            let p12 = raw[(y as usize) * wu + ((x - 3) as usize)] as i32;

            let hi_card = i32::from(p0 > c + fast_thresh)
                + i32::from(p4 > c + fast_thresh)
                + i32::from(p8 > c + fast_thresh)
                + i32::from(p12 > c + fast_thresh);
            let lo_card = i32::from(p0 < c - fast_thresh)
                + i32::from(p4 < c - fast_thresh)
                + i32::from(p8 < c - fast_thresh)
                + i32::from(p12 < c - fast_thresh);
            if hi_card < 3 && lo_card < 3 {
                continue;
            }

            let mut ring = [0i32; 16];
            for (k, &(dx, dy)) in FAST_CIRCLE.iter().enumerate() {
                ring[k] = raw[((y + dy) as usize) * wu + ((x + dx) as usize)] as i32;
            }

            let mut max_hi = 0;
            let mut cur_hi = 0;
            let mut max_lo = 0;
            let mut cur_lo = 0;
            for step in 0..32 {
                let v = ring[step & 15];
                if v > c + fast_thresh {
                    cur_hi += 1;
                    if cur_hi > max_hi {
                        max_hi = cur_hi;
                    }
                } else {
                    cur_hi = 0;
                }
                if v < c - fast_thresh {
                    cur_lo += 1;
                    if cur_lo > max_lo {
                        max_lo = cur_lo;
                    }
                } else {
                    cur_lo = 0;
                }
            }
            if max_hi < 9 && max_lo < 9 {
                continue;
            }

            // Harris corner response over 3x3 window
            let harris = harris_response(raw, wu, x as usize, y as usize);
            if harris > 500.0 {
                candidates.push((x, y, harris));
            }
        }
    }

    // Spatial bucketing across 4x4 grid so keypoints cover the whole artwork evenly
    let mut cell_buckets: [Vec<(i32, i32, f32)>; BLOCK_COUNT] = Default::default();
    for cand in candidates {
        let bx = ((cand.0 as u32) / BLOCK_SIZE).min(3) as usize;
        let by = ((cand.1 as u32) / BLOCK_SIZE).min(3) as usize;
        cell_buckets[by * GRID_DIM + bx].push(cand);
    }

    let per_cell_cap = (MAX_ORB_KEYPOINTS / BLOCK_COUNT).max(12);
    let mut selected: Vec<(i32, i32, f32)> = Vec::with_capacity(MAX_ORB_KEYPOINTS);
    for bucket in &mut cell_buckets {
        bucket.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
        let mut kept: Vec<(i32, i32, f32)> = Vec::new();
        for &(x, y, resp) in bucket.iter() {
            if kept.len() >= per_cell_cap {
                break;
            }
            // Local NMS radius = 5px
            if kept.iter().any(|&(kx, ky, _)| (kx - x).abs() <= 5 && (ky - y).abs() <= 5) {
                continue;
            }
            kept.push((x, y, resp));
        }
        selected.extend(kept);
    }
    selected.sort_by(|a, b| b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal));
    selected.truncate(MAX_ORB_KEYPOINTS);

    // Step 2: Intensity Centroid orientation + 256-bit Rotated BRIEF descriptor
    let smooth = smooth_3x3(img);
    let pat = brief_pattern();
    let mut keypoints = Vec::with_capacity(selected.len());

    for (x, y, response) in selected {
        let mut m10 = 0.0f32;
        let mut m01 = 0.0f32;
        for dy in -7..=7 {
            for dx in -7..=7 {
                if dx * dx + dy * dy <= 49 {
                    let v = smooth[((y + dy) as usize) * wu + ((x + dx) as usize)] as f32;
                    m10 += (dx as f32) * v;
                    m01 += (dy as f32) * v;
                }
            }
        }
        let angle = m01.atan2(m10);
        let (sin_a, cos_a) = angle.sin_cos();

        let mut desc = [0u64; 4];
        for (i, &(px1, py1, px2, py2)) in pat.iter().enumerate() {
            let rx1 = (x as f32 + (px1 as f32) * cos_a - (py1 as f32) * sin_a).round() as i32;
            let ry1 = (y as f32 + (px1 as f32) * sin_a + (py1 as f32) * cos_a).round() as i32;
            let rx2 = (x as f32 + (px2 as f32) * cos_a - (py2 as f32) * sin_a).round() as i32;
            let ry2 = (y as f32 + (px2 as f32) * sin_a + (py2 as f32) * cos_a).round() as i32;

            let v1 = smooth[(ry1.clamp(0, h - 1) as usize) * wu + (rx1.clamp(0, w - 1) as usize)];
            let v2 = smooth[(ry2.clamp(0, h - 1) as usize) * wu + (rx2.clamp(0, w - 1) as usize)];
            if v1 < v2 {
                desc[i >> 6] |= 1u64 << (i & 63);
            }
        }

        keypoints.push(OrbKeypoint {
            x: x as f32,
            y: y as f32,
            angle,
            response,
            desc,
        });
    }

    OrbDescriptorSet {
        sha256,
        algo_version: FINGERPRINT_ALGO_VERSION,
        keypoints,
    }
}

fn harris_response(raw: &[u8], w: usize, x: usize, y: usize) -> f32 {
    let mut sxx = 0.0f32;
    let mut syy = 0.0f32;
    let mut sxy = 0.0f32;
    for dy in -1isize..=1 {
        let yy = (y as isize + dy) as usize;
        for dx in -1isize..=1 {
            let xx = (x as isize + dx) as usize;
            let gx = (raw[yy * w + (xx + 1)] as f32) - (raw[yy * w + (xx - 1)] as f32);
            let gy = (raw[(yy + 1) * w + xx] as f32) - (raw[(yy - 1) * w + xx] as f32);
            sxx += gx * gx;
            syy += gy * gy;
            sxy += gx * gy;
        }
    }
    let det = sxx * syy - sxy * sxy;
    let trace = sxx + syy;
    det - 0.04 * trace * trace
}

#[inline]
fn brief_hamming(a: &[u64; 4], b: &[u64; 4]) -> u32 {
    (a[0] ^ b[0]).count_ones()
        + (a[1] ^ b[1]).count_ones()
        + (a[2] ^ b[2]).count_ones()
        + (a[3] ^ b[3]).count_ones()
}

/// 2D similarity transform mapping point `(x, y)` in A -> `(x', y')` in B:
/// `x' = a*x - b*y + tx`, `y' = b*x + a*y + ty`.
#[derive(Clone, Copy, Debug)]
struct Similarity2D {
    a: f32, // s * cos(theta)
    b: f32, // s * sin(theta)
    tx: f32,
    ty: f32,
}

impl Similarity2D {
    fn apply(&self, x: f32, y: f32) -> (f32, f32) {
        (self.a * x - self.b * y + self.tx, self.b * x + self.a * y + self.ty)
    }

    fn scale(&self) -> f32 {
        (self.a * self.a + self.b * self.b).sqrt()
    }

    fn rotation_rad(&self) -> f32 {
        self.b.atan2(self.a)
    }

    fn from_two_pairs(
        p1: (f32, f32),
        q1: (f32, f32),
        p2: (f32, f32),
        q2: (f32, f32),
    ) -> Option<Self> {
        let dx = p2.0 - p1.0;
        let dy = p2.1 - p1.1;
        let denom = dx * dx + dy * dy;
        if denom < 64.0 {
            return None; // Require >= 8px baseline for stable transform
        }
        let ux = q2.0 - q1.0;
        let uy = q2.1 - q1.1;
        let a = (dx * ux + dy * uy) / denom;
        let b = (dx * uy - dy * ux) / denom;
        let tx = q1.0 - (a * p1.0 - b * p1.1);
        let ty = q1.1 - (b * p1.0 + a * p1.1);
        let tf = Self { a, b, tx, ty };
        let s = tf.scale();
        if !(0.55..=1.85).contains(&s) || tf.rotation_rad().abs() > 0.28 {
            return None;
        }
        Some(tf)
    }
}

struct RansacResult {
    transform: Similarity2D,
    inliers: usize,
    inlier_cells: usize,
}

fn verify_orb_ransac(kp_a: &[OrbKeypoint], kp_b: &[OrbKeypoint]) -> Option<RansacResult> {
    if kp_a.len() < 12 || kp_b.len() < 12 {
        return None;
    }

    // Lowe's ratio test matching (with Hamming cap <= 66 out of 256 bits)
    let mut matches: Vec<((f32, f32), (f32, f32))> = Vec::new();
    for ka in kp_a {
        let mut best_d = u32::MAX;
        let mut second_d = u32::MAX;
        let mut best_idx = 0usize;
        for (j, kb) in kp_b.iter().enumerate() {
            let d = brief_hamming(&ka.desc, &kb.desc);
            if d < best_d {
                second_d = best_d;
                best_d = d;
                best_idx = j;
            } else if d < second_d {
                second_d = d;
            }
        }
        if best_d <= 66 && (best_d as f32) < 0.80 * (second_d as f32) {
            matches.push(((ka.x, ka.y), (kp_b[best_idx].x, kp_b[best_idx].y)));
        }
    }

    if matches.len() < 8 {
        return None;
    }

    // Deterministic RANSAC (240 iterations, 7.0 px reprojection tolerance)
    let n = matches.len();
    let mut seed: u64 = 0xD1B5_4A32_D192_ED03 ^ (n as u64);
    let mut next_idx = || -> usize {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        ((seed >> 33) as usize) % n
    };

    let thresh_sq = 7.0f32 * 7.0f32;
    let mut best_tf: Option<Similarity2D> = None;
    let mut best_inliers = 0usize;
    let mut best_cells = 0usize;

    for _ in 0..240 {
        let i1 = next_idx();
        let mut i2 = next_idx();
        if i1 == i2 {
            i2 = (i1 + 1) % n;
        }
        let (p1, q1) = matches[i1];
        let (p2, q2) = matches[i2];
        let Some(tf) = Similarity2D::from_two_pairs(p1, q1, p2, q2) else {
            continue;
        };

        let mut inliers = 0usize;
        let mut cell_mask = 0u16;
        for &(p, q) in &matches {
            let (px, py) = tf.apply(p.0, p.1);
            let err_sq = (px - q.0) * (px - q.0) + (py - q.1) * (py - q.1);
            if err_sq <= thresh_sq {
                inliers += 1;
                let bx = ((p.0 as u32) / BLOCK_SIZE).min(3) as usize;
                let by = ((p.1 as u32) / BLOCK_SIZE).min(3) as usize;
                cell_mask |= 1u16 << (by * GRID_DIM + bx);
            }
        }
        let cells = cell_mask.count_ones() as usize;
        if inliers > best_inliers || (inliers == best_inliers && cells > best_cells) {
            best_inliers = inliers;
            best_cells = cells;
            best_tf = Some(tf);
        }
    }

    best_tf.map(|transform| RansacResult {
        transform,
        inliers: best_inliers,
        inlier_cells: best_cells,
    })
}

/// Computes the overlapping bounding box in image A that maps inside image B under the
/// RANSAC similarity transform, subdivides that overlap into a 4x4 grid, and evaluates
/// 4x4 block pHash over all aligned textured blocks (handles local cropping cleanly!).
fn evaluate_aligned_blocks(
    ga: &GrayImage,
    gb: &GrayImage,
    tf: &Similarity2D,
) -> Option<(f64, u32, u32)> {
    let (w, h) = (CANON_SIZE as i32, CANON_SIZE as i32);
    let raw_b = gb.as_raw();
    let wu = CANON_SIZE as usize;

    // Find bounding box of pixels in A whose transformed coordinates land inside B
    let mut min_x = w;
    let mut max_x = -1;
    let mut min_y = h;
    let mut max_y = -1;
    for y in (0..h).step_by(4) {
        for x in (0..w).step_by(4) {
            let (qx, qy) = tf.apply(x as f32, y as f32);
            if qx >= 0.0 && qx < (w as f32) && qy >= 0.0 && qy < (h as f32) {
                if x < min_x { min_x = x; }
                if x > max_x { max_x = x; }
                if y < min_y { min_y = y; }
                if y > max_y { max_y = y; }
            }
        }
    }
    if max_x <= min_x || max_y <= min_y {
        return None;
    }
    let ov_w = (max_x - min_x + 1).min(w) as u32;
    let ov_h = (max_y - min_y + 1).min(h) as u32;
    // Require overlap to cover at least 45% of the cover area so tiny coincidental crops cannot match
    if u64::from(ov_w) * u64::from(ov_h) < u64::from(CANON_SIZE) * u64::from(CANON_SIZE) * 45 / 100
        || ov_w < 96
        || ov_h < 96
    {
        return None;
    }

    let cell_w = (ov_w / (GRID_DIM as u32)).max(16);
    let cell_h = (ov_h / (GRID_DIM as u32)).max(16);
    let mut valid_blocks = 0u32;
    let mut matched_blocks = 0u32;

    for by in 0..GRID_DIM {
        for bx in 0..GRID_DIM {
            let x0 = (min_x as u32) + (bx as u32) * cell_w;
            let y0 = (min_y as u32) + (by as u32) * cell_h;
            if x0 + cell_w > CANON_SIZE || y0 + cell_h > CANON_SIZE {
                continue;
            }
            let sub_a = image::imageops::crop_imm(ga, x0, y0, cell_w, cell_h).to_image();
            if !block_has_valid_texture(&sub_a) {
                continue;
            }

            let mut inside_cnt = 0u32;
            let mut sub_b = GrayImage::new(cell_w, cell_h);
            for dy in 0..cell_h {
                for dx in 0..cell_w {
                    let (qx, qy) = tf.apply((x0 + dx) as f32, (y0 + dy) as f32);
                    let xi = qx.round() as i32;
                    let yi = qy.round() as i32;
                    if xi >= 0 && xi < w && yi >= 0 && yi < h {
                        inside_cnt += 1;
                        let px = raw_b[(yi as usize) * wu + (xi as usize)];
                        sub_b.put_pixel(dx, dy, image::Luma([px]));
                    }
                }
            }

            if inside_cnt < (cell_w * cell_h * 75 / 100) {
                continue;
            }
            if !block_has_valid_texture(&sub_b) {
                continue;
            }

            valid_blocks += 1;
            let ha = compute_phash_64(&sub_a);
            let hb = compute_phash_64(&sub_b);
            let dist = (ha ^ hb).count_ones();
            if dist <= 14 {
                matched_blocks += 1;
            }
        }
    }

    if valid_blocks == 0 {
        return None;
    }
    Some(((matched_blocks as f64) / (valid_blocks as f64), matched_blocks, valid_blocks))
}
