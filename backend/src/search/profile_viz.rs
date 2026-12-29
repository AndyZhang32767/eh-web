//! Dynamic Visual Preference Profile Visualization Engine:
//! - Exact 384-d -> 2D PCA projection (dual Gram power iteration with orthogonal deflation)
//!   fitted on real sample embeddings (positive, neutral, and negative share the exact same basis).
//! - Persistent PCA basis reuse + closed-form 2x2 Orthogonal Procrustes alignment on deep refit
//!   so historical snapshots & existing samples never arbitrarily rotate, flip, or rescale.
//! - Multi-timescale 384-d interest centroids (3d instant, 14d current, 90d long-term) and
//!   EMA-smoothed 384-d movement direction vector projected to 2D.
//! - Key impact point identification distinguishing actual measured contribution vs estimated
//!   contribution for legacy samples.
//! - UTD Concept ID + TF-IDF discriminative Tag summary per cluster, per sample, and for
//!   recent rising/falling interest trends.
//! - Chronological timeline frames with strict zero-future-leakage guarantees.

use crate::gallery_index::UgiService;
use crate::search::tag_normalize::{ResolvedEhTag, is_invalid_tag_token, resolve_tag_to_eh};
use crate::search::user_profile::{
    DynamicUserProfile, FeedbackSample, FeedbackSourceReliability, RecommendationMode, VisualCenter,
    cosine_sim, is_valid_compatible_embedding,
};
use crate::tags::Dictionary;
use crate::utd::UtdService;
use crate::visual::{DINOV2_EMBEDDING_DIM, decode_fp16_vec, encode_fp16_vec, l2_normalize};
use base64::Engine;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

pub const MIN_PCA_SAMPLES: usize = 3;
pub const MAX_HISTORY_SNAPSHOTS: usize = 96;
pub const MAX_IMPACT_RECORDS: usize = 400;

pub const HALF_LIFE_INSTANT_DAYS: f64 = 3.0;
pub const HALF_LIFE_CURRENT_DAYS: f64 = 14.0;
pub const HALF_LIFE_LONG_DAYS: f64 = 90.0;
const DIRECTION_EMA_ALPHA: f64 = 0.45;
const MIN_VISIBLE_DIRECTION_MAG: f64 = 0.015;

// ============================================================================
// Persisted Visualization Structures (Embedded inside DynamicUserProfile)
// ============================================================================

/// Persisted 384-d -> 2D PCA projection basis for coordinate stability across updates.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PcaProjectionBasis {
    pub version: u64,
    pub fitted_at: u64,
    pub dim: usize,
    pub sample_count_at_fit: usize,
    pub mean: Vec<f32>,
    pub pc1: Vec<f32>,
    pub pc2: Vec<f32>,
    pub explained_variance_ratio: [f64; 2],
    pub total_explained_variance: f64,
    pub scale: f64,
    #[serde(default)]
    pub procrustes_aligned: bool,
}

impl PcaProjectionBasis {
    /// Projects a raw 384-d embedding into the stable normalized 2D coordinate space.
    pub fn project_point(&self, vec: &[f32]) -> (f64, f64) {
        if vec.len() != self.dim || self.mean.len() != self.dim {
            return (0.0, 0.0);
        }
        let mut x = 0.0f64;
        let mut y = 0.0f64;
        for i in 0..self.dim {
            let d = f64::from(vec[i]) - f64::from(self.mean[i]);
            x += d * f64::from(self.pc1[i]);
            y += d * f64::from(self.pc2[i]);
        }
        let s = self.scale.max(1e-6);
        (x / s, y / s)
    }

    /// Projects a 384-d displacement/direction vector (no mean subtraction) into 2D space.
    pub fn project_delta(&self, delta: &[f32]) -> (f64, f64) {
        if delta.len() != self.dim {
            return (0.0, 0.0);
        }
        let mut dx = 0.0f64;
        let mut dy = 0.0f64;
        for i in 0..self.dim {
            let v = f64::from(delta[i]);
            dx += v * f64::from(self.pc1[i]);
            dy += v * f64::from(self.pc2[i]);
        }
        let s = self.scale.max(1e-6);
        (dx / s, dy / s)
    }
}

/// Compact FP16-encoded historical interest snapshot (3 × 768 B raw -> ~1 KB base64 each).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InterestHistorySnapshot {
    pub timestamp_ms: u64,
    pub sample_count: usize,
    pub valid_sample_count: u64,
    pub mode: RecommendationMode,
    pub drift_overall: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instant_fp16_b64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_fp16_b64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub long_fp16_b64: Option<String>,
    /// Optional milestone marker: `"calibration" | "deep_calibration" | "drift_warning" | "mode_switch" | "rollback_recovery"`
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub marker_label: Option<String>,
    /// Distinguishes realtime-recorded trajectory points from history-estimated trajectory points.
    #[serde(default)]
    pub source_reliability: FeedbackSourceReliability,
}

/// Recorded pre/post impact of an actual feedback event on the user's 384-d interest centroid.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleImpactRecord {
    pub event_id: String,
    pub work_id: String,
    pub timestamp_ms: u64,
    /// Actual 384-d Euclidean shift of the current interest centroid caused by this event.
    pub measured_shift_384d: f64,
    /// `true` when measured from real pre/post profile state; `false` when estimated retroactively.
    pub is_measured: bool,
    pub created_new_center: bool,
    pub triggered_calibration: bool,
    pub triggered_rollback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub related_center_idx: Option<usize>,
    #[serde(default)]
    pub reasons: Vec<String>,
}

pub fn encode_fp16_b64(vec: &[f32]) -> String {
    let raw = encode_fp16_vec(vec);
    base64::engine::general_purpose::STANDARD.encode(raw)
}

pub fn decode_fp16_b64(b64: &str) -> Option<Vec<f32>> {
    let raw = base64::engine::general_purpose::STANDARD.decode(b64).ok()?;
    decode_fp16_vec(&raw)
}

// ============================================================================
// Pure-Rust Exact 384-d -> 2D PCA & 2x2 Orthogonal Procrustes Alignment
// ============================================================================

fn dot_f64(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b.iter()).map(|(&x, &y)| x * y).sum()
}

fn norm_f64(v: &[f64]) -> f64 {
    dot_f64(v, v).sqrt()
}

