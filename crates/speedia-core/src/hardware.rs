//! Pure hardware fingerprint domain types and parsing helpers.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate_schema};

/// Versioned schema identifier for persisted [`HardwareFingerprint`] documents.
pub const HARDWARE_SCHEMA_V1: &str = "speedia.hardware.v1";

/// Represents a hardware property that may or may not be detectable on the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Detected<T> {
    Known { value: T },
    Unknown { reason: String },
}

impl<T> Detected<T> {
    /// Constructs a known detected value.
    pub fn known(value: T) -> Self {
        Self::Known { value }
    }

    /// Constructs an unknown value with an explanatory reason.
    pub fn unknown(reason: impl Into<String>) -> Self {
        Self::Unknown {
            reason: reason.into(),
        }
    }

    /// Returns `Some(&T)` when the value is known.
    pub fn as_option(&self) -> Option<&T> {
        match self {
            Self::Known { value } => Some(value),
            Self::Unknown { .. } => None,
        }
    }

    /// Returns the reason string when the value is unknown.
    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Known { .. } => None,
            Self::Unknown { reason } => Some(reason.as_str()),
        }
    }

    /// Returns `true` if this value was detected.
    pub fn is_known(&self) -> bool {
        matches!(self, Self::Known { .. })
    }
}

/// CPU topology, model name, and supported SIMD instruction sets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CpuInfo {
    pub model: Detected<String>,
    pub arch: String,
    pub physical_cores: Detected<usize>,
    pub logical_cores: Detected<usize>,
    pub instruction_sets: Vec<String>,
}

/// System RAM capacity and hardware configuration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RamInfo {
    pub total_bytes: Detected<u64>,
    pub available_bytes: Detected<u64>,
    pub speed_mts: Detected<u32>,
    pub channels: Detected<u8>,
    pub memory_type: Detected<String>,
    pub module_count: Detected<u8>,
}

/// Platform-supplied RAM hardware metadata extracted from SMBIOS/WMI.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RamHardwareDetails {
    pub speed_mts: Option<u32>,
    pub channels: Option<u8>,
    pub memory_type: Option<String>,
    pub module_count: Option<u8>,
}

/// Raw `Win32_PhysicalMemory` row passed to [`interpret_wmi_physical_memory`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WmiMemoryModule {
    pub capacity_bytes: Option<u64>,
    pub configured_clock_speed: Option<u32>,
    pub speed: Option<u32>,
    pub smbios_memory_type: Option<u16>,
    pub memory_type: Option<u16>,
    pub device_locator: Option<String>,
    pub bank_label: Option<String>,
}

/// Whether a GPU is integrated with system RAM or has dedicated VRAM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuKind {
    Integrated,
    Dedicated,
    Unknown,
}

/// Origin of a detected [`GpuInfo`] entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuSource {
    Engine,
    System,
    Merged,
}

/// Normalized GPU device descriptor used by the memory planner and UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GpuInfo {
    pub name: String,
    pub vendor: Option<String>,
    pub kind: GpuKind,
    pub vram_total_bytes: Detected<u64>,
    pub vram_free_bytes: Detected<u64>,
    pub shared_memory_bytes: Detected<u64>,
    pub backend: Detected<String>,
    pub engine_device_id: Option<String>,
    pub source: GpuSource,
}

/// Device descriptor parsed from `llama.cpp` `--list-devices` output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineDeviceInfo {
    pub id: String,
    pub backend: String,
    pub name: String,
    pub vram_total_bytes: Option<u64>,
    pub vram_free_bytes: Option<u64>,
}

/// GPU descriptor obtained from OS graphics APIs (e.g., DXGI / WMI).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemGpuInfo {
    pub name: String,
    pub vendor: Option<String>,
    pub vendor_id: Option<u32>,
    pub device_id: Option<u32>,
    pub kind: GpuKind,
    pub dedicated_vram_bytes: Option<u64>,
    pub shared_memory_bytes: Option<u64>,
}

/// Operating system identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsInfo {
    pub family: String,
    pub name: Detected<String>,
    pub version: Detected<String>,
}

/// Host power state reported by `speedia-platform`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerState {
    Ac,
    Battery,
}

