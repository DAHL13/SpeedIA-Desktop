//! Minimal streaming GGUF header and metadata reader.
//!
//! Reads only the GGUF header (`GGUF` magic, version, tensor/KV counts) and
//! metadata key-value pairs—never tensor descriptors or tensor weights.

use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::CoreError;

/// Versioned schema identifier for [`ModelInfo`].
pub const MODEL_SCHEMA_V1: &str = "speedia.model.v1";

const GGUF_MAGIC: &[u8; 4] = b"GGUF";
const MAX_KV_COUNT: u64 = 100_000;
const MAX_STRING_LEN: u64 = 16 * 1024 * 1024;
const MAX_ARRAY_LEN: u64 = 2_000_000;
const FAST_HASH_PREFIX_BYTES: usize = 4 * 1024 * 1024;

/// Standard `llama.cpp` GGUF `general.file_type` quantization categories.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuantizationType {
    F32,
    F16,
    BF16,
    Q8_0,
    #[serde(rename = "q6_k")]
    Q6K,
    #[serde(rename = "q5_k_m")]
    Q5KM,
    #[serde(rename = "q5_k_s")]
    Q5KS,
    Q5_1,
    Q5_0,
    #[serde(rename = "q4_k_m")]
    Q4KM,
    #[serde(rename = "q4_k_s")]
    Q4KS,
    Q4_1,
    Q4_0,
    #[serde(rename = "iq4_nl")]
    IQ4Nl,
    #[serde(rename = "iq4_xs")]
    IQ4Xs,
    #[serde(rename = "q3_k_l")]
    Q3KL,
    #[serde(rename = "q3_k_m")]
    Q3KM,
    #[serde(rename = "q3_k_s")]
    Q3KS,
    #[serde(rename = "iq3_m")]
    IQ3M,
    #[serde(rename = "iq3_s")]
    IQ3S,
    #[serde(rename = "iq3_xs")]
    IQ3Xs,
    #[serde(rename = "iq3_xxs")]
    IQ3Xxs,
    #[serde(rename = "q2_k")]
    Q2K,
    #[serde(rename = "q2_k_s")]
    Q2KS,
    #[serde(rename = "iq2_m")]
    IQ2M,
    #[serde(rename = "iq2_s")]
    IQ2S,
    #[serde(rename = "iq2_xs")]
    IQ2Xs,
    #[serde(rename = "iq2_xxs")]
    IQ2Xxs,
    #[serde(rename = "iq1_m")]
    IQ1M,
    #[serde(rename = "iq1_s")]
    IQ1S,
    TQ2_0,
    TQ1_0,
    Mxfp4Moe,
    Unknown {
        file_type: Option<u32>,
    },
}

impl QuantizationType {
    /// Maps GGUF `general.file_type` (`LLAMA_FTYPE_*`) to [`QuantizationType`].
    pub fn from_file_type(file_type: u32) -> Self {
        match file_type {
            0 => Self::F32,
            1 => Self::F16,
            2 => Self::Q4_0,
            3 => Self::Q4_1,
            7 => Self::Q8_0,
            8 => Self::Q5_0,
            9 => Self::Q5_1,
            10 => Self::Q2K,
            11 => Self::Q3KS,
            12 => Self::Q3KM,
            13 => Self::Q3KL,
            14 => Self::Q4KS,
            15 => Self::Q4KM,
            16 => Self::Q5KS,
            17 => Self::Q5KM,
            18 => Self::Q6K,
            19 => Self::IQ2Xxs,
            20 => Self::IQ2Xs,
            21 => Self::Q2KS,
            22 => Self::IQ3Xs,
            23 => Self::IQ3Xxs,
            24 => Self::IQ1S,
            25 => Self::IQ4Nl,
            26 => Self::IQ3S,
            27 => Self::IQ3M,
            28 => Self::IQ2S,
            29 => Self::IQ2M,
            30 => Self::IQ4Xs,
            31 => Self::IQ1M,
            32 => Self::BF16,
            36 => Self::TQ1_0,
            37 => Self::TQ2_0,
            38 => Self::Mxfp4Moe,
            other => Self::Unknown {
                file_type: Some(other),
            },
        }
    }

