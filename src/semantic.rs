use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

pub const DEFAULT_MODEL_ID: &str = "potion-code-16M-v2";

pub fn default_models_root() -> PathBuf {
    crate::fs_util::context_mode_data_dir().join("models")
}

pub fn default_model_dir(model_id: &str) -> PathBuf {
    default_models_root().join(model_id)
}

pub fn quantize_f32_to_i8(vec: &[f32]) -> (f32, Vec<i8>) {
    let max_abs = vec.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
    if max_abs <= 1e-12 {
        return (1.0, vec![0i8; vec.len()]);
    }
    let scale = max_abs / 127.0;
    let q = vec
        .iter()
        .map(|&v| (v / scale).round().clamp(-127.0, 127.0) as i8)
        .collect();
    (scale, q)
}

pub fn dot_i8_cosine(a: &[i8], a_scale: f32, b: &[i8], b_scale: f32) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let mut dot = 0i64;
    let mut na = 0i64;
    let mut nb = 0i64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xi = x as i64;
        let yi = y as i64;
        dot += xi * yi;
        na += xi * xi;
        nb += yi * yi;
    }
    if na == 0 || nb == 0 {
        return 0.0;
    }
    let denom = ((na as f64).sqrt() * (nb as f64).sqrt()) as f32;
    let _ = (a_scale, b_scale);
    (dot as f32) / denom
}

/// Precomputed quantized query vector + norm so inner scoring loops never
/// recompute `sum(q_i^2)` on every candidate chunk.
pub struct QueryI8 {
    pub vec: Vec<i8>,
    pub norm: f64,
}

impl QueryI8 {
    pub fn from_i8(vec: Vec<i8>) -> Self {
        let mut na = 0i64;
        for &x in &vec {
            let xi = x as i64;
            na += xi * xi;
        }
        let norm = (na as f64).sqrt();
        Self { vec, norm }
    }