/// Machine-readable reason code for [`HardwareFingerprint::gpu_detection_note`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuDetectionNoteCode {
    OsApiFallback,
    EngineReportedNoGpus,
    ProbeAndOsFailed,
}

/// Serializable hardware snapshot for a host machine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareFingerprint {
    pub schema: String,
    pub cpu: CpuInfo,
    pub ram: RamInfo,
    pub gpus: Vec<GpuInfo>,
    pub gpu_detection_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_detection_note_code: Option<GpuDetectionNoteCode>,
    pub os: OsInfo,
    pub power: Detected<PowerState>,
}

impl HardwareFingerprint {
    /// Validates the fingerprint's versioned schema identifier.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_schema(&self.schema, HARDWARE_SCHEMA_V1)
    }

    /// Returns the dedicated GPU with the largest usable VRAM, if any.
    pub fn best_dedicated_gpu(&self) -> Option<&GpuInfo> {
        self.gpus
            .iter()
            .filter(|gpu| gpu.kind == GpuKind::Dedicated)
            .max_by_key(|gpu| {
                gpu.vram_free_bytes
                    .as_option()
                    .copied()
                    .or_else(|| gpu.vram_total_bytes.as_option().copied())
                    .unwrap_or(0)
            })
    }

    /// Returns the first detected integrated GPU, if any.
    pub fn best_integrated_gpu(&self) -> Option<&GpuInfo> {
        self.gpus.iter().find(|gpu| gpu.kind == GpuKind::Integrated)
    }
}

/// Interprets raw `Win32_PhysicalMemory` rows into speed, channels, and memory type.
pub fn interpret_wmi_physical_memory(modules: &[WmiMemoryModule]) -> RamHardwareDetails {
    let populated: Vec<&WmiMemoryModule> = modules
        .iter()
        .filter(|m| m.capacity_bytes.is_none_or(|cap| cap > 0))
        .collect();

    if populated.is_empty() {
        return RamHardwareDetails::default();
    }

    let speed_mts = populated
        .iter()
        .filter_map(|m| {
            m.configured_clock_speed
                .filter(|&v| v > 0)
                .or_else(|| m.speed.filter(|&v| v > 0))
        })
        .min();

    let memory_type = populated
        .iter()
        .find_map(|m| map_smbios_memory_type(m.smbios_memory_type, m.memory_type));

    let module_count = u8::try_from(populated.len()).ok();

    let mut distinct_channels = BTreeSet::new();
    let mut parsed_all = true;
    for module in &populated {
        if let Some(ch) = extract_channel_token(module) {
            distinct_channels.insert(ch);
        } else {
            parsed_all = false;
        }
    }

    let is_lpddr = memory_type
        .as_deref()
        .is_some_and(|t| t.to_ascii_uppercase().starts_with("LPDDR"));

    let channels = if populated.len() == 1 {
        if is_lpddr { None } else { Some(1) }
    } else if !distinct_channels.is_empty() && (parsed_all || distinct_channels.len() > 1) {
        u8::try_from(distinct_channels.len()).ok()
    } else {
        None
    };

    RamHardwareDetails {
        speed_mts,
        channels,
        memory_type,
        module_count,
    }
}

fn map_smbios_memory_type(smbios: Option<u16>, legacy: Option<u16>) -> Option<String> {
    let label = match smbios.unwrap_or(0) {
        20 => Some("DDR"),
        21 => Some("DDR2"),
        24 => Some("DDR3"),
        26 => Some("DDR4"),
        27 => Some("LPDDR"),
        28 => Some("LPDDR2"),
        29 => Some("LPDDR3"),
        30 => Some("LPDDR4"),
        34 => Some("DDR5"),
        35 => Some("LPDDR5"),
        _ => match legacy.unwrap_or(0) {
            20 => Some("DDR"),
            21 => Some("DDR2"),
            24 => Some("DDR3"),
            26 => Some("DDR4"),
            _ => None,
        },
    };
    label.map(str::to_owned)
}