    /// Attempts to infer a quantization type from a `.gguf` filename when `file_type` is absent.
    pub fn from_filename_hint(name: &str) -> Option<Self> {
        let upper = name.to_ascii_uppercase();
        let candidates = [
            ("Q4_K_M", Self::Q4KM),
            ("Q4_K_S", Self::Q4KS),
            ("Q5_K_M", Self::Q5KM),
            ("Q5_K_S", Self::Q5KS),
            ("Q3_K_L", Self::Q3KL),
            ("Q3_K_M", Self::Q3KM),
            ("Q3_K_S", Self::Q3KS),
            ("Q2_K_S", Self::Q2KS),
            ("Q2_K", Self::Q2K),
            ("Q6_K", Self::Q6K),
            ("Q8_0", Self::Q8_0),
            ("Q5_1", Self::Q5_1),
            ("Q5_0", Self::Q5_0),
            ("Q4_1", Self::Q4_1),
            ("Q4_0", Self::Q4_0),
            ("IQ4_NL", Self::IQ4Nl),
            ("IQ4_XS", Self::IQ4Xs),
            ("IQ3_M", Self::IQ3M),
            ("IQ3_S", Self::IQ3S),
            ("IQ3_XS", Self::IQ3Xs),
            ("IQ3_XXS", Self::IQ3Xxs),
            ("IQ2_M", Self::IQ2M),
            ("IQ2_S", Self::IQ2S),
            ("IQ2_XS", Self::IQ2Xs),
            ("IQ2_XXS", Self::IQ2Xxs),
            ("IQ1_M", Self::IQ1M),
            ("IQ1_S", Self::IQ1S),
            ("BF16", Self::BF16),
            ("F16", Self::F16),
            ("F32", Self::F32),
            ("MXFP4", Self::Mxfp4Moe),
        ];
        for (pattern, quant) in candidates {
            if upper.contains(pattern) {
                return Some(quant);
            }
        }
        None
    }

    /// Human-readable quantization name (e.g., `"Q4_K_M"`).
    pub fn display_name(&self) -> String {
        match self {
            Self::F32 => "F32".to_owned(),
            Self::F16 => "F16".to_owned(),
            Self::BF16 => "BF16".to_owned(),
            Self::Q8_0 => "Q8_0".to_owned(),
            Self::Q6K => "Q6_K".to_owned(),
            Self::Q5KM => "Q5_K_M".to_owned(),
            Self::Q5KS => "Q5_K_S".to_owned(),
            Self::Q5_1 => "Q5_1".to_owned(),
            Self::Q5_0 => "Q5_0".to_owned(),
            Self::Q4KM => "Q4_K_M".to_owned(),
            Self::Q4KS => "Q4_K_S".to_owned(),
            Self::Q4_1 => "Q4_1".to_owned(),
            Self::Q4_0 => "Q4_0".to_owned(),
            Self::IQ4Nl => "IQ4_NL".to_owned(),
            Self::IQ4Xs => "IQ4_XS".to_owned(),
            Self::Q3KL => "Q3_K_L".to_owned(),
            Self::Q3KM => "Q3_K_M".to_owned(),
            Self::Q3KS => "Q3_K_S".to_owned(),
            Self::IQ3M => "IQ3_M".to_owned(),
            Self::IQ3S => "IQ3_S".to_owned(),
            Self::IQ3Xs => "IQ3_XS".to_owned(),
            Self::IQ3Xxs => "IQ3_XXS".to_owned(),
            Self::Q2K => "Q2_K".to_owned(),
            Self::Q2KS => "Q2_K_S".to_owned(),
            Self::IQ2M => "IQ2_M".to_owned(),
            Self::IQ2S => "IQ2_S".to_owned(),
            Self::IQ2Xs => "IQ2_XS".to_owned(),
            Self::IQ2Xxs => "IQ2_XXS".to_owned(),
            Self::IQ1M => "IQ1_M".to_owned(),
            Self::IQ1S => "IQ1_S".to_owned(),
            Self::TQ2_0 => "TQ2_0".to_owned(),
            Self::TQ1_0 => "TQ1_0".to_owned(),
            Self::Mxfp4Moe => "MXFP4_MOE".to_owned(),
            Self::Unknown {
                file_type: Some(ft),
            } => format!("Unknown (file_type={ft})"),
            Self::Unknown { file_type: None } => "Unknown".to_owned(),
        }
    }

    /// Approximate effective bits per weight for relative weight scaling across quantizations.
    pub fn approx_bits_per_weight(&self) -> Option<f64> {
        match self {
            Self::F32 => Some(32.0),
            Self::F16 | Self::BF16 => Some(16.0),
            Self::Q8_0 => Some(8.5),
            Self::Q6K => Some(6.56),
            Self::Q5KM => Some(5.7),
            Self::Q5KS | Self::Q5_1 => Some(5.5),
            Self::Q5_0 => Some(5.5),
            Self::Q4KM => Some(4.85),
            Self::Q4KS | Self::Q4_1 => Some(4.6),
            Self::Q4_0 | Self::IQ4Nl => Some(4.5),
            Self::IQ4Xs | Self::Mxfp4Moe => Some(4.25),
            Self::Q3KL => Some(3.9),
            Self::Q3KM => Some(3.45),
            Self::Q3KS | Self::IQ3M => Some(3.2),
            Self::IQ3S => Some(3.4),
            Self::IQ3Xs => Some(3.15),
            Self::IQ3Xxs => Some(3.06),
            Self::Q2K => Some(3.35),
            Self::Q2KS => Some(2.9),
            Self::IQ2M => Some(2.7),
            Self::IQ2S => Some(2.5),
            Self::IQ2Xs => Some(2.31),
            Self::IQ2Xxs => Some(2.06),
            Self::IQ1M => Some(1.75),
            Self::IQ1S => Some(1.56),
            Self::TQ2_0 => Some(2.06),
            Self::TQ1_0 => Some(1.69),
            Self::Unknown { .. } => None,
        }
    }

