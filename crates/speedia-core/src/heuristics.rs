//! Initial heuristic starting points (Section 6.6) before real benchmarking (Stage 5).

use serde::{Deserialize, Serialize};

use crate::OptimizationGoal;
use crate::catalog::ParamCatalog;
use crate::engine_config::{ENGINE_CONFIG_SCHEMA_V1, EngineConfig, FlashAttnMode, SupportedFlags};
use crate::gguf::ModelInfo;
use crate::hardware::{HardwareFingerprint, PowerState};
use crate::planner::{KvCacheType, MemoryPlan, PlanRequest, plan_memory};

/// Machine-readable explanation codes emitted by [`suggest_config`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HeuristicNoteCode {
    BatteryThreadsReduced,
    ContextCappedByPlanner,
    ContextCappedByModel,
    FlashAttnUnsupported,
    MemoryLockEnabled,
    MemoryLockSkippedTight,
    MoeCpuOffloadEnabled,
    ModelDoesNotFit,
    LightweightReducedThreads,
}

/// Structured note explaining why a heuristic selected a particular value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeuristicNote {
    pub code: HeuristicNoteCode,
    pub message: String,
}

/// Complete heuristic recommendation for a hardware/model/goal combination.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeuristicResult {
    pub goal: OptimizationGoal,
    pub config: EngineConfig,
    pub plan: Option<MemoryPlan>,
    pub notes: Vec<HeuristicNote>,
}

/// Suggests CPU thread count (`-t`) from physical core count, power source, and goal.
///
/// Returns `(threads, reduced_for_battery)`.
pub fn suggest_threads(hardware: &HardwareFingerprint, goal: OptimizationGoal) -> (u32, bool) {
    let base_physical = hardware
        .cpu
        .physical_cores
        .as_option()
        .copied()
        .map(|n| n as u32)
        .filter(|&n| n > 0)
        .or_else(|| {
            hardware
                .cpu
                .logical_cores
                .as_option()
                .copied()
                .map(|n| ((n as u32) / 2).max(1))
        })
        .unwrap_or(4);

    let on_battery = matches!(
        hardware.power.as_option().copied(),
        Some(PowerState::Battery)
    );
    let after_power = if on_battery {
        let reduction = if base_physical >= 6 {
            2
        } else if base_physical >= 3 {
            1
        } else {
            0
        };
        base_physical.saturating_sub(reduction).max(1)
    } else {
        base_physical
    };
    let reduced_for_battery = on_battery && after_power < base_physical;

    let final_threads = match goal {
        OptimizationGoal::Lightweight => after_power
            .div_ceil(2)
            .clamp(1, after_power.saturating_sub(1).max(1)),
        OptimizationGoal::Fast | OptimizationGoal::LongContext => after_power,
    };

    (final_threads, reduced_for_battery)
}

fn supports_param(param_id: &str, supported_flags: Option<&SupportedFlags>) -> bool {
    let Some(sf) = supported_flags else {
        return true;
    };
    let Some(def) = ParamCatalog::default_catalog().get(param_id) else {
        return false;
    };
    def.aliases.iter().any(|alias| sf.supports(alias))
}

