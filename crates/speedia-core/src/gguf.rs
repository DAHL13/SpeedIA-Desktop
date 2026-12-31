//! Minimal streaming GGUF header and metadata reader.
//!
//! Reads only the GGUF header (`GGUF` magic, version, tensor/KV counts) and
//! metadata key-value pairs—never tensor descriptors or tensor weights.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
#[cfg(any(test, feature = "test-fixtures"))]
use std::io::Write;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::CoreError;

/// Versioned schema identifier for [`ModelInfo`].
pub const MODEL_SCHEMA_V1: &str = "speedia.model.v1";

const GGUF_MAGIC: &[u8; 4] = b"GGUF";
const MAX_KV_COUNT: u64 = 100_000;
const MAX_KEY_LEN: u64 = 4096;
const MAX_ARCH_LEN: u64 = 256;
const MAX_NAME_LEN: u64 = 4096;
const MAX_SIZE_LABEL_LEN: u64 = 128;
const MAX_GENERAL_TYPE_LEN: u64 = 64;
const MAX_STRING_LEN: u64 = 16 * 1024 * 1024;
const MAX_ARRAY_LEN: u64 = 2_000_000;
const MAX_ARRAY_DEPTH: usize = 8;
const MAX_METADATA_BYTES: u64 = 256 * 1024 * 1024;
const MAX_TOTAL_ARRAY_ELEMENTS: u64 = 8_000_000;
const MAX_RETAINED_ENTRIES: usize = 64;
const MAX_PRE_ARCH_RETAINED_ENTRIES: usize = 512;
const MAX_N_LAYER: u32 = 4096;
const MAX_N_EMBD: u32 = 1_048_576;
const MAX_N_HEAD: u32 = 4096;
const MAX_HEAD_DIM: u32 = 65_536;
const MAX_CONTEXT_LENGTH: u32 = 16_777_216;
const MAX_EXPERT_COUNT: u32 = 4096;
const MAX_SPLIT_COUNT: u32 = 256;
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
            ("TQ2_0", Self::TQ2_0),
            ("TQ1_0", Self::TQ1_0),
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
            Self::Q3KM => Some(3.75),
            Self::IQ3M => Some(3.66),
            Self::Q3KS => Some(3.5),
            Self::IQ3S => Some(3.44),
            Self::IQ3Xs => Some(3.31),
            Self::Q2K => Some(3.15),
            Self::IQ3Xxs => Some(3.06),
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
    #[serde(default)]
    pub size_label: Option<String>,
    #[serde(default)]
    pub general_type: Option<String>,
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
    #[serde(default)]
    pub split_count: Option<u32>,
    #[serde(default)]
    pub split_no: Option<u32>,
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
    #[serde(default)]
    pub split_files_found: Option<u32>,
    #[serde(default)]
    pub split_files_missing: Option<u32>,
}

#[derive(Debug, Clone)]
enum ExtractedValue {
    UInt(u64),
    String(String),
    UIntArrayMax(u64),
    Ignored,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RetainKind {
    Ignore,
    String { max_len: u64, label: &'static str },
    Numeric,
}

struct MetadataReader<R> {
    inner: R,
    bytes_read: u64,
    max_bytes: u64,
    array_elements_visited: u64,
    max_array_elements: u64,
}

impl<R: Read> MetadataReader<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            bytes_read: 0,
            max_bytes: MAX_METADATA_BYTES,
            array_elements_visited: 0,
            max_array_elements: MAX_TOTAL_ARRAY_ELEMENTS,
        }
    }

    fn ensure_byte_budget(&self, additional: u64) -> Result<(), CoreError> {
        let next = self.bytes_read.saturating_add(additional);
        if next > self.max_bytes {
            return Err(CoreError::Gguf(format!(
                "GGUF metadata exceeds safety budget of {} bytes",
                self.max_bytes
            )));
        }
        Ok(())
    }

    fn charge_bytes(&mut self, count: u64) -> Result<(), CoreError> {
        self.ensure_byte_budget(count)?;
        self.bytes_read = self.bytes_read.saturating_add(count);
        Ok(())
    }

    fn charge_array_elements(&mut self, count: u64) -> Result<(), CoreError> {
        let next = self.array_elements_visited.saturating_add(count);
        if next > self.max_array_elements {
            return Err(CoreError::Gguf(format!(
                "GGUF total array elements exceed safety budget of {}",
                self.max_array_elements
            )));
        }
        self.array_elements_visited = next;
        Ok(())
    }

    fn read_exact_checked(&mut self, buf: &mut [u8], context: &str) -> Result<(), CoreError> {
        self.charge_bytes(buf.len() as u64)?;
        self.inner
            .read_exact(buf)
            .map_err(|err| CoreError::Gguf(format!("unexpected EOF {context}: {err}")))
    }
}