    /// Returns lower-bit quantization candidates ordered from highest to lowest quality.
    pub fn next_lower_candidates(&self) -> Vec<QuantizationType> {
        let current_bpw = self.approx_bits_per_weight().unwrap_or(16.0);
        let ladder = [
            Self::Q8_0,
            Self::Q6K,
            Self::Q5KM,
            Self::Q4KM,
            Self::IQ4Xs,
            Self::Q3KM,
            Self::Q2K,
            Self::IQ2S,
        ];
        ladder
            .into_iter()
            .filter(|cand| cand.approx_bits_per_weight().unwrap_or(0.0) < current_bpw - 0.15)
            .collect()
    }
}

/// Extracted architecture and hyperparameter metadata from a GGUF header + KV section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GgufMetadata {
    pub version: u32,
    pub tensor_count: u64,
    pub metadata_kv_count: u64,
    pub architecture: String,
    pub name: Option<String>,
    pub file_type: Option<u32>,
    pub quantization: QuantizationType,
    pub quantization_version: Option<u32>,
    pub n_layer: u32,
    pub n_embd: u32,
    pub n_head: u32,
    pub n_head_kv: u32,
    pub key_length: Option<u32>,
    pub value_length: Option<u32>,
    pub context_length: u32,
    pub sliding_window: Option<u32>,
    pub expert_count: Option<u32>,
    pub expert_used_count: Option<u32>,
}

impl GgufMetadata {
    /// Returns the per-head key dimension (`key_length` if explicit, else `n_embd / n_head`).
    pub fn head_dim_k(&self) -> u32 {
        self.key_length
            .filter(|&v| v > 0)
            .unwrap_or_else(|| self.default_head_dim())
    }

    /// Returns the per-head value dimension (`value_length` if explicit, else `head_dim_k`).
    pub fn head_dim_v(&self) -> u32 {
        self.value_length
            .filter(|&v| v > 0)
            .unwrap_or_else(|| self.head_dim_k())
    }

    fn default_head_dim(&self) -> u32 {
        self.n_embd
            .checked_div(self.n_head)
            .map_or(0, |dim| dim.max(1))
    }

    /// Returns `true` if the model uses Mixture-of-Experts (`expert_count > 1`).
    pub fn is_moe(&self) -> bool {
        self.expert_count.is_some_and(|count| count > 1)
    }

    /// Returns `true` if the model declares a sliding attention window.
    pub fn has_sliding_window(&self) -> bool {
        self.sliding_window.is_some_and(|w| w > 0)
    }
}

/// Complete GGUF model summary including file size, fast hash, and parsed metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub schema: String,
    pub path: String,
    pub file_size_bytes: u64,
    pub fast_hash: String,
    pub metadata: GgufMetadata,
}

#[derive(Debug, Clone)]
enum ExtractedValue {
    UInt(u64),
    String(String),
    UIntArrayMax(u64),
    Ignored,
}

