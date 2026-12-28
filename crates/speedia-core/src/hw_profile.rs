//! Shared privacy-preserving hardware summary (`speedia-hw-profile` v1).
//!
//! Matches `SpeedIA-Web/src/schemas/hw-profile.ts` and
//! `SpeedIA-Router/crates/speedia-router-protocol/src/hw_profile.rs` 1:1:
//! - Strict 4096-byte UTF-8 cap.
//! - Zero PII (no hostname, username, serial numbers, or local file paths).
//! - `vramGb > 0` required whenever `gpuMemoryType == "dedicated"`.

use serde::{Deserialize, Serialize};

use crate::CoreError;
use crate::hardware::{GpuKind, HardwareFingerprint};

/// Expected `"schema"` identifier for `speedia-hw-profile` v1.
pub const HW_PROFILE_SCHEMA_ID: &str = "speedia-hw-profile";

/// Expected `"schemaVersion"` integer for `speedia-hw-profile` v1.
pub const HW_PROFILE_SCHEMA_VERSION: u32 = 1;

/// Maximum UTF-8 byte length of a serialized `speedia-hw-profile` v1 JSON document (4 KiB).
pub const MAX_HW_PROFILE_BYTES: usize = 4096;

/// Maximum trimmed character length of `cpuModel`.
pub const MAX_CPU_MODEL_LENGTH: usize = 80;

/// System RAM memory technology.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HwRamType {
    Ddr4,
    Ddr5,
    Lpddr,
    Unified,
    Unknown,
}

/// GPU memory architecture classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HwGpuMemoryType {
    Dedicated,
    Uma,
    Unified,
    None,
}

/// CPU vendor classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HwCpuVendor {
    Intel,
    Amd,
    Apple,
    Other,
}

/// Shared privacy-preserving hardware summary (`speedia-hw-profile` v1).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HwProfileV1 {
    pub schema: String,
    pub schema_version: u32,
    pub ram_gb: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ram_type: Option<HwRamType>,
    pub gpu_memory_type: HwGpuMemoryType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vram_gb: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_vendor: Option<HwCpuVendor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_cores: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_model: Option<String>,
}

fn round_one_decimal(val: f64) -> f64 {
    (val * 10.0).round() / 10.0
}

fn is_control_char(c: char) -> bool {
    let code = c as u32;
    code <= 0x1F || (0x7F..=0x9F).contains(&code)
}

/// Sanitizes a CPU model string by stripping C0/DEL/C1 control characters, trimming,
/// and capping to [`MAX_CPU_MODEL_LENGTH`] characters.
pub fn sanitize_hw_cpu_model(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .filter(|&c| !is_control_char(c))
        .collect::<String>();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let truncated: String = trimmed.chars().take(MAX_CPU_MODEL_LENGTH).collect();
    let final_str = truncated.trim();
    (!final_str.is_empty()).then(|| final_str.to_owned())
}

fn infer_cpu_vendor(model: Option<&str>) -> Option<HwCpuVendor> {
    let lower = model?.to_ascii_lowercase();
    if lower.contains("apple") {
        Some(HwCpuVendor::Apple)
    } else if lower.contains("intel") || lower.contains("xeon") || lower.contains("core(") {
        Some(HwCpuVendor::Intel)
    } else if lower.contains("amd")
        || lower.contains("ryzen")
        || lower.contains("epyc")
        || lower.contains("threadripper")
        || lower.contains("athlon")
    {
        Some(HwCpuVendor::Amd)
    } else {
        Some(HwCpuVendor::Other)
    }
}