/// Computes an initial [`EngineConfig`] and optional [`MemoryPlan`] following Section 6.6 heuristics.
///
/// Enforces the `param_catalog.json` minimum `ctx_size` (`128`) whenever `model.metadata.context_length >= 128`.
/// For tiny models with `context_length < 128`, `config.ctx_size` is left as `None` (omitting `-c`)
/// so `llama-server` uses the model's native trained context while `EngineConfig::validate()` stays valid.
pub fn suggest_config(
    hardware: &HardwareFingerprint,
    model: Option<&ModelInfo>,
    goal: OptimizationGoal,
    supported_flags: Option<&SupportedFlags>,
    host: &str,
    port: u16,
) -> HeuristicResult {
    let mut notes = Vec::new();
    let (threads, battery_reduced) = suggest_threads(hardware, goal);
    if battery_reduced {
        notes.push(HeuristicNote {
            code: HeuristicNoteCode::BatteryThreadsReduced,
            message: format!(
                "Reduced CPU threads to {threads} because the system is running on battery."
            ),
        });
    }
    if goal == OptimizationGoal::Lightweight {
        notes.push(HeuristicNote {
            code: HeuristicNoteCode::LightweightReducedThreads,
            message: format!(
                "Using {threads} CPU threads to limit heat, fan noise, and power draw."
            ),
        });
    }

    let flash_attn = if supports_param("flash_attn", supported_flags) {
        Some(FlashAttnMode::On)
    } else {
        notes.push(HeuristicNote {
            code: HeuristicNoteCode::FlashAttnUnsupported,
            message: "Installed llama.cpp binary does not advertise Flash Attention (-fa)."
                .to_owned(),
        });
        None
    };

    let supports_kv = supports_param("cache_type_k", supported_flags)
        && supports_param("cache_type_v", supported_flags);

    let (kv_type, cache_type_k, cache_type_v, goal_ctx_cap, fallback_ctx_no_model) = match goal {
        OptimizationGoal::Fast => (KvCacheType::F16, None, None, 8192_u32, 8192_u32),
        OptimizationGoal::LongContext => {
            if supports_kv {
                (
                    KvCacheType::Q8_0,
                    Some(KvCacheType::Q8_0),
                    Some(KvCacheType::Q8_0),
                    32768_u32,
                    16384_u32,
                )
            } else {
                (KvCacheType::F16, None, None, 32768_u32, 16384_u32)
            }
        }
        OptimizationGoal::Lightweight => {
            if supports_kv {
                (
                    KvCacheType::Q8_0,
                    Some(KvCacheType::Q8_0),
                    Some(KvCacheType::Q8_0),
                    2048_u32,
                    2048_u32,
                )
            } else {
                (KvCacheType::F16, None, None, 2048_u32, 2048_u32)
            }
        }
    };

    // Minimum `-c` accepted by `param_catalog.json` and `EngineConfig::validate()`.
    const MIN_CATALOG_CTX_SIZE: u32 = 128;

    let (ctx_size, batch_ctx_bound, plan, gpu_layers, no_mmap, mlock, cpu_moe) = if let Some(
        model_info,
    ) = model
    {
        let model_max_ctx = model_info.metadata.context_length.max(1);
        let probe_plan = plan_memory(
            hardware,
            model_info,
            &PlanRequest {
                target_ctx: Some(model_max_ctx.min(goal_ctx_cap)),
                kv_cache_type: kv_type,
                goal: Some(goal),
            },
        );

        let (chosen_ctx_opt, chosen_plan_ctx) = if model_max_ctx < MIN_CATALOG_CTX_SIZE {
            // Keep `ctx_size = None` so tiny models (<128 tokens) rely on their trained
            // default instead of violating the catalog minimum of 128.
            if probe_plan.max_context_tokens == 0 {
                notes.push(HeuristicNote {
                        code: HeuristicNoteCode::ModelDoesNotFit,
                        message:
                            "Model exceeds the 90% safe memory budget; using a minimal fallback context."
                                .to_owned(),
                    });
                (None, model_max_ctx)
            } else {
                if model_max_ctx < goal_ctx_cap {
                    notes.push(HeuristicNote {
                        code: HeuristicNoteCode::ContextCappedByModel,
                        message: format!(
                            "Context capped at the model's trained limit ({model_max_ctx} tokens)."
                        ),
                    });
                }
                (
                    None,
                    model_max_ctx.min(probe_plan.max_context_tokens).max(1),
                )
            }
        } else if probe_plan.max_context_tokens == 0 {
            notes.push(HeuristicNote {
                code: HeuristicNoteCode::ModelDoesNotFit,
                message:
                    "Model exceeds the 90% safe memory budget; using a minimal fallback context."
                        .to_owned(),
            });
            let fallback = match goal {
                OptimizationGoal::Fast => 2048,
                OptimizationGoal::LongContext => 4096,
                OptimizationGoal::Lightweight => 1024,
            };
            let ctx = model_max_ctx.min(fallback).max(MIN_CATALOG_CTX_SIZE);
            (Some(ctx), ctx)
        } else {
            let capped = model_max_ctx
                .min(probe_plan.max_context_tokens)
                .min(goal_ctx_cap);
            let ctx = capped.max(MIN_CATALOG_CTX_SIZE);
            if model_max_ctx < goal_ctx_cap && capped == model_max_ctx {
                notes.push(HeuristicNote {
                    code: HeuristicNoteCode::ContextCappedByModel,
                    message: format!(
                        "Context capped at the model's trained limit ({model_max_ctx} tokens)."
                    ),
                });
            } else if probe_plan.max_context_tokens < goal_ctx_cap
                && capped == probe_plan.max_context_tokens
            {
                notes.push(HeuristicNote {
                    code: HeuristicNoteCode::ContextCappedByPlanner,
                    message: format!(
                        "Context capped at {ctx} tokens to fit safely in available memory.",
                    ),
                });
            }
            (Some(ctx), ctx)
        };

        let final_plan = plan_memory(
            hardware,
            model_info,
            &PlanRequest {
                target_ctx: Some(chosen_plan_ctx),
                kv_cache_type: kv_type,
                goal: Some(goal),
            },
        );

        let (no_mmap, mlock) = match goal {
            OptimizationGoal::Fast => {
                if final_plan.recommendations.suggested_mlock {
                    notes.push(HeuristicNote {
                        code: HeuristicNoteCode::MemoryLockEnabled,
                        message:
                            "Model fits with ample RAM headroom; enabled --no-mmap and --mlock."
                                .to_owned(),
                    });
                    (true, true)
                } else {
                    notes.push(HeuristicNote {
                            code: HeuristicNoteCode::MemoryLockSkippedTight,
                            message: "Skipped --no-mmap and --mlock because required RAM exceeds 70% of available RAM (headroom below 30%)."
                                .to_owned(),
                        });
                    (false, false)
                }
            }
            OptimizationGoal::LongContext | OptimizationGoal::Lightweight => (false, false),
        };

        let cpu_moe = final_plan.recommendations.suggested_cpu_moe;
        if cpu_moe {
            notes.push(HeuristicNote {
                code: HeuristicNoteCode::MoeCpuOffloadEnabled,
                message: "Enabled --cpu-moe to keep routed MoE experts in system RAM.".to_owned(),
            });
        }

        let gpu_layers = final_plan.recommendations.suggested_gpu_layers;
        (
            chosen_ctx_opt,
            chosen_plan_ctx,
            Some(final_plan),
            gpu_layers,
            no_mmap,
            mlock,
            cpu_moe,
        )
    } else {
        (
            Some(fallback_ctx_no_model),
            fallback_ctx_no_model,
            None,
            None,
            false,
            false,
            false,
        )
    };

    let (batch_size, ubatch_size) = match goal {
        OptimizationGoal::Fast => (
            Some(2048.min(batch_ctx_bound)),
            Some(512.min(batch_ctx_bound)),
        ),
        OptimizationGoal::LongContext => (
            Some(1024.min(batch_ctx_bound)),
            Some(512.min(batch_ctx_bound)),
        ),
        OptimizationGoal::Lightweight => (
            Some(512.min(batch_ctx_bound)),
            Some(256.min(batch_ctx_bound)),
        ),
    };

    let config = EngineConfig {
        schema: ENGINE_CONFIG_SCHEMA_V1.to_owned(),
        model_path: model.map(|m| m.path.clone()).unwrap_or_default(),
        host: host.to_owned(),
        port,
        threads: Some(threads),
        gpu_layers,
        ctx_size,
        batch_size,
        ubatch_size,
        flash_attn,
        cache_type_k,
        cache_type_v,
        no_mmap,
        mlock,
        no_op_offload: false,
        cpu_moe,
        n_cpu_moe: None,
        override_tensors: Vec::new(),
        metrics: false,
    };

    HeuristicResult {
        goal,
        config,
        plan,
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_config::parse_llama_help;
    use crate::gguf::{GgufMetadata, QuantizationType};
    use crate::hardware::{CpuInfo, Detected, GpuInfo, GpuKind, GpuSource, OsInfo, RamInfo};
    use crate::planner::FitStatus;

    fn sample_hardware(
        ram_avail_gib: u64,
        power: PowerState,
        dedicated_vram_gib: Option<u64>,
    ) -> HardwareFingerprint {
        let mut gpus = Vec::new();
        if let Some(vram) = dedicated_vram_gib {
            gpus.push(GpuInfo {
                name: "NVIDIA GeForce RTX 4070".to_owned(),
                vendor: Some("NVIDIA".to_owned()),
                kind: GpuKind::Dedicated,
                vram_total_bytes: Detected::known(vram * 1024 * 1024 * 1024),
                vram_free_bytes: Detected::known(vram * 1024 * 1024 * 1024),
                shared_memory_bytes: Detected::known(8 * 1024 * 1024 * 1024),
                backend: Detected::known("cuda".to_owned()),
                engine_device_id: Some("CUDA0".to_owned()),
                source: GpuSource::Merged,
            });
        }
        HardwareFingerprint {
            schema: crate::hardware::HARDWARE_SCHEMA_V1.to_owned(),
            cpu: CpuInfo {
                model: Detected::known("Test CPU".to_owned()),
                arch: "x86_64".to_owned(),
                physical_cores: Detected::known(8),
                logical_cores: Detected::known(16),
                instruction_sets: vec!["avx2".to_owned()],
            },
            ram: RamInfo {
                total_bytes: Detected::known(32 * 1024 * 1024 * 1024),
                available_bytes: Detected::known(ram_avail_gib * 1024 * 1024 * 1024),
                speed_mts: Detected::known(3200),
                channels: Detected::known(2),
                memory_type: Detected::known("DDR4".to_owned()),
                module_count: Detected::known(2),
            },
            gpus,
            gpu_detection_note: None,
            gpu_detection_note_code: None,
            os: OsInfo {
                family: "windows".to_owned(),
                name: Detected::known("Windows 11".to_owned()),
                version: Detected::known("26300".to_owned()),
            },
            power: Detected::known(power),
        }
    }

    fn sample_model(size_gib: u64, context_length: u32, moe_experts: Option<u32>) -> ModelInfo {
        ModelInfo {
            schema: crate::gguf::MODEL_SCHEMA_V1.to_owned(),
            path: "C:\\models\\demo.gguf".to_owned(),
            file_size_bytes: size_gib * 1024 * 1024 * 1024,
            fast_hash: "abc123".to_owned(),
            metadata: GgufMetadata {
                version: 3,
                tensor_count: 291,
                metadata_kv_count: 20,
                architecture: "llama".to_owned(),
                name: Some("Demo Model".to_owned()),
                size_label: None,
                general_type: None,
                file_type: Some(15),
                quantization: QuantizationType::Q4KM,
                quantization_version: Some(2),
                n_layer: 32,
                n_embd: 4096,
                n_head: 32,
                n_head_kv: 8,
                key_length: Some(128),
                value_length: Some(128),
                context_length,
                sliding_window: None,
                expert_count: moe_experts,
                expert_used_count: moe_experts.map(|_| 2),
                split_count: None,
                split_no: None,
            },
            split_files_found: None,
            split_files_missing: None,
        }
    }

    #[test]
    fn threads_reduce_on_battery_and_lightweight() {
        let ac_hw = sample_hardware(24, PowerState::Ac, None);
        let bat_hw = sample_hardware(24, PowerState::Battery, None);

        assert_eq!(suggest_threads(&ac_hw, OptimizationGoal::Fast), (8, false));
        assert_eq!(suggest_threads(&bat_hw, OptimizationGoal::Fast), (6, true));
        assert_eq!(
            suggest_threads(&ac_hw, OptimizationGoal::Lightweight),
            (4, false)
        );
        assert_eq!(
            suggest_threads(&bat_hw, OptimizationGoal::Lightweight),
            (3, true)
        );
    }

    #[test]
    fn fast_goal_caps_ctx_at_8192_and_gates_mlock_on_headroom() {
        let roomy_hw = sample_hardware(24, PowerState::Ac, None);
        let small_model = sample_model(2, 131072, None);
        let roomy_res = suggest_config(
            &roomy_hw,
            Some(&small_model),
            OptimizationGoal::Fast,
            None,
            "127.0.0.1",
            8080,
        );
        assert_eq!(roomy_res.config.ctx_size, Some(8192));
        assert_eq!(roomy_res.config.threads, Some(8));
        assert_eq!(roomy_res.config.flash_attn, Some(FlashAttnMode::On));
        assert!(roomy_res.config.no_mmap);
        assert!(roomy_res.config.mlock);
        assert_eq!(
            roomy_res.plan.as_ref().map(|p| p.status),
            Some(FitStatus::Fits)
        );

        // Tighter RAM: still fits (<= 90% budget), but exceeds 70% of available RAM so no_mmap/mlock stay off.
        let tight_hw = sample_hardware(10, PowerState::Ac, None);
        let med_model = sample_model(6, 131072, None);
        let tight_res = suggest_config(
            &tight_hw,
            Some(&med_model),
            OptimizationGoal::Fast,
            None,
            "127.0.0.1",
            8080,
        );
        assert!(!tight_res.config.no_mmap);
        assert!(!tight_res.config.mlock);
    }

    #[test]
    fn long_context_and_lightweight_and_gpu_and_moe_and_unsupported_fa() {
        let gpu_hw = sample_hardware(24, PowerState::Ac, Some(8));
        let moe_model = sample_model(12, 32768, Some(8));
        let no_fa_help = "\
  -m, --model FNAME
  --host HOST
  --port PORT
  -ctk, --cache-type-k TYPE
  -ctv, --cache-type-v TYPE
";
        let supported = parse_llama_help(no_fa_help);

        let long_res = suggest_config(
            &gpu_hw,
            Some(&moe_model),
            OptimizationGoal::LongContext,
            Some(&supported),
            "127.0.0.1",
            8080,
        );
        assert_eq!(long_res.config.flash_attn, None);
        assert_eq!(long_res.config.cache_type_k, Some(KvCacheType::Q8_0));
        assert_eq!(long_res.config.cache_type_v, Some(KvCacheType::Q8_0));
        assert!(long_res.config.gpu_layers.is_some());
        assert!(long_res.config.cpu_moe);
        assert!(!long_res.config.mlock);
        assert!(
            long_res
                .notes
                .iter()
                .any(|n| n.code == HeuristicNoteCode::FlashAttnUnsupported)
        );

        let light_res = suggest_config(
            &gpu_hw,
            Some(&moe_model),
            OptimizationGoal::Lightweight,
            Some(&supported),
            "127.0.0.1",
            8080,
        );
        assert_eq!(light_res.config.ctx_size, Some(2048));
        assert_eq!(light_res.config.batch_size, Some(512));
        assert_eq!(light_res.config.ubatch_size, Some(256));
    }

    #[test]
    fn memory_lock_skipped_note_states_exceeds_70_percent_not_headroom_below_70() {
        let tight_hw = sample_hardware(10, PowerState::Ac, None);
        let model = sample_model(6, 8192, None);
        let res = suggest_config(
            &tight_hw,
            Some(&model),
            OptimizationGoal::Fast,
            None,
            "127.0.0.1",
            8080,
        );
        let note = res
            .notes
            .iter()
            .find(|n| n.code == HeuristicNoteCode::MemoryLockSkippedTight)
            .expect("expected MemoryLockSkippedTight note");
        assert!(
            !note.message.contains("headroom is below the 70%"),
            "inverted mlock wording: {}",
            note.message
        );
        assert!(
            note.message.contains("exceeds 70%") && note.message.contains("30%"),
            "expected accurate usage/headroom wording, got: {}",
            note.message
        );
    }

    #[test]
    fn tiny_context_and_minimal_memory_profiles_always_pass_validation_and_build_command() {
        use crate::engine_config::build_command;
        use crate::profile::resolve_builtin_profiles;

        let roomy_hw = sample_hardware(16, PowerState::Ac, None);
        let tiny_ctx_model = sample_model(1, 64, None);
        let tiny_profiles =
            resolve_builtin_profiles(&roomy_hw, Some(&tiny_ctx_model), None, "127.0.0.1", 8080);
        for resolved in &tiny_profiles {
            resolved
                .profile
                .config
                .validate()
                .expect("tiny context_length (<128) builtin profile must pass validate()");
            build_command("llama-server.exe", &resolved.profile.config, None)
                .expect("tiny context_length (<128) builtin profile must build command");
        }

        // Minimal memory where planner `max_context_tokens` falls strictly inside 1..128.
        let min_hw = sample_hardware(4, PowerState::Ac, None);
        let mut tight_model = sample_model(3, 8192, None);
        tight_model.file_size_bytes = 3_215_000_000; // leaves ~47 tokens of KV headroom (< 128)
        let check_plan = plan_memory(
            &min_hw,
            &tight_model,
            &PlanRequest {
                target_ctx: Some(8192),
                kv_cache_type: KvCacheType::F16,
                goal: Some(OptimizationGoal::Fast),
            },
        );
        assert!(
            (1..128).contains(&check_plan.max_context_tokens),
            "expected test setup max_context_tokens in 1..128, got {}",
            check_plan.max_context_tokens
        );

        let tight_profiles =
            resolve_builtin_profiles(&min_hw, Some(&tight_model), None, "127.0.0.1", 8080);
        for resolved in &tight_profiles {
            resolved
                .profile
                .config
                .validate()
                .expect("minimal-memory builtin profile must pass validate()");
            assert!(
                resolved.profile.config.ctx_size.is_some_and(|c| c >= 128),
                "minimal-memory profile for model_max_ctx >= 128 must enforce ctx_size >= 128, got {:?}",
                resolved.profile.config.ctx_size
            );
            build_command("llama-server.exe", &resolved.profile.config, None)
                .expect("minimal-memory builtin profile must build command");
        }
    }
}