/// Parses a GGUF header and metadata KV block from any readable byte stream.
pub fn parse_gguf_metadata<R: Read>(mut reader: R) -> Result<GgufMetadata, CoreError> {
    let mut magic = [0u8; 4];
    reader
        .read_exact(&mut magic)
        .map_err(|err| CoreError::Gguf(format!("failed to read GGUF magic header: {err}")))?;
    if &magic != GGUF_MAGIC {
        return Err(CoreError::Gguf(format!(
            "invalid GGUF magic bytes: expected 'GGUF', found {:02x?}",
            magic
        )));
    }

    let version = read_u32(&mut reader)?;
    if version != 2 && version != 3 {
        return Err(CoreError::Gguf(format!(
            "unsupported GGUF version {version} (supported versions: 2, 3)"
        )));
    }

    let tensor_count = read_u64(&mut reader)?;
    let metadata_kv_count = read_u64(&mut reader)?;
    if metadata_kv_count > MAX_KV_COUNT {
        return Err(CoreError::Gguf(format!(
            "metadata_kv_count {metadata_kv_count} exceeds safety limit {MAX_KV_COUNT}"
        )));
    }

    let mut architecture: Option<String> = None;
    let mut name: Option<String> = None;
    let mut file_type: Option<u32> = None;
    let mut quantization_version: Option<u32> = None;
    let mut raw_entries: Vec<(String, ExtractedValue)> = Vec::new();

    for _ in 0..metadata_kv_count {
        let key = read_gguf_string(&mut reader)?;
        let value_type = read_u32(&mut reader)?;
        let keep_value = should_retain_key(&key);
        let value = read_or_skip_value(&mut reader, value_type, keep_value)?;

        if keep_value {
            match key.as_str() {
                "general.architecture" => {
                    if let ExtractedValue::String(ref s) = value {
                        architecture = Some(s.clone());
                    }
                }
                "general.name" => {
                    if let ExtractedValue::String(ref s) = value {
                        name = Some(s.clone());
                    }
                }
                "general.file_type" => {
                    if let ExtractedValue::UInt(v) = value {
                        file_type = u32::try_from(v).ok();
                    }
                }
                "general.quantization_version" => {
                    if let ExtractedValue::UInt(v) = value {
                        quantization_version = u32::try_from(v).ok();
                    }
                }
                _ => raw_entries.push((key, value)),
            }
        }
    }

    let arch = architecture.ok_or_else(|| {
        CoreError::Gguf("missing required GGUF metadata key 'general.architecture'".to_owned())
    })?;

    let mut n_layer: Option<u32> = None;
    let mut n_embd: Option<u32> = None;
    let mut n_head: Option<u32> = None;
    let mut n_head_kv: Option<u32> = None;
    let mut key_length: Option<u32> = None;
    let mut value_length: Option<u32> = None;
    let mut context_length: Option<u32> = None;
    let mut sliding_window: Option<u32> = None;
    let mut expert_count: Option<u32> = None;
    let mut expert_used_count: Option<u32> = None;

    let k_block_count = format!("{arch}.block_count");
    let k_embedding_length = format!("{arch}.embedding_length");
    let k_head_count = format!("{arch}.attention.head_count");
    let k_head_count_kv = format!("{arch}.attention.head_count_kv");
    let k_key_length = format!("{arch}.attention.key_length");
    let k_value_length = format!("{arch}.attention.value_length");
    let k_context_length = format!("{arch}.context_length");
    let k_sliding_window = format!("{arch}.attention.sliding_window");
    let k_expert_count = format!("{arch}.expert_count");
    let k_expert_used_count = format!("{arch}.expert_used_count");

    for (key, value) in raw_entries {
        let Some(num) = value_as_u32(&value) else {
            continue;
        };
        if key == k_block_count {
            n_layer = Some(num);
        } else if key == k_embedding_length {
            n_embd = Some(num);
        } else if key == k_head_count {
            n_head = Some(num);
        } else if key == k_head_count_kv {
            n_head_kv = Some(num);
        } else if key == k_key_length {
            key_length = Some(num);
        } else if key == k_value_length {
            value_length = Some(num);
        } else if key == k_context_length {
            context_length = Some(num);
        } else if key == k_sliding_window {
            sliding_window = Some(num);
        } else if key == k_expert_count {
            expert_count = Some(num);
        } else if key == k_expert_used_count {
            expert_used_count = Some(num);
        }
    }

    let n_layer = n_layer.filter(|&v| v > 0).ok_or_else(|| {
        CoreError::Gguf(format!(
            "missing or zero GGUF metadata key '{k_block_count}'"
        ))
    })?;
    let n_embd = n_embd.filter(|&v| v > 0).ok_or_else(|| {
        CoreError::Gguf(format!(
            "missing or zero GGUF metadata key '{k_embedding_length}'"
        ))
    })?;
    let n_head = n_head.filter(|&v| v > 0).ok_or_else(|| {
        CoreError::Gguf(format!(
            "missing or zero GGUF metadata key '{k_head_count}'"
        ))
    })?;
    let n_head_kv = n_head_kv.filter(|&v| v > 0).unwrap_or(n_head);
    let context_length = context_length.filter(|&v| v > 0).unwrap_or(2048);

    let quantization = file_type
        .map(QuantizationType::from_file_type)
        .unwrap_or(QuantizationType::Unknown { file_type: None });

    Ok(GgufMetadata {
        version,
        tensor_count,
        metadata_kv_count,
        architecture: arch,
        name,
        file_type,
        quantization,
        quantization_version,
        n_layer,
        n_embd,
        n_head,
        n_head_kv,
        key_length,
        value_length,
        context_length,
        sliding_window,
        expert_count,
        expert_used_count,
    })
}

/// Opens a GGUF file and reads only its header and metadata KV section.
pub fn read_gguf_metadata_from_path(path: &Path) -> Result<GgufMetadata, CoreError> {
    let file = File::open(path)
        .map_err(|err| CoreError::Io(format!("cannot open model '{}': {err}", path.display())))?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut metadata = parse_gguf_metadata(&mut reader)?;
    if matches!(
        metadata.quantization,
        QuantizationType::Unknown { file_type: None }
    ) && let Some(file_name) = path.file_name().and_then(|s| s.to_str())
        && let Some(inferred) = QuantizationType::from_filename_hint(file_name)
    {
        metadata.quantization = inferred;
    }
    Ok(metadata)
}

