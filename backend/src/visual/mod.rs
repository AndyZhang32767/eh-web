//! Local DINOv2 Small (8-bit ONNX) Visual Embedding Service.
//!
//! Architecture & guarantees (Sections 2 & 3):
//! - Model: `onnx-community/dinov2-small` (`onnx/model_quantized.onnx`, Apache-2.0, ~24.4 MB, 384-d)
//! - Runtime: Rust `ort` 2.0 (`load-dynamic`, API v20) explicitly loading `<data_dir>/models/runtime/onnxruntime.dll`
//!   so it never collides with system DLLs and never requires Python.
//! - One single shared ONNX session across all users (CPU, 2 intra-op threads, concurrency 1).
//! - Exact DINOv2 preprocessing (`shortest_edge = 256` Bicubic -> center crop `224x224` ->
//!   rescale `1/255` -> ImageNet mean/std normalization -> NCHW f32).
//! - Extracts global CLS token (`last_hidden_state[:, 0, :]`) and L2-normalizes to unit sphere
//!   (never emits raw patch token sequences).
//! - Supports on-demand download + SHA256 integrity check, idle memory unloading, manual deletion,
//!   and non-blocking background cover embedding queue backed by compact FP16 (`768 B`) cache.

use crate::{Result, error, now};
use image::imageops::FilterType;
use image::{DynamicImage, GenericImageView, ImageDecoder, Rgb, RgbImage};
use ort::session::Session;
use ort::value::Tensor;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use tokio::sync::{Semaphore, mpsc};

pub const DINOV2_MODEL_ID: &str = "dinov2-small-q8";
pub const DINOV2_MODEL_VERSION: &str = "onnx-community/dinov2-small@model_quantized";
pub const DINOV2_PREPROCESS_VERSION: &str = "dinov2-bicubic256-crop224-inorm-v1";
pub const DINOV2_LICENSE: &str = "Apache-2.0";
pub const DINOV2_EMBEDDING_DIM: usize = 384;
pub const DINOV2_FP16_RAW_BYTES: usize = DINOV2_EMBEDDING_DIM * 2; // 768 Bytes exact
/// Use the quantized build with uint8 ConvInteger, not the same-sized signed
/// int8 variant, which ONNX Runtime 1.20.1's x64 CPU provider cannot execute.
pub const DINOV2_MODEL_FILENAME: &str = "model_quantized.onnx";
pub const DINOV2_MODEL_EXPECTED_SIZE: u64 = 24_446_700;
pub const DINOV2_MODEL_EXPECTED_SHA256: &str =
    "c179f8f7f592449c4c1bca4cd124a7538021428c5ffb89afde9503935b197efb";
pub const DINOV2_MODEL_URL: &str =
    "https://huggingface.co/onnx-community/dinov2-small/resolve/main/onnx/model_quantized.onnx";

pub const ORT_RUNTIME_VERSION: &str = "1.20.1";
pub const ORT_WIN_X64_ZIP_URL: &str =
    "https://github.com/microsoft/onnxruntime/releases/download/v1.20.1/onnxruntime-win-x64-1.20.1.zip";

struct DownloadSpec {
    url: &'static str,
    size: u64,
    sha256: &'static str,
}

const MODEL: DownloadSpec = DownloadSpec {
    url: DINOV2_MODEL_URL,
    size: DINOV2_MODEL_EXPECTED_SIZE,
    sha256: DINOV2_MODEL_EXPECTED_SHA256,
};
const RUNTIME_ZIP: DownloadSpec = DownloadSpec {
    url: ORT_WIN_X64_ZIP_URL,
    size: 65_585_496,
    sha256: "78d447051e48bd2e1e778bba378bec4ece11191c9e538cf7b2c4a4565e8f5581",
};

pub const DEFAULT_INFERENCE_THREADS: usize = 2;
pub const DEFAULT_INFERENCE_CONCURRENCY: usize = 1;
pub const DEFAULT_IDLE_UNLOAD_SECS: u64 = 600;

const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];
const INPUT_SIZE: u32 = 224;
const RESIZE_SHORT_EDGE: u32 = 256;

static ORT_ENV: OnceLock<std::result::Result<ort::environment::Environment, String>> =
    OnceLock::new();

// ============================================================================
// Pure Rust IEEE-754 FP16 <-> FP32 Codec (768 B raw storage per 384-d vector)
// ============================================================================