/// Fits a 2D PCA basis on real high-dimensional sample embeddings using exact dual Gram
/// eigen-decomposition (N × N symmetric positive semi-definite matrix G = X X^T / N).
/// Returns `None` when fewer than `MIN_PCA_SAMPLES` valid vectors exist or variance is zero.
pub fn fit_pca_basis(
    vectors: &[&[f32]],
    version: u64,
    fitted_at: u64,
) -> Option<PcaProjectionBasis> {
    let n = vectors.len();
    if n < MIN_PCA_SAMPLES {
        return None;
    }
    let dim = vectors[0].len();
    if dim == 0 || vectors.iter().any(|v| v.len() != dim) {
        return None;
    }

    // 1. Compute exact mean vector
    let mut mean = vec![0.0f64; dim];
    for &v in vectors {
        for (m, &val) in mean.iter_mut().zip(v.iter()) {
            *m += f64::from(val);
        }
    }
    let inv_n = 1.0 / (n as f64);
    for m in &mut mean {
        *m *= inv_n;
    }

    // 2. Centered data matrix X (N x D) & exact total variance = tr(Cov) = sum ||x_i||^2 / N
    let mut centered: Vec<Vec<f64>> = Vec::with_capacity(n);
    let mut total_var = 0.0f64;
    for &v in vectors {
        let mut row = Vec::with_capacity(dim);
        let mut sq = 0.0f64;
        for (j, &val) in v.iter().enumerate() {
            let d = f64::from(val) - mean[j];
            sq += d * d;
            row.push(d);
        }
        total_var += sq;
        centered.push(row);
    }
    total_var *= inv_n;
    if !total_var.is_finite() || total_var <= 1e-12 {
        return None;
    }

    // 3. Build symmetric N x N Gram matrix G_{ab} = (x_a · x_b) / N
    let mut gram = vec![0.0f64; n * n];
    for i in 0..n {
        for j in i..n {
            let val = dot_f64(&centered[i], &centered[j]) * inv_n;
            gram[i * n + j] = val;
            gram[j * n + i] = val;
        }
    }

    // Helper: deterministic power iteration on symmetric N x N matrix with optional deflation
    let top_eigenvector = |mat: &[f64], orth_against: Option<&[f64]>| -> (f64, Vec<f64>) {
        // Deterministic non-uniform seed so symmetric inputs never stall on orthogonal subspaces
        let mut u: Vec<f64> = (0..n)
            .map(|i| {
                let base = if orth_against.is_some() {
                    ((i * 7 + 3) % 17) as f64 - 8.0
                } else {
                    ((i * 5 + 1) % 13) as f64 - 6.0
                };
                if base.abs() < 0.5 { 1.0 } else { base }
            })
            .collect();
        if let Some(prev) = orth_against {
            let proj = dot_f64(&u, prev);
            for (x, &p) in u.iter_mut().zip(prev.iter()) {
                *x -= proj * p;
            }
        }
        let un = norm_f64(&u).max(1e-12);
        for x in &mut u {
            *x /= un;
        }

        let mut next = vec![0.0f64; n];
        let mut lambda = 0.0f64;
        for _ in 0..80 {
            for i in 0..n {
                let row = &mat[i * n..(i + 1) * n];
                next[i] = dot_f64(row, &u);
            }
            if let Some(prev) = orth_against {
                let proj = dot_f64(&next, prev);
                for (x, &p) in next.iter_mut().zip(prev.iter()) {
                    *x -= proj * p;
                }
            }
            let mag = norm_f64(&next);
            if mag <= 1e-14 {
                lambda = 0.0;
                break;
            }
            lambda = dot_f64(&u, &next).max(0.0);
            let mut diff = 0.0f64;
            for i in 0..n {
                let nv = next[i] / mag;
                diff += (nv - u[i]).abs();
                u[i] = nv;
            }
            if diff < 1e-10 {
                break;
            }
        }
        (lambda.max(0.0), u)
    };

    let (lambda1, u1) = top_eigenvector(&gram, None);

    // Deflate G' = G - lambda1 * u1 * u1^T
    let mut gram2 = gram.clone();
    for i in 0..n {
        for j in 0..n {
            gram2[i * n + j] -= lambda1 * u1[i] * u1[j];
        }
    }
    let (lambda2, u2) = top_eigenvector(&gram2, Some(&u1));

    // Recover 384-d principal component axes v_k = X^T u_k / ||X^T u_k||
    let recover_axis = |u: &[f64], orth_against: Option<&[f64]>| -> Vec<f64> {
        let mut v = vec![0.0f64; dim];
        for (i, &ui) in u.iter().enumerate() {
            for (d, &xid) in centered[i].iter().enumerate() {
                v[d] += ui * xid;
            }
        }
        if let Some(prev) = orth_against {
            let proj = dot_f64(&v, prev);
            for (val, &p) in v.iter_mut().zip(prev.iter()) {
                *val -= proj * p;
            }
        }
        let mag = norm_f64(&v);
        if mag > 1e-12 {
            for val in &mut v {
                *val /= mag;
            }
        } else {
            // Deterministic fallback orthogonal unit vector if rank-1 data
            let mut fallback = vec![0.0f64; dim];
            fallback[1.min(dim - 1)] = 1.0;
            if let Some(prev) = orth_against {
                let proj = dot_f64(&fallback, prev);
                for (val, &p) in fallback.iter_mut().zip(prev.iter()) {
                    *val -= proj * p;
                }
                let fm = norm_f64(&fallback).max(1e-12);
                for val in &mut fallback {
                    *val /= fm;
                }
            }
            v = fallback;
        }
        // Deterministic sign convention: largest-magnitude component is positive
        if let Some((_, &max_val)) = v
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.abs().partial_cmp(&b.1.abs()).unwrap_or(std::cmp::Ordering::Equal))
            && max_val < 0.0
        {
            for val in &mut v {
                *val = -*val;
            }
        }
        v
    };

    let pc1_f64 = recover_axis(&u1, None);
    let pc2_f64 = recover_axis(&u2, Some(&pc1_f64));

    let ev1 = (lambda1 / total_var).clamp(0.0, 1.0);
    let ev2 = (lambda2 / total_var).clamp(0.0, (1.0 - ev1).max(0.0));
    let total_ev = (ev1 + ev2).clamp(0.0, 1.0);

    // Compute robust scale (max radius across fitted points) so points map cleanly into ~[-1, 1]
    let mut max_r = 0.0f64;
    for row in &centered {
        let px = dot_f64(row, &pc1_f64);
        let py = dot_f64(row, &pc2_f64);
        let r = (px * px + py * py).sqrt();
        if r > max_r {
            max_r = r;
        }
    }
    let scale = max_r.max(0.15);

    Some(PcaProjectionBasis {
        version,
        fitted_at,
        dim,
        sample_count_at_fit: n,
        mean: mean.into_iter().map(|v| v as f32).collect(),
        pc1: pc1_f64.into_iter().map(|v| v as f32).collect(),
        pc2: pc2_f64.into_iter().map(|v| v as f32).collect(),
        explained_variance_ratio: [
            (ev1 * 10000.0).round() / 10000.0,
            (ev2 * 10000.0).round() / 10000.0,
        ],
        total_explained_variance: (total_ev * 10000.0).round() / 10000.0,
        scale,
        procrustes_aligned: false,
    })
}

/// Solves the exact closed-form 2x2 Orthogonal Procrustes alignment `min_{R in O(2)} ||P_new R - P_old||_F`
/// over common sample vectors and applies `R` directly to `new_basis.pc1` & `new_basis.pc2`!
/// Preserves orientation, prevents sudden 90°/180° flips or mirror reflections when refitting PCA.
pub fn align_pca_procrustes(
    old_basis: &PcaProjectionBasis,
    new_basis: &mut PcaProjectionBasis,
    common_vectors: &[&[f32]],
) -> bool {
    if common_vectors.len() < 2 || old_basis.dim != new_basis.dim {
        return false;
    }

    // Center both 2D point clouds before solving 2x2 orthogonal alignment
    let mut old_pts = Vec::with_capacity(common_vectors.len());
    let mut new_pts = Vec::with_capacity(common_vectors.len());
    let (mut omx, mut omy, mut nmx, mut nmy) = (0.0, 0.0, 0.0, 0.0);
    for &v in common_vectors {
        let (ox, oy) = old_basis.project_point(v);
        let (nx, ny) = new_basis.project_point(v);
        old_pts.push((ox, oy));
        new_pts.push((nx, ny));
        omx += ox;
        omy += oy;
        nmx += nx;
        nmy += ny;
    }
    let inv = 1.0 / (common_vectors.len() as f64);
    omx *= inv;
    omy *= inv;
    nmx *= inv;
    nmy *= inv;

    // Cross-covariance M = P_new^T P_old = [[a, b], [c, d]]
    let (mut a, mut b, mut c, mut d) = (0.0, 0.0, 0.0, 0.0);
    for (&(ox, oy), &(nx, ny)) in old_pts.iter().zip(new_pts.iter()) {
        let ox = ox - omx;
        let oy = oy - omy;
        let nx = nx - nmx;
        let ny = ny - nmy;
        a += nx * ox;
        b += nx * oy;
        c += ny * ox;
        d += ny * oy;
    }

    // Exact 2x2 Orthogonal Procrustes: compare best proper rotation (det=+1) vs reflection (det=-1)
    let rot_cos = a + d;
    let rot_sin = b - c;
    let rot_norm = (rot_cos * rot_cos + rot_sin * rot_sin).sqrt();

    let ref_cos = a - d;
    let ref_sin = b + c;
    let ref_norm = (ref_cos * ref_cos + ref_sin * ref_sin).sqrt();

    if rot_norm <= 1e-12 && ref_norm <= 1e-12 {
        return false;
    }

    // R = [[r00, r01], [r10, r11]] such that [x', y'] = [x, y] * R
    let (r00, r01, r10, r11) = if rot_norm >= ref_norm {
        let cs = rot_cos / rot_norm;
        let sn = rot_sin / rot_norm;
        (cs, sn, -sn, cs)
    } else {
        let cs = ref_cos / ref_norm;
        let sn = ref_sin / ref_norm;
        (cs, sn, sn, -cs)
    };

    // Transform basis axes: [pc1', pc2'] = [pc1, pc2] * R
    let dim = new_basis.dim;
    let mut pc1_new = vec![0.0f32; dim];
    let mut pc2_new = vec![0.0f32; dim];
    for i in 0..dim {
        let v1 = f64::from(new_basis.pc1[i]);
        let v2 = f64::from(new_basis.pc2[i]);
        pc1_new[i] = (v1 * r00 + v2 * r10) as f32;
        pc2_new[i] = (v1 * r01 + v2 * r11) as f32;
    }
    let _ = l2_normalize(&mut pc1_new);
    // Re-orthogonalize pc2 against pc1 for numerical exactness
    let overlap: f64 = pc1_new
        .iter()
        .zip(pc2_new.iter())
        .map(|(&x, &y)| f64::from(x) * f64::from(y))
        .sum();
    for (p2, &p1) in pc2_new.iter_mut().zip(pc1_new.iter()) {
        *p2 = (f64::from(*p2) - overlap * f64::from(p1)) as f32;
    }
    let _ = l2_normalize(&mut pc2_new);

    new_basis.pc1 = pc1_new;
    new_basis.pc2 = pc2_new;
    new_basis.procrustes_aligned = true;
    true
}