/// Reads GGUF metadata, file size, and a fast SHA-256 fingerprint for a local model file.
pub fn read_model_info(path: &Path) -> Result<ModelInfo, CoreError> {
    let fs_meta = std::fs::metadata(path).map_err(|err| {
        CoreError::Io(format!("cannot inspect model '{}': {err}", path.display()))
    })?;
    let file_size_bytes = fs_meta.len();
    let modified_secs = fs_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let fast_hash = compute_fast_hash(path, file_size_bytes, modified_secs)?;
    let metadata = read_gguf_metadata_from_path(path)?;

    Ok(ModelInfo {
        schema: MODEL_SCHEMA_V1.to_owned(),
        path: path.to_string_lossy().into_owned(),
        file_size_bytes,
        fast_hash,
        metadata,
    })
}

fn compute_fast_hash(
    path: &Path,
    file_size_bytes: u64,
    modified_secs: u64,
) -> Result<String, CoreError> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    hasher.update(file_size_bytes.to_le_bytes());
    hasher.update(modified_secs.to_le_bytes());

    let mut buffer = vec![0u8; 64 * 1024];
    let mut remaining = FAST_HASH_PREFIX_BYTES;
    while remaining > 0 {
        let to_read = buffer.len().min(remaining);
        let read = file.read(&mut buffer[..to_read])?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
        remaining -= read;
    }

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

fn should_retain_key(key: &str) -> bool {
    if key.starts_with("tokenizer.") {
        return false;
    }
    matches!(
        key,
        "general.architecture"
            | "general.name"
            | "general.file_type"
            | "general.quantization_version"
    ) || key.ends_with(".block_count")
        || key.ends_with(".embedding_length")
        || key.ends_with(".context_length")
        || key.ends_with(".attention.head_count")
        || key.ends_with(".attention.head_count_kv")
        || key.ends_with(".attention.key_length")
        || key.ends_with(".attention.value_length")
        || key.ends_with(".attention.sliding_window")
        || key.ends_with(".expert_count")
        || key.ends_with(".expert_used_count")
}

fn value_as_u32(val: &ExtractedValue) -> Option<u32> {
    match val {
        ExtractedValue::UInt(v) | ExtractedValue::UIntArrayMax(v) => u32::try_from(*v).ok(),
        ExtractedValue::String(_) | ExtractedValue::Ignored => None,
    }
}

fn read_or_skip_value<R: Read>(
    reader: &mut R,
    value_type: u32,
    keep_value: bool,
) -> Result<ExtractedValue, CoreError> {
    match value_type {
        // UINT8
        0 => {
            let v = read_u8(reader)?;
            Ok(if keep_value {
                ExtractedValue::UInt(u64::from(v))
            } else {
                ExtractedValue::Ignored
            })
        }
        // INT8
        1 => {
            let v = read_i8(reader)?;
            Ok(if keep_value && v >= 0 {
                ExtractedValue::UInt(v as u64)
            } else {
                ExtractedValue::Ignored
            })
        }
        // UINT16
        2 => {
            let v = read_u16(reader)?;
            Ok(if keep_value {
                ExtractedValue::UInt(u64::from(v))
            } else {
                ExtractedValue::Ignored
            })
        }
        // INT16
        3 => {
            let v = read_i16(reader)?;
            Ok(if keep_value && v >= 0 {
                ExtractedValue::UInt(v as u64)
            } else {
                ExtractedValue::Ignored
            })
        }
        // UINT32
        4 => {
            let v = read_u32(reader)?;
            Ok(if keep_value {
                ExtractedValue::UInt(u64::from(v))
            } else {
                ExtractedValue::Ignored
            })
        }
        // INT32
        5 => {
            let v = read_i32(reader)?;
            Ok(if keep_value && v >= 0 {
                ExtractedValue::UInt(v as u64)
            } else {
                ExtractedValue::Ignored
            })
        }
        // FLOAT32
        6 => {
            skip_exact(reader, 4)?;
            Ok(ExtractedValue::Ignored)
        }
        // BOOL
        7 => {
            skip_exact(reader, 1)?;
            Ok(ExtractedValue::Ignored)
        }
        // STRING
        8 => {
            if keep_value {
                Ok(ExtractedValue::String(read_gguf_string(reader)?))
            } else {
                skip_gguf_string(reader)?;
                Ok(ExtractedValue::Ignored)
            }
        }
        // ARRAY
        9 => {
            let elem_type = read_u32(reader)?;
            let count = read_u64(reader)?;
            if count > MAX_ARRAY_LEN {
                return Err(CoreError::Gguf(format!(
                    "GGUF array length {count} exceeds safety limit {MAX_ARRAY_LEN}"
                )));
            }
            if keep_value && is_integer_value_type(elem_type) {
                let mut max_val = 0_u64;
                for _ in 0..count {
                    if let ExtractedValue::UInt(v) = read_or_skip_value(reader, elem_type, true)? {
                        max_val = max_val.max(v);
                    }
                }
                Ok(ExtractedValue::UIntArrayMax(max_val))
            } else {
                skip_gguf_array_elements(reader, elem_type, count)?;
                Ok(ExtractedValue::Ignored)
            }
        }
        // UINT64
        10 => {
            let v = read_u64(reader)?;
            Ok(if keep_value {
                ExtractedValue::UInt(v)
            } else {
                ExtractedValue::Ignored
            })
        }
        // INT64
        11 => {
            let v = read_i64(reader)?;
            Ok(if keep_value && v >= 0 {
                ExtractedValue::UInt(v as u64)
            } else {
                ExtractedValue::Ignored
            })
        }
        // FLOAT64
        12 => {
            skip_exact(reader, 8)?;
            Ok(ExtractedValue::Ignored)
        }
        other => Err(CoreError::Gguf(format!(
            "unknown GGUF metadata value type {other}"
        ))),
    }
}

