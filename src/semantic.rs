//! Quantized vector similarity and optional static token-embedding loader (clean-room, zero unsafe).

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

/// Symmetric int8 uniform quantization of an `f32` embedding slice.
pub fn quantize_f32_to_i8(vec: &[f32]) -> (f32, Vec<i8>) {
    let peak = vec.iter().fold(0.0f32, |acc, &x| acc.max(x.abs()));
    if peak <= 1e-12 {
        return (1.0, vec![0i8; vec.len()]);
    }
    let scale = peak / 127.0;
    let inv = 1.0 / scale;
    let quantized = vec
        .iter()
        .map(|&x| (x * inv).round().clamp(-127.0, 127.0) as i8)
        .collect();
    (scale, quantized)
}

/// Cosine similarity between two symmetrically quantized `i8` vectors.
pub fn dot_i8_cosine(a: &[i8], _a_scale: f32, b: &[i8], _b_scale: f32) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut norm_a, mut norm_b) = (0i64, 0i64, 0i64);
    for (&xa, &xb) in a.iter().zip(b.iter()) {
        let ia = i64::from(xa);
        let ib = i64::from(xb);
        dot += ia * ib;
        norm_a += ia * ia;
        norm_b += ib * ib;
    }
    if norm_a == 0 || norm_b == 0 {
        return 0.0;
    }
    (dot as f64 / ((norm_a as f64).sqrt() * (norm_b as f64).sqrt())) as f32
}

/// Precomputed quantized query vector caching its Euclidean norm across candidate scans.
pub struct QueryI8 {
    pub vec: Vec<i8>,
    pub norm: f64,
}

impl QueryI8 {
    pub fn from_i8(vec: Vec<i8>) -> Self {
        let norm_sq: i64 = vec.iter().map(|&v| i64::from(v) * i64::from(v)).sum();
        Self {
            vec,
            norm: (norm_sq as f64).sqrt(),
        }
    }

    /// Safe chunked cosine similarity against raw two's-complement `i8` bytes stored as `&[u8]`.
    pub fn cosine_u8(&self, b_raw: &[u8]) -> f32 {
        if self.vec.len() != b_raw.len() || self.vec.is_empty() || self.norm == 0.0 {
            return 0.0;
        }
        let (a_lanes, a_tail) = self.vec.as_chunks::<8>();
        let (b_lanes, b_tail) = b_raw.as_chunks::<8>();
        let mut dot = 0i64;
        let mut norm_b = 0i64;

        for (al, bl) in a_lanes.iter().zip(b_lanes.iter()) {
            let mut block_dot = 0i32;
            let mut block_nb = 0i32;
            for lane in 0..8 {
                let va = i32::from(al[lane]);
                let vb = i32::from(bl[lane] as i8);
                block_dot += va * vb;
                block_nb += vb * vb;
            }
            dot += i64::from(block_dot);
            norm_b += i64::from(block_nb);
        }

        for (&av, &bv) in a_tail.iter().zip(b_tail.iter()) {
            let va = i64::from(av);
            let vb = i64::from(bv as i8);
            dot += va * vb;
            norm_b += vb * vb;
        }

        if norm_b == 0 {
            return 0.0;
        }
        (dot as f64 / (self.norm * (norm_b as f64).sqrt())) as f32
    }
}

/// Convenience helper computing cosine similarity for a single query against raw bytes.
pub fn dot_i8_u8_cosine(a: &[i8], b_raw: &[u8]) -> f32 {
    if a.len() != b_raw.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut norm_a, mut norm_b) = (0i64, 0i64, 0i64);
    for (&av, &bv) in a.iter().zip(b_raw.iter()) {
        let va = i64::from(av);
        let vb = i64::from(bv as i8);
        dot += va * vb;
        norm_a += va * va;
        norm_b += vb * vb;
    }
    if norm_a == 0 || norm_b == 0 {
        return 0.0;
    }
    (dot as f64 / ((norm_a as f64).sqrt() * (norm_b as f64).sqrt())) as f32
}

pub struct StaticEmbedder {
    pub model_id: String,
    pub dim: usize,
    vocab: HashMap<String, usize>,
    weights: Vec<f32>,
}

fn decode_f16(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = u32::from((bits >> 10) & 0x1f);
    let mant = u32::from(bits & 0x03ff);
    match exp {
        0 if mant == 0 => f32::from_bits(sign),
        0 => {
            let mut e = 127 - 14;
            let mut m = mant;
            while (m & 0x0400) == 0 {
                m <<= 1;
                e -= 1;
            }
            f32::from_bits(sign | (e << 23) | ((m & 0x03ff) << 13))
        }
        31 => f32::from_bits(sign | 0x7f80_0000 | (mant << 13)),
        _ => f32::from_bits(sign | ((exp + 112) << 23) | (mant << 13)),
    }
}