fn infer_ram_type(hw: &HardwareFingerprint) -> Option<HwRamType> {
    let mem_upper = hw
        .ram
        .memory_type
        .as_option()
        .map(|s| s.trim().to_ascii_uppercase());
    let is_apple_silicon =
        hw.os.family.eq_ignore_ascii_case("macos") && hw.cpu.arch.eq_ignore_ascii_case("aarch64");
    if is_apple_silicon || mem_upper.as_deref().is_some_and(|t| t.contains("UNIFIED")) {
        return Some(HwRamType::Unified);
    }
    match mem_upper.as_deref() {
        Some(t) if t.starts_with("LPDDR") => Some(HwRamType::Lpddr),
        Some(t) if t.contains("DDR5") => Some(HwRamType::Ddr5),
        Some(t) if t.contains("DDR4") => Some(HwRamType::Ddr4),
        Some(_) => Some(HwRamType::Unknown),
        None => None,
    }
}

impl HwProfileV1 {
    /// Converts a host [`HardwareFingerprint`] into a validated `speedia-hw-profile` v1 document.
    pub fn from_hardware(hw: &HardwareFingerprint) -> Result<Self, CoreError> {
        let total_bytes = hw.ram.total_bytes.as_option().copied().ok_or_else(|| {
            CoreError::Validation(
                "total system RAM is unknown; cannot build speedia-hw-profile v1".to_owned(),
            )
        })?;
        let raw_gib = total_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
        let ram_gb = round_one_decimal(raw_gib);
        let ram_type = infer_ram_type(hw);

        let dedicated_vram_gb = hw
            .gpus
            .iter()
            .filter(|gpu| gpu.kind == GpuKind::Dedicated)
            .filter_map(|gpu| gpu.vram_total_bytes.as_option().copied())
            .filter(|&bytes| bytes > 0)
            .max()
            .map(|bytes| round_one_decimal(bytes as f64 / (1024.0 * 1024.0 * 1024.0)))
            .filter(|&gb| gb > 0.0 && gb <= 512.0);

        let (gpu_memory_type, vram_gb) = if let Some(vram) = dedicated_vram_gb {
            (HwGpuMemoryType::Dedicated, Some(vram))
        } else if ram_type == Some(HwRamType::Unified) {
            (HwGpuMemoryType::Unified, None)
        } else if hw.best_integrated_gpu().is_some() {
            (HwGpuMemoryType::Uma, None)
        } else {
            (HwGpuMemoryType::None, None)
        };

        let cpu_model = hw
            .cpu
            .model
            .as_option()
            .and_then(|raw| sanitize_hw_cpu_model(raw));
        let cpu_vendor = infer_cpu_vendor(cpu_model.as_deref());
        let cpu_cores = hw
            .cpu
            .physical_cores
            .as_option()
            .copied()
            .or_else(|| hw.cpu.logical_cores.as_option().copied())
            .and_then(|c| u16::try_from(c).ok())
            .filter(|&c| (1..=512).contains(&c));

        let profile = Self {
            schema: HW_PROFILE_SCHEMA_ID.to_owned(),
            schema_version: HW_PROFILE_SCHEMA_VERSION,
            ram_gb,
            ram_type,
            gpu_memory_type,
            vram_gb,
            cpu_vendor,
            cpu_cores,
            cpu_model,
        };
        profile.validate()?;
        Ok(profile)
    }