fn is_integer_value_type(value_type: u32) -> bool {
    matches!(value_type, 0..=5 | 10..=11)
}

fn scalar_byte_width(value_type: u32) -> Option<u64> {
    match value_type {
        0 | 1 | 7 => Some(1),
        2 | 3 => Some(2),
        4..=6 => Some(4),
        10..=12 => Some(8),
        _ => None,
    }
}

fn skip_gguf_array_elements<R: Read>(
    reader: &mut R,
    elem_type: u32,
    count: u64,
) -> Result<(), CoreError> {
    if let Some(width) = scalar_byte_width(elem_type) {
        let total_bytes = count
            .checked_mul(width)
            .ok_or_else(|| CoreError::Gguf("GGUF array byte size overflow".to_owned()))?;
        return skip_exact(reader, total_bytes);
    }

    for _ in 0..count {
        match elem_type {
            8 => skip_gguf_string(reader)?,
            9 => {
                let nested_type = read_u32(reader)?;
                let nested_count = read_u64(reader)?;
                if nested_count > MAX_ARRAY_LEN {
                    return Err(CoreError::Gguf(format!(
                        "nested GGUF array length {nested_count} exceeds safety limit {MAX_ARRAY_LEN}"
                    )));
                }
                skip_gguf_array_elements(reader, nested_type, nested_count)?;
            }
            other => {
                return Err(CoreError::Gguf(format!(
                    "unknown GGUF array element type {other}"
                )));
            }
        }
    }
    Ok(())
}

fn read_gguf_string<R: Read>(reader: &mut R) -> Result<String, CoreError> {
    let len = read_u64(reader)?;
    if len > MAX_STRING_LEN {
        return Err(CoreError::Gguf(format!(
            "GGUF string length {len} exceeds safety limit {MAX_STRING_LEN}"
        )));
    }
    let len_usize = usize::try_from(len)
        .map_err(|_| CoreError::Gguf(format!("GGUF string length {len} does not fit usize")))?;
    let mut bytes = vec![0u8; len_usize];
    reader
        .read_exact(&mut bytes)
        .map_err(|err| CoreError::Gguf(format!("unexpected EOF reading GGUF string: {err}")))?;
    String::from_utf8(bytes)
        .map_err(|err| CoreError::Gguf(format!("invalid UTF-8 in GGUF string: {err}")))
}

fn skip_gguf_string<R: Read>(reader: &mut R) -> Result<(), CoreError> {
    let len = read_u64(reader)?;
    if len > MAX_STRING_LEN {
        return Err(CoreError::Gguf(format!(
            "GGUF string length {len} exceeds safety limit {MAX_STRING_LEN}"
        )));
    }
    skip_exact(reader, len)
}

fn skip_exact<R: Read>(reader: &mut R, mut bytes: u64) -> Result<(), CoreError> {
    let mut discard = [0u8; 4096];
    while bytes > 0 {
        let chunk = usize::try_from(bytes.min(discard.len() as u64)).unwrap_or(discard.len());
        reader.read_exact(&mut discard[..chunk]).map_err(|err| {
            CoreError::Gguf(format!(
                "unexpected EOF skipping GGUF metadata bytes: {err}"
            ))
        })?;
        bytes -= chunk as u64;
    }
    Ok(())
}

fn read_u8<R: Read>(reader: &mut R) -> Result<u8, CoreError> {
    let mut buf = [0u8; 1];
    reader
        .read_exact(&mut buf)
        .map_err(|err| CoreError::Gguf(format!("unexpected EOF reading u8: {err}")))?;
    Ok(buf[0])
}