/// Converts an `f32` to IEEE-754 binary16 (`u16`) with round-to-nearest-even.
#[inline]
pub fn f32_to_f16(val: f32) -> u16 {
    let bits = val.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xff) as i32;
    let mant = bits & 0x007f_ffff;

    if exp == 255 {
        // Inf or NaN
        return sign | 0x7c00 | if mant != 0 { 0x0200 } else { 0 };
    }
    let new_exp = exp - 127 + 15;
    if new_exp >= 31 {
        return sign | 0x7c00; // Overflow -> Inf
    }
    if new_exp <= 0 {
        if new_exp < -10 {
            return sign; // Underflow -> 0
        }
        let m = (mant | 0x0080_0000) >> (1 - new_exp);
        return sign | (((m + 0x1000) >> 13) as u16);
    }
    sign | ((new_exp as u16) << 10) | (((mant + 0x1000) >> 13) as u16)
}

/// Converts an IEEE-754 binary16 (`u16`) back to `f32`.
#[inline]
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);

    let out = if exp == 0 {
        if mant == 0 {
            sign
        } else {
            // Subnormal
            let mut m = mant;
            let mut e = 127 - 14;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            m &= 0x03ff;
            sign | (e << 23) | (m << 13)
        }
    } else if exp == 31 {
        sign | 0x7f80_0000 | (mant << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (mant << 13)
    };
    f32::from_bits(out)
}

pub fn encode_fp16_vec(vec: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vec.len() * 2);
    for &v in vec {
        out.extend_from_slice(&f32_to_f16(v).to_le_bytes());
    }
    out
}