    pub fn cosine_u8(&self, b_raw: &[u8]) -> f32 {
        if self.vec.len() != b_raw.len() || self.vec.is_empty() || self.norm == 0.0 {
            return 0.0;
        }
        #[cfg(target_arch = "x86_64")]
        {
            if is_x86_feature_detected!("avx2") {
                // SAFETY: runtime-checked AVX2 support; slices have equal length.
                return unsafe { dot_i8_u8_avx2(&self.vec, self.norm, b_raw) };
            }
        }
        dot_i8_u8_scalar(&self.vec, self.norm, b_raw)
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn dot_i8_u8_avx2(a: &[i8], a_norm: f64, b_raw: &[u8]) -> f32 {
    use std::arch::x86_64::*;
    unsafe {
        let len = a.len();
        let mut i = 0usize;
        let mut acc_dot = _mm256_setzero_si256();
        let mut acc_nb = _mm256_setzero_si256();
        let ones = _mm256_set1_epi16(1);

        while i + 16 <= len {
            let va = _mm256_cvtepi8_epi16(_mm_loadu_si128(a.as_ptr().add(i) as *const __m128i));
            let vb = _mm256_cvtepi8_epi16(_mm_loadu_si128(b_raw.as_ptr().add(i) as *const __m128i));
            let prod = _mm256_mullo_epi16(va, vb);
            let sq_b = _mm256_mullo_epi16(vb, vb);
            acc_dot = _mm256_add_epi32(acc_dot, _mm256_madd_epi16(prod, ones));
            acc_nb = _mm256_add_epi32(acc_nb, _mm256_madd_epi16(sq_b, ones));
            i += 16;
        }

        let mut dot_arr = [0i32; 8];
        let mut nb_arr = [0i32; 8];
        _mm256_storeu_si256(dot_arr.as_mut_ptr() as *mut __m256i, acc_dot);
        _mm256_storeu_si256(nb_arr.as_mut_ptr() as *mut __m256i, acc_nb);
        let mut dot: i64 = dot_arr.iter().map(|&x| x as i64).sum();
        let mut nb: i64 = nb_arr.iter().map(|&x| x as i64).sum();

        while i < len {
            let xi = *a.get_unchecked(i) as i64;
            let yi = *b_raw.get_unchecked(i) as i8 as i64;
            dot += xi * yi;
            nb += yi * yi;
            i += 1;
        }
        if nb == 0 {
            return 0.0;
        }
        let denom = (a_norm * (nb as f64).sqrt()) as f32;
        (dot as f32) / denom
    }
}

fn dot_i8_u8_scalar(a: &[i8], a_norm: f64, b_raw: &[u8]) -> f32 {
    let mut dot0 = 0i32;
    let mut dot1 = 0i32;
    let mut dot2 = 0i32;
    let mut dot3 = 0i32;
    let mut nb0 = 0i32;
    let mut nb1 = 0i32;

    let (a_chunks, a_rem) = a.as_chunks::<4>();
    let (b_chunks, b_rem) = b_raw.as_chunks::<4>();

    for (ac, bc) in a_chunks.iter().zip(b_chunks.iter()) {
        let (a0, a1, a2, a3) = (ac[0] as i32, ac[1] as i32, ac[2] as i32, ac[3] as i32);
        let (b0, b1, b2, b3) = (
            bc[0] as i8 as i32,
            bc[1] as i8 as i32,
            bc[2] as i8 as i32,
            bc[3] as i8 as i32,
        );
        dot0 += a0 * b0;
        dot1 += a1 * b1;
        dot2 += a2 * b2;
        dot3 += a3 * b3;
        nb0 += b0 * b0 + b1 * b1;
        nb1 += b2 * b2 + b3 * b3;
    }

    let mut dot = (dot0 + dot1 + dot2 + dot3) as i64;
    let mut nb = (nb0 + nb1) as i64;
    for (&ax, &bx) in a_rem.iter().zip(b_rem.iter()) {
        let xi = ax as i32;
        let yi = bx as i8 as i32;
        dot += (xi * yi) as i64;
        nb += (yi * yi) as i64;
    }
    if nb == 0 {
        return 0.0;
    }
    let denom = (a_norm * (nb as f64).sqrt()) as f32;
    (dot as f32) / denom
}

/// Zero-allocation 4-way unrolled cosine similarity directly over raw `&[u8]`
/// two's-complement quantized embeddings (`b as i8 as i32`).
pub fn dot_i8_u8_cosine(a: &[i8], b_raw: &[u8]) -> f32 {
    QueryI8::from_i8(a.to_vec()).cosine_u8(b_raw)
}

pub struct StaticEmbedder {
    pub model_id: String,
    pub dim: usize,
    vocab: HashMap<String, usize>,
    weights: Vec<f32>,
}

fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1f) as u32;
    let mant = (bits & 0x03ff) as u32;
    if exp == 0 {
        if mant == 0 {
            return f32::from_bits(sign);
        }
        let mut e = 127 - 14;
        let mut m = mant;
        while (m & 0x0400) == 0 {
            m <<= 1;
            e -= 1;
        }
        m &= 0x03ff;
        return f32::from_bits(sign | (e << 23) | (m << 13));
    }
    if exp == 31 {
        return f32::from_bits(sign | 0x7f80_0000 | (mant << 13));
    }
    f32::from_bits(sign | ((exp + 112) << 23) | (mant << 13))
}