fn extract_channel_token(module: &WmiMemoryModule) -> Option<String> {
    for candidate in [
        module.bank_label.as_deref(),
        module.device_locator.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let upper = candidate.trim().to_ascii_uppercase();
        if upper.is_empty() {
            continue;
        }
        let tokens: Vec<&str> = upper
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|t| !t.is_empty())
            .collect();

        for window in tokens.windows(2) {
            if matches!(window[0], "CHANNEL" | "CHAN" | "CH") && is_channel_id(window[1]) {
                return Some(format!("CH_{}", window[1]));
            }
        }

        for token in &tokens {
            if let Some(rest) = token.strip_prefix("CHANNEL")
                && is_channel_id(rest)
            {
                return Some(format!("CH_{rest}"));
            }
            if let Some(rest) = token.strip_prefix("CHAN")
                && is_channel_id(rest)
            {
                return Some(format!("CH_{rest}"));
            }
            if let Some(rest) = token.strip_prefix("CH")
                && is_channel_id(rest)
            {
                return Some(format!("CH_{rest}"));
            }
        }

        for window in tokens.windows(2) {
            if window[0] == "DIMM"
                && window[1].len() == 1
                && window[1].chars().all(|c| c.is_ascii_alphabetic())
            {
                return Some(format!("DIMM_{}", window[1]));
            }
        }

        for window in tokens.windows(2) {
            if window[0] == "BANK" && is_channel_id(window[1]) {
                return Some(format!("BANK_{}", window[1]));
            }
        }
    }
    None
}