/// Parses a GGUF header and metadata KV block from any readable byte stream.
pub fn parse_gguf_metadata<R: Read>(reader: R) -> Result<GgufMetadata, CoreError> {
    let mut reader = MetadataReader::new(reader);

    let mut magic = [0u8; 4];
    reader
        .read_exact_checked(&mut magic, "reading GGUF magic header")
        .map_err(|err| {
            // Preserve clear magic-header message on short streams.
            CoreError::Gguf(format!("failed to read GGUF magic header: {err}"))
        })?;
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
    let mut size_label: Option<String> = None;
    let mut general_type: Option<String> = None;
    let mut file_type: Option<u32> = None;
    let mut quantization_version: Option<u32> = None;
    let mut split_count: Option<u32> = None;
    let mut split_no: Option<u32> = None;
    let mut raw_entries: HashMap<String, ExtractedValue> = HashMap::new();

    for _ in 0..metadata_kv_count {
        let key = read_gguf_string_bounded(&mut reader, MAX_KEY_LEN, "key")?;
        let value_type = read_u32(&mut reader)?;
        let retain = retain_kind_for_key(&key, architecture.as_deref());
        let value = read_or_skip_value(&mut reader, value_type, retain)?;

        if retain != RetainKind::Ignore {
            match key.as_str() {
                "general.architecture" => {
                    if let ExtractedValue::String(ref s) = value {
                        let trimmed = s.trim();
                        if trimmed.is_empty() || crate::has_control_or_bidi(s) {
                            return Err(CoreError::Gguf(
                                "invalid GGUF 'general.architecture': empty or contains control/BiDi characters"
                                    .to_owned(),
                            ));
                        }
                        raw_entries.retain(|k, _| {
                            k.strip_prefix(trimmed)
                                .is_some_and(|rest| rest.starts_with('.'))
                        });
                        architecture = Some(trimmed.to_owned());
                    }
                }
                "general.name" => {
                    if let ExtractedValue::String(ref s) = value {
                        let cleaned = crate::strip_unsafe_display_chars(s);
                        let trimmed = cleaned.trim();
                        if !trimmed.is_empty() {
                            name = Some(trimmed.to_owned());
                        }
                    }
                }
                "general.size_label" => {
                    if let ExtractedValue::String(ref s) = value {
                        let cleaned = crate::strip_unsafe_display_chars(s);
                        let trimmed = cleaned.trim();
                        if !trimmed.is_empty() {
                            size_label = Some(trimmed.to_owned());
                        }
                    }
                }
                "general.type" => {
                    if let ExtractedValue::String(ref s) = value {
                        let cleaned = crate::strip_unsafe_display_chars(s);
                        let trimmed = cleaned.trim();
                        if !trimmed.is_empty() {
                            general_type = Some(trimmed.to_owned());
                        }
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
                "split.count" => {
                    if let ExtractedValue::UInt(v) = value {
                        split_count = u32::try_from(v).ok();
                    }
                }
                "split.no" => {
                    if let ExtractedValue::UInt(v) = value {
                        split_no = u32::try_from(v).ok();
                    }
                }
                _ => {
                    if !matches!(value, ExtractedValue::Ignored) {
                        let already_present = raw_entries.contains_key(&key);
                        if architecture.is_some() {
                            if !already_present && raw_entries.len() >= MAX_RETAINED_ENTRIES {
                                return Err(CoreError::Gguf(format!(
                                    "retained GGUF metadata entries exceed safety limit {MAX_RETAINED_ENTRIES}"
                                )));
                            }
                            raw_entries.insert(key, value);
                        } else if already_present
                            || raw_entries.len() < MAX_PRE_ARCH_RETAINED_ENTRIES
                        {
                            // SPD-08: Bound pre-architecture buffering without aborting valid
                            // files that declare many other-arch numeric keys before
                            // `general.architecture`.
                            raw_entries.insert(key, value);
                        }
                    }
                }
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
    if n_layer > MAX_N_LAYER {
        return Err(CoreError::Gguf(format!(
            "GGUF metadata key '{k_block_count}' ({n_layer}) exceeds safety limit {MAX_N_LAYER}"
        )));
    }
    let n_embd = n_embd.filter(|&v| v > 0).ok_or_else(|| {
        CoreError::Gguf(format!(
            "missing or zero GGUF metadata key '{k_embedding_length}'"
        ))
    })?;
    if n_embd > MAX_N_EMBD {
        return Err(CoreError::Gguf(format!(
            "GGUF metadata key '{k_embedding_length}' ({n_embd}) exceeds safety limit {MAX_N_EMBD}"
        )));
    }
    let n_head = n_head.filter(|&v| v > 0).ok_or_else(|| {
        CoreError::Gguf(format!(
            "missing or zero GGUF metadata key '{k_head_count}'"
        ))
    })?;
    if n_head > MAX_N_HEAD {
        return Err(CoreError::Gguf(format!(
            "GGUF metadata key '{k_head_count}' ({n_head}) exceeds safety limit {MAX_N_HEAD}"
        )));
    }
    let n_head_kv = n_head_kv.filter(|&v| v > 0).unwrap_or(n_head);
    if n_head_kv > MAX_N_HEAD {
        return Err(CoreError::Gguf(format!(
            "GGUF metadata key '{k_head_count_kv}' ({n_head_kv}) exceeds safety limit {MAX_N_HEAD}"
        )));
    }
    if let Some(kl) = key_length
        && kl > MAX_HEAD_DIM
    {
        return Err(CoreError::Gguf(format!(
            "GGUF metadata key '{k_key_length}' ({kl}) exceeds safety limit {MAX_HEAD_DIM}"
        )));
    }
    if let Some(vl) = value_length
        && vl > MAX_HEAD_DIM
    {
        return Err(CoreError::Gguf(format!(
            "GGUF metadata key '{k_value_length}' ({vl}) exceeds safety limit {MAX_HEAD_DIM}"
        )));
    }
    let context_length = context_length.filter(|&v| v > 0).unwrap_or(2048);
    if context_length > MAX_CONTEXT_LENGTH {
        return Err(CoreError::Gguf(format!(
            "GGUF metadata key '{k_context_length}' ({context_length}) exceeds safety limit {MAX_CONTEXT_LENGTH}"
        )));
    }
    if let Some(sw) = sliding_window
        && sw > MAX_CONTEXT_LENGTH
    {
        return Err(CoreError::Gguf(format!(
            "GGUF metadata key '{k_sliding_window}' ({sw}) exceeds safety limit {MAX_CONTEXT_LENGTH}"
        )));
    }
    if let Some(ec) = expert_count
        && ec > MAX_EXPERT_COUNT
    {
        return Err(CoreError::Gguf(format!(
            "GGUF metadata key '{k_expert_count}' ({ec}) exceeds safety limit {MAX_EXPERT_COUNT}"
        )));
    }
    if let Some(euc) = expert_used_count
        && euc > MAX_EXPERT_COUNT
    {
        return Err(CoreError::Gguf(format!(
            "GGUF metadata key '{k_expert_used_count}' ({euc}) exceeds safety limit {MAX_EXPERT_COUNT}"
        )));
    }
    if let Some(sc) = split_count
        && sc > MAX_SPLIT_COUNT
    {
        return Err(CoreError::Gguf(format!(
            "GGUF metadata key 'split.count' ({sc}) exceeds safety limit {MAX_SPLIT_COUNT}"
        )));
    }

    let quantization = file_type
        .map(QuantizationType::from_file_type)
        .unwrap_or(QuantizationType::Unknown { file_type: None });

    Ok(GgufMetadata {
        version,
        tensor_count,
        metadata_kv_count,
        architecture: arch,
        name,
        size_label,
        general_type,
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
        split_count,
        split_no,
    })
}

/// Safely opens a regular, non-symlink GGUF file without blocking on FIFOs or device nodes
/// (CWE-59 / CWE-400 / SPD-04).
fn open_regular_gguf_file(path: &Path) -> Result<(File, std::fs::Metadata), CoreError> {
    let lmeta = std::fs::symlink_metadata(path).map_err(|err| {
        CoreError::Io(format!("cannot inspect model '{}': {err}", path.display()))
    })?;
    if crate::models::is_symlink_or_junction(&lmeta) {
        return Err(CoreError::Validation(format!(
            "refusing symlink or junction model path '{}'",
            path.display()
        )));
    }
    if !lmeta.file_type().is_file() {
        return Err(CoreError::Validation(format!(
            "refusing non-regular model file '{}'",
            path.display()
        )));
    }

    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts
        .open(path)
        .map_err(|err| CoreError::Io(format!("cannot open model '{}': {err}", path.display())))?;
    let fmeta = file.metadata().map_err(|err| {
        CoreError::Io(format!("cannot inspect model '{}': {err}", path.display()))
    })?;
    if !fmeta.file_type().is_file() {
        return Err(CoreError::Validation(format!(
            "refusing non-regular model file '{}'",
            path.display()
        )));
    }
    Ok((file, fmeta))
}

/// Opens a GGUF file safely and reads only its header and metadata KV section.
pub fn read_gguf_metadata_from_path(path: &Path) -> Result<GgufMetadata, CoreError> {
    let (file, _) = open_regular_gguf_file(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut metadata = parse_gguf_metadata(&mut reader)?;
    if matches!(metadata.quantization, QuantizationType::Unknown { .. })
        && let Some(file_name) = path.file_name().and_then(|s| s.to_str())
        && let Some(inferred) = QuantizationType::from_filename_hint(file_name)
    {
        metadata.quantization = inferred;
    }
    Ok(metadata)
}

/// Reads GGUF metadata, file size (aggregating multipart split shards when present),
/// and a fast SHA-256 fingerprint for a local regular model file.
pub fn read_model_info(path: &Path) -> Result<ModelInfo, CoreError> {
    let (mut file, fs_meta) = open_regular_gguf_file(path)?;
    let single_file_size = fs_meta.len();
    let modified_secs = fs_meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let mut metadata = {
        let mut reader = BufReader::with_capacity(64 * 1024, &mut file);
        parse_gguf_metadata(&mut reader)?
    };
    if matches!(metadata.quantization, QuantizationType::Unknown { .. })
        && let Some(file_name) = path.file_name().and_then(|s| s.to_str())
        && let Some(inferred) = QuantizationType::from_filename_hint(file_name)
    {
        metadata.quantization = inferred;
    }

    let declared_splits = metadata.split_count.filter(|&c| c > 1).or_else(|| {
        path.file_name()
            .and_then(|s| s.to_str())
            .and_then(parse_split_gguf_filename)
            .map(|parts| parts.total)
            .filter(|&total| total > 1 && total <= MAX_SPLIT_COUNT)
    });

    let (file_size_bytes, split_files_found, split_files_missing) =
        if let Some(total_splits) = declared_splits {
            if metadata.split_count.is_none() {
                metadata.split_count = Some(total_splits);
            }
            let (agg_size, found, missing) =
                aggregate_split_gguf_sizes(path, single_file_size, total_splits);
            (agg_size, Some(found), Some(missing))
        } else {
            (single_file_size, None, None)
        };

    file.seek(SeekFrom::Start(0))?;
    let fast_hash = compute_fast_hash_reader(&mut file, file_size_bytes, modified_secs)?;

    Ok(ModelInfo {
        schema: MODEL_SCHEMA_V1.to_owned(),
        path: path.to_string_lossy().into_owned(),
        file_size_bytes,
        fast_hash,
        metadata,
        split_files_found,
        split_files_missing,
    })
}

pub(crate) struct SplitFilenameParts<'a> {
    pub(crate) prefix: &'a str,
    pub(crate) width: usize,
    pub(crate) index: u32,
    pub(crate) total_str: &'a str,
    pub(crate) total: u32,
    pub(crate) ext: &'a str,
}

pub(crate) fn parse_split_gguf_filename(file_name: &str) -> Option<SplitFilenameParts<'_>> {
    // Match `<prefix>-<NNNNN>-of-<MMMMM>.gguf` (case-insensitive `-of-` and `.gguf`).
    let lower = file_name.to_ascii_lowercase();
    if !lower.ends_with(".gguf") {
        return None;
    }
    let ext_start = file_name.len().checked_sub(5)?;
    let (stem, ext) = file_name.split_at(ext_start);
    let stem_lower = &lower[..ext_start];
    let of_pos = stem_lower.rfind("-of-")?;
    let total_str = &stem[of_pos + 4..];
    if total_str.is_empty() || !total_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let total: u32 = total_str.parse().ok()?;
    if total == 0 {
        return None;
    }
    let before_of = &stem[..of_pos];
    let dash_pos = before_of.rfind('-')?;
    let index_str = &before_of[dash_pos + 1..];
    if index_str.is_empty() || !index_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let idx: u32 = index_str.parse().ok()?;
    if idx == 0 || idx > total {
        return None;
    }
    let prefix = &before_of[..dash_pos];
    if prefix.is_empty() {
        return None;
    }
    Some(SplitFilenameParts {
        prefix,
        width: index_str.len(),
        index: idx,
        total_str,
        total,
        ext,
    })
}

pub(crate) fn aggregate_split_gguf_sizes(
    path: &Path,
    single_file_size: u64,
    expected_count: u32,
) -> (u64, u32, u32) {
    let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
        return (single_file_size, 1, expected_count.saturating_sub(1));
    };
    let Some(parts) = parse_split_gguf_filename(file_name) else {
        return (single_file_size, 1, expected_count.saturating_sub(1));
    };
    if parts.total != expected_count {
        return (single_file_size, 1, expected_count.saturating_sub(1));
    }

    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let mut total_bytes = 0_u64;
    let mut found = 0_u32;
    let mut missing = 0_u32;

    for shard_idx in 1..=expected_count {
        let candidate_name = format!(
            "{}-{:0width$}-of-{}{}",
            parts.prefix,
            shard_idx,
            parts.total_str,
            parts.ext,
            width = parts.width
        );
        let candidate_path = parent.join(candidate_name);
        match std::fs::symlink_metadata(&candidate_path) {
            Ok(meta)
                if !crate::models::is_symlink_or_junction(&meta) && meta.file_type().is_file() =>
            {
                total_bytes = total_bytes.saturating_add(meta.len());
                found = found.saturating_add(1);
            }
            _ => {
                missing = missing.saturating_add(1);
            }
        }
    }

    if found == 0 {
        (single_file_size, 1, expected_count.saturating_sub(1))
    } else {
        (total_bytes, found, missing)
    }
}

fn compute_fast_hash_reader<R: Read>(
    reader: &mut R,
    file_size_bytes: u64,
    modified_secs: u64,
) -> Result<String, CoreError> {
    let mut hasher = Sha256::new();
    hasher.update(file_size_bytes.to_le_bytes());
    hasher.update(modified_secs.to_le_bytes());

    let mut buffer = vec![0u8; 64 * 1024];
    let mut remaining = FAST_HASH_PREFIX_BYTES;
    while remaining > 0 {
        let to_read = buffer.len().min(remaining);
        let read = reader.read(&mut buffer[..to_read])?;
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

fn retain_kind_for_key(key: &str, architecture: Option<&str>) -> RetainKind {
    if key.starts_with("tokenizer.") {
        return RetainKind::Ignore;
    }
    match key {
        "general.architecture" => RetainKind::String {
            max_len: MAX_ARCH_LEN,
            label: "architecture string",
        },
        "general.name" => RetainKind::String {
            max_len: MAX_NAME_LEN,
            label: "name string",
        },
        "general.size_label" => RetainKind::String {
            max_len: MAX_SIZE_LABEL_LEN,
            label: "size label string",
        },
        "general.type" => RetainKind::String {
            max_len: MAX_GENERAL_TYPE_LEN,
            label: "general type string",
        },
        "general.file_type" | "general.quantization_version" | "split.count" | "split.no" => {
            RetainKind::Numeric
        }
        _ => {
            let is_arch_numeric = key.ends_with(".block_count")
                || key.ends_with(".embedding_length")
                || key.ends_with(".context_length")
                || key.ends_with(".attention.head_count")
                || key.ends_with(".attention.head_count_kv")
                || key.ends_with(".attention.key_length")
                || key.ends_with(".attention.value_length")
                || key.ends_with(".attention.sliding_window")
                || key.ends_with(".expert_count")
                || key.ends_with(".expert_used_count");
            if !is_arch_numeric {
                return RetainKind::Ignore;
            }
            if let Some(arch) = architecture {
                if key
                    .strip_prefix(arch)
                    .is_some_and(|rest| rest.starts_with('.'))
                {
                    RetainKind::Numeric
                } else {
                    RetainKind::Ignore
                }
            } else {
                RetainKind::Numeric
            }
        }
    }
}

fn value_as_u32(val: &ExtractedValue) -> Option<u32> {
    match val {
        ExtractedValue::UInt(v) | ExtractedValue::UIntArrayMax(v) => u32::try_from(*v).ok(),
        ExtractedValue::String(_) | ExtractedValue::Ignored => None,
    }
}

fn read_or_skip_value<R: Read>(
    reader: &mut MetadataReader<R>,
    value_type: u32,
    retain: RetainKind,
) -> Result<ExtractedValue, CoreError> {
    let keep_numeric = retain == RetainKind::Numeric;
    match value_type {
        // UINT8
        0 => {
            let v = read_u8(reader)?;
            Ok(if keep_numeric {
                ExtractedValue::UInt(u64::from(v))
            } else {
                ExtractedValue::Ignored
            })
        }
        // INT8
        1 => {
            let v = read_i8(reader)?;
            Ok(if keep_numeric && v >= 0 {
                ExtractedValue::UInt(v as u64)
            } else {
                ExtractedValue::Ignored
            })
        }
        // UINT16
        2 => {
            let v = read_u16(reader)?;
            Ok(if keep_numeric {
                ExtractedValue::UInt(u64::from(v))
            } else {
                ExtractedValue::Ignored
            })
        }
        // INT16
        3 => {
            let v = read_i16(reader)?;
            Ok(if keep_numeric && v >= 0 {
                ExtractedValue::UInt(v as u64)
            } else {
                ExtractedValue::Ignored
            })
        }
        // UINT32
        4 => {
            let v = read_u32(reader)?;
            Ok(if keep_numeric {
                ExtractedValue::UInt(u64::from(v))
            } else {
                ExtractedValue::Ignored
            })
        }
        // INT32
        5 => {
            let v = read_i32(reader)?;
            Ok(if keep_numeric && v >= 0 {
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
        8 => match retain {
            RetainKind::String { max_len, label } => Ok(ExtractedValue::String(
                read_gguf_string_bounded(reader, max_len, label)?,
            )),
            RetainKind::Numeric | RetainKind::Ignore => {
                skip_gguf_string(reader)?;
                Ok(ExtractedValue::Ignored)
            }
        },
        // ARRAY
        9 => {
            let elem_type = read_u32(reader)?;
            let count = read_u64(reader)?;
            if count > MAX_ARRAY_LEN {
                return Err(CoreError::Gguf(format!(
                    "GGUF array length {count} exceeds safety limit {MAX_ARRAY_LEN}"
                )));
            }
            if keep_numeric && is_integer_value_type(elem_type) {
                reader.charge_array_elements(count.max(1))?;
                let mut max_val = 0_u64;
                for _ in 0..count {
                    if let ExtractedValue::UInt(v) =
                        read_or_skip_value(reader, elem_type, RetainKind::Numeric)?
                    {
                        max_val = max_val.max(v);
                    }
                }
                Ok(ExtractedValue::UIntArrayMax(max_val))
            } else {
                skip_gguf_array_elements(reader, elem_type, count, 1)?;
                Ok(ExtractedValue::Ignored)
            }
        }
        // UINT64
        10 => {
            let v = read_u64(reader)?;
            Ok(if keep_numeric {
                ExtractedValue::UInt(v)
            } else {
                ExtractedValue::Ignored
            })
        }
        // INT64
        11 => {
            let v = read_i64(reader)?;
            Ok(if keep_numeric && v >= 0 {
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
    reader: &mut MetadataReader<R>,
    elem_type: u32,
    count: u64,
    depth: usize,
) -> Result<(), CoreError> {
    if depth > MAX_ARRAY_DEPTH {
        return Err(CoreError::Gguf(format!(
            "GGUF nested array depth {depth} exceeds safety limit {MAX_ARRAY_DEPTH}"
        )));
    }
    reader.charge_array_elements(count.max(1))?;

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
                if depth >= MAX_ARRAY_DEPTH {
                    return Err(CoreError::Gguf(format!(
                        "GGUF nested array depth {} exceeds safety limit {MAX_ARRAY_DEPTH}",
                        depth + 1
                    )));
                }
                let nested_type = read_u32(reader)?;
                let nested_count = read_u64(reader)?;
                if nested_count > MAX_ARRAY_LEN {
                    return Err(CoreError::Gguf(format!(
                        "nested GGUF array length {nested_count} exceeds safety limit {MAX_ARRAY_LEN}"
                    )));
                }
                skip_gguf_array_elements(reader, nested_type, nested_count, depth + 1)?;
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

fn read_gguf_string_bounded<R: Read>(
    reader: &mut MetadataReader<R>,
    max_len: u64,
    label: &str,
) -> Result<String, CoreError> {
    let len = read_u64(reader)?;
    if len > max_len {
        return Err(CoreError::Gguf(format!(
            "GGUF {label} length {len} exceeds safety limit {max_len}"
        )));
    }
    reader.ensure_byte_budget(len)?;
    let len_usize = usize::try_from(len)
        .map_err(|_| CoreError::Gguf(format!("GGUF {label} length {len} does not fit usize")))?;
    let mut bytes = Vec::with_capacity(len_usize.min(4096));
    let mut remaining = len_usize;
    let mut chunk = [0u8; 4096];
    while remaining > 0 {
        let to_read = remaining.min(chunk.len());
        reader.read_exact_checked(&mut chunk[..to_read], &format!("reading GGUF {label}"))?;
        bytes.extend_from_slice(&chunk[..to_read]);
        remaining -= to_read;
    }
    String::from_utf8(bytes)
        .map_err(|err| CoreError::Gguf(format!("invalid UTF-8 in GGUF {label}: {err}")))
}

fn skip_gguf_string<R: Read>(reader: &mut MetadataReader<R>) -> Result<(), CoreError> {
    let len = read_u64(reader)?;
    if len > MAX_STRING_LEN {
        return Err(CoreError::Gguf(format!(
            "GGUF string length {len} exceeds safety limit {MAX_STRING_LEN}"
        )));
    }
    skip_exact(reader, len)
}

fn skip_exact<R: Read>(reader: &mut MetadataReader<R>, mut bytes: u64) -> Result<(), CoreError> {
    reader.ensure_byte_budget(bytes)?;
    let mut discard = [0u8; 4096];
    while bytes > 0 {
        let chunk = usize::try_from(bytes.min(discard.len() as u64)).unwrap_or(discard.len());
        reader.read_exact_checked(&mut discard[..chunk], "skipping GGUF metadata bytes")?;
        bytes -= chunk as u64;
    }
    Ok(())
}

fn read_u8<R: Read>(reader: &mut MetadataReader<R>) -> Result<u8, CoreError> {
    let mut buf = [0u8; 1];
    reader.read_exact_checked(&mut buf, "reading u8")?;
    Ok(buf[0])
}

fn read_i8<R: Read>(reader: &mut MetadataReader<R>) -> Result<i8, CoreError> {
    Ok(read_u8(reader)? as i8)
}

fn read_u16<R: Read>(reader: &mut MetadataReader<R>) -> Result<u16, CoreError> {
    let mut buf = [0u8; 2];
    reader.read_exact_checked(&mut buf, "reading u16")?;
    Ok(u16::from_le_bytes(buf))
}

fn read_i16<R: Read>(reader: &mut MetadataReader<R>) -> Result<i16, CoreError> {
    let mut buf = [0u8; 2];
    reader.read_exact_checked(&mut buf, "reading i16")?;
    Ok(i16::from_le_bytes(buf))
}

fn read_u32<R: Read>(reader: &mut MetadataReader<R>) -> Result<u32, CoreError> {
    let mut buf = [0u8; 4];
    reader.read_exact_checked(&mut buf, "reading u32")?;
    Ok(u32::from_le_bytes(buf))
}

fn read_i32<R: Read>(reader: &mut MetadataReader<R>) -> Result<i32, CoreError> {
    let mut buf = [0u8; 4];
    reader.read_exact_checked(&mut buf, "reading i32")?;
    Ok(i32::from_le_bytes(buf))
}

fn read_u64<R: Read>(reader: &mut MetadataReader<R>) -> Result<u64, CoreError> {
    let mut buf = [0u8; 8];
    reader.read_exact_checked(&mut buf, "reading u64")?;
    Ok(u64::from_le_bytes(buf))
}

fn read_i64<R: Read>(reader: &mut MetadataReader<R>) -> Result<i64, CoreError> {
    let mut buf = [0u8; 8];
    reader.read_exact_checked(&mut buf, "reading i64")?;
    Ok(i64::from_le_bytes(buf))
}

/// Value variants supported by [`GgufFixtureBuilder`] for deterministic tests and fixtures.
#[cfg(any(test, feature = "test-fixtures"))]
#[derive(Debug, Clone)]
pub enum GgufFixtureValue {
    U32(u32),
    String(String),
    U32Array(Vec<u32>),
    StringArray(Vec<String>),
}

/// Builder for generating valid binary GGUF v3 header+metadata blobs in tests and fixtures.
#[cfg(any(test, feature = "test-fixtures"))]
#[derive(Debug, Clone)]
pub struct GgufFixtureBuilder {
    version: u32,
    tensor_count: u64,
    entries: Vec<(String, GgufFixtureValue)>,
}

#[cfg(any(test, feature = "test-fixtures"))]
impl Default for GgufFixtureBuilder {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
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

#[cfg(any(test, feature = "test-fixtures"))]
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

    #[test]
    fn rejects_deeply_nested_gguf_arrays_without_stack_overflow() {
        let mut blob = Vec::new();
        blob.extend_from_slice(b"GGUF");
        blob.extend_from_slice(&3_u32.to_le_bytes());
        blob.extend_from_slice(&0_u64.to_le_bytes());
        blob.extend_from_slice(&1_u64.to_le_bytes()); // 1 KV entry

        write_gguf_str(&mut blob, "nested.payload").expect("write key");
        let depth = 32_usize;
        blob.extend_from_slice(&9_u32.to_le_bytes()); // outer ARRAY
        for _ in 0..depth {
            blob.extend_from_slice(&9_u32.to_le_bytes()); // elem_type = ARRAY
            blob.extend_from_slice(&1_u64.to_le_bytes()); // count = 1
        }
        blob.extend_from_slice(&4_u32.to_le_bytes()); // innermost elem_type = U32
        blob.extend_from_slice(&1_u64.to_le_bytes()); // count = 1
        blob.extend_from_slice(&42_u32.to_le_bytes());

        let err = parse_gguf_metadata(Cursor::new(blob))
            .expect_err("deeply nested arrays must be rejected");
        assert!(
            err.to_string().to_ascii_lowercase().contains("depth"),
            "expected depth error, got: {err}"
        );
    }

    #[test]
    fn rejects_oversized_key_and_architecture_strings() {
        let mut oversized_key_blob = Vec::new();
        oversized_key_blob.extend_from_slice(b"GGUF");
        oversized_key_blob.extend_from_slice(&3_u32.to_le_bytes());
        oversized_key_blob.extend_from_slice(&0_u64.to_le_bytes());
        oversized_key_blob.extend_from_slice(&1_u64.to_le_bytes());
        let long_key = "k".repeat(8192);
        write_gguf_str(&mut oversized_key_blob, &long_key).expect("write long key");
        oversized_key_blob.extend_from_slice(&4_u32.to_le_bytes());
        oversized_key_blob.extend_from_slice(&1_u32.to_le_bytes());

        let err = parse_gguf_metadata(Cursor::new(oversized_key_blob))
            .expect_err("oversized metadata key must be rejected");
        assert!(
            err.to_string().to_ascii_lowercase().contains("key"),
            "expected key length error, got: {err}"
        );

        let huge_arch = "a".repeat(1024);
        let blob = GgufFixtureBuilder::new()
            .string("general.architecture", &huge_arch)
            .u32(format!("{huge_arch}.block_count"), 16)
            .u32(format!("{huge_arch}.embedding_length"), 1024)
            .u32(format!("{huge_arch}.attention.head_count"), 8)
            .build();
        let err = parse_gguf_metadata(Cursor::new(blob))
            .expect_err("oversized general.architecture must be rejected");
        assert!(
            err.to_string().to_ascii_lowercase().contains("string")
                || err
                    .to_string()
                    .to_ascii_lowercase()
                    .contains("architecture"),
            "expected architecture length error, got: {err}"
        );
    }

    #[test]
    fn ignores_string_payloads_on_numeric_keys_and_bounds_raw_entries() {
        // SPD-08: Distinct junk architectural keys before `general.architecture` are bounded
        // safely without aborting valid GGUF files.
        let mut builder = GgufFixtureBuilder::new();
        for i in 0..200 {
            builder = builder.u32(format!("junk{i}.block_count"), 32);
        }
        let blob = builder
            .string("general.architecture", "llama")
            .u32("llama.block_count", 28)
            .u32("llama.embedding_length", 3072)
            .u32("llama.attention.head_count", 24)
            .build();
        let meta = parse_gguf_metadata(Cursor::new(blob))
            .expect("bounded pre-arch keys must not abort valid GGUF");
        assert_eq!(meta.architecture, "llama");
        assert_eq!(meta.n_layer, 28);

        // When general.architecture appears first, unrelated *.block_count keys and
        // string values on numeric keys are ignored without accumulating memory.
        let mut after_arch = GgufFixtureBuilder::new()
            .string("general.architecture", "llama")
            .string("x.block_count", "not-a-number-payload");
        for i in 0..200 {
            after_arch = after_arch.u32(format!("other{i}.block_count"), 99);
        }
        let valid_blob = after_arch
            .u32("llama.block_count", 28)
            .u32("llama.embedding_length", 3072)
            .u32("llama.attention.head_count", 24)
            .build();
        let meta = parse_gguf_metadata(Cursor::new(valid_blob)).expect("parse after arch");
        assert_eq!(meta.n_layer, 28);
    }

    #[test]
    fn rejects_extreme_nesting_and_metadata_byte_budget() {
        // 10_000-level nested array would stack overflow without depth limiting.
        let mut deep_blob = Vec::new();
        deep_blob.extend_from_slice(b"GGUF");
        deep_blob.extend_from_slice(&3_u32.to_le_bytes());
        deep_blob.extend_from_slice(&0_u64.to_le_bytes());
        deep_blob.extend_from_slice(&1_u64.to_le_bytes());
        write_gguf_str(&mut deep_blob, "nested.bomb").expect("write key");
        deep_blob.extend_from_slice(&9_u32.to_le_bytes());
        for _ in 0..10_000 {
            deep_blob.extend_from_slice(&9_u32.to_le_bytes());
            deep_blob.extend_from_slice(&1_u64.to_le_bytes());
        }
        deep_blob.extend_from_slice(&4_u32.to_le_bytes());
        deep_blob.extend_from_slice(&1_u64.to_le_bytes());
        deep_blob.extend_from_slice(&1_u32.to_le_bytes());

        let err = parse_gguf_metadata(Cursor::new(deep_blob))
            .expect_err("10_000-deep nested array must fail cleanly without stack overflow");
        assert!(err.to_string().to_ascii_lowercase().contains("depth"));

        // Truncated header claiming a 16 MiB string fails cleanly with EOF without OOM.
        let mut trunc = Vec::new();
        trunc.extend_from_slice(b"GGUF");
        trunc.extend_from_slice(&3_u32.to_le_bytes());
        trunc.extend_from_slice(&0_u64.to_le_bytes());
        trunc.extend_from_slice(&1_u64.to_le_bytes());
        write_gguf_str(&mut trunc, "general.name").expect("write key");
        trunc.extend_from_slice(&8_u32.to_le_bytes());
        trunc.extend_from_slice(&(4096_u64).to_le_bytes()); // claims 4096 bytes, provides 2
        trunc.extend_from_slice(b"hi");
        assert!(matches!(
            parse_gguf_metadata(Cursor::new(trunc)),
            Err(CoreError::Gguf(_))
        ));
    }

    #[test]
    fn rejects_absurd_hyperparameter_bounds() {
        let cases = [
            ("llama.block_count", u32::MAX, 4096, 32, 32768),
            ("llama.embedding_length", 32, u32::MAX, 32, 32768),
            ("llama.attention.head_count", 32, 4096, u32::MAX, 32768),
            ("llama.context_length", 32, 4096, 32, u32::MAX),
        ];
        for (label, layers, embd, heads, ctx) in cases {
            let blob = GgufFixtureBuilder::new()
                .string("general.architecture", "llama")
                .u32("llama.block_count", layers)
                .u32("llama.embedding_length", embd)
                .u32("llama.attention.head_count", heads)
                .u32("llama.context_length", ctx)
                .build();
            let err = parse_gguf_metadata(Cursor::new(blob))
                .expect_err(&format!("{label} = u32::MAX must be rejected"));
            assert!(
                err.to_string().to_ascii_lowercase().contains("limit")
                    || err.to_string().to_ascii_lowercase().contains("exceeds"),
                "expected limit error for {label}, got: {err}"
            );
        }
    }

    #[test]
    fn read_model_info_aggregates_multipart_split_gguf_shards() {
        let dir =
            std::env::temp_dir().join(format!("speedia_split_gguf_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let shard1 = dir.join("Demo-70B-Q4_K_M-00001-of-00003.gguf");
        let shard2 = dir.join("Demo-70B-Q4_K_M-00002-of-00003.gguf");
        let shard3 = dir.join("Demo-70B-Q4_K_M-00003-of-00003.gguf");

        let mut blob1 = GgufFixtureBuilder::new()
            .string("general.architecture", "llama")
            .u32("general.file_type", 15)
            .u32("llama.block_count", 80)
            .u32("llama.embedding_length", 8192)
            .u32("llama.attention.head_count", 64)
            .u32("llama.attention.head_count_kv", 8)
            .u32("llama.context_length", 32768)
            .u32("split.count", 3)
            .u32("split.no", 0)
            .build();
        blob1.extend_from_slice(&vec![0xAA; 1000]);
        std::fs::write(&shard1, &blob1).expect("write shard1");
        std::fs::write(&shard2, vec![0xBB; 4096]).expect("write shard2");
        std::fs::write(&shard3, vec![0xCC; 8192]).expect("write shard3");

        let expected_total = blob1.len() as u64 + 4096 + 8192;
        let info = read_model_info(&shard1).expect("read split model info");
        assert_eq!(info.file_size_bytes, expected_total);
        assert_eq!(info.metadata.split_count, Some(3));
        assert_eq!(info.metadata.split_no, Some(0));
        assert_eq!(info.split_files_found, Some(3));
        assert_eq!(info.split_files_missing, Some(0));

        // Remove shard 3 and verify missing-shard reporting.
        std::fs::remove_file(&shard3).expect("remove shard3");
        let partial = read_model_info(&shard1).expect("read partial split model info");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(partial.file_size_bytes, blob1.len() as u64 + 4096);
        assert_eq!(partial.split_files_found, Some(2));
        assert_eq!(partial.split_files_missing, Some(1));
    }

    #[test]
    fn quantization_filename_fallback_tq_and_bpw_ordering() {
        assert_eq!(
            QuantizationType::from_filename_hint("BitNet-TQ1_0.gguf"),
            Some(QuantizationType::TQ1_0)
        );
        assert_eq!(
            QuantizationType::from_filename_hint("BitNet-TQ2_0.gguf"),
            Some(QuantizationType::TQ2_0)
        );

        let iq3m = QuantizationType::IQ3M.approx_bits_per_weight().unwrap();
        let iq3s = QuantizationType::IQ3S.approx_bits_per_weight().unwrap();
        let q2k = QuantizationType::Q2K.approx_bits_per_weight().unwrap();
        assert!(
            iq3m > iq3s && iq3s > q2k,
            "expected IQ3_M ({iq3m}) > IQ3_S ({iq3s}) > Q2_K ({q2k})"
        );

        // Unknown numeric file_type should still fall back to filename hint.
        let path = std::env::temp_dir().join(format!(
            "speedia_unknown_ft_{}-Q4_K_M.gguf",
            std::process::id()
        ));
        let blob = GgufFixtureBuilder::new()
            .string("general.architecture", "llama")
            .u32("general.file_type", 999)
            .u32("llama.block_count", 16)
            .u32("llama.embedding_length", 2048)
            .u32("llama.attention.head_count", 16)
            .build();
        std::fs::write(&path, &blob).expect("write temp gguf");
        let meta = read_gguf_metadata_from_path(&path).expect("read gguf");
        let _ = std::fs::remove_file(&path);
        assert_eq!(meta.quantization, QuantizationType::Q4KM);
    }

    #[test]
    fn parses_gguf_v2_and_all_scalar_and_array_value_types() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"GGUF");
        buf.extend_from_slice(&2_u32.to_le_bytes()); // GGUF v2
        buf.extend_from_slice(&42_u64.to_le_bytes()); // tensor count
        buf.extend_from_slice(&14_u64.to_le_bytes()); // kv count

        // 1. STRING (type 8)
        write_gguf_str(&mut buf, "general.architecture").unwrap();
        buf.extend_from_slice(&8_u32.to_le_bytes());
        write_gguf_str(&mut buf, "llama").unwrap();

        // 2. UINT8 (type 0) -> attention.head_count_kv
        write_gguf_str(&mut buf, "llama.attention.head_count_kv").unwrap();
        buf.extend_from_slice(&0_u32.to_le_bytes());
        buf.push(8_u8);

        // 3. INT8 (type 1) -> expert_used_count (positive)
        write_gguf_str(&mut buf, "llama.expert_used_count").unwrap();
        buf.extend_from_slice(&1_u32.to_le_bytes());
        buf.push(2_i8 as u8);

        // 4. UINT16 (type 2) -> block_count
        write_gguf_str(&mut buf, "llama.block_count").unwrap();
        buf.extend_from_slice(&2_u32.to_le_bytes());
        buf.extend_from_slice(&32_u16.to_le_bytes());

        // 5. INT16 (type 3) -> expert_count
        write_gguf_str(&mut buf, "llama.expert_count").unwrap();
        buf.extend_from_slice(&3_u32.to_le_bytes());
        buf.extend_from_slice(&8_i16.to_le_bytes());

        // 6. UINT32 (type 4) -> embedding_length
        write_gguf_str(&mut buf, "llama.embedding_length").unwrap();
        buf.extend_from_slice(&4_u32.to_le_bytes());
        buf.extend_from_slice(&4096_u32.to_le_bytes());

        // 7. INT32 (type 5) -> attention.head_count
        write_gguf_str(&mut buf, "llama.attention.head_count").unwrap();
        buf.extend_from_slice(&5_u32.to_le_bytes());
        buf.extend_from_slice(&32_i32.to_le_bytes());

        // 8. FLOAT32 (type 6) -> ignored metadata scalar
        write_gguf_str(&mut buf, "llama.rope.freq_base").unwrap();
        buf.extend_from_slice(&6_u32.to_le_bytes());
        buf.extend_from_slice(&500_000.0_f32.to_le_bytes());

        // 9. BOOL (type 7) -> ignored metadata scalar
        write_gguf_str(&mut buf, "tokenizer.ggml.add_bos_token").unwrap();
        buf.extend_from_slice(&7_u32.to_le_bytes());
        buf.push(1_u8);

        // 10. UINT64 (type 10) -> context_length
        write_gguf_str(&mut buf, "llama.context_length").unwrap();
        buf.extend_from_slice(&10_u32.to_le_bytes());
        buf.extend_from_slice(&8192_u64.to_le_bytes());

        // 11. INT64 (type 11) -> sliding_window
        write_gguf_str(&mut buf, "llama.attention.sliding_window").unwrap();
        buf.extend_from_slice(&11_u32.to_le_bytes());
        buf.extend_from_slice(&4096_i64.to_le_bytes());

        // 12. FLOAT64 (type 12) -> ignored metadata scalar
        write_gguf_str(&mut buf, "llama.custom.f64").unwrap();
        buf.extend_from_slice(&12_u32.to_le_bytes());
        buf.extend_from_slice(&42.25_f64.to_le_bytes());

        // 13. ARRAY of FLOAT32 (type 9, elem 6)
        write_gguf_str(&mut buf, "tokenizer.ggml.scores").unwrap();
        buf.extend_from_slice(&9_u32.to_le_bytes());
        buf.extend_from_slice(&6_u32.to_le_bytes());
        buf.extend_from_slice(&2_u64.to_le_bytes());
        buf.extend_from_slice(&1.0_f32.to_le_bytes());
        buf.extend_from_slice(&2.0_f32.to_le_bytes());

        // 14. ARRAY of BOOL (type 9, elem 7)
        write_gguf_str(&mut buf, "custom.flags").unwrap();
        buf.extend_from_slice(&9_u32.to_le_bytes());
        buf.extend_from_slice(&7_u32.to_le_bytes());
        buf.extend_from_slice(&3_u64.to_le_bytes());
        buf.extend_from_slice(&[0_u8, 1_u8, 1_u8]);

        let meta = parse_gguf_metadata(Cursor::new(buf)).expect("parse GGUF v2 with all types");
        assert_eq!(meta.version, 2);
        assert_eq!(meta.tensor_count, 42);
        assert_eq!(meta.architecture, "llama");
        assert_eq!(meta.n_layer, 32);
        assert_eq!(meta.n_embd, 4096);
        assert_eq!(meta.n_head, 32);
        assert_eq!(meta.n_head_kv, 8);
        assert_eq!(meta.context_length, 8192);
        assert_eq!(meta.sliding_window, Some(4096));
        assert_eq!(meta.expert_count, Some(8));
        assert_eq!(meta.expert_used_count, Some(2));
    }

    #[test]
    fn rejects_invalid_utf8_limits_and_unknown_value_types() {
        // Invalid UTF-8 in key
        let mut bad_utf8_key = Vec::new();
        bad_utf8_key.extend_from_slice(b"GGUF");
        bad_utf8_key.extend_from_slice(&3_u32.to_le_bytes());
        bad_utf8_key.extend_from_slice(&0_u64.to_le_bytes());
        bad_utf8_key.extend_from_slice(&1_u64.to_le_bytes());
        bad_utf8_key.extend_from_slice(&3_u64.to_le_bytes());
        bad_utf8_key.extend_from_slice(&[0xFF, 0xFE, 0xFD]);
        assert!(matches!(
            parse_gguf_metadata(Cursor::new(bad_utf8_key)),
            Err(CoreError::Gguf(_))
        ));

        // Invalid UTF-8 in general.name string value
        let mut bad_utf8_val = Vec::new();
        bad_utf8_val.extend_from_slice(b"GGUF");
        bad_utf8_val.extend_from_slice(&3_u32.to_le_bytes());
        bad_utf8_val.extend_from_slice(&0_u64.to_le_bytes());
        bad_utf8_val.extend_from_slice(&1_u64.to_le_bytes());
        write_gguf_str(&mut bad_utf8_val, "general.name").unwrap();
        bad_utf8_val.extend_from_slice(&8_u32.to_le_bytes());
        bad_utf8_val.extend_from_slice(&2_u64.to_le_bytes());
        bad_utf8_val.extend_from_slice(&[0xFF, 0x80]);
        assert!(matches!(
            parse_gguf_metadata(Cursor::new(bad_utf8_val)),
            Err(CoreError::Gguf(_))
        ));

        // MAX_KV_COUNT exceeded
        let mut too_many_kv = Vec::new();
        too_many_kv.extend_from_slice(b"GGUF");
        too_many_kv.extend_from_slice(&3_u32.to_le_bytes());
        too_many_kv.extend_from_slice(&0_u64.to_le_bytes());
        too_many_kv.extend_from_slice(&(MAX_KV_COUNT + 1).to_le_bytes());
        assert!(matches!(
            parse_gguf_metadata(Cursor::new(too_many_kv)),
            Err(CoreError::Gguf(_))
        ));

        // MAX_STRING_LEN exceeded
        let mut huge_str = Vec::new();
        huge_str.extend_from_slice(b"GGUF");
        huge_str.extend_from_slice(&3_u32.to_le_bytes());
        huge_str.extend_from_slice(&0_u64.to_le_bytes());
        huge_str.extend_from_slice(&1_u64.to_le_bytes());
        write_gguf_str(&mut huge_str, "general.description").unwrap();
        huge_str.extend_from_slice(&8_u32.to_le_bytes());
        huge_str.extend_from_slice(&(MAX_STRING_LEN + 1).to_le_bytes());
        assert!(matches!(
            parse_gguf_metadata(Cursor::new(huge_str)),
            Err(CoreError::Gguf(_))
        ));

        // MAX_ARRAY_LEN exceeded
        let mut huge_arr = Vec::new();
        huge_arr.extend_from_slice(b"GGUF");
        huge_arr.extend_from_slice(&3_u32.to_le_bytes());
        huge_arr.extend_from_slice(&0_u64.to_le_bytes());
        huge_arr.extend_from_slice(&1_u64.to_le_bytes());
        write_gguf_str(&mut huge_arr, "tokenizer.ggml.tokens").unwrap();
        huge_arr.extend_from_slice(&9_u32.to_le_bytes());
        huge_arr.extend_from_slice(&4_u32.to_le_bytes());
        huge_arr.extend_from_slice(&(MAX_ARRAY_LEN + 1).to_le_bytes());
        assert!(matches!(
            parse_gguf_metadata(Cursor::new(huge_arr)),
            Err(CoreError::Gguf(_))
        ));

        // Unknown value type 99
        let mut unknown_ty = Vec::new();
        unknown_ty.extend_from_slice(b"GGUF");
        unknown_ty.extend_from_slice(&3_u32.to_le_bytes());
        unknown_ty.extend_from_slice(&0_u64.to_le_bytes());
        unknown_ty.extend_from_slice(&1_u64.to_le_bytes());
        write_gguf_str(&mut unknown_ty, "custom.bad").unwrap();
        unknown_ty.extend_from_slice(&99_u32.to_le_bytes());
        assert!(matches!(
            parse_gguf_metadata(Cursor::new(unknown_ty)),
            Err(CoreError::Gguf(_))
        ));
    }

    #[test]
    fn from_filename_hint_covers_common_quantizations_and_unknown() {
        let cases = [
            ("model-Q2_K.gguf", Some(QuantizationType::Q2K)),
            ("model-Q3_K_M.gguf", Some(QuantizationType::Q3KM)),
            ("model-Q4_0.gguf", Some(QuantizationType::Q4_0)),
            ("model-Q4_K_S.gguf", Some(QuantizationType::Q4KS)),
            ("model-Q4_K_M.gguf", Some(QuantizationType::Q4KM)),
            ("model-Q5_K_M.gguf", Some(QuantizationType::Q5KM)),
            ("model-Q6_K.gguf", Some(QuantizationType::Q6K)),
            ("model-Q8_0.gguf", Some(QuantizationType::Q8_0)),
            ("model-IQ4_XS.gguf", Some(QuantizationType::IQ4Xs)),
            ("model-IQ3_M.gguf", Some(QuantizationType::IQ3M)),
            ("model-F16.gguf", Some(QuantizationType::F16)),
            ("model-BF16.gguf", Some(QuantizationType::BF16)),
            ("model-F32.gguf", Some(QuantizationType::F32)),
            ("plain-model.gguf", None),
        ];
        for (name, expected) in cases {
            assert_eq!(
                QuantizationType::from_filename_hint(name),
                expected,
                "filename hint mismatch for {name}"
            );
        }
    }

    #[test]
    fn parses_general_size_label_and_type_fields() {
        let bytes = GgufFixtureBuilder::new()
            .string("general.architecture", "gpt-oss")
            .string("general.name", "gpt-oss-20b")
            .string("general.size_label", "32x2.4B")
            .string("general.type", "model")
            .u32("general.file_type", 38)
            .u32("gpt-oss.block_count", 24)
            .u32("gpt-oss.embedding_length", 2880)
            .u32("gpt-oss.attention.head_count", 64)
            .u32("gpt-oss.attention.head_count_kv", 8)
            .u32("gpt-oss.context_length", 131072)
            .u32("gpt-oss.expert_count", 32)
            .u32("gpt-oss.expert_used_count", 4)
            .build();
        let meta = parse_gguf_metadata(Cursor::new(bytes)).expect("parse gguf");
        assert_eq!(meta.size_label.as_deref(), Some("32x2.4B"));
        assert_eq!(meta.general_type.as_deref(), Some("model"));
        assert!(meta.is_moe());
        assert_eq!(meta.expert_count, Some(32));
        assert_eq!(meta.expert_used_count, Some(4));
    }

    #[test]
    fn rejects_directory_and_symlink_and_fifo_in_read_model_info() {
        let dir = std::env::temp_dir().join(format!("speedia_spd04_gguf_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        // Directory rejected.
        assert!(read_model_info(&dir).is_err());

        // Valid base GGUF.
        let shard1 = dir.join("model-00001-of-00002.gguf");
        let blob = GgufFixtureBuilder::new()
            .string("general.architecture", "llama")
            .u32("split.count", 2)
            .u32("llama.block_count", 8)
            .u32("llama.embedding_length", 512)
            .u32("llama.attention.head_count", 8)
            .build();
        std::fs::write(&shard1, &blob).expect("write shard1");

        // Symlink tests (when OS permits symlink creation).
        let link_main = dir.join("linked.gguf");
        let link_shard2 = dir.join("model-00002-of-00002.gguf");
        let symlink_ok = {
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(&shard1, &link_main).is_ok()
                    && std::os::unix::fs::symlink(&shard1, &link_shard2).is_ok()
            }
            #[cfg(windows)]
            {
                std::os::windows::fs::symlink_file(&shard1, &link_main).is_ok()
                    && std::os::windows::fs::symlink_file(&shard1, &link_shard2).is_ok()
            }
        };
        if symlink_ok {
            assert!(
                read_model_info(&link_main).is_err(),
                "symlinked GGUF must be rejected"
            );
            let info = read_model_info(&shard1).expect("shard1 must load");
            assert_eq!(info.split_files_found, Some(1));
            assert_eq!(info.split_files_missing, Some(1));
        }

        // Unix FIFO must fail immediately without blocking.
        #[cfg(unix)]
        {
            use std::ffi::CString;
            use std::os::unix::ffi::OsStrExt;
            let fifo_path = dir.join("pipe.gguf");
            let c_path = CString::new(fifo_path.as_os_str().as_bytes()).expect("cstr");
            // SAFETY: Valid NUL-terminated path created in test temp dir.
            let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) };
            assert_eq!(rc, 0, "mkfifo must succeed");
            assert!(read_model_info(&fifo_path).is_err());
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitizes_bidi_and_ansi_in_gguf_metadata_and_rejects_bad_architecture() {
        let bad_arch = GgufFixtureBuilder::new()
            .string("general.architecture", "llama\u{202E}evil")
            .u32("llama.block_count", 8)
            .u32("llama.embedding_length", 512)
            .u32("llama.attention.head_count", 8)
            .build();
        assert!(parse_gguf_metadata(Cursor::new(bad_arch)).is_err());

        let dirty_meta = GgufFixtureBuilder::new()
            .string("general.architecture", "llama")
            .string("general.name", "Good\u{202E}\x1b[31mName\x1b[0m\u{2066}")
            .string("general.size_label", "7B\u{200F}")
            .string("general.type", "model\x07")
            .u32("llama.block_count", 8)
            .u32("llama.embedding_length", 512)
            .u32("llama.attention.head_count", 8)
            .build();
        let parsed = parse_gguf_metadata(Cursor::new(dirty_meta)).expect("parse dirty meta");
        assert_eq!(parsed.name.as_deref(), Some("GoodName"));
        assert_eq!(parsed.size_label.as_deref(), Some("7B"));
        assert_eq!(parsed.general_type.as_deref(), Some("model"));
    }

    #[test]
    fn handles_more_than_64_other_arch_keys_before_general_architecture() {
        let mut builder = GgufFixtureBuilder::new();
        for i in 0..80 {
            builder = builder.u32(format!("other_arch_{i}.block_count"), 1);
        }
        let bytes = builder
            .string("general.architecture", "llama")
            .u32("llama.block_count", 16)
            .u32("llama.embedding_length", 2048)
            .u32("llama.attention.head_count", 16)
            .build();
        let parsed = parse_gguf_metadata(Cursor::new(bytes))
            .expect("valid GGUF with >64 pre-arch keys must parse");
        assert_eq!(parsed.architecture, "llama");
        assert_eq!(parsed.n_layer, 16);
    }
}