impl StaticEmbedder {
    pub fn load_from_dir(dir: &Path, model_id: &str) -> Result<Self, String> {
        let tok_raw = fs::read_to_string(dir.join("tokenizer.json"))
            .map_err(|e| format!("tokenizer.json: {e}"))?;
        let tok_json: Value = serde_json::from_str(&tok_raw).map_err(|e| e.to_string())?;
        let mut vocab = HashMap::new();
        if let Some(obj) = tok_json.pointer("/model/vocab").and_then(|v| v.as_object()) {
            for (k, v) in obj {
                if let Some(id) = v.as_u64() {
                    vocab.insert(k.clone(), id as usize);
                }
            }
        } else if let Some(arr) = tok_json.pointer("/model/vocab").and_then(|v| v.as_array()) {
            for (idx, item) in arr.iter().enumerate() {
                if let Some(tok) = item
                    .as_array()
                    .and_then(|a| a.first())
                    .and_then(|v| v.as_str())
                {
                    vocab.insert(tok.to_string(), idx);
                }
            }
        }
        if vocab.is_empty() {
            return Err("Empty tokenizer vocab".to_string());
        }

        let st_bytes = fs::read(dir.join("model.safetensors"))
            .map_err(|e| format!("model.safetensors: {e}"))?;
        if st_bytes.len() < 8 {
            return Err("Invalid safetensors file".to_string());
        }
        let header_len = u64::from_le_bytes(st_bytes[..8].try_into().unwrap()) as usize;
        if 8 + header_len > st_bytes.len() {
            return Err("Corrupt safetensors header".to_string());
        }
        let header: Value = serde_json::from_slice(&st_bytes[8..8 + header_len])
            .map_err(|e| format!("safetensors header JSON: {e}"))?;
        let data_base = 8 + header_len;

        let tensor = header
            .get("embeddings")
            .or_else(|| header.get("0.weight"))
            .ok_or_else(|| "Missing 'embeddings' tensor in safetensors".to_string())?;
        let dtype = tensor
            .get("dtype")
            .and_then(|v| v.as_str())
            .unwrap_or("F32");
        let shape = tensor
            .get("shape")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "Missing tensor shape".to_string())?;
        let rows = shape.first().and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let dim = shape.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let offsets = tensor
            .get("data_offsets")
            .and_then(|v| v.as_array())
            .ok_or_else(|| "Missing data_offsets".to_string())?;
        let start = data_base + offsets.first().and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let end = data_base + offsets.get(1).and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        if end > st_bytes.len() || start >= end || rows == 0 || dim == 0 {
            return Err("Invalid tensor offsets".to_string());
        }
        let raw = &st_bytes[start..end];
        let mut weights = Vec::with_capacity(rows * dim);
        match dtype {
            "F32" => {
                for c in raw.as_chunks::<4>().0 {
                    weights.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]));
                }
            }
            "F16" => {
                for c in raw.as_chunks::<2>().0 {
                    weights.push(f16_to_f32(u16::from_le_bytes([c[0], c[1]])));
                }
            }
            other => return Err(format!("Unsupported tensor dtype: {other}")),
        }

        Ok(Self {
            model_id: model_id.to_string(),
            dim,
            vocab,
            weights,
        })
    }

    pub fn embed(&self, text: &str) -> Option<Vec<f32>> {
        let mut acc = vec![0.0f32; self.dim];
        let mut count = 0usize;
        for raw_tok in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            if raw_tok.is_empty() {
                continue;
            }
            let low = raw_tok.to_ascii_lowercase();
            let id = self
                .vocab
                .get(&low)
                .or_else(|| self.vocab.get(raw_tok))
                .copied();
            if let Some(tid) = id {
                let offset = tid * self.dim;
                if offset + self.dim <= self.weights.len() {
                    for (dst, &w) in acc.iter_mut().zip(&self.weights[offset..offset + self.dim]) {
                        *dst += w;
                    }
                    count += 1;
                }
            }
        }
        if count == 0 {
            return None;
        }
        let inv = 1.0 / (count as f32);
        let mut norm_sq = 0.0f32;
        for v in &mut acc {
            *v *= inv;
            norm_sq += *v * *v;
        }
        let norm = norm_sq.sqrt();
        if norm > 1e-12 {
            for v in &mut acc {
                *v /= norm;
            }
        }
        Some(acc)
    }
}

static GLOBAL_EMBEDDER: OnceLock<Option<StaticEmbedder>> = OnceLock::new();

pub fn global_embedder() -> Option<&'static StaticEmbedder> {
    GLOBAL_EMBEDDER
        .get_or_init(|| {
            let dir = default_model_dir(DEFAULT_MODEL_ID);
            if dir.join("model.safetensors").is_file() && dir.join("tokenizer.json").is_file() {
                StaticEmbedder::load_from_dir(&dir, DEFAULT_MODEL_ID).ok()
            } else {
                None
            }
        })
        .as_ref()
}

pub fn model_status_json(model_id: &str) -> Value {
    let dir = default_model_dir(model_id);
    let st = dir.join("model.safetensors");
    let tok = dir.join("tokenizer.json");
    let installed = st.is_file() && tok.is_file();
    let bytes = fs::metadata(&st).map(|m| m.len()).unwrap_or(0);
    serde_json::json!({
        "modelId": model_id,
        "dir": dir.to_string_lossy(),
        "installed": installed,
        "safetensorsBytes": bytes,
    })
}

pub fn download_model(model_id: &str) -> Result<Value, String> {
    let dir = default_model_dir(model_id);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let base = format!("https://huggingface.co/minishlab/{model_id}/resolve/main");
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(120)))
        .build()
        .into();

    for file in ["config.json", "tokenizer.json", "model.safetensors"] {
        let url = format!("{base}/{file}");
        let mut resp = agent.get(&url).call().map_err(|e| format!("{file}: {e}"))?;
        let mut buf = Vec::new();
        resp.body_mut()
            .as_reader()
            .read_to_end(&mut buf)
            .map_err(|e| format!("{file}: {e}"))?;
        if buf.is_empty() {
            return Err(format!("Downloaded empty file: {file}"));
        }
        crate::fs_util::write_file_atomic(&dir.join(file), &buf).map_err(|e| e.to_string())?;
    }

    Ok(model_status_json(model_id))
}