fn is_channel_id(token: &str) -> bool {
    !token.is_empty() && token.len() <= 2 && token.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Classifies whether a GPU is integrated or dedicated using name, PCI vendor ID, and VRAM.
pub fn classify_gpu_kind(
    name: &str,
    vendor_id: Option<u32>,
    dedicated_vram_bytes: Option<u64>,
    _shared_memory_bytes: Option<u64>,
) -> GpuKind {
    const TWO_GIB: u64 = 2 * 1024 * 1024 * 1024;
    const FOUR_GIB: u64 = 4 * 1024 * 1024 * 1024;
    let lower = name.to_ascii_lowercase();

    // Apple Silicon unified memory GPUs
    if lower.contains("apple m") {
        return GpuKind::Integrated;
    }

    // Qualcomm Snapdragon / Adreno integrated GPUs
    if lower.contains("adreno") {
        return GpuKind::Integrated;
    }

    // NVIDIA (vendor 0x10DE)
    if vendor_id == Some(0x10DE)
        || lower.contains("nvidia")
        || lower.contains("geforce")
        || lower.contains("rtx")
        || lower.contains("gtx")
        || lower.contains("quadro")
        || lower.contains("tesla")
    {
        return GpuKind::Dedicated;
    }

    // Intel (vendor 0x8086)
    if vendor_id == Some(0x8086) || lower.contains("intel") {
        let is_discrete_arc =
            (lower.contains("arc a") || lower.contains("arc b") || lower.contains("arc pro"))
                && dedicated_vram_bytes.is_some_and(|v| v >= FOUR_GIB);
        if is_discrete_arc {
            return GpuKind::Dedicated;
        }
        if lower.contains("uhd")
            || lower.contains("hd graphics")
            || lower.contains("iris")
            || lower.contains("intel(r) graphics")
            || lower.contains("intel graphics")
            || dedicated_vram_bytes.is_some_and(|v| v <= TWO_GIB)
        {
            return GpuKind::Integrated;
        }
    }

    // AMD (vendor 0x1002)
    if vendor_id == Some(0x1002) || lower.contains("amd") || lower.contains("radeon") {
        // Check integrated APU naming BEFORE `rx ` so "AMD Radeon RX Vega 8/10/11" APUs
        // are not misclassified as discrete RX cards (while RX Vega 56/64 stay Dedicated).
        let is_discrete_vega = lower.contains("vega 56")
            || lower.contains("vega 64")
            || lower.contains("vega frontier");
        let is_apu_name = (!is_discrete_vega && lower.contains("vega"))
            || lower.contains("660m")
            || lower.contains("680m")
            || lower.contains("740m")
            || lower.contains("760m")
            || lower.contains("780m")
            || lower.contains("880m")
            || lower.contains("890m")
            || lower == "amd radeon(tm) graphics"
            || lower == "amd radeon (tm) graphics"
            || lower == "amd radeon graphics"
            || lower.contains("radeon(tm) graphics")
            || lower.contains("radeon (tm) graphics")
            || (lower.ends_with("radeon graphics")
                && !lower.contains("rx ")
                && !lower.contains("pro "));
        if is_apu_name {
            return GpuKind::Integrated;
        }
        let is_discrete_amd = lower.contains("rx ")
            || lower.contains("radeon rx")
            || lower.contains("pro w")
            || lower.contains("instinct")
            || lower.contains("radeon vii");
        if is_discrete_amd {
            return GpuKind::Dedicated;
        }
        if dedicated_vram_bytes.is_some_and(|v| v <= TWO_GIB) {
            return GpuKind::Integrated;
        }
        if dedicated_vram_bytes.is_some_and(|v| v >= FOUR_GIB) {
            return GpuKind::Dedicated;
        }
    }

    match dedicated_vram_bytes {
        Some(v) if v >= FOUR_GIB => GpuKind::Dedicated,
        Some(v) if v <= TWO_GIB => GpuKind::Integrated,
        _ => GpuKind::Unknown,
    }
}

/// Parses `llama.cpp --list-devices` stdout into normalized [`EngineDeviceInfo`] entries.
pub fn parse_llama_list_devices(output: &str) -> Vec<EngineDeviceInfo> {
    let mut devices = Vec::new();
    for raw_line in output.lines() {
        let line = raw_line.trim();
        if line.is_empty()
            || line.eq_ignore_ascii_case("available devices:")
            || line.starts_with("ggml_")
            || line.starts_with("load_backend")
        {
            continue;
        }

        let Some((id_part, rest)) = line.split_once(':') else {
            continue;
        };
        let id = id_part.trim();
        let Some(backend) = parse_known_backend_id(id) else {
            continue;
        };
        let rest = rest.trim();
        let (name, vram_total_bytes, vram_free_bytes) = parse_device_name_and_vram(rest);
        if name.is_empty() {
            continue;
        }

        devices.push(EngineDeviceInfo {
            id: id.to_owned(),
            backend: backend.to_owned(),
            name,
            vram_total_bytes,
            vram_free_bytes,
        });
    }
    devices
}

fn parse_known_backend_id(id: &str) -> Option<&'static str> {
    if id.is_empty() || id.eq_ignore_ascii_case("cpu") {
        return None;
    }
    let lower = id.to_ascii_lowercase();
    const BACKENDS: &[(&str, &str, bool /* allow_no_index */)] = &[
        ("cuda", "cuda", false),
        ("vulkan", "vulkan", false),
        ("metal", "metal", true),
        ("rocm", "rocm", false),
        ("hip", "rocm", false),
        ("sycl", "sycl", false),
        ("opencl", "opencl", false),
        ("rpc", "rpc", false),
        ("blas", "blas", true),
        ("musa", "musa", false),
        ("cann", "cann", false),
        ("kompute", "kompute", false),
    ];
    for &(prefix, canonical, allow_no_index) in BACKENDS {
        if let Some(rest) = lower.strip_prefix(prefix)
            && ((rest.is_empty() && allow_no_index)
                || (!rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())))
        {
            return Some(canonical);
        }
    }
    None
}

fn parse_device_name_and_vram(text: &str) -> (String, Option<u64>, Option<u64>) {
    if let Some(open_idx) = text.rfind('(')
        && text.ends_with(')')
    {
        let paren_content = &text[open_idx + 1..text.len() - 1];
        if paren_content.to_ascii_lowercase().contains("mib")
            || paren_content.to_ascii_lowercase().contains("gib")
        {
            let name = text[..open_idx].trim().to_owned();
            let mut total = None;
            let mut free = None;
            for part in paren_content.split(',') {
                let trimmed = part.trim();
                let lower = trimmed.to_ascii_lowercase();
                if lower.contains("free") {
                    free = parse_memory_size_mib_or_gib(trimmed);
                } else if total.is_none() {
                    total = parse_memory_size_mib_or_gib(trimmed);
                }
            }
            return (name, total, free);
        }
    }
    (text.trim().to_owned(), None, None)
}