    /// Validates all `speedia-hw-profile` v1 contract constraints.
    pub fn validate(&self) -> Result<(), CoreError> {
        if self.schema != HW_PROFILE_SCHEMA_ID {
            return Err(CoreError::Validation(format!(
                "hw profile schema must be '{HW_PROFILE_SCHEMA_ID}'"
            )));
        }
        if self.schema_version != HW_PROFILE_SCHEMA_VERSION {
            return Err(CoreError::Validation(format!(
                "hw profile schemaVersion must be {HW_PROFILE_SCHEMA_VERSION}"
            )));
        }
        if !self.ram_gb.is_finite() || self.ram_gb < 1.0 || self.ram_gb > 1024.0 {
            return Err(CoreError::Validation(
                "hw profile ramGb must be between 1 and 1024".to_owned(),
            ));
        }
        if let Some(vram) = self.vram_gb
            && (!vram.is_finite() || vram < 0.0 || vram > 512.0)
        {
            return Err(CoreError::Validation(
                "hw profile vramGb must be between 0 and 512".to_owned(),
            ));
        }
        if self.gpu_memory_type == HwGpuMemoryType::Dedicated
            && !self
                .vram_gb
                .is_some_and(|vram| vram.is_finite() && vram > 0.0)
        {
            return Err(CoreError::Validation(
                "hw profile vramGb must be > 0 when gpuMemoryType is 'dedicated'".to_owned(),
            ));
        }
        if let Some(cores) = self.cpu_cores
            && !(1..=512).contains(&cores)
        {
            return Err(CoreError::Validation(
                "hw profile cpuCores must be between 1 and 512".to_owned(),
            ));
        }
        if let Some(ref model) = self.cpu_model {
            if model.chars().any(is_control_char) {
                return Err(CoreError::Validation(
                    "hw profile cpuModel must not contain control characters".to_owned(),
                ));
            }
            let len = model.trim().chars().count();
            if len == 0 || len > MAX_CPU_MODEL_LENGTH {
                return Err(CoreError::Validation(format!(
                    "hw profile cpuModel length must be 1..={MAX_CPU_MODEL_LENGTH}"
                )));
            }
        }
        Ok(())
    }