fn read_i8<R: Read>(reader: &mut R) -> Result<i8, CoreError> {
    Ok(read_u8(reader)? as i8)
}

fn read_u16<R: Read>(reader: &mut R) -> Result<u16, CoreError> {
    let mut buf = [0u8; 2];
    reader
        .read_exact(&mut buf)
        .map_err(|err| CoreError::Gguf(format!("unexpected EOF reading u16: {err}")))?;
    Ok(u16::from_le_bytes(buf))
}

fn read_i16<R: Read>(reader: &mut R) -> Result<i16, CoreError> {
    let mut buf = [0u8; 2];
    reader
        .read_exact(&mut buf)
        .map_err(|err| CoreError::Gguf(format!("unexpected EOF reading i16: {err}")))?;
    Ok(i16::from_le_bytes(buf))
}

fn read_u32<R: Read>(reader: &mut R) -> Result<u32, CoreError> {
    let mut buf = [0u8; 4];
    reader
        .read_exact(&mut buf)
        .map_err(|err| CoreError::Gguf(format!("unexpected EOF reading u32: {err}")))?;
    Ok(u32::from_le_bytes(buf))
}

fn read_i32<R: Read>(reader: &mut R) -> Result<i32, CoreError> {
    let mut buf = [0u8; 4];
    reader
        .read_exact(&mut buf)
        .map_err(|err| CoreError::Gguf(format!("unexpected EOF reading i32: {err}")))?;
    Ok(i32::from_le_bytes(buf))
}

fn read_u64<R: Read>(reader: &mut R) -> Result<u64, CoreError> {
    let mut buf = [0u8; 8];
    reader
        .read_exact(&mut buf)
        .map_err(|err| CoreError::Gguf(format!("unexpected EOF reading u64: {err}")))?;
    Ok(u64::from_le_bytes(buf))
}

fn read_i64<R: Read>(reader: &mut R) -> Result<i64, CoreError> {
    let mut buf = [0u8; 8];
    reader
        .read_exact(&mut buf)
        .map_err(|err| CoreError::Gguf(format!("unexpected EOF reading i64: {err}")))?;
    Ok(i64::from_le_bytes(buf))
}

/// Value variants supported by [`GgufFixtureBuilder`] for deterministic tests and fixtures.
#[derive(Debug, Clone)]
pub enum GgufFixtureValue {
    U32(u32),
    String(String),
    U32Array(Vec<u32>),
    StringArray(Vec<String>),
}

/// Builder for generating valid binary GGUF v3 header+metadata blobs in tests and fixtures.
#[derive(Debug, Clone)]
pub struct GgufFixtureBuilder {
    version: u32,
    tensor_count: u64,
    entries: Vec<(String, GgufFixtureValue)>,
}

impl Default for GgufFixtureBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl GgufFixtureBuilder {
    /// Creates an empty GGUF v3 fixture builder.
    pub fn new() -> Self {
        Self {
            version: 3,
            tensor_count: 0,
            entries: Vec::new(),
        }
    }

    /// Sets the reported tensor count in the header (no tensor payloads are written).
    pub fn tensor_count(mut self, count: u64) -> Self {
        self.tensor_count = count;
        self
    }

    /// Appends a `u32` metadata entry.
    pub fn u32(mut self, key: impl Into<String>, value: u32) -> Self {
        self.entries
            .push((key.into(), GgufFixtureValue::U32(value)));
        self
    }

    /// Appends a UTF-8 string metadata entry.
    pub fn string(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.entries
            .push((key.into(), GgufFixtureValue::String(value.into())));
        self
    }

    /// Appends a `u32` array metadata entry.
    pub fn u32_array(mut self, key: impl Into<String>, values: Vec<u32>) -> Self {
        self.entries
            .push((key.into(), GgufFixtureValue::U32Array(values)));
        self
    }

    /// Appends a string array metadata entry.
    pub fn string_array(mut self, key: impl Into<String>, values: Vec<String>) -> Self {
        self.entries
            .push((key.into(), GgufFixtureValue::StringArray(values)));
        self
    }

    /// Encodes the GGUF header and KV entries into a byte buffer.
    pub fn build(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write_to(&mut out).expect("write to Vec never fails");
        out
    }