// ============================================================================
// Multi-Timescale 384-d Interest Centroids (3d / 14d / 90d)
// ============================================================================

#[inline]
pub fn time_decay_weight(age_ms: u64, half_life_days: f64) -> f64 {
    let half_ms = half_life_days.max(0.5) * 86_400_000.0;
    (-(age_ms as f64) * std::f64::consts::LN_2 / half_ms).exp()
}

/// Computes a time-decayed 384-d interest centroid from positive-contribution samples up to `as_of_ms`.
/// Strictly ignores samples after `as_of_ms` (zero future leakage!).
pub fn compute_centroid_384d(
    samples: &[FeedbackSample],
    as_of_ms: u64,
    half_life_days: f64,
    dim: usize,
) -> Option<Vec<f32>> {
    let mut acc = vec![0.0f64; dim];
    let mut w_sum = 0.0f64;
    for s in samples {
        if s.timestamp_ms > as_of_ms || s.weight <= 0.0 {
            continue;
        }
        let Some(ref emb) = s.embedding else {
            continue;
        };
        if emb.len() != dim {
            continue;
        }
        let age = as_of_ms.saturating_sub(s.timestamp_ms);
        let eff_w = s.weight * time_decay_weight(age, half_life_days);
        if eff_w <= 1e-6 {
            continue;
        }
        for (dst, &v) in acc.iter_mut().zip(emb.iter()) {
            *dst += f64::from(v) * eff_w;
        }
        w_sum += eff_w;
    }
    if w_sum <= 1e-6 {
        return None;
    }
    let mut out: Vec<f32> = acc.into_iter().map(|v| (v / w_sum) as f32).collect();
    if l2_normalize(&mut out) {
        Some(out)
    } else {
        None
    }
}

pub fn vec_distance_384d(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    a.iter()
        .zip(b.iter())
        .map(|(&x, &y)| {
            let d = f64::from(x) - f64::from(y);
            d * d
        })
        .sum::<f64>()
        .sqrt()
}

/// Captures a compact FP16 historical interest snapshot from the current profile state.
pub fn build_history_snapshot(
    prof: &DynamicUserProfile,
    ts: u64,
    marker: Option<&str>,
    marker_label: Option<&str>,
    source_reliability: FeedbackSourceReliability,
) -> InterestHistorySnapshot {
    let dim = prof.embedding_dim.max(DINOV2_EMBEDDING_DIM);
    let instant = compute_centroid_384d(&prof.representative_samples, ts, HALF_LIFE_INSTANT_DAYS, dim);
    let current = compute_centroid_384d(&prof.representative_samples, ts, HALF_LIFE_CURRENT_DAYS, dim);
    let long = compute_centroid_384d(&prof.representative_samples, ts, HALF_LIFE_LONG_DAYS, dim);
    InterestHistorySnapshot {
        timestamp_ms: ts,
        sample_count: prof.representative_samples.len(),
        valid_sample_count: prof.valid_sample_count,
        mode: prof.mode,
        drift_overall: prof.drift_counters.overall,
        instant_fp16_b64: instant.as_deref().map(encode_fp16_b64),
        current_fp16_b64: current.as_deref().map(encode_fp16_b64),
        long_fp16_b64: long.as_deref().map(encode_fp16_b64),
        marker: marker.map(ToOwned::to_owned),
        marker_label: marker_label.map(ToOwned::to_owned),
        source_reliability,
    }
}