fn parse_memory_size_mib_or_gib(text: &str) -> Option<u64> {
    let lower = text.to_ascii_lowercase();
    let multiplier = if lower.contains("gib") {
        1024_u64 * 1024 * 1024
    } else if lower.contains("mib") {
        1024_u64 * 1024
    } else {
        return None;
    };
    let num_str: String = text
        .split_whitespace()
        .find(|tok| tok.chars().all(|c| c.is_ascii_digit() || c == '.'))?
        .to_owned();
    let value: f64 = num_str.parse().ok()?;
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let scaled = value * multiplier as f64;
    (scaled.is_finite() && scaled <= u64::MAX as f64).then_some(scaled.round() as u64)
}

/// Combines engine-reported devices (source of truth) with OS GPU descriptors.
pub fn merge_gpu_info(
    engine_devices: &[EngineDeviceInfo],
    system_gpus: &[SystemGpuInfo],
) -> Vec<GpuInfo> {
    if !engine_devices.is_empty() {
        return engine_devices
            .iter()
            .map(|dev| {
                let matched = find_matching_system_gpu(&dev.name, system_gpus);
                match matched {
                    Some(sys) => GpuInfo {
                        name: dev.name.clone(),
                        vendor: sys.vendor.clone(),
                        kind: sys.kind,
                        vram_total_bytes: dev
                            .vram_total_bytes
                            .or(sys.dedicated_vram_bytes)
                            .map(Detected::known)
                            .unwrap_or_else(|| {
                                Detected::unknown("VRAM size not reported by engine or OS")
                            }),
                        vram_free_bytes: dev.vram_free_bytes.map(Detected::known).unwrap_or_else(
                            || Detected::unknown("Free VRAM not reported by engine"),
                        ),
                        shared_memory_bytes: sys
                            .shared_memory_bytes
                            .map(Detected::known)
                            .unwrap_or_else(|| {
                                Detected::unknown("Shared GPU memory not reported by OS")
                            }),
                        backend: Detected::known(dev.backend.clone()),
                        engine_device_id: Some(dev.id.clone()),
                        source: GpuSource::Merged,
                    },
                    None => {
                        // Classify by name first without passing engine-reported unified memory as
                        // dedicated VRAM so iGPUs reporting 16 GiB shared RAM are not misclassified.
                        let kind = match classify_gpu_kind(&dev.name, None, None, None) {
                            GpuKind::Unknown => {
                                classify_gpu_kind(&dev.name, None, dev.vram_total_bytes, None)
                            }
                            known => known,
                        };
                        GpuInfo {
                            name: dev.name.clone(),
                            vendor: infer_vendor_from_name(&dev.name),
                            kind,
                            vram_total_bytes: dev
                                .vram_total_bytes
                                .map(Detected::known)
                                .unwrap_or_else(|| {
                                    Detected::unknown("VRAM size not reported by engine")
                                }),
                            vram_free_bytes: dev
                                .vram_free_bytes
                                .map(Detected::known)
                                .unwrap_or_else(|| {
                                    Detected::unknown("Free VRAM not reported by engine")
                                }),
                            shared_memory_bytes: Detected::unknown(
                                "No matching OS GPU entry for shared memory",
                            ),
                            backend: Detected::known(dev.backend.clone()),
                            engine_device_id: Some(dev.id.clone()),
                            source: GpuSource::Engine,
                        }
                    }
                }
            })
            .collect();
    }

    system_gpus
        .iter()
        .map(|sys| GpuInfo {
            name: sys.name.clone(),
            vendor: sys.vendor.clone(),
            kind: sys.kind,
            vram_total_bytes: sys
                .dedicated_vram_bytes
                .map(Detected::known)
                .unwrap_or_else(|| Detected::unknown("Dedicated VRAM size not reported by OS")),
            vram_free_bytes: Detected::unknown(
                "Free VRAM requires a llama.cpp device probe (--list-devices)",
            ),
            shared_memory_bytes: sys
                .shared_memory_bytes
                .map(Detected::known)
                .unwrap_or_else(|| Detected::unknown("Shared GPU memory not reported by OS")),
            backend: Detected::unknown("llama.cpp binary not available to probe backends"),
            engine_device_id: None,
            source: GpuSource::System,
        })
        .collect()
}

