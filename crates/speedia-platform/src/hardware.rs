//! Host hardware detection combining `sysinfo`, `Platform`, and optional engine devices.

use speedia_core::hardware::{
    CpuInfo, Detected, EngineDeviceInfo, GpuDetectionNoteCode, HARDWARE_SCHEMA_V1,
    HardwareFingerprint, OsInfo, PowerState, RamInfo, merge_gpu_info,
};
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};

use crate::{Platform, PowerSource};

/// Detects the current host's [`HardwareFingerprint`] without ever panicking.
///
/// Any property that cannot be determined is returned as [`Detected::Unknown`] with a reason.
pub fn detect_hardware(
    platform: &dyn Platform,
    engine_devices: Option<&[EngineDeviceInfo]>,
) -> HardwareFingerprint {
    let sys_result = System::new_with_specifics(
        RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::nothing())
            .with_memory(MemoryRefreshKind::everything()),
    );

    let (cpu_model, logical_cores, total_bytes, available_bytes) = match sys_result {
        Ok(mut sys) => {
            sys.refresh_cpu_list(CpuRefreshKind::nothing());
            sys.refresh_memory();

            let model = sys
                .cpus()
                .iter()
                .map(|cpu| cpu.brand().trim())
                .find(|brand| !brand.is_empty())
                .map(|brand| Detected::known(brand.to_owned()))
                .unwrap_or_else(|| Detected::unknown("CPU brand string not reported by sysinfo"));

            let logical_count = sys.cpus().len();
            let logical = if logical_count > 0 {
                Detected::known(logical_count)
            } else {
                Detected::unknown("Logical CPU count not reported by sysinfo")
            };

            let total_mem = sys.total_memory();
            let total = if total_mem > 0 {
                Detected::known(total_mem)
            } else {
                Detected::unknown("Total system RAM not reported by sysinfo")
            };

            let avail_mem = sys.available_memory();
            let avail = if avail_mem > 0 {
                Detected::known(avail_mem)
            } else {
                Detected::unknown("Available system RAM not reported by sysinfo")
            };

            (model, logical, total, avail)
        }
        Err(err) => {
            let reason = format!("sysinfo initialization failed: {err}");
            (
                Detected::unknown(reason.clone()),
                Detected::unknown(reason.clone()),
                Detected::unknown(reason.clone()),
                Detected::unknown(reason),
            )
        }
    };

    let physical_cores = System::physical_core_count()
        .ok()
        .filter(|&n| n > 0)
        .map(Detected::known)
        .unwrap_or_else(|| Detected::unknown("Physical core count not reported by OS"));

    let cpu = CpuInfo {
        model: cpu_model,
        arch: std::env::consts::ARCH.to_owned(),
        physical_cores,
        logical_cores,
        instruction_sets: detect_cpu_instruction_sets(),
    };

    let (speed_mts, channels, memory_type, module_count) =
        match platform.ram_hardware_details() {
            Ok(details) => (
                details.speed_mts.map(Detected::known).unwrap_or_else(|| {
                    Detected::unknown("RAM clock speed not reported by platform")
                }),
                details.channels.map(Detected::known).unwrap_or_else(|| {
                    Detected::unknown("RAM channel count could not be determined")
                }),
                details.memory_type.map(Detected::known).unwrap_or_else(|| {
                    Detected::unknown("RAM memory type not reported by platform")
                }),
                details
                    .module_count
                    .map(Detected::known)
                    .unwrap_or_else(|| Detected::unknown("RAM DIMM module count not reported")),
            ),
            Err(err) => {
                let reason = err.to_string();
                (
                    Detected::unknown(reason.clone()),
                    Detected::unknown(reason.clone()),
                    Detected::unknown(reason.clone()),
                    Detected::unknown(reason),
                )
            }
        };

    let ram = RamInfo {
        total_bytes,
        available_bytes,
        speed_mts,
        channels,
        memory_type,
        module_count,
    };

    let engine_list = engine_devices.unwrap_or(&[]);
    let (system_gpus, sys_gpu_err) = match platform.system_gpus() {
        Ok(list) => (list, None),
        Err(err) => (Vec::new(), Some(err.to_string())),
    };

    let gpus = merge_gpu_info(engine_list, &system_gpus);
    let (gpu_detection_note, gpu_detection_note_code) = if engine_devices.is_none() {
        match sys_gpu_err {
            Some(err) => (
                Some(format!(
                    "llama.cpp device probe unavailable; OS GPU detection also failed: {err}"
                )),
                Some(GpuDetectionNoteCode::ProbeAndOsFailed),
            ),
            None => (
                Some("Detected via OS graphics API (llama.cpp binary not probed yet)".to_owned()),
                Some(GpuDetectionNoteCode::OsApiFallback),
            ),
        }
    } else if engine_list.is_empty() {
        (
            Some("llama.cpp reported no GPU devices; falling back to OS GPU inventory".to_owned()),
            Some(GpuDetectionNoteCode::EngineReportedNoGpus),
        )
    } else {
        (None, None)
    };

    let os = OsInfo {
        family: std::env::consts::OS.to_owned(),
        name: System::long_os_version()
            .ok()
            .or_else(|| System::name().ok())
            .filter(|s| !s.trim().is_empty())
            .map(Detected::known)
            .unwrap_or_else(|| Detected::unknown("OS name not reported by sysinfo")),
        version: System::os_version()
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(Detected::known)
            .unwrap_or_else(|| Detected::unknown("OS version not reported by sysinfo")),
    };

    let power = match platform.power_source() {
        Ok(PowerSource::Ac) => Detected::known(PowerState::Ac),
        Ok(PowerSource::Battery) => Detected::known(PowerState::Battery),
        Ok(PowerSource::Unknown) => {
            Detected::unknown("OS reported unknown AC/battery power status")
        }
        Err(err) => Detected::unknown(err.to_string()),
    };

    HardwareFingerprint {
        schema: HARDWARE_SCHEMA_V1.to_owned(),
        cpu,
        ram,
        gpus,
        gpu_detection_note,
        gpu_detection_note_code,
        os,
        power,
    }
}

fn detect_cpu_instruction_sets() -> Vec<String> {
    let mut features = Vec::new();
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if std::arch::is_x86_feature_detected!("sse4.2") {
            features.push("sse4.2".to_owned());
        }
        if std::arch::is_x86_feature_detected!("avx") {
            features.push("avx".to_owned());
        }
        if std::arch::is_x86_feature_detected!("avx2") {
            features.push("avx2".to_owned());
        }
        if std::arch::is_x86_feature_detected!("fma") {
            features.push("fma".to_owned());
        }
        if std::arch::is_x86_feature_detected!("f16c") {
            features.push("f16c".to_owned());
        }
        if std::arch::is_x86_feature_detected!("avx512f") {
            features.push("avx512f".to_owned());
        }
        if std::arch::is_x86_feature_detected!("avx512vnni") {
            features.push("avx512vnni".to_owned());
        }
        if std::arch::is_x86_feature_detected!("avx512bf16") {
            features.push("avx512bf16".to_owned());
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        if std::arch::is_aarch64_feature_detected!("neon") {
            features.push("neon".to_owned());
        }
        if std::arch::is_aarch64_feature_detected!("fp16") {
            features.push("fp16".to_owned());
        }
        if std::arch::is_aarch64_feature_detected!("dotprod") {
            features.push("dotprod".to_owned());
        }
        if std::arch::is_aarch64_feature_detected!("i8mm") {
            features.push("i8mm".to_owned());
        }
    }
    features
}