pub fn decode_fp16_vec(bytes: &[u8]) -> Option<Vec<f32>> {
    if bytes.len() % 2 != 0 || bytes.is_empty() {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.chunks_exact(2) {
        let bits = u16::from_le_bytes([chunk[0], chunk[1]]);
        let v = f16_to_f32(bits);
        if !v.is_finite() {
            return None;
        }
        out.push(v);
    }
    Some(out)
}

/// L2-normalizes a vector in-place; returns `false` if zero/non-finite.
pub fn l2_normalize(vec: &mut [f32]) -> bool {
    let norm_sq: f64 = vec.iter().map(|&v| f64::from(v) * f64::from(v)).sum();
    if !norm_sq.is_finite() || norm_sq <= 1e-12 {
        return false;
    }
    let inv = (1.0 / norm_sq.sqrt()) as f32;
    for v in vec.iter_mut() {
        *v *= inv;
    }
    true
}

/// Exact DINOv2 preprocessing matching `onnx-community/dinov2-small/preprocessor_config.json`:
/// 1. Decode image & apply EXIF orientation
/// 2. Flatten alpha onto white -> RGB8
/// 3. Resize shortest edge to 256 (Bicubic / CatmullRom)
/// 4. Center crop 224 x 224
/// 5. Rescale `1/255` & normalize `(x - mean) / std` into NCHW `[3, 224, 224]` f32
pub fn preprocess_dinov2(image_bytes: &[u8]) -> Result<Vec<f32>> {
    if image_bytes.len() < 16 {
        return Err(error(400, "封面图像数据为空或过小"));
    }
    let mut reader = image::ImageReader::new(Cursor::new(image_bytes))
        .with_guessed_format()
        .map_err(|e| error(400, format!("无法识别封面格式：{e}")))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader
        .into_decoder()
        .map_err(|e| error(400, format!("封面解码失败：{e}")))?;
    let (ow, oh) = decoder.dimensions();
    if ow == 0 || oh == 0 || u64::from(ow) * u64::from(oh) > 64_000_000 {
        return Err(error(400, "封面尺寸超出安全上限"));
    }
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder)
        .map_err(|e| error(400, format!("封面像素解码失败：{e}")))?;
    if let Some(ori) = orientation {
        img.apply_orientation(ori);
    }

    // Flatten alpha onto neutral white -> RGB8
    let (w, h) = img.dimensions();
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

    // Resize shortest edge to 256 preserving aspect ratio (Bicubic)
    let (rw, rh) = if w <= h {
        let new_h = ((u64::from(h) * u64::from(RESIZE_SHORT_EDGE) + u64::from(w) / 2)
            / u64::from(w))
        .max(u64::from(INPUT_SIZE)) as u32;
        (RESIZE_SHORT_EDGE, new_h)
    } else {
        let new_w = ((u64::from(w) * u64::from(RESIZE_SHORT_EDGE) + u64::from(h) / 2)
            / u64::from(h))
        .max(u64::from(INPUT_SIZE)) as u32;
        (new_w, RESIZE_SHORT_EDGE)
    };
    let resized = image::imageops::resize(&rgb, rw, rh, FilterType::CatmullRom);

    // Center crop 224 x 224
    let crop_x = rw.saturating_sub(INPUT_SIZE) / 2;
    let crop_y = rh.saturating_sub(INPUT_SIZE) / 2;
    let cropped = image::imageops::crop_imm(&resized, crop_x, crop_y, INPUT_SIZE, INPUT_SIZE).to_image();

    // Rescale 1/255 + ImageNet mean/std -> NCHW [3, 224, 224]
    let plane = (INPUT_SIZE as usize) * (INPUT_SIZE as usize);
    let mut tensor = vec![0.0f32; 3 * plane];
    for y in 0..INPUT_SIZE {
        let row_off = (y as usize) * (INPUT_SIZE as usize);
        for x in 0..INPUT_SIZE {
            let px = cropped.get_pixel(x, y).0;
            let idx = row_off + (x as usize);
            tensor[idx] = (f32::from(px[0]) / 255.0 - IMAGENET_MEAN[0]) / IMAGENET_STD[0];
            tensor[plane + idx] = (f32::from(px[1]) / 255.0 - IMAGENET_MEAN[1]) / IMAGENET_STD[1];
            tensor[2 * plane + idx] =
                (f32::from(px[2]) / 255.0 - IMAGENET_MEAN[2]) / IMAGENET_STD[2];
        }
    }
    Ok(tensor)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisualModelStatus {
    pub model_id: String,
    pub model_version: String,
    pub preprocess_version: String,
    pub license: String,
    pub embedding_dim: usize,
    pub fp16_bytes_per_embedding: usize,
    pub model_downloaded: bool,
    pub runtime_ready: bool,
    pub ready: bool,
    pub loaded: bool,
    pub downloading: bool,
    pub model_bytes: u64,
    pub runtime_bytes: u64,
    pub model_sha256: Option<String>,
    pub device: String,
    pub threads: usize,
    pub concurrency: usize,
    pub last_load_ms: Option<u64>,
    pub total_inferences: u64,
    pub avg_inference_ms: f64,
    pub last_used_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
}

struct LoadedSession {
    session: Session,
    input_name: String,
    output_name: String,
    loaded_at: u64,
}

pub struct VisualEmbedderService {
    model: DownloadSpec,
    runtime_zip: DownloadSpec,
    models_dir: PathBuf,
    model_path: PathBuf,
    runtime_dll_path: PathBuf,
    threads: usize,
    concurrency: usize,
    infer_sem: Arc<Semaphore>,
    session: Mutex<Option<LoadedSession>>,
    downloading: AtomicBool,
    last_load_ms: AtomicU64,
    total_inferences: AtomicU64,
    total_inference_us: AtomicU64,
    last_used_at: AtomicU64,
    last_error: Mutex<Option<String>>,
    /// Deduplicates in-flight background cover embedding requests.
    in_flight: Mutex<HashSet<String>>,
    queue_tx: Mutex<Option<mpsc::Sender<EmbedQueueItem>>>,
}

pub struct EmbedQueueItem {
    pub content_id: String,
    pub cover_bytes: Vec<u8>,
}

impl VisualEmbedderService {
    pub fn open_dir(data_dir: PathBuf) -> Self {
        let models_dir = data_dir.join("models");
        let model_path = models_dir.join("dinov2-small").join(DINOV2_MODEL_FILENAME);
        let runtime_dll_path = models_dir.join("runtime").join("onnxruntime.dll");
        Self {
            model: MODEL,
            runtime_zip: RUNTIME_ZIP,
            models_dir,
            model_path,
            runtime_dll_path,
            threads: DEFAULT_INFERENCE_THREADS,
            concurrency: DEFAULT_INFERENCE_CONCURRENCY,
            infer_sem: Arc::new(Semaphore::new(DEFAULT_INFERENCE_CONCURRENCY)),
            session: Mutex::new(None),
            downloading: AtomicBool::new(false),
            last_load_ms: AtomicU64::new(0),
            total_inferences: AtomicU64::new(0),
            total_inference_us: AtomicU64::new(0),
            last_used_at: AtomicU64::new(0),
            last_error: Mutex::new(None),
            in_flight: Mutex::new(HashSet::new()),
            queue_tx: Mutex::new(None),
        }
    }

    pub fn model_path(&self) -> &Path {
        &self.model_path
    }

    pub fn runtime_dll_path(&self) -> &Path {
        &self.runtime_dll_path
    }

    pub fn is_model_downloaded(&self) -> bool {
        fs::metadata(&self.model_path)
            .map(|m| m.is_file() && m.len() == self.model.size)
            .unwrap_or(false)
    }

    pub fn is_runtime_ready(&self) -> bool {
        self.resolve_runtime_dll().is_some()
    }

    pub fn is_ready(&self) -> bool {
        self.is_model_downloaded() && self.is_runtime_ready()
    }

    pub fn is_loaded(&self) -> bool {
        self.session.lock().unwrap().is_some()
    }

    /// Resolves `onnxruntime.dll` strictly from `<data_dir>/models/runtime/onnxruntime.dll`
    /// or `ORT_DYLIB_PATH` (never blindly searching `C:\Windows\System32`).
    fn resolve_runtime_dll(&self) -> Option<PathBuf> {
        if self.runtime_dll_path.is_file() {
            return Some(self.runtime_dll_path.clone());
        }
        if let Ok(env_path) = std::env::var("ORT_DYLIB_PATH") {
            let p = PathBuf::from(env_path);
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    pub fn model_sha256(&self) -> Option<String> {
        if !self.is_model_downloaded() {
            return None;
        }
        sha256_file(&self.model_path).ok()
    }

    pub fn status(&self) -> VisualModelStatus {
        let model_bytes = fs::metadata(&self.model_path).map(|m| m.len()).unwrap_or(0);
        let runtime_bytes = self
            .resolve_runtime_dll()
            .and_then(|p| fs::metadata(p).ok())
            .map(|m| m.len())
            .unwrap_or(0);
        let model_downloaded = model_bytes == self.model.size;
        let runtime_ready = runtime_bytes > 100_000;
        let total_inf = self.total_inferences.load(Ordering::Relaxed);
        let total_us = self.total_inference_us.load(Ordering::Relaxed);
        let avg_ms = if total_inf > 0 {
            (total_us as f64 / 1000.0) / (total_inf as f64)
        } else {
            0.0
        };
        let load_ms = self.last_load_ms.load(Ordering::Relaxed);
        let last_used = self.last_used_at.load(Ordering::Relaxed);

        VisualModelStatus {
            model_id: DINOV2_MODEL_ID.into(),
            model_version: DINOV2_MODEL_VERSION.into(),
            preprocess_version: DINOV2_PREPROCESS_VERSION.into(),
            license: DINOV2_LICENSE.into(),
            embedding_dim: DINOV2_EMBEDDING_DIM,
            fp16_bytes_per_embedding: DINOV2_FP16_RAW_BYTES,
            model_downloaded,
            runtime_ready,
            ready: model_downloaded && runtime_ready,
            loaded: self.is_loaded(),
            downloading: self.downloading.load(Ordering::Relaxed),
            model_bytes,
            runtime_bytes,
            model_sha256: if model_downloaded {
                Some(self.model.sha256.into())
            } else {
                None
            },
            device: "CPU".into(),
            threads: self.threads,
            concurrency: self.concurrency,
            last_load_ms: (load_ms > 0).then_some(load_ms),
            total_inferences: total_inf,
            avg_inference_ms: (avg_ms * 100.0).round() / 100.0,
            last_used_at: (last_used > 0).then_some(last_used),
            last_error: self.last_error.lock().unwrap().clone(),
        }
    }

    /// Ensures the single shared ONNX Runtime session is loaded into memory.
    pub fn ensure_loaded(&self) -> Result<()> {
        if self.session.lock().unwrap().is_some() {
            return Ok(());
        }
        if !self.is_model_downloaded() {
            return Err(error(503, "视觉模型尚未下载，请先在「偏好推荐」设置中下载 DINOv2 Small 模型"));
        }
        let dll = self.resolve_runtime_dll().ok_or_else(|| {
            error(503, "ONNX Runtime 运行库尚未就绪，请先点击下载视觉模型")
        })?;

        let env_res = ORT_ENV.get_or_init(|| {
            ort::init_from(&dll)
                .map_err(|e| format!("加载 ONNX Runtime 失败：{e}"))?
                .with_name("eh-web-dinov2")
                .build()
                .map_err(|e| format!("初始化 ONNX Environment 失败：{e}"))
        });
        let env = match env_res {
            Ok(e) => e,
            Err(msg) => {
                *self.last_error.lock().unwrap() = Some(msg.clone());
                return Err(error(500, msg.clone()));
            }
        };

        let t0 = Instant::now();
        let session = Session::builder(env)
            .map_err(|e| error(500, format!("初始化 ONNX Session 失败：{e}")))?
            .with_intra_threads(self.threads)
            .map_err(|e| error(500, format!("配置推理线程数失败：{e}")))?
            .with_inter_threads(1)
            .map_err(|e| error(500, format!("配置并发线程数失败：{e}")))?
            .commit_from_file(&self.model_path)
            .map_err(|e| {
                let msg = format!("加载 DINOv2 ONNX 模型失败：{e}");
                *self.last_error.lock().unwrap() = Some(msg.clone());
                error(500, msg)
            })?;

        let input_name = session
            .inputs()
            .first()
            .map(|i| i.name().to_owned())
            .unwrap_or_else(|| "pixel_values".into());
        // Prefer `pooler_output` if 2D, otherwise `last_hidden_state` (CLS token at index 0)
        let output_name = session
            .outputs()
            .iter()
            .find(|o| o.name() == "pooler_output")
            .or_else(|| session.outputs().iter().find(|o| o.name() == "last_hidden_state"))
            .or_else(|| session.outputs().first())
            .map(|o| o.name().to_owned())
            .unwrap_or_else(|| "last_hidden_state".into());

        let load_ms = t0.elapsed().as_millis().max(1) as u64;
        self.last_load_ms.store(load_ms, Ordering::Relaxed);
        let ts = now();
        self.last_used_at.store(ts, Ordering::Relaxed);
        *self.last_error.lock().unwrap() = None;
        *self.session.lock().unwrap() = Some(LoadedSession {
            session,
            input_name,
            output_name,
            loaded_at: ts,
        });
        Ok(())
    }

    /// Unloads the ONNX session to free RAM without deleting model files on disk.
    pub fn unload(&self) -> bool {
        let mut guard = self.session.lock().unwrap();
        let had = guard.is_some();
        *guard = None;
        had
    }

    /// Unloads the ONNX session if it has been idle longer than `idle_secs`.
    pub fn unload_if_idle(&self, idle_secs: u64) -> bool {
        let last = self.last_used_at.load(Ordering::Relaxed);
        if last == 0 {
            return false;
        }
        let elapsed_ms = now().saturating_sub(last);
        if elapsed_ms >= idle_secs.saturating_mul(1000) {
            self.unload()
        } else {
            false
        }
    }

    /// Runs single-image CPU inference -> returns an L2-normalized 384-d f32 vector.
    pub fn embed_bytes_blocking(&self, image_bytes: &[u8]) -> Result<Vec<f32>> {
        let mut batch = self.embed_batch_blocking(&[image_bytes])?;
        batch
            .pop()
            .ok_or_else(|| error(500, "视觉推理未返回有效向量"))
    }

    /// Runs batched CPU inference (`[batch, 3, 224, 224]`) -> returns L2-normalized 384-d vectors.
    pub fn embed_batch_blocking(&self, images: &[&[u8]]) -> Result<Vec<Vec<f32>>> {
        if images.is_empty() {
            return Ok(Vec::new());
        }
        self.ensure_loaded()?;

        let batch_n = images.len();
        let single_len = 3 * (INPUT_SIZE as usize) * (INPUT_SIZE as usize);
        let mut flat = Vec::with_capacity(batch_n * single_len);
        for img_bytes in images {
            let pre = preprocess_dinov2(img_bytes)?;
            flat.extend_from_slice(&pre);
        }

        let t0 = Instant::now();
        let input_tensor = Tensor::from_array((
            [batch_n, 3usize, INPUT_SIZE as usize, INPUT_SIZE as usize],
            flat,
        ))
        .map_err(|e| error(500, format!("构造输入张量失败：{e}")))?;

        let mut guard = self.session.lock().unwrap();
        let loaded = guard
            .as_mut()
            .ok_or_else(|| error(503, "视觉模型会话已被卸载"))?;
        let in_name = loaded.input_name.clone();
        let out_name = loaded.output_name.clone();
        let _ = loaded.loaded_at;

        let outputs = loaded
            .session
            .run(ort::inputs![in_name.as_str() => input_tensor])
            .map_err(|e| {
                let msg = format!("DINOv2 ONNX 推理失败：{e}");
                *self.last_error.lock().unwrap() = Some(msg.clone());
                error(500, msg)
            })?;

        let out_val = outputs
            .get(out_name.as_str())
            .unwrap_or(&outputs[0]);
        let (shape, data) = out_val
            .try_extract_tensor::<f32>()
            .map_err(|e| error(500, format!("提取输出张量失败：{e}")))?;

        let dims: Vec<usize> = shape.iter().map(|&d| d as usize).collect();
        let mut results = Vec::with_capacity(batch_n);

        // Extract global CLS representation (NEVER raw patch token sequence!)
        match dims.as_slice() {
            // [batch, seq_len, hidden_size] -> take CLS token at seq index 0
            [b, seq_len, dim] if *b == batch_n && *seq_len >= 1 && *dim == DINOV2_EMBEDDING_DIM => {
                for i in 0..batch_n {
                    let cls_off = i * (*seq_len) * (*dim);
                    let mut v = data[cls_off..cls_off + (*dim)].to_vec();
                    if !l2_normalize(&mut v) {
                        return Err(error(500, "视觉向量归一化失败（零向量或 NaN）"));
                    }
                    results.push(v);
                }
            }
            // [batch, hidden_size] -> direct pooled output
            [b, dim] if *b == batch_n && *dim == DINOV2_EMBEDDING_DIM => {
                for i in 0..batch_n {
                    let off = i * (*dim);
                    let mut v = data[off..off + (*dim)].to_vec();
                    if !l2_normalize(&mut v) {
                        return Err(error(500, "视觉向量归一化失败（零向量或 NaN）"));
                    }
                    results.push(v);
                }
            }
            other => {
                return Err(error(
                    500,
                    format!("意外的 DINOv2 输出张量维度：{other:?}"),
                ));
            }
        }

        let elapsed_us = t0.elapsed().as_micros() as u64;
        self.total_inferences
            .fetch_add(batch_n as u64, Ordering::Relaxed);
        self.total_inference_us
            .fetch_add(elapsed_us, Ordering::Relaxed);
        self.last_used_at.store(now(), Ordering::Relaxed);
        Ok(results)
    }

    /// Async wrapper obeying the concurrency=1 semaphore and running CPU inference on
    /// `spawn_blocking` so it never blocks Tokio async search/reader threads.
    pub async fn embed_bytes(self: &Arc<Self>, image_bytes: Vec<u8>) -> Result<Vec<f32>> {
        let _permit = self
            .infer_sem
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| error(503, "视觉推理信号量已关闭"))?;
        let svc = self.clone();
        tokio::task::spawn_blocking(move || svc.embed_bytes_blocking(&image_bytes))
            .await
            .map_err(|e| error(500, format!("视觉推理任务中断：{e}")))?
    }

    /// Downloads and verifies `model_quantized.onnx` and the Microsoft ONNX Runtime ZIP
    /// on demand into `<data_dir>/models/` (separate from temporary cache budget!).
    pub async fn download_model_and_runtime(&self, proxy: &str) -> Result<VisualModelStatus> {
        if self
            .downloading
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(error(409, "视觉模型正在下载中，请稍候"));
        }
        let res = self.download_inner(proxy).await;
        self.downloading.store(false, Ordering::Release);
        match res {
            Ok(()) => {
                *self.last_error.lock().unwrap() = None;
                Ok(self.status())
            }
            Err(e) => {
                *self.last_error.lock().unwrap() = Some(e.1.clone());
                Err(e)
            }
        }
    }

    async fn download_inner(&self, proxy: &str) -> Result<()> {
        // Hugging Face and GitHub redirect to signed CDN URLs. Never reuse the
        // EH/EX client, which needs to inspect redirects and cookies itself.
        let client = crate::http_client_builder(proxy)?
            .redirect(reqwest::redirect::Policy::limited(10))
            .referer(false)
            .timeout(std::time::Duration::from_secs(180))
            .build()?;
        if self.model_sha256().as_deref() != Some(self.model.sha256) {
            let bytes = self.model.download_verified(&client, "DINOv2 模型").await?;
            atomic_write_file(&self.model_path, &bytes)?;
        }
        if self.resolve_runtime_dll().is_none() {
            let zip = self
                .runtime_zip
                .download_verified(&client, "ONNX Runtime")
                .await?;
            let dll = extract_zip_member(&zip, "onnxruntime.dll")
                .ok_or_else(|| error(502, "ONNX Runtime 压缩包中未找到 onnxruntime.dll"))?;
            atomic_write_file(&self.runtime_dll_path, &dll)?;
        }
        Ok(())
    }

    /// Unloads session and deletes downloaded model weights from disk (keeps user profiles intact!).
    pub fn delete_model(&self) -> Result<VisualModelStatus> {
        self.unload();
        if self.model_path.is_file() {
            let _ = fs::remove_file(&self.model_path);
        }
        if let Some(parent) = self.model_path.parent()
            && parent.is_dir()
        {
            let _ = fs::remove_dir_all(parent);
        }
        *self.last_error.lock().unwrap() = None;
        Ok(self.status())
    }

    /// Starts the low-priority background cover embedding worker (bounded queue + idle unloader).
    pub fn start_background_worker(
        self: &Arc<Self>,
        cache_mgr: Arc<crate::cache_manager::GlobalCacheManager>,
        priority: Arc<crate::search::priority::TaskPriorityCoordinator>,
        app_ref: crate::App,
    ) -> tokio::task::JoinHandle<()> {
        let (tx, mut rx) = mpsc::channel::<EmbedQueueItem>(64);
        *self.queue_tx.lock().unwrap() = Some(tx);
        let svc = self.clone();

        tokio::spawn(async move {
            let mut idle_tick = tokio::time::interval(std::time::Duration::from_secs(60));
            idle_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = idle_tick.tick() => {
                        let _ = svc.unload_if_idle(DEFAULT_IDLE_UNLOAD_SECS);
                    }
                    maybe_item = rx.recv() => {
                        let Some(item) = maybe_item else { break; };
                        let cid = item.content_id.clone();
                        // Yield to active reading / search!
                        if !priority.wait_if_preempted(crate::search::priority::TaskPriority::LowMaintenance, None).await {
                            svc.in_flight.lock().unwrap().remove(&cid);
                            continue;
                        }
                        let enabled = app_ref.config()["recommendation"]["visualEnabled"]
                            .as_bool()
                            .unwrap_or(false);
                        if !enabled || !svc.is_ready() {
                            svc.in_flight.lock().unwrap().remove(&cid);
                            continue;
                        }
                        // Re-check cache before running inference (zero duplicate inference!)
                        if cache_mgr.has_visual_embedding(&cid, DINOV2_MODEL_VERSION, DINOV2_PREPROCESS_VERSION) {
                            svc.in_flight.lock().unwrap().remove(&cid);
                            continue;
                        }
                        if let Ok(vec) = svc.embed_bytes(item.cover_bytes).await {
                            let max_mb = crate::cache::saved_max_mb(&app_ref.config());
                            let max_bytes = max_mb.saturating_mul(1024 * 1024);
                            let ext = crate::cache::external_used_bytes(&app_ref);
                            let _ = cache_mgr.put_visual_embedding(
                                &cid,
                                DINOV2_MODEL_VERSION,
                                DINOV2_PREPROCESS_VERSION,
                                vec,
                                ext,
                                max_bytes,
                            );
                        }
                        svc.in_flight.lock().unwrap().remove(&cid);
                    }
                }
            }
        })
    }

    /// Enqueues a cover for asynchronous background visual embedding extraction (non-blocking,
    /// deduplicated by content ID / cover SHA256; never blocks search or cover display!).
    pub fn enqueue_cover_if_needed(
        &self,
        cache_mgr: &crate::cache_manager::GlobalCacheManager,
        content_id: &str,
        cover_bytes: &[u8],
    ) -> bool {
        if !self.is_ready() || cover_bytes.len() < 16 {
            return false;
        }
        if cache_mgr.has_visual_embedding(content_id, DINOV2_MODEL_VERSION, DINOV2_PREPROCESS_VERSION) {
            return false;
        }
        {
            let mut inf = self.in_flight.lock().unwrap();
            if !inf.insert(content_id.to_owned()) {
                return false;
            }
        }
        let tx_opt = self.queue_tx.lock().unwrap().clone();
        if let Some(tx) = tx_opt {
            if tx
                .try_send(EmbedQueueItem {
                    content_id: content_id.to_owned(),
                    cover_bytes: cover_bytes.to_vec(),
                })
                .is_ok()
            {
                return true;
            }
        }
        self.in_flight.lock().unwrap().remove(content_id);
        false
    }

    pub fn dir_bytes(&self) -> u64 {
        dir_size(&self.models_dir)
    }
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = fs::File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(hex::encode(h.finalize()))
}