impl StaticEmbedder {
    pub fn load_from_dir(dir: &Path, model_id: &str) -> Result<Self, String> {
        let tok_raw = fs::read_to_string(dir.join("tokenizer.json"))
            .map_err(|e| format!("tokenizer.json: {e}"))?;
        let tok_json: Value = serde_json::from_str(&tok_raw).map_err(|e| e.to_string())?;
        let mut vocab = HashMap::new();
        if let Some(obj) = tok_json.pointer("/model/vocab").and_then(Value::as_object) {
            for (tok, id) in obj {
                if let Some(idx) = id.as_u64() {
                    vocab.insert(tok.clone(), idx as usize);
                }
            }
        } else if let Some(arr) = tok_json.pointer("/model/vocab").and_then(Value::as_array) {
            for (idx, entry) in arr.iter().enumerate() {
                if let Some(tok) = entry
                    .as_array()
                    .and_then(|pair| pair.first())
                    .and_then(Value::as_str)
                {
                    vocab.insert(tok.to_owned(), idx);
                }
            }
        }
        if vocab.is_empty() {
            return Err("Empty tokenizer vocab".to_owned());
        }

        let st_bytes = fs::read(dir.join("model.safetensors"))
            .map_err(|e| format!("model.safetensors: {e}"))?;
        if st_bytes.len() < 8 {
            return Err("Invalid safetensors file".to_owned());
        }
        let header_len = u64::from_le_bytes(st_bytes[..8].try_into().unwrap()) as usize;
        if 8 + header_len > st_bytes.len() {
            return Err("Corrupt safetensors header".to_owned());
        }
        let header: Value = serde_json::from_slice(&st_bytes[8..8 + header_len])
            .map_err(|e| format!("safetensors header JSON: {e}"))?;
        let data_base = 8 + header_len;

        let tensor = header
            .get("embeddings")
            .or_else(|| header.get("0.weight"))
            .ok_or_else(|| "Missing 'embeddings' tensor in safetensors".to_owned())?;
        let dtype = tensor.get("dtype").and_then(Value::as_str).unwrap_or("F32");
        let shape = tensor
            .get("shape")
            .and_then(Value::as_array)
            .ok_or_else(|| "Missing tensor shape".to_owned())?;
        let rows = shape.first().and_then(Value::as_u64).unwrap_or(0) as usize;
        let dim = shape.get(1).and_then(Value::as_u64).unwrap_or(0) as usize;
        let offsets = tensor
            .get("data_offsets")
            .and_then(Value::as_array)
            .ok_or_else(|| "Missing data_offsets".to_owned())?;
        let start = data_base + offsets.first().and_then(Value::as_u64).unwrap_or(0) as usize;
        let end = data_base + offsets.get(1).and_then(Value::as_u64).unwrap_or(0) as usize;
        if end > st_bytes.len() || start >= end || rows == 0 || dim == 0 {
            return Err("Invalid tensor offsets".to_owned());
        }
        let raw = &st_bytes[start..end];
        let mut weights = Vec::with_capacity(rows * dim);
        match dtype {
            "F32" => {
                for chunk in raw.as_chunks::<4>().0 {
                    weights.push(f32::from_le_bytes(*chunk));
                }
            }
            "F16" => {
                for chunk in raw.as_chunks::<2>().0 {
                    weights.push(decode_f16(u16::from_le_bytes(*chunk)));
                }
            }
            other => return Err(format!("Unsupported tensor dtype: {other}")),
        }

        Ok(Self {
            model_id: model_id.to_owned(),
            dim,
            vocab,
            weights,
        })
    }

    pub fn embed(&self, text: &str) -> Option<Vec<f32>> {
        let mut acc = vec![0.0f32; self.dim];
        let mut hits = 0usize;
        for token in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            if token.is_empty() {
                continue;
            }
            let lower = token.to_ascii_lowercase();
            let id = self
                .vocab
                .get(&lower)
                .or_else(|| self.vocab.get(token))
                .copied();
            if let Some(tid) = id {
                let offset = tid * self.dim;
                if offset + self.dim <= self.weights.len() {
                    for (dst, &w) in acc.iter_mut().zip(&self.weights[offset..offset + self.dim]) {
                        *dst += w;
                    }
                    hits += 1;
                }
            }
        }
        if hits == 0 {
            return None;
        }
        let inv = 1.0 / (hits as f32);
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