// ============================================================================
// Visualization API Response Models (Sections 2 - 11)
// ============================================================================

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalizedTagSummary {
    pub raw: String,
    pub canonical_key: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(default)]
    pub mapped: bool,
    pub score: f64,
    pub reliability: f64,
    /// `"sample" | "cluster" | "recent_shift"`
    pub source_kind: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedSamplePoint {
    pub event_id: String,
    pub work_id: String,
    pub title: String,
    pub source: String,
    pub feedback_type: String,
    pub source_reliability: FeedbackSourceReliability,
    pub polarity: String, // "positive" | "negative" | "neutral"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages_viewed: Option<u32>,
    pub raw_weight: f64,
    pub effective_weight: f64,
    pub decayed_alpha: f64,
    pub timestamp_ms: u64,
    pub x: f64,
    pub y: f64,
    pub cluster_idx: Option<usize>,
    pub is_key_impact: bool,
    pub impact_score: f64,
    pub impact_measured: bool,
    pub shift_magnitude: f64,
    pub impact_reasons: Vec<String>,
    pub related_center_idx: Option<usize>,
    pub own_tags: Vec<LocalizedTagSummary>,
    pub canonical_tags: Vec<String>,
    pub authors: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectedClusterView {
    pub id: usize,
    pub kind: String, // "positive_long" | "positive_short" | "negative"
    pub x: f64,
    pub y: f64,
    pub radius_x: f64,
    pub radius_y: f64,
    pub angle: f64,
    pub sample_count: usize,
    pub weight: f64,
    pub confidence: f64,
    pub trend: String, // "rising" | "stable" | "fading"
    pub representative_tags: Vec<LocalizedTagSummary>,
    pub top_authors: Vec<String>,
    pub member_work_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Point2D {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CentroidsView {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instant: Option<Point2D>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<Point2D>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_term: Option<Point2D>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DirectionVectorView {
    pub visible: bool,
    pub dx: f64,
    pub dy: f64,
    pub magnitude_384d: f64,
    pub seven_day_shift: f64,
    pub recent_shift_tags: Vec<LocalizedTagSummary>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrajectoryNode {
    pub timestamp_ms: u64,
    pub x: f64,
    pub y: f64,
    pub alpha: f64,
    pub mode: RecommendationMode,
    pub source_reliability: FeedbackSourceReliability,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker_label: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineFrame {
    pub index: usize,
    pub timestamp_ms: u64,
    pub sample_count: usize,
    pub valid_sample_count: u64,
    pub mode: RecommendationMode,
    pub source_reliability: FeedbackSourceReliability,
    pub drift_overall: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current: Option<Point2D>,
    pub direction_visible: bool,
    pub direction_dx: f64,
    pub direction_dy: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker_label: Option<String>,
    pub top_tags: Vec<LocalizedTagSummary>,
    pub key_event_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectionMetaView {
    pub version: u64,
    pub fitted_at: u64,
    pub sample_count_at_fit: usize,
    pub explained_variance_ratio: [f64; 2],
    pub total_explained_variance: f64,
    pub info_loss_ratio: f64,
    pub procrustes_aligned: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileVizStats {
    pub valid_sample_count: u64,
    pub embedded_sample_count: usize,
    pub positive_count: usize,
    pub neutral_count: usize,
    pub negative_count: usize,
    pub mode: RecommendationMode,
    pub positive_center_count: usize,
    pub short_center_count: usize,
    pub negative_center_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recent_ctr: Option<f64>,
    pub drift_overall: u32,
    pub seven_day_shift: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_calibrated_at: Option<u64>,
    pub snapshot_count: usize,
    pub storage_bytes: usize,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagDistributionItem {
    pub canonical_key: String,
    pub raw: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(default)]
    pub mapped: bool,
    pub weight: f64,
    pub recent_delta: f64,
    pub trend: String, // "rising" | "falling" | "stable"
    pub sample_count: usize,
    pub matching_work_ids: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagDistributionView {
    /// Strictly positive high-weight interest tags (`weight > 0`).
    pub top_tags: Vec<TagDistributionItem>,
    /// Strictly negative / avoided tags (`weight < 0`), kept separate from positive interest tags.
    #[serde(default)]
    pub negative_tags: Vec<TagDistributionItem>,
    pub rising_tags: Vec<TagDistributionItem>,
    pub falling_tags: Vec<TagDistributionItem>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileVisualizationResponse {
    /// `"ready" | "insufficient_samples" | "empty"`
    pub status: String,
    pub min_required_samples: usize,
    pub user_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub projection: Option<ProjectionMetaView>,
    pub samples: Vec<ProjectedSamplePoint>,
    pub clusters: Vec<ProjectedClusterView>,
    pub centroids: CentroidsView,
    pub direction: DirectionVectorView,
    pub trajectory: Vec<TrajectoryNode>,
    pub timeline: Vec<TimelineFrame>,
    pub stats: ProfileVizStats,
    pub tag_distribution: TagDistributionView,
}

// ============================================================================
// Unified EH Tag Resolution, Full-Set TF-IDF Cluster Summaries & Builder
// ============================================================================

/// Shared EH tag lookup helper used by EVERY visualization region (clusters, key impact points,
/// sample inspector, tag distribution, timeline frames, and movement direction tags).
fn lookup_eh_tag_cached(
    cache: &mut HashMap<(String, String), Option<ResolvedEhTag>>,
    utd: &UtdService,
    eh_dict: Option<&Dictionary>,
    provider_id: &str,
    raw: &str,
    ui_lang: &str,
) -> Option<ResolvedEhTag> {
    if is_invalid_tag_token(raw) {
        return None;
    }
    let p_norm = {
        let p = provider_id.trim().to_ascii_lowercase();
        if p.is_empty() || p == "ugi" {
            "auto".to_owned()
        } else if p == "ex" {
            "eh".to_owned()
        } else {
            p
        }
    };
    let r_norm = raw.trim().to_ascii_lowercase();
    let key = (p_norm.clone(), r_norm.clone());
    cache
        .entry(key)
        .or_insert_with(|| resolve_tag_to_eh(utd, eh_dict, &p_norm, &r_norm, ui_lang))
        .clone()
}

fn reliability_weight_factor(rel: FeedbackSourceReliability) -> f64 {
    match rel {
        FeedbackSourceReliability::Realtime => 1.0,
        FeedbackSourceReliability::HistoryEstimated => 0.6,
        FeedbackSourceReliability::Unknown => 0.25,
    }
}

/// Computes ellipse `(radius_x, radius_y, angle)` from real 2D member points of a cluster.
fn fit_cluster_ellipse(center: (f64, f64), pts: &[(f64, f64)]) -> (f64, f64, f64) {
    if pts.len() < 2 {
        return (0.12, 0.10, 0.0);
    }
    let mut sxx = 0.0f64;
    let mut syy = 0.0f64;
    let mut sxy = 0.0f64;
    for &(px, py) in pts {
        let dx = px - center.0;
        let dy = py - center.1;
        sxx += dx * dx;
        syy += dy * dy;
        sxy += dx * dy;
    }
    let inv = 1.0 / (pts.len() as f64);
    sxx *= inv;
    syy *= inv;
    sxy *= inv;

    let trace = sxx + syy;
    let det_term = ((sxx - syy).powi(2) * 0.25 + sxy * sxy).sqrt();
    let l1 = (trace * 0.5 + det_term).max(0.0025);
    let l2 = (trace * 0.5 - det_term).max(0.0016);
    let angle = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    // 1.75 std-dev radius covers ~80-90% of cluster distribution cleanly
    let rx = (l1.sqrt() * 1.75).clamp(0.09, 0.85);
    let ry = (l2.sqrt() * 1.75).clamp(0.07, 0.70);
    (rx, ry, angle)
}

/// Builds the complete interactive visualization payload for a user's isolated profile.
/// May lazily initialize or Procrustes-refit `prof.pca_basis` (returns `true` if profile mutated).
pub fn build_profile_visualization(
    prof: &mut DynamicUserProfile,
    utd: &UtdService,
    eh_dict: Option<&Dictionary>,
    ugi: &UgiService,
    ui_lang: &str,
    now_ms: u64,
    force_refit: bool,
) -> (ProfileVisualizationResponse, bool) {
    let dim = prof.embedding_dim.max(DINOV2_EMBEDDING_DIM);

    // Collect all real samples that carry valid compatible 384-d embeddings (positive + neutral + negative!)
    let emb_indices: Vec<usize> = prof
        .representative_samples
        .iter()
        .enumerate()
        .filter_map(|(idx, s)| {
            s.embedding
                .as_deref()
                .filter(|e| {
                    e.len() == dim
                        && is_valid_compatible_embedding(
                            e,
                            s.embedding_model_version.as_deref(),
                            s.embedding_preprocess_version.as_deref(),
                        )
                })
                .map(|_| idx)
        })
        .collect();

    let (mut pos_cnt, mut neu_cnt, mut neg_cnt) = (0usize, 0usize, 0usize);
    for s in &prof.representative_samples {
        if s.weight > 0.05 {
            pos_cnt += 1;
        } else if s.weight < -0.05 {
            neg_cnt += 1;
        } else {
            neu_cnt += 1;
        }
    }

    // Fast O(N) approximate storage size instead of full serde_json serialization on every build.
    let storage_bytes = prof
        .representative_samples
        .iter()
        .map(|s| 240 + if s.embedding.is_some() { 384 * 10 } else { 0 } + s.tags.len() * 24)
        .sum::<usize>()
        + prof.tag_weights.len() * 72
        + prof.history_snapshots.len() * 1400
        + 1024;

    // Single shared EH tag resolver cache used across ALL regions!
    let mut tag_cache: HashMap<(String, String), Option<ResolvedEhTag>> = HashMap::new();
    let mut get_tag = |provider: &str, raw: &str| -> Option<ResolvedEhTag> {
        lookup_eh_tag_cached(&mut tag_cache, utd, eh_dict, provider, raw, ui_lang)
    };

    // Build canonical weight map by UTD Concept ID / canonical key (so language switches NEVER alter weights!)
    let mut weight_by_ck: HashMap<String, f64> = HashMap::new();
    for (raw_k, wt) in &prof.tag_weights {
        if let Some(info) = get_tag("auto", raw_k) {
            *weight_by_ck.entry(info.canonical_key).or_insert(0.0) += wt.weight;
        }
    }

    // Compute Tag Distribution even when embeddings are still empty/insufficient!
    let tag_distribution = build_tag_distribution(prof, now_ms, &mut get_tag);

    // Graceful degradation when < MIN_PCA_SAMPLES real embeddings exist (NEVER fake random coords!)
    if emb_indices.len() < MIN_PCA_SAMPLES {
        let status = if emb_indices.is_empty() && prof.representative_samples.is_empty() {
            "empty"
        } else {
            "insufficient_samples"
        };
        return (
            ProfileVisualizationResponse {
                status: status.into(),
                min_required_samples: MIN_PCA_SAMPLES,
                user_id: prof.user_id.clone(),
                projection: None,
                samples: Vec::new(),
                clusters: Vec::new(),
                centroids: CentroidsView {
                    instant: None,
                    current: None,
                    long_term: None,
                },
                direction: DirectionVectorView {
                    visible: false,
                    dx: 0.0,
                    dy: 0.0,
                    magnitude_384d: 0.0,
                    seven_day_shift: 0.0,
                    recent_shift_tags: Vec::new(),
                },
                trajectory: Vec::new(),
                timeline: Vec::new(),
                stats: ProfileVizStats {
                    valid_sample_count: prof.valid_sample_count,
                    embedded_sample_count: emb_indices.len(),
                    positive_count: pos_cnt,
                    neutral_count: neu_cnt,
                    negative_count: neg_cnt,
                    mode: prof.mode,
                    positive_center_count: prof.positive_long_centers.len(),
                    short_center_count: prof.positive_short_centers.len(),
                    negative_center_count: prof.negative_centers.len(),
                    recent_ctr: prof.ctr_stats.last_settled_ctr,
                    drift_overall: prof.drift_counters.overall,
                    seven_day_shift: 0.0,
                    last_calibrated_at: prof.last_calibrated_at,
                    snapshot_count: prof.history_snapshots.len(),
                    storage_bytes,
                },
                tag_distribution,
            },
            false,
        );
    }

    // 1. Reuse existing stable PCA basis unless uninitialized or explicit Procrustes refit requested!
    let mut mutated = false;
    let emb_refs: Vec<&[f32]> = emb_indices
        .iter()
        .map(|&i| prof.representative_samples[i].embedding.as_deref().unwrap())
        .collect();

    if prof.pca_basis.is_none() || force_refit {
        let next_ver = prof.pca_basis.as_ref().map_or(1, |b| b.version + 1);
        if let Some(mut fresh) = fit_pca_basis(&emb_refs, next_ver, now_ms) {
            if let Some(ref old) = prof.pca_basis {
                align_pca_procrustes(old, &mut fresh, &emb_refs);
            }
            prof.pca_basis = Some(fresh);
            mutated = true;
        }
    }

    let Some(basis) = prof.pca_basis.clone() else {
        return (
            ProfileVisualizationResponse {
                status: "insufficient_samples".into(),
                min_required_samples: MIN_PCA_SAMPLES,
                user_id: prof.user_id.clone(),
                projection: None,
                samples: Vec::new(),
                clusters: Vec::new(),
                centroids: CentroidsView {
                    instant: None,
                    current: None,
                    long_term: None,
                },
                direction: DirectionVectorView {
                    visible: false,
                    dx: 0.0,
                    dy: 0.0,
                    magnitude_384d: 0.0,
                    seven_day_shift: 0.0,
                    recent_shift_tags: Vec::new(),
                },
                trajectory: Vec::new(),
                timeline: Vec::new(),
                stats: ProfileVizStats {
                    valid_sample_count: prof.valid_sample_count,
                    embedded_sample_count: emb_indices.len(),
                    positive_count: pos_cnt,
                    neutral_count: neu_cnt,
                    negative_count: neg_cnt,
                    mode: prof.mode,
                    positive_center_count: prof.positive_long_centers.len(),
                    short_center_count: prof.positive_short_centers.len(),
                    negative_center_count: prof.negative_centers.len(),
                    recent_ctr: prof.ctr_stats.last_settled_ctr,
                    drift_overall: prof.drift_counters.overall,
                    seven_day_shift: 0.0,
                    last_calibrated_at: prof.last_calibrated_at,
                    snapshot_count: prof.history_snapshots.len(),
                    storage_bytes,
                },
                tag_distribution,
            },
            mutated,
        );
    };

    // Index measured impact records by event_id
    let impact_map: HashMap<&str, &SampleImpactRecord> = prof
        .impact_events
        .iter()
        .map(|r| (r.event_id.as_str(), r))
        .collect();

    // 2. Project all real samples (same PCA basis for positive/neutral/negative!) & assign nearest positive cluster
    let mut projected_samples: Vec<ProjectedSamplePoint> = Vec::with_capacity(emb_indices.len());
    // Full UNTRUNCATED standardized tags per projected sample for TF-IDF & causal timeline stats (Section 5)!
    let mut full_sample_tags: Vec<Vec<LocalizedTagSummary>> = Vec::with_capacity(emb_indices.len());
    let mut cluster_members: HashMap<usize, Vec<usize>> = HashMap::new(); // cluster_idx -> indices into projected_samples

    // Compute 384-d centroids now
    let instant_384 = compute_centroid_384d(&prof.representative_samples, now_ms, HALF_LIFE_INSTANT_DAYS, dim);
    let current_384 = compute_centroid_384d(&prof.representative_samples, now_ms, HALF_LIFE_CURRENT_DAYS, dim);
    let long_384 = compute_centroid_384d(&prof.representative_samples, now_ms, HALF_LIFE_LONG_DAYS, dim);

    for &raw_idx in &emb_indices {
        let s = &prof.representative_samples[raw_idx];
        let emb = s.embedding.as_deref().unwrap();
        let (x, y) = basis.project_point(emb);

        let age = now_ms.saturating_sub(s.timestamp_ms);
        let decay = time_decay_weight(age, s.half_life_days);
        let eff_weight = s.weight * decay;
        let polarity = if s.weight > 0.05 {
            "positive"
        } else if s.weight < -0.05 {
            "negative"
        } else {
            "neutral"
        };

        // Nearest positive long-term center
        let nearest_pos_cluster = if !prof.positive_long_centers.is_empty() && s.weight >= -0.05 {
            prof.positive_long_centers
                .iter()
                .enumerate()
                .max_by(|a, b| {
                    cosine_sim(emb, &a.1.vector)
                        .partial_cmp(&cosine_sim(emb, &b.1.vector))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(idx, _)| idx)
        } else {
            None
        };

        // Resolve work title & source (sample metadata -> UGI fallback -> work_id)
        let (title, source) = resolve_work_meta(ugi, s);

        // Evaluate actual measured impact vs estimated impact (Section 4)
        let (impact_score, impact_measured, shift_mag, mut reasons, related_center) =
            if let Some(rec) = impact_map.get(s.event_id.as_str()) {
                let mut sc = rec.measured_shift_384d * 10.0 + eff_weight.abs() * 0.45;
                if rec.created_new_center {
                    sc += 1.5;
                }
                if rec.triggered_calibration || rec.triggered_rollback {
                    sc += 1.2;
                }
                (
                    sc,
                    rec.is_measured,
                    rec.measured_shift_384d,
                    rec.reasons.clone(),
                    rec.related_center_idx.or(nearest_pos_cluster),
                )
            } else {
                // Retroactive estimate when pre/post state was not recorded
                let dist_to_cur = current_384
                    .as_deref()
                    .map(|c| vec_distance_384d(emb, c))
                    .unwrap_or(0.5);
                let est_shift = (eff_weight.abs() * dist_to_cur * 0.08).min(1.0);
                let sc = eff_weight.abs() * 0.55 + est_shift * 5.0;
                let mut rs = Vec::new();
                if s.weight >= 3.0 {
                    rs.push("高权重正向反馈（估算）".into());
                } else if s.weight <= -3.0 {
                    rs.push("高权重负向反馈（估算）".into());
                } else if eff_weight.abs() >= 0.8 {
                    rs.push("显著有效阅读样本（估算）".into());
                }
                (sc, false, est_shift, rs, nearest_pos_cluster)
            };

        if reasons.is_empty() {
            if s.weight >= 3.0 {
                reasons.push("高权重正向反馈".into());
            } else if s.weight <= -3.0 {
                reasons.push("高权重负向反馈".into());
            } else if shift_mag >= 0.05 {
                reasons.push("显著推动兴趣重心移动".into());
            }
        }

        // Localize work's FULL tag set via unified EH UTD formatter (NO pre-TF-IDF truncation!)
        let mut full_tags = Vec::new();
        let mut canonical_tags = Vec::new();
        let mut seen_ck = HashSet::new();
        for raw_t in &s.tags {
            let Some(info) = get_tag(&source, raw_t) else {
                continue;
            };
            if info.canonical_key.is_empty() || !seen_ck.insert(info.canonical_key.clone()) {
                continue;
            }
            canonical_tags.push(info.canonical_key.clone());
            let pref_w = weight_by_ck
                .get(&info.canonical_key)
                .copied()
                .or_else(|| {
                    prof.tag_weights
                        .get(&raw_t.trim().to_ascii_lowercase())
                        .map(|w| w.weight)
                })
                .unwrap_or(0.0);
            full_tags.push(LocalizedTagSummary {
                raw: info.native_tag,
                canonical_key: info.canonical_key,
                label: info.label,
                namespace: info.eh_namespace,
                mapped: info.mapped,
                score: (pref_w * 100.0).round() / 100.0,
                reliability: info.reliability,
                source_kind: "sample".into(),
            });
        }
        full_tags.sort_by(|a, b| {
            b.score
                .abs()
                .partial_cmp(&a.score.abs())
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.canonical_key.cmp(&b.canonical_key))
        });
        // Keep full set for TF-IDF & timeline; truncate ONLY for per-sample UI display!
        let mut own_tags = full_tags.clone();
        own_tags.truncate(12);
        full_sample_tags.push(full_tags);

        let proj_idx = projected_samples.len();
        if let Some(cidx) = nearest_pos_cluster {
            cluster_members.entry(cidx).or_default().push(proj_idx);
        }

        projected_samples.push(ProjectedSamplePoint {
            event_id: s.event_id.clone(),
            work_id: s.work_id.clone(),
            title,
            source,
            feedback_type: s.kind.clone(),
            source_reliability: s.source_reliability,
            polarity: polarity.into(),
            pages: s.pages,
            pages_viewed: s.pages_viewed,
            raw_weight: (s.weight * 1000.0).round() / 1000.0,
            effective_weight: (eff_weight * 1000.0).round() / 1000.0,
            decayed_alpha: (0.28 + 0.72 * decay).clamp(0.25, 1.0),
            timestamp_ms: s.timestamp_ms,
            x,
            y,
            cluster_idx: nearest_pos_cluster,
            is_key_impact: false,
            impact_score: (impact_score * 1000.0).round() / 1000.0,
            impact_measured,
            shift_magnitude: (shift_mag * 10000.0).round() / 10000.0,
            impact_reasons: reasons,
            related_center_idx: related_center,
            own_tags,
            canonical_tags,
            authors: s.authors.clone(),
        });
    }

    // Mark top key impact points (highest impact + best representative per cluster + high negative)
    mark_key_impact_points(&mut projected_samples, &cluster_members);

    // 3. Build projected clusters with FULL-SET TF-IDF discriminative tags & real distribution ellipses
    let clusters = build_clusters_with_tfidf(
        prof,
        &basis,
        &projected_samples,
        &full_sample_tags,
        &cluster_members,
        &weight_by_ck,
        now_ms,
    );

    // 4. Project historical trajectory & build zero-future-leakage timeline frames
    let (trajectory, timeline, direction, seven_day_shift) = build_trajectory_and_timeline(
        prof,
        &basis,
        &projected_samples,
        &full_sample_tags,
        current_384.as_deref(),
        long_384.as_deref(),
        &tag_distribution,
        now_ms,
        dim,
    );

    let centroids = CentroidsView {
        instant: instant_384.as_deref().map(|v| {
            let (x, y) = basis.project_point(v);
            Point2D { x, y }
        }),
        current: current_384.as_deref().map(|v| {
            let (x, y) = basis.project_point(v);
            Point2D { x, y }
        }),
        long_term: long_384.as_deref().map(|v| {
            let (x, y) = basis.project_point(v);
            Point2D { x, y }
        }),
    };

    let projection = ProjectionMetaView {
        version: basis.version,
        fitted_at: basis.fitted_at,
        sample_count_at_fit: basis.sample_count_at_fit,
        explained_variance_ratio: basis.explained_variance_ratio,
        total_explained_variance: basis.total_explained_variance,
        info_loss_ratio: ((1.0 - basis.total_explained_variance).max(0.0) * 10000.0).round()
            / 10000.0,
        procrustes_aligned: basis.procrustes_aligned,
    };

    let stats = ProfileVizStats {
        valid_sample_count: prof.valid_sample_count,
        embedded_sample_count: projected_samples.len(),
        positive_count: pos_cnt,
        neutral_count: neu_cnt,
        negative_count: neg_cnt,
        mode: prof.mode,
        positive_center_count: prof.positive_long_centers.len(),
        short_center_count: prof.positive_short_centers.len(),
        negative_center_count: prof.negative_centers.len(),
        recent_ctr: prof.ctr_stats.last_settled_ctr,
        drift_overall: prof.drift_counters.overall,
        seven_day_shift: (seven_day_shift * 10000.0).round() / 10000.0,
        last_calibrated_at: prof.last_calibrated_at,
        snapshot_count: prof.history_snapshots.len(),
        storage_bytes,
    };

    (
        ProfileVisualizationResponse {
            status: "ready".into(),
            min_required_samples: MIN_PCA_SAMPLES,
            user_id: prof.user_id.clone(),
            projection: Some(projection),
            samples: projected_samples,
            clusters,
            centroids,
            direction,
            trajectory,
            timeline,
            stats,
            tag_distribution,
        },
        mutated,
    )
}

fn resolve_work_meta(ugi: &UgiService, s: &FeedbackSample) -> (String, String) {
    let mut title = s.title.clone().unwrap_or_default();
    let mut source = s.provider_id.clone().unwrap_or_default();
    if title.is_empty() || source.is_empty() {
        if let Some(work_val) = ugi.get_work(&s.work_id) {
            if title.is_empty() {
                title = work_val["canonicalTitle"]
                    .as_str()
                    .unwrap_or("")
                    .to_owned();
            }
            if source.is_empty() {
                source = work_val["galleries"]
                    .as_array()
                    .and_then(|arr| arr.first())
                    .and_then(|g| g["providerId"].as_str())
                    .unwrap_or("")
                    .to_owned();
            }
        }
    }
    if source.is_empty() {
        if let Some((prov, _)) = s.work_id.split_once(':') {
            source = prov.to_owned();
        } else {
            source = "ugi".into();
        }
    }
    if title.is_empty() {
        title = s.work_id.clone();
    }
    (title, source)
}

fn mark_key_impact_points(
    samples: &mut [ProjectedSamplePoint],
    cluster_members: &HashMap<usize, Vec<usize>>,
) {
    let mut ranked: Vec<usize> = (0..samples.len()).collect();
    ranked.sort_by(|&a, &b| {
        samples[b]
            .impact_score
            .partial_cmp(&samples[a].impact_score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| samples[b].timestamp_ms.cmp(&samples[a].timestamp_ms))
    });

    let mut chosen: HashSet<usize> = HashSet::new();
    // Pick top 6 globally impactful points (covering both positive & negative high weights)
    for &idx in ranked.iter().take(6) {
        if samples[idx].impact_score >= 0.4 {
            chosen.insert(idx);
        }
    }
    // Ensure top negative feedback sample is highlighted if significant
    if let Some(&neg_idx) = ranked
        .iter()
        .find(|&&i| samples[i].polarity == "negative" && samples[i].raw_weight <= -1.0)
    {
        chosen.insert(neg_idx);
    }
    // Ensure each populated cluster has at least one representative impact sample
    for members in cluster_members.values() {
        if let Some(&best) = members.iter().max_by(|&&a, &&b| {
            samples[a]
                .impact_score
                .partial_cmp(&samples[b].impact_score)
                .unwrap_or(std::cmp::Ordering::Equal)
        }) {
            if samples[best].impact_score >= 0.3 {
                chosen.insert(best);
            }
        }
    }

    for idx in chosen {
        samples[idx].is_key_impact = true;
    }
}

#[allow(clippy::too_many_arguments)]
fn build_clusters_with_tfidf(
    prof: &DynamicUserProfile,
    basis: &PcaProjectionBasis,
    samples: &[ProjectedSamplePoint],
    full_sample_tags: &[Vec<LocalizedTagSummary>],
    cluster_members: &HashMap<usize, Vec<usize>>,
    weight_by_ck: &HashMap<String, f64>,
    now_ms: u64,
) -> Vec<ProjectedClusterView> {
    let k_clusters = prof.positive_long_centers.len().max(1);
    // Compute document frequency & full-set TF-IDF across ALL standardized tags BEFORE display truncation!
    // Same (work_id, concept_id) is counted AT MOST ONCE per cluster, weighted by decayed interest & reliability.
    let mut df_by_tag: HashMap<String, usize> = HashMap::new();
    let mut tf_by_cluster: HashMap<usize, HashMap<String, (f64, LocalizedTagSummary)>> =
        HashMap::new();

    for (&cidx, members) in cluster_members {
        let mut seen_in_c = HashSet::new();
        let mut seen_work_concept: HashSet<(String, String)> = HashSet::new();
        let tf_map = tf_by_cluster.entry(cidx).or_default();
        for &sidx in members {
            let sp = &samples[sidx];
            let rel_scale = reliability_weight_factor(sp.source_reliability);
            let w = sp.effective_weight.abs().max(0.15) * rel_scale;
            for t in &full_sample_tags[sidx] {
                if !seen_work_concept.insert((sp.work_id.clone(), t.canonical_key.clone())) {
                    continue;
                }
                seen_in_c.insert(t.canonical_key.clone());
                let entry = tf_map
                    .entry(t.canonical_key.clone())
                    .or_insert_with(|| (0.0, t.clone()));
                entry.0 += w;
            }
        }
        for ck in seen_in_c {
            *df_by_tag.entry(ck).or_insert(0) += 1;
        }
    }

    let mut out = Vec::new();
    let push_center = |out: &mut Vec<ProjectedClusterView>,
                       id: usize,
                       kind: &str,
                       c: &VisualCenter,
                       members: Option<&[usize]>| {
        let (cx, cy) = basis.project_point(&c.vector);
        let member_slice = members.unwrap_or(&[]);
        let pts: Vec<(f64, f64)> = member_slice
            .iter()
            .map(|&i| (samples[i].x, samples[i].y))
            .collect();
        let (rx, ry, angle) = fit_cluster_ellipse((cx, cy), &pts);

        // Full-set TF-IDF discriminative tag selection -> truncate ONLY at final display step!
        let mut rep_tags: Vec<LocalizedTagSummary> = Vec::new();
        if let Some(tf_map) = tf_by_cluster.get(&id).filter(|_| kind == "positive_long") {
            let total_tf: f64 = tf_map.values().map(|(v, _)| *v).sum::<f64>().max(1e-6);
            for (ck, (tf_raw, proto)) in tf_map {
                let df = *df_by_tag.get(ck).unwrap_or(&1) as f64;
                let idf = if k_clusters > 1 {
                    (1.0 + (k_clusters as f64) / (df + 0.35)).ln()
                } else {
                    1.0
                };
                let pref_w = weight_by_ck.get(ck).copied().unwrap_or(0.0);
                let pref_boost = 1.0 + (pref_w.clamp(0.0, 20.0) / 20.0) * 0.4;
                let score = (tf_raw / total_tf) * idf * proto.reliability * pref_boost;
                rep_tags.push(LocalizedTagSummary {
                    raw: proto.raw.clone(),
                    canonical_key: ck.clone(),
                    label: proto.label.clone(),
                    namespace: proto.namespace.clone(),
                    mapped: proto.mapped,
                    score: (score * 1000.0).round() / 1000.0,
                    reliability: proto.reliability,
                    source_kind: "cluster".into(),
                });
            }
            rep_tags.sort_by(|a, b| {
                b.score
                    .partial_cmp(&a.score)
                    .unwrap_or(std::cmp::Ordering::Equal)
                    .then_with(|| a.canonical_key.cmp(&b.canonical_key))
            });
            rep_tags.truncate(4);
        }

        // Top authors inside this cluster
        let mut author_counts: HashMap<String, usize> = HashMap::new();
        let mut member_work_ids = Vec::new();
        let mut recent_hits = 0usize;
        for &sidx in member_slice {
            member_work_ids.push(samples[sidx].work_id.clone());
            if now_ms.saturating_sub(samples[sidx].timestamp_ms) <= 14 * 86_400_000 {
                recent_hits += 1;
            }
            for a in &samples[sidx].authors {
                if !a.trim().is_empty() {
                    *author_counts.entry(a.clone()).or_insert(0) += 1;
                }
            }
        }
        let mut authors_vec: Vec<(String, usize)> = author_counts.into_iter().collect();
        authors_vec.sort_by(|a, b| b.1.cmp(&a.1));
        let top_authors: Vec<String> = authors_vec.into_iter().take(4).map(|(a, _)| a).collect();

        let age_days = (now_ms.saturating_sub(c.last_hit_at) as f64) / 86_400_000.0;
        let trend = if recent_hits >= 2 || age_days <= 5.0 {
            "rising"
        } else if age_days >= 45.0 {
            "fading"
        } else {
            "stable"
        };

        out.push(ProjectedClusterView {
            id,
            kind: kind.into(),
            x: cx,
            y: cy,
            radius_x: rx,
            radius_y: ry,
            angle,
            sample_count: member_slice.len().max(c.sample_count as usize),
            weight: (c.weight * 100.0).round() / 100.0,
            confidence: (c.confidence * 100.0).round() / 100.0,
            trend: trend.into(),
            representative_tags: rep_tags,
            top_authors,
            member_work_ids,
        });
    };

    for (i, c) in prof.positive_long_centers.iter().enumerate() {
        let members = cluster_members.get(&i).map(Vec::as_slice);
        push_center(&mut out, i, "positive_long", c, members);
    }
    for (i, c) in prof.negative_centers.iter().enumerate() {
        push_center(&mut out, 100 + i, "negative", c, None);
    }
    out
}

fn build_tag_distribution<F>(
    prof: &DynamicUserProfile,
    now_ms: u64,
    get_tag: &mut F,
) -> TagDistributionView
where
    F: FnMut(&str, &str) -> Option<ResolvedEhTag>,
{
    let recent_cut = now_ms.saturating_sub(14 * 86_400_000);
    let mut recent_sum: HashMap<String, f64> = HashMap::new();
    let mut older_sum: HashMap<String, f64> = HashMap::new();
    let mut work_ids_by_ck: HashMap<String, Vec<String>> = HashMap::new();
    let mut proto_by_ck: HashMap<String, ResolvedEhTag> = HashMap::new();

    for s in &prof.representative_samples {
        let prov = s.provider_id.as_deref().unwrap_or("auto");
        let mut seen_work_ck = HashSet::new();
        for raw_t in &s.tags {
            let Some(info) = get_tag(prov, raw_t) else {
                continue;
            };
            if info.canonical_key.is_empty() || !seen_work_ck.insert(info.canonical_key.clone()) {
                continue;
            }
            let ck = info.canonical_key.clone();
            proto_by_ck.entry(ck.clone()).or_insert(info);
            let wids = work_ids_by_ck.entry(ck.clone()).or_default();
            if !wids.contains(&s.work_id) {
                wids.push(s.work_id.clone());
            }
            if s.timestamp_ms >= recent_cut {
                *recent_sum.entry(ck).or_insert(0.0) += s.weight;
            } else {
                *older_sum.entry(ck).or_insert(0.0) += s.weight;
            }
        }
    }

    let mut by_ck: HashMap<String, TagDistributionItem> = HashMap::new();
    for (raw_k, wt) in &prof.tag_weights {
        let Some(info) = get_tag("auto", raw_k) else {
            continue;
        };
        let ck = info.canonical_key.clone();
        if ck.is_empty() {
            continue;
        }
        let resolved = proto_by_ck.get(&ck).unwrap_or(&info);
        let rec = *recent_sum.get(&ck).unwrap_or(&0.0);
        let old = *older_sum.get(&ck).unwrap_or(&0.0);
        let delta = rec - old * 0.25;
        let trend = if delta > 0.35 {
            "rising"
        } else if delta < -0.35 {
            "falling"
        } else {
            "stable"
        };
        let wids = work_ids_by_ck.get(&ck).cloned().unwrap_or_default();
        let entry = by_ck.entry(ck.clone()).or_insert_with(|| TagDistributionItem {
            canonical_key: ck.clone(),
            raw: resolved.native_tag.clone(),
            label: resolved.label.clone(),
            namespace: resolved.eh_namespace.clone(),
            mapped: resolved.mapped,
            weight: 0.0,
            recent_delta: (delta * 100.0).round() / 100.0,
            trend: trend.into(),
            sample_count: wids.len().max(wt.count as usize),
            matching_work_ids: wids,
        });
        entry.weight = ((entry.weight + wt.weight) * 100.0).round() / 100.0;
    }

    let all: Vec<TagDistributionItem> = by_ck.into_values().collect();
    // Separate positive high-weight tags from negative preference tags (Section 6)!
    let mut top_tags: Vec<TagDistributionItem> = all
        .iter()
        .filter(|t| t.weight > 0.05)
        .cloned()
        .collect();
    top_tags.sort_by(|a, b| {
        b.weight
            .partial_cmp(&a.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.canonical_key.cmp(&b.canonical_key))
    });
    top_tags.truncate(16);

    let mut negative_tags: Vec<TagDistributionItem> = all
        .iter()
        .filter(|t| t.weight < -0.05)
        .cloned()
        .collect();
    negative_tags.sort_by(|a, b| {
        a.weight
            .partial_cmp(&b.weight)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.canonical_key.cmp(&b.canonical_key))
    });
    negative_tags.truncate(12);

    let mut rising_tags: Vec<TagDistributionItem> = all
        .iter()
        .filter(|t| t.recent_delta > 0.1)
        .cloned()
        .collect();
    rising_tags.sort_by(|a, b| {
        b.recent_delta
            .partial_cmp(&a.recent_delta)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.canonical_key.cmp(&b.canonical_key))
    });
    rising_tags.truncate(8);

    let mut falling_tags: Vec<TagDistributionItem> = all
        .into_iter()
        .filter(|t| t.recent_delta < -0.1)
        .collect();
    falling_tags.sort_by(|a, b| {
        a.recent_delta
            .partial_cmp(&b.recent_delta)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.canonical_key.cmp(&b.canonical_key))
    });
    falling_tags.truncate(8);

    TagDistributionView {
        top_tags,
        negative_tags,
        rising_tags,
        falling_tags,
    }
}

#[allow(clippy::too_many_arguments)]
fn build_trajectory_and_timeline(
    prof: &DynamicUserProfile,
    basis: &PcaProjectionBasis,
    samples: &[ProjectedSamplePoint],
    full_sample_tags: &[Vec<LocalizedTagSummary>],
    live_current_384: Option<&[f32]>,
    live_long_384: Option<&[f32]>,
    tag_dist: &TagDistributionView,
    now_ms: u64,
    dim: usize,
) -> (
    Vec<TrajectoryNode>,
    Vec<TimelineFrame>,
    DirectionVectorView,
    f64,
) {
    // Assemble chronological snapshots (stored FP16 snapshots + synthesized timestamps if legacy profile has none yet)
    let mut snaps: Vec<(
        u64,
        Option<Vec<f32>>,
        usize,
        u64,
        RecommendationMode,
        u32,
        Option<String>,
        Option<String>,
        FeedbackSourceReliability,
    )> = Vec::new();

    if !prof.history_snapshots.is_empty() {
        for hs in &prof.history_snapshots {
            let cur_vec = hs
                .current_fp16_b64
                .as_deref()
                .and_then(decode_fp16_b64)
                .filter(|v| v.len() == dim);
            snaps.push((
                hs.timestamp_ms,
                cur_vec,
                hs.sample_count,
                hs.valid_sample_count,
                hs.mode,
                hs.drift_overall,
                hs.marker.clone(),
                hs.marker_label.clone(),
                hs.source_reliability,
            ));
        }
        // Keep timeline strictly chronological!
        snaps.sort_by_key(|s| s.0);
    } else {
        // Synthesize strictly causal historical frames from existing sample timestamps (no future leakage!)
        let mut times: Vec<u64> = samples.iter().map(|s| s.timestamp_ms).collect();
        times.sort_unstable();
        times.dedup();
        let step = (times.len() / 12).max(1);
        for (idx, &t) in times.iter().enumerate() {
            if idx % step == 0 || idx + 1 == times.len() {
                let c = compute_centroid_384d(&prof.representative_samples, t, HALF_LIFE_CURRENT_DAYS, dim);
                let causal_samples: Vec<&ProjectedSamplePoint> =
                    samples.iter().filter(|s| s.timestamp_ms <= t).collect();
                let cnt = causal_samples.len();
                let rel = if causal_samples
                    .iter()
                    .any(|s| s.source_reliability == FeedbackSourceReliability::Realtime)
                {
                    FeedbackSourceReliability::Realtime
                } else if causal_samples
                    .iter()
                    .any(|s| s.source_reliability == FeedbackSourceReliability::HistoryEstimated)
                {
                    FeedbackSourceReliability::HistoryEstimated
                } else {
                    FeedbackSourceReliability::Unknown
                };
                snaps.push((t, c, cnt, cnt as u64, prof.mode, 0, None, None, rel));
            }
        }
    }

    // Append current live frame if newer than last snapshot
    if let Some(live_c) = live_current_384 {
        let need_live = snaps
            .last()
            .is_none_or(|last| now_ms > last.0.saturating_add(1000) || last.2 != prof.representative_samples.len());
        if need_live {
            let live_rel = if samples
                .iter()
                .any(|s| s.source_reliability == FeedbackSourceReliability::Realtime)
            {
                FeedbackSourceReliability::Realtime
            } else if samples
                .iter()
                .any(|s| s.source_reliability == FeedbackSourceReliability::HistoryEstimated)
            {
                FeedbackSourceReliability::HistoryEstimated
            } else {
                FeedbackSourceReliability::Unknown
            };
            snaps.push((
                now_ms,
                Some(live_c.to_vec()),
                prof.representative_samples.len(),
                prof.valid_sample_count,
                prof.mode,
                prof.drift_counters.overall,
                None,
                None,
                live_rel,
            ));
        }
    }

    // Smooth 384-d movement direction via EMA across consecutive snapshots
    let mut ema_dir_384: Option<Vec<f32>> = None;
    let mut prev_vec_384: Option<Vec<f32>> = None;
    let mut trajectory = Vec::new();
    let mut timeline = Vec::new();
    let total_snaps = snaps.len().max(1);

    for (idx, (ts, cur_opt, scnt, vcnt, mode, drift, marker, marker_label, source_reliability)) in
        snaps.iter().enumerate()
    {
        let mut frame_dx = 0.0;
        let mut frame_dy = 0.0;
        let mut frame_dir_vis = false;

        if let Some(cur) = cur_opt {
            if let Some(ref prev) = prev_vec_384 {
                let raw_delta: Vec<f32> = cur
                    .iter()
                    .zip(prev.iter())
                    .map(|(&a, &b)| a - b)
                    .collect();
                ema_dir_384 = Some(match ema_dir_384 {
                    Some(prev_ema) => prev_ema
                        .iter()
                        .zip(raw_delta.iter())
                        .map(|(&e, &r)| {
                            ((1.0 - DIRECTION_EMA_ALPHA) * f64::from(e)
                                + DIRECTION_EMA_ALPHA * f64::from(r)) as f32
                        })
                        .collect(),
                    None => raw_delta,
                });
            }
            if let Some(ref d384) = ema_dir_384 {
                let mag: f64 = d384
                    .iter()
                    .map(|&v| f64::from(v) * f64::from(v))
                    .sum::<f64>()
                    .sqrt();
                if mag >= MIN_VISIBLE_DIRECTION_MAG {
                    let (dx, dy) = basis.project_delta(d384);
                    frame_dx = dx;
                    frame_dy = dy;
                    frame_dir_vis = (dx * dx + dy * dy).sqrt() > 1e-4;
                }
            }
            prev_vec_384 = Some(cur.clone());

            let (x, y) = basis.project_point(cur);
            let progress = (idx + 1) as f64 / (total_snaps as f64);
            trajectory.push(TrajectoryNode {
                timestamp_ms: *ts,
                x,
                y,
                alpha: (0.20 + 0.80 * progress).clamp(0.20, 1.0),
                mode: *mode,
                source_reliability: *source_reliability,
                marker: marker.clone(),
                marker_label: marker_label.clone(),
            });
        }

        // Build strictly causal top tags & key event IDs present at timestamp `*ts` using FULL tags!
        let mut causal_tag_weights: HashMap<String, (f64, LocalizedTagSummary)> = HashMap::new();
        let mut key_ids = Vec::new();
        for (sidx, s) in samples.iter().enumerate() {
            if s.timestamp_ms > *ts {
                continue;
            }
            if s.is_key_impact {
                key_ids.push(s.event_id.clone());
            }
            let age = ts.saturating_sub(s.timestamp_ms);
            let w = s.raw_weight * time_decay_weight(age, HALF_LIFE_CURRENT_DAYS);
            if w > 0.0 {
                for t in &full_sample_tags[sidx] {
                    let e = causal_tag_weights
                        .entry(t.canonical_key.clone())
                        .or_insert_with(|| (0.0, t.clone()));
                    e.0 += w;
                }
            }
        }
        let mut causal_tags: Vec<LocalizedTagSummary> = causal_tag_weights
            .into_iter()
            .map(|(ck, (score, proto))| LocalizedTagSummary {
                raw: proto.raw,
                canonical_key: ck,
                label: proto.label,
                namespace: proto.namespace,
                mapped: proto.mapped,
                score: (score * 100.0).round() / 100.0,
                reliability: proto.reliability,
                source_kind: "recent_shift".into(),
            })
            .collect();
        causal_tags.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.canonical_key.cmp(&b.canonical_key))
        });
        causal_tags.truncate(4);

        let cur_pt = cur_opt.as_deref().map(|v| {
            let (x, y) = basis.project_point(v);
            Point2D { x, y }
        });

        timeline.push(TimelineFrame {
            index: idx,
            timestamp_ms: *ts,
            sample_count: *scnt,
            valid_sample_count: *vcnt,
            mode: *mode,
            source_reliability: *source_reliability,
            drift_overall: *drift,
            current: cur_pt,
            direction_visible: frame_dir_vis,
            direction_dx: frame_dx,
            direction_dy: frame_dy,
            marker: marker.clone(),
            marker_label: marker_label.clone(),
            top_tags: causal_tags,
            key_event_ids: key_ids,
        });
    }

    // Fallback direction: compare live current (14d) vs long-term (90d) in 384-d when EMA is empty
    let final_dir_384 = ema_dir_384.or_else(|| {
        let (Some(cur), Some(long)) = (live_current_384, live_long_384) else {
            return None;
        };
        Some(cur.iter().zip(long.iter()).map(|(&a, &b)| a - b).collect())
    });

    let seven_day_cut = now_ms.saturating_sub(7 * 86_400_000);
    let seven_day_shift = if let Some(cur) = live_current_384 {
        let past_7d = snaps
            .iter()
            .rev()
            .find(|s| s.0 <= seven_day_cut && s.1.is_some())
            .and_then(|s| s.1.as_deref())
            .or_else(|| snaps.first().and_then(|s| s.1.as_deref()));
        past_7d.map(|p| vec_distance_384d(cur, p)).unwrap_or(0.0)
    } else {
        0.0
    };

    let (dir_vis, dir_dx, dir_dy, dir_mag) = if let Some(ref d384) = final_dir_384 {
        let mag: f64 = d384
            .iter()
            .map(|&v| f64::from(v) * f64::from(v))
            .sum::<f64>()
            .sqrt();
        if mag >= MIN_VISIBLE_DIRECTION_MAG {
            let (dx, dy) = basis.project_delta(d384);
            let vis = (dx * dx + dy * dy).sqrt() > 1e-4;
            (vis, dx, dy, mag)
        } else {
            (false, 0.0, 0.0, mag)
        }
    } else {
        (false, 0.0, 0.0, 0.0)
    };

    let recent_shift_tags: Vec<LocalizedTagSummary> = tag_dist
        .rising_tags
        .iter()
        .take(4)
        .map(|t| LocalizedTagSummary {
            raw: t.raw.clone(),
            canonical_key: t.canonical_key.clone(),
            label: t.label.clone(),
            namespace: t.namespace.clone(),
            mapped: t.mapped,
            score: t.recent_delta,
            reliability: 0.85,
            source_kind: "recent_shift".into(),
        })
        .collect();

    let direction = DirectionVectorView {
        visible: dir_vis,
        dx: dir_dx,
        dy: dir_dy,
        magnitude_384d: (dir_mag * 10000.0).round() / 10000.0,
        seven_day_shift: (seven_day_shift * 10000.0).round() / 10000.0,
        recent_shift_tags,
    };

    (trajectory, timeline, direction, seven_day_shift)
}