fn find_matching_system_gpu<'a>(
    engine_name: &str,
    system_gpus: &'a [SystemGpuInfo],
) -> Option<&'a SystemGpuInfo> {
    let eng_tokens = normalized_gpu_tokens(engine_name);
    if eng_tokens.is_empty() {
        return None;
    }

    let mut best: Option<(usize, &SystemGpuInfo)> = None;
    for sys in system_gpus {
        let sys_tokens = normalized_gpu_tokens(&sys.name);
        let overlap = eng_tokens.intersection(&sys_tokens).count();
        if overlap == 0 {
            continue;
        }
        if best.is_none_or(|(best_overlap, _)| overlap > best_overlap) {
            best = Some((overlap, sys));
        }
    }

    best.filter(|(overlap, _)| *overlap >= 2 || system_gpus.len() == 1)
        .map(|(_, sys)| sys)
}

fn normalized_gpu_tokens(name: &str) -> BTreeSet<String> {
    name.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty() && !matches!(*tok, "tm" | "r" | "inc" | "corporation"))
        .map(str::to_owned)
        .collect()
}

fn infer_vendor_from_name(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    if lower.contains("nvidia") || lower.contains("geforce") || lower.contains("rtx") {
        Some("NVIDIA".to_owned())
    } else if lower.contains("amd") || lower.contains("radeon") {
        Some("AMD".to_owned())
    } else if lower.contains("intel") {
        Some("Intel".to_owned())
    } else if lower.contains("apple") {
        Some("Apple".to_owned())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_fingerprint() -> HardwareFingerprint {
        HardwareFingerprint {
            schema: HARDWARE_SCHEMA_V1.to_owned(),
            cpu: CpuInfo {
                model: Detected::known("AMD Ryzen 5 7530U with Radeon Graphics".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: Detected::known(6),
                logical_cores: Detected::known(12),
                instruction_sets: vec!["avx".to_owned(), "avx2".to_owned(), "fma".to_owned()],
            },
            ram: RamInfo {
                total_bytes: Detected::known(32 * 1024 * 1024 * 1024),
                available_bytes: Detected::known(16 * 1024 * 1024 * 1024),
                speed_mts: Detected::known(3200),
                channels: Detected::known(2),
                memory_type: Detected::known("DDR4".to_owned()),
                module_count: Detected::known(2),
            },
            gpus: vec![GpuInfo {
                name: "AMD Radeon (TM) Graphics".to_owned(),
                vendor: Some("AMD".to_owned()),
                kind: GpuKind::Integrated,
                vram_total_bytes: Detected::known(2 * 1024 * 1024 * 1024),
                vram_free_bytes: Detected::unknown("No engine probe"),
                shared_memory_bytes: Detected::known(15 * 1024 * 1024 * 1024),
                backend: Detected::unknown("No engine probe"),
                engine_device_id: None,
                source: GpuSource::System,
            }],
            gpu_detection_note: None,
            gpu_detection_note_code: None,
            os: OsInfo {
                family: "windows".to_owned(),
                name: Detected::known("Windows 11 Pro".to_owned()),
                version: Detected::known("26300".to_owned()),
            },
            power: Detected::known(PowerState::Ac),
        }
    }

    #[test]
    fn hardware_fingerprint_serializes_and_validates_schema() {
        let fp = sample_fingerprint();
        fp.validate().expect("valid schema");

        let json = serde_json::to_string_pretty(&fp).expect("serialize fingerprint");
        let restored: HardwareFingerprint =
            serde_json::from_str(&json).expect("deserialize fingerprint");
        assert_eq!(restored, fp);

        let mut invalid = fp;
        invalid.schema = "speedia.hardware.v0".to_owned();
        assert!(matches!(
            invalid.validate(),
            Err(CoreError::InvalidSchema { .. })
        ));
    }

    #[test]
    fn interpret_wmi_physical_memory_detects_dual_channel_ddr4_3200() {
        let modules = vec![
            WmiMemoryModule {
                capacity_bytes: Some(17_179_869_184),
                configured_clock_speed: Some(3200),
                speed: Some(3200),
                smbios_memory_type: Some(26),
                memory_type: Some(0),
                device_locator: Some("DIMM 0".to_owned()),
                bank_label: Some("P0 CHANNEL A".to_owned()),
            },
            WmiMemoryModule {
                capacity_bytes: Some(17_179_869_184),
                configured_clock_speed: Some(3200),
                speed: Some(3200),
                smbios_memory_type: Some(26),
                memory_type: Some(0),
                device_locator: Some("DIMM 0".to_owned()),
                bank_label: Some("P0 CHANNEL B".to_owned()),
            },
        ];

        let details = interpret_wmi_physical_memory(&modules);
        assert_eq!(details.speed_mts, Some(3200));
        assert_eq!(details.channels, Some(2));
        assert_eq!(details.memory_type.as_deref(), Some("DDR4"));
        assert_eq!(details.module_count, Some(2));
    }

    #[test]
    fn interpret_wmi_physical_memory_handles_single_dimm_and_empty() {
        let single = vec![WmiMemoryModule {
            capacity_bytes: Some(8_589_934_592),
            configured_clock_speed: None,
            speed: Some(5600),
            smbios_memory_type: Some(34),
            memory_type: None,
            device_locator: Some("SLOT 1".to_owned()),
            bank_label: None,
        }];
        let details = interpret_wmi_physical_memory(&single);
        assert_eq!(details.speed_mts, Some(5600));
        assert_eq!(details.channels, Some(1));
        assert_eq!(details.memory_type.as_deref(), Some("DDR5"));
        assert_eq!(details.module_count, Some(1));

        let empty = interpret_wmi_physical_memory(&[]);
        assert_eq!(empty, RamHardwareDetails::default());
    }

    #[test]
    fn classify_gpu_kind_distinguishes_integrated_and_dedicated() {
        let two_gib = 2 * 1024 * 1024 * 1024;
        let sixteen_gib = 16 * 1024 * 1024 * 1024;

        assert_eq!(
            classify_gpu_kind(
                "AMD Radeon (TM) Graphics",
                Some(0x1002),
                Some(two_gib),
                None
            ),
            GpuKind::Integrated
        );
        assert_eq!(
            classify_gpu_kind(
                "AMD Radeon RX 7800 XT",
                Some(0x1002),
                Some(sixteen_gib),
                None
            ),
            GpuKind::Dedicated
        );
        assert_eq!(
            classify_gpu_kind(
                "NVIDIA GeForce RTX 4070",
                Some(0x10DE),
                Some(12 * 1024 * 1024 * 1024),
                None
            ),
            GpuKind::Dedicated
        );
        assert_eq!(
            classify_gpu_kind(
                "Intel(R) Iris(R) Xe Graphics",
                Some(0x8086),
                Some(128 * 1024 * 1024),
                None
            ),
            GpuKind::Integrated
        );
        assert_eq!(
            classify_gpu_kind(
                "Intel(R) Arc(TM) A770 Graphics",
                Some(0x8086),
                Some(sixteen_gib),
                None
            ),
            GpuKind::Dedicated
        );
    }

    #[test]
    fn parse_llama_list_devices_parses_backends_and_vram() {
        let sample = "\
ggml_vulkan: Found 1 Vulkan devices:
Available devices:
  Vulkan0: AMD Radeon(TM) Graphics (2048 MiB, 1800 MiB free)
  CUDA0: NVIDIA GeForce RTX 4070 (12282 MiB, 11400 MiB free)
  CPU: AMD Ryzen 5 7530U
";
        let devices = parse_llama_list_devices(sample);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].id, "Vulkan0");
        assert_eq!(devices[0].backend, "vulkan");
        assert_eq!(devices[0].name, "AMD Radeon(TM) Graphics");
        assert_eq!(devices[0].vram_total_bytes, Some(2048 * 1024 * 1024));
        assert_eq!(devices[0].vram_free_bytes, Some(1800 * 1024 * 1024));

        assert_eq!(devices[1].id, "CUDA0");
        assert_eq!(devices[1].backend, "cuda");
        assert_eq!(devices[1].name, "NVIDIA GeForce RTX 4070");
        assert_eq!(devices[1].vram_total_bytes, Some(12282 * 1024 * 1024));
        assert_eq!(devices[1].vram_free_bytes, Some(11400 * 1024 * 1024));
    }

    #[test]
    fn merge_gpu_info_prefers_engine_and_enriches_from_system() {
        let engine_devices = vec![EngineDeviceInfo {
            id: "Vulkan0".to_owned(),
            backend: "vulkan".to_owned(),
            name: "AMD Radeon(TM) Graphics".to_owned(),
            vram_total_bytes: Some(2048 * 1024 * 1024),
            vram_free_bytes: Some(1800 * 1024 * 1024),
        }];
        let system_gpus = vec![SystemGpuInfo {
            name: "AMD Radeon (TM) Graphics".to_owned(),
            vendor: Some("AMD".to_owned()),
            vendor_id: Some(0x1002),
            device_id: Some(0x15E7),
            kind: GpuKind::Integrated,
            dedicated_vram_bytes: Some(2048 * 1024 * 1024),
            shared_memory_bytes: Some(15_000_000_000),
        }];

        let merged = merge_gpu_info(&engine_devices, &system_gpus);
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].source, GpuSource::Merged);
        assert_eq!(merged[0].kind, GpuKind::Integrated);
        assert_eq!(merged[0].backend, Detected::known("vulkan".to_owned()));
        assert_eq!(merged[0].engine_device_id.as_deref(), Some("Vulkan0"));
        assert_eq!(
            merged[0].shared_memory_bytes,
            Detected::known(15_000_000_000)
        );

        let system_only = merge_gpu_info(&[], &system_gpus);
        assert_eq!(system_only.len(), 1);
        assert_eq!(system_only[0].source, GpuSource::System);
        assert!(!system_only[0].backend.is_known());
    }

    #[test]
    fn parse_list_devices_filters_noise_and_classifies_rx_vega_apu_and_lpddr() {
        let noisy = "\
warning: something deprecated
info: backend ready
error: skipping broken device
C:\\models\\demo.gguf: not a device
Available devices:
  Vulkan0: AMD Radeon Graphics (16384 MiB, 14000 MiB free)
  Metal0: Apple M2 Pro (16384 MiB)
";
        let devices = parse_llama_list_devices(noisy);
        assert_eq!(
            devices.len(),
            2,
            "warning/info/error/path lines must not be parsed as GPUs: {devices:?}"
        );
        assert_eq!(devices[0].id, "Vulkan0");
        assert_eq!(devices[1].id, "Metal0");

        // AMD Radeon RX Vega 8 APU must be Integrated, while RX Vega 64 discrete must be Dedicated.
        assert_eq!(
            classify_gpu_kind(
                "AMD Radeon RX Vega 8",
                Some(0x1002),
                Some(512 * 1024 * 1024),
                None
            ),
            GpuKind::Integrated
        );
        assert_eq!(
            classify_gpu_kind(
                "AMD Radeon RX Vega 64",
                Some(0x1002),
                Some(8 * 1024 * 1024 * 1024),
                None
            ),
            GpuKind::Dedicated
        );

        // Unmatched Vulkan iGPU reporting 16 GiB shared memory must remain Integrated.
        let unmatched = merge_gpu_info(&devices[..1], &[]);
        assert_eq!(unmatched.len(), 1);
        assert_eq!(
            unmatched[0].kind,
            GpuKind::Integrated,
            "unmatched AMD Radeon Graphics iGPU reporting 16 GiB shared RAM must not become Dedicated"
        );

        // Single SMBIOS row of soldered LPDDR5 must NOT assume 1 channel.
        let lpddr = vec![WmiMemoryModule {
            capacity_bytes: Some(16 * 1024 * 1024 * 1024),
            configured_clock_speed: Some(6400),
            speed: Some(6400),
            smbios_memory_type: Some(35), // LPDDR5
            memory_type: None,
            device_locator: Some("OnBoard".to_owned()),
            bank_label: None,
        }];
        let details = interpret_wmi_physical_memory(&lpddr);
        assert_eq!(details.memory_type.as_deref(), Some("LPDDR5"));
        assert_eq!(
            details.channels, None,
            "single soldered LPDDR5 SMBIOS row must not assume 1 channel"
        );
    }
}