impl DownloadSpec {
    async fn download_verified(&self, client: &reqwest::Client, name: &str) -> Result<Vec<u8>> {
        let mut resp = client.get(self.url).send().await.map_err(|e| {
            if e.is_redirect() {
                error(502, format!("下载 {name} 重定向次数过多"))
            } else {
                error(502, format!("下载 {name} 失败：{}", e.without_url()))
            }
        })?;
        if !resp.status().is_success() {
            return Err(error(
                502,
                format!("下载 {name} 返回 HTTP {}", resp.status()),
            ));
        }
        let mut bytes = Vec::with_capacity(self.size as usize);
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| error(502, format!("读取 {name} 数据失败：{}", e.without_url())))?
        {
            if bytes.len() + chunk.len() > self.size as usize {
                return Err(error(
                    502,
                    format!("{name} 超出预期大小 {} 字节", self.size),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        if bytes.len() as u64 != self.size {
            return Err(error(
                502,
                format!(
                    "{name} 大小校验失败：期望 {}，实际 {}",
                    self.size,
                    bytes.len()
                ),
            ));
        }
        let actual = sha256_bytes(&bytes);
        if actual != self.sha256 {
            return Err(error(
                502,
                format!(
                    "{name} SHA256 校验失败：期望 {}，实际 {actual}",
                    self.sha256
                ),
            ));
        }
        Ok(bytes)
    }
}

fn atomic_write_file(dest: &Path, bytes: &[u8]) -> Result<()> {
    let parent = dest.parent().ok_or_else(|| error(500, "无效目标路径"))?;
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".dl-")
        .suffix(".tmp")
        .tempfile_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(dest)
        .map_err(|e| error(500, format!("原子替换文件失败：{}", e.error)))?;
    Ok(())
}

fn dir_size(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if meta.is_dir() {
            total = total.saturating_add(dir_size(&entry.path()));
        } else if meta.is_file() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

/// Pure-Rust ZIP member extractor using `miniz_oxide` (zero external unzip tools or crates).
/// Locates the first entry whose filename ends with `/{target_name}` or equals `target_name`
/// (supports stored method 0 and DEFLATE method 8).
fn extract_zip_member(zip: &[u8], target_name: &str) -> Option<Vec<u8>> {
    // Locate End of Central Directory record (0x06054b50)
    let min_eocd = 22usize;
    if zip.len() < min_eocd {
        return None;
    }
    let search_start = zip.len().saturating_sub(65_557);
    let mut eocd_pos = None;
    for i in (search_start..=(zip.len() - min_eocd)).rev() {
        if &zip[i..i + 4] == b"PK\x05\x06" {
            eocd_pos = Some(i);
            break;
        }
    }
    let eocd = eocd_pos?;
    let cd_entries = u16::from_le_bytes([zip[eocd + 10], zip[eocd + 11]]) as usize;
    let cd_offset = u32::from_le_bytes([
        zip[eocd + 16],
        zip[eocd + 17],
        zip[eocd + 18],
        zip[eocd + 19],
    ]) as usize;

    let target_lower = target_name.to_ascii_lowercase();
    let suffix = format!("/{target_lower}");

    let mut pos = cd_offset;
    for _ in 0..cd_entries {
        if pos + 46 > zip.len() || &zip[pos..pos + 4] != b"PK\x01\x02" {
            break;
        }
        let method = u16::from_le_bytes([zip[pos + 10], zip[pos + 11]]);
        let comp_size =
            u32::from_le_bytes([zip[pos + 20], zip[pos + 21], zip[pos + 22], zip[pos + 23]])
                as usize;
        let name_len = u16::from_le_bytes([zip[pos + 28], zip[pos + 29]]) as usize;
        let extra_len = u16::from_le_bytes([zip[pos + 30], zip[pos + 31]]) as usize;
        let comment_len = u16::from_le_bytes([zip[pos + 32], zip[pos + 33]]) as usize;
        let local_off =
            u32::from_le_bytes([zip[pos + 42], zip[pos + 43], zip[pos + 44], zip[pos + 45]])
                as usize;

        if pos + 46 + name_len > zip.len() {
            break;
        }
        let name = String::from_utf8_lossy(&zip[pos + 46..pos + 46 + name_len])
            .replace('\\', "/")
            .to_ascii_lowercase();

        if name == target_lower || name.ends_with(&suffix) {
            if local_off + 30 > zip.len() || &zip[local_off..local_off + 4] != b"PK\x03\x04" {
                return None;
            }
            let l_name_len =
                u16::from_le_bytes([zip[local_off + 26], zip[local_off + 27]]) as usize;
            let l_extra_len =
                u16::from_le_bytes([zip[local_off + 28], zip[local_off + 29]]) as usize;
            let data_start = local_off + 30 + l_name_len + l_extra_len;
            let data_end = data_start.checked_add(comp_size)?;
            if data_end > zip.len() {
                return None;
            }
            let slice = &zip[data_start..data_end];
            return match method {
                0 => Some(slice.to_vec()),
                8 => miniz_oxide::inflate::decompress_to_vec(slice).ok(),
                _ => None,
            };
        }

        pos = pos + 46 + name_len + extra_len + comment_len;
    }
    None
}

#[cfg(test)]
mod download_tests;