    /// Writes the GGUF header and KV entries to `writer`.
    pub fn write_to<W: Write>(&self, writer: &mut W) -> std::io::Result<()> {
        writer.write_all(GGUF_MAGIC)?;
        writer.write_all(&self.version.to_le_bytes())?;
        writer.write_all(&self.tensor_count.to_le_bytes())?;
        writer.write_all(&(self.entries.len() as u64).to_le_bytes())?;

        for (key, value) in &self.entries {
            write_gguf_str(writer, key)?;
            match value {
                GgufFixtureValue::U32(v) => {
                    writer.write_all(&4_u32.to_le_bytes())?;
                    writer.write_all(&v.to_le_bytes())?;
                }
                GgufFixtureValue::String(s) => {
                    writer.write_all(&8_u32.to_le_bytes())?;
                    write_gguf_str(writer, s)?;
                }
                GgufFixtureValue::U32Array(vals) => {
                    writer.write_all(&9_u32.to_le_bytes())?;
                    writer.write_all(&4_u32.to_le_bytes())?;
                    writer.write_all(&(vals.len() as u64).to_le_bytes())?;
                    for v in vals {
                        writer.write_all(&v.to_le_bytes())?;
                    }
                }
                GgufFixtureValue::StringArray(vals) => {
                    writer.write_all(&9_u32.to_le_bytes())?;
                    writer.write_all(&8_u32.to_le_bytes())?;
                    writer.write_all(&(vals.len() as u64).to_le_bytes())?;
                    for s in vals {
                        write_gguf_str(writer, s)?;
                    }
                }
            }
        }
        Ok(())
    }
}

fn write_gguf_str<W: Write>(writer: &mut W, value: &str) -> std::io::Result<()> {
    let bytes = value.as_bytes();
    writer.write_all(&(bytes.len() as u64).to_le_bytes())?;
    writer.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn parses_synthetic_gguf_and_ignores_trailing_tensor_bytes() {
        let mut blob = GgufFixtureBuilder::new()
            .tensor_count(100)
            .string("general.architecture", "llama")
            .string("general.name", "Demo-3B")
            .u32("general.file_type", 15)
            .u32("general.quantization_version", 2)
            .u32("llama.block_count", 28)
            .u32("llama.embedding_length", 3072)
            .u32("llama.attention.head_count", 24)
            .u32("llama.attention.head_count_kv", 8)
            .u32("llama.context_length", 131072)
            .string_array(
                "tokenizer.ggml.tokens",
                vec!["<s>".into(), "</s>".into(), "hello".into()],
            )
            .build();
        // Append garbage bytes simulating unread tensor descriptors/data.
        blob.extend_from_slice(&[0xDE, 0xAD, 0xBE, 0xEF, 0x00, 0x01]);

        let meta = parse_gguf_metadata(Cursor::new(blob)).expect("parse gguf");
        assert_eq!(meta.version, 3);
        assert_eq!(meta.tensor_count, 100);
        assert_eq!(meta.architecture, "llama");
        assert_eq!(meta.name.as_deref(), Some("Demo-3B"));
        assert_eq!(meta.quantization, QuantizationType::Q4KM);
        assert_eq!(meta.n_layer, 28);
        assert_eq!(meta.n_embd, 3072);
        assert_eq!(meta.n_head, 24);
        assert_eq!(meta.n_head_kv, 8);
        assert_eq!(meta.head_dim_k(), 128);
        assert_eq!(meta.head_dim_v(), 128);
        assert_eq!(meta.context_length, 131072);
        assert!(!meta.is_moe());
    }

    #[test]
    fn supports_array_head_count_kv_and_defaults_missing_kv_heads() {
        let hybrid = GgufFixtureBuilder::new()
            .string("general.architecture", "qwen2")
            .u32("qwen2.block_count", 32)
            .u32("qwen2.embedding_length", 4096)
            .u32("qwen2.attention.head_count", 32)
            .u32_array("qwen2.attention.head_count_kv", vec![4, 8, 8, 4])
            .u32("qwen2.context_length", 32768)
            .build();
        let meta = parse_gguf_metadata(Cursor::new(hybrid)).expect("parse hybrid");
        assert_eq!(meta.n_head_kv, 8);

        let mha = GgufFixtureBuilder::new()
            .string("general.architecture", "llama")
            .u32("llama.block_count", 16)
            .u32("llama.embedding_length", 2048)
            .u32("llama.attention.head_count", 16)
            .build();
        let meta_mha = parse_gguf_metadata(Cursor::new(mha)).expect("parse mha");
        assert_eq!(meta_mha.n_head_kv, 16);
        assert_eq!(meta_mha.context_length, 2048);
    }

    #[test]
    fn rejects_corrupt_or_truncated_inputs_without_panicking() {
        assert!(matches!(
            parse_gguf_metadata(Cursor::new(b"NOTG\x03\x00\x00\x00")),
            Err(CoreError::Gguf(_))
        ));

        let mut bad_ver = Vec::new();
        bad_ver.extend_from_slice(b"GGUF");
        bad_ver.extend_from_slice(&99_u32.to_le_bytes());
        assert!(matches!(
            parse_gguf_metadata(Cursor::new(bad_ver)),
            Err(CoreError::Gguf(_))
        ));

        assert!(matches!(
            parse_gguf_metadata(Cursor::new(b"GG")),
            Err(CoreError::Gguf(_))
        ));
    }
}