    /// Serializes this profile as pretty UTF-8 JSON while enforcing the 4096-byte cap.
    pub fn to_json_pretty(&self) -> Result<String, CoreError> {
        self.validate()?;
        let json = serde_json::to_string_pretty(self)?;
        if json.len() > MAX_HW_PROFILE_BYTES {
            return Err(CoreError::Validation(format!(
                "serialized hw profile exceeds {MAX_HW_PROFILE_BYTES} bytes"
            )));
        }
        Ok(json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hardware::{
        CpuInfo, Detected, GpuInfo, GpuSource, HARDWARE_SCHEMA_V1, OsInfo, PowerState, RamInfo,
    };

    const GIB: u64 = 1024 * 1024 * 1024;

    fn base_hw(
        os_family: &str,
        arch: &str,
        ram_gib: u64,
        mem_type: Option<&str>,
    ) -> HardwareFingerprint {
        HardwareFingerprint {
            schema: HARDWARE_SCHEMA_V1.to_owned(),
            cpu: CpuInfo {
                model: Detected::known("AMD Ryzen 5 7530U".to_owned()),
                arch: arch.to_owned(),
                physical_cores: Detected::known(6),
                logical_cores: Detected::known(12),
                instruction_sets: vec!["avx2".to_owned()],
            },
            ram: RamInfo {
                total_bytes: Detected::known(ram_gib * GIB),
                available_bytes: Detected::known((ram_gib / 2) * GIB),
                speed_mts: Detected::known(3200),
                channels: Detected::known(2),
                memory_type: match mem_type {
                    Some(t) => Detected::known(t.to_owned()),
                    None => Detected::unknown("n/a"),
                },
                module_count: Detected::known(2),
            },
            gpus: Vec::new(),
            gpu_detection_note: None,
            gpu_detection_note_code: None,
            os: OsInfo {
                family: os_family.to_owned(),
                name: Detected::known("OS".to_owned()),
                version: Detected::known("1.0".to_owned()),
            },
            power: Detected::known(PowerState::Ac),
        }
    }

    #[test]
    fn converts_windows_ddr4_igpu_without_pii() {
        let mut hw = base_hw("windows", "x86_64", 32, Some("DDR4"));
        hw.gpus.push(GpuInfo {
            name: "AMD Radeon Graphics".to_owned(),
            vendor: Some("AMD".to_owned()),
            kind: GpuKind::Integrated,
            vram_total_bytes: Detected::known(512 * 1024 * 1024),
            vram_free_bytes: Detected::unknown("n/a"),
            shared_memory_bytes: Detected::known(16 * GIB),
            backend: Detected::known("vulkan".to_owned()),
            engine_device_id: Some("Vulkan0".to_owned()),
            source: GpuSource::Merged,
        });

        let profile = HwProfileV1::from_hardware(&hw).expect("valid profile");
        assert_eq!(profile.schema, "speedia-hw-profile");
        assert_eq!(profile.schema_version, 1);
        assert_eq!(profile.ram_gb, 32.0);
        assert_eq!(profile.ram_type, Some(HwRamType::Ddr4));
        assert_eq!(profile.gpu_memory_type, HwGpuMemoryType::Uma);
        assert_eq!(profile.vram_gb, None);
        assert_eq!(profile.cpu_vendor, Some(HwCpuVendor::Amd));
        assert_eq!(profile.cpu_cores, Some(6));

        let json = profile.to_json_pretty().expect("serialize");
        assert!(json.len() <= MAX_HW_PROFILE_BYTES);
        assert!(json.contains("\"schemaVersion\": 1"));
        assert!(!json.contains("hostname"));
        assert!(!json.contains("username"));
        assert!(!json.contains("vramGb"));
    }

    #[test]
    fn converts_windows_ddr5_dedicated_nvidia() {
        let mut hw = base_hw("windows", "x86_64", 64, Some("DDR5"));
        hw.cpu.model = Detected::known("Intel Core i7-13700K".to_owned());
        hw.gpus.push(GpuInfo {
            name: "NVIDIA GeForce RTX 4070".to_owned(),
            vendor: Some("NVIDIA".to_owned()),
            kind: GpuKind::Dedicated,
            vram_total_bytes: Detected::known(12 * GIB),
            vram_free_bytes: Detected::known(10 * GIB),
            shared_memory_bytes: Detected::unknown("n/a"),
            backend: Detected::known("cuda".to_owned()),
            engine_device_id: Some("CUDA0".to_owned()),
            source: GpuSource::Merged,
        });

        let profile = HwProfileV1::from_hardware(&hw).expect("valid dedicated profile");
        assert_eq!(profile.ram_type, Some(HwRamType::Ddr5));
        assert_eq!(profile.gpu_memory_type, HwGpuMemoryType::Dedicated);
        assert_eq!(profile.vram_gb, Some(12.0));
        assert_eq!(profile.cpu_vendor, Some(HwCpuVendor::Intel));
    }

    #[test]
    fn converts_macos_apple_silicon_unified() {
        let mut hw = base_hw("macos", "aarch64", 24, Some("Unified"));
        hw.cpu.model = Detected::known("Apple M4 Pro".to_owned());
        hw.gpus.push(GpuInfo {
            name: "Apple M4 Pro".to_owned(),
            vendor: Some("Apple".to_owned()),
            kind: GpuKind::Integrated,
            vram_total_bytes: Detected::known(18 * GIB),
            vram_free_bytes: Detected::unknown("n/a"),
            shared_memory_bytes: Detected::known(24 * GIB),
            backend: Detected::known("metal".to_owned()),
            engine_device_id: Some("MTL0".to_owned()),
            source: GpuSource::System,
        });

        let profile = HwProfileV1::from_hardware(&hw).expect("valid apple profile");
        assert_eq!(profile.ram_type, Some(HwRamType::Unified));
        assert_eq!(profile.gpu_memory_type, HwGpuMemoryType::Unified);
        assert_eq!(profile.vram_gb, None);
        assert_eq!(profile.cpu_vendor, Some(HwCpuVendor::Apple));
    }

    #[test]
    fn converts_linux_cpu_only_and_sanitizes_cpu_model() {
        let mut hw = base_hw("linux", "x86_64", 16, None);
        let long_dirty = format!("  \x07\x1bRyzen\x7f {}\n  ", "X".repeat(120));
        hw.cpu.model = Detected::known(long_dirty);

        let profile = HwProfileV1::from_hardware(&hw).expect("valid cpu-only profile");
        assert_eq!(profile.gpu_memory_type, HwGpuMemoryType::None);
        assert_eq!(profile.ram_type, None);
        let model = profile.cpu_model.expect("sanitized model");
        assert!(model.chars().count() <= MAX_CPU_MODEL_LENGTH);
        assert!(!model.chars().any(is_control_char));
    }
}
