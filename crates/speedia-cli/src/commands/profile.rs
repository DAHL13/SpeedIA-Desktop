use std::path::Path;
use std::process::ExitCode;

use serde::Serialize;
use speedia_core::engine_config::SupportedFlags;
use speedia_core::gguf::{ModelInfo, read_model_info};
use speedia_core::hardware::HardwareFingerprint;
use speedia_core::heuristics::{HeuristicResult, suggest_config};
use speedia_core::profile::{Profile, ProfileStore, ResolvedProfile, builtin_goal_for_id};
use speedia_engine::{
    BenchCacheIdentity, BuiltinProfileResolution, BuiltinProfileResolutionRequest,
    BuiltinProfileSource, EngineProbeResult, PartialCacheNotice, SpeediaPaths,
    probe_llama_server_for_paths, resolve_active_server_binary, resolve_bench_cache_identity,
    resolve_builtin_profiles_with_cache,
};

use crate::args::ProfileCommand;
use crate::format::{format_profile_list_text, format_profile_suggest_text};
use crate::{gather_hardware_for_paths, load_cli_profiles, load_cli_settings, resolve_cli_paths};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CliProfileSource {
    Cache,
    Heuristic,
    Custom,
}

impl CliProfileSource {
    pub(crate) fn as_label(self) -> &'static str {
        match self {
            Self::Cache => "cache",
            Self::Heuristic => "heuristic",
            Self::Custom => "custom",
        }
    }
}

impl From<BuiltinProfileSource> for CliProfileSource {
    fn from(source: BuiltinProfileSource) -> Self {
        match source {
            BuiltinProfileSource::Cache => Self::Cache,
            BuiltinProfileSource::Heuristic => Self::Heuristic,
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct CliResolvedProfileEntry {
    #[serde(flatten)]
    pub(crate) resolved: ResolvedProfile,
    pub(crate) source: CliProfileSource,
}

#[derive(Debug, Serialize)]
pub(crate) struct ProfileListJsonOutput {
    pub(crate) active_profile_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) partial_cache: Option<PartialCacheNotice>,
    pub(crate) profiles: Vec<CliResolvedProfileEntry>,
}

pub(crate) struct CliEngineProbeContext {
    pub(crate) server_probe: Option<EngineProbeResult>,
    pub(crate) cache_identity: BenchCacheIdentity,
}

pub(crate) struct CliProfileResolutionContext<'a> {
    pub(crate) paths: &'a SpeediaPaths,
    pub(crate) hardware: &'a HardwareFingerprint,
    pub(crate) model: Option<&'a ModelInfo>,
    pub(crate) server_probe: Option<&'a EngineProbeResult>,
    pub(crate) cache_identity: &'a BenchCacheIdentity,
    pub(crate) host: &'a str,
    pub(crate) port: u16,
}

pub(crate) struct ResolvedCliProfile {
    pub(crate) profile: Profile,
    pub(crate) source: CliProfileSource,
    pub(crate) partial_cache: Option<PartialCacheNotice>,
}

pub(crate) fn resolve_cli_engine_probe_context(
    paths: &SpeediaPaths,
    engine_bin: Option<&Path>,
) -> CliEngineProbeContext {
    let resolved_server = resolve_active_server_binary(paths, engine_bin).ok();
    let server_probe = resolved_server
        .as_deref()
        .and_then(|bin| probe_llama_server_for_paths(paths, bin).ok());
    let cache_identity = resolve_bench_cache_identity(
        paths,
        resolved_server.as_deref().or(engine_bin),
        server_probe.as_ref(),
    );
    CliEngineProbeContext {
        server_probe,
        cache_identity,
    }
}

pub(crate) fn resolve_supported_flags(
    paths: &SpeediaPaths,
    engine_bin: Option<&Path>,
) -> Option<SupportedFlags> {
    let bin = resolve_active_server_binary(paths, engine_bin).ok()?;
    probe_llama_server_for_paths(paths, &bin)
        .ok()
        .map(|r| r.supported_flags)
}

pub(crate) fn resolve_cli_builtin_profiles(
    ctx: &CliProfileResolutionContext<'_>,
) -> BuiltinProfileResolution {
    let resolution = resolve_builtin_profiles_with_cache(&BuiltinProfileResolutionRequest {
        paths: ctx.paths,
        hardware: ctx.hardware,
        model: ctx.model,
        supported_flags: ctx.server_probe.map(|p| &p.supported_flags),
        cache_identity: ctx.cache_identity,
        host: ctx.host,
        port: ctx.port,
        allow_kv_quality_loss: false,
        bench_io_lock: None,
    });
    if let Some(msg) = &resolution.cache_warning {
        eprintln!("Warning: {msg}");
    }
    resolution
}

pub(crate) fn resolve_profile_by_id(
    store: &ProfileStore,
    id_or_shorthand: &str,
    ctx: &CliProfileResolutionContext<'_>,
) -> Result<ResolvedCliProfile, String> {
    if let Some(goal) = builtin_goal_for_id(id_or_shorthand) {
        let builtins = resolve_cli_builtin_profiles(ctx);
        let source = CliProfileSource::from(builtins.source_for_goal(goal));
        let partial_cache = if source == CliProfileSource::Cache {
            builtins.partial_cache.clone()
        } else {
            None
        };
        return builtins
            .profiles
            .into_iter()
            .find(|r| r.profile.goal == goal)
            .map(|r| ResolvedCliProfile {
                profile: r.profile,
                source,
                partial_cache,
            })
            .ok_or_else(|| "built-in profile not found".to_owned());
    }
    store
        .custom_profiles
        .iter()
        .find(|p| p.id == id_or_shorthand)
        .cloned()
        .map(|profile| ResolvedCliProfile {
            profile,
            source: CliProfileSource::Custom,
            partial_cache: None,
        })
        .ok_or_else(|| format!("profile '{id_or_shorthand}' not found"))
}

pub(crate) fn handle_profile_command(action: ProfileCommand) -> ExitCode {
    let Ok(paths) = resolve_cli_paths() else {
        return ExitCode::FAILURE;
    };
    match action {
        ProfileCommand::List {
            model,
            engine_bin,
            json,
        } => {
            let store = load_cli_profiles(&paths);
            let settings = load_cli_settings(&paths);
            let model_info = match model.as_deref() {
                Some(path) => match read_model_info(path) {
                    Ok(m) => Some(m),
                    Err(err) => {
                        eprintln!("Error reading model '{}': {err}", path.display());
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            let hardware = gather_hardware_for_paths(&paths, engine_bin.as_deref());
            let probe_ctx = resolve_cli_engine_probe_context(&paths, engine_bin.as_deref());
            let resolution_ctx = CliProfileResolutionContext {
                paths: &paths,
                hardware: &hardware,
                model: model_info.as_ref(),
                server_probe: probe_ctx.server_probe.as_ref(),
                cache_identity: &probe_ctx.cache_identity,
                host: &settings.host,
                port: settings.port,
            };
            let builtin_resolution = resolve_cli_builtin_profiles(&resolution_ctx);
            let partial_cache = builtin_resolution.partial_cache.clone();
            let has_cached_builtins = !builtin_resolution.hydrated_goals.is_empty();
            let mut profiles: Vec<CliResolvedProfileEntry> = builtin_resolution
                .into_profiles_with_source()
                .into_iter()
                .map(|(resolved, source)| CliResolvedProfileEntry {
                    resolved,
                    source: source.into(),
                })
                .collect();
            for custom in &store.custom_profiles {
                profiles.push(CliResolvedProfileEntry {
                    resolved: ResolvedProfile {
                        profile: custom.clone(),
                        plan: None,
                        notes: Vec::new(),
                    },
                    source: CliProfileSource::Custom,
                });
            }
            let active_profile_id = store.resolve_active_profile_id();
            if json {
                let output = ProfileListJsonOutput {
                    active_profile_id,
                    partial_cache,
                    profiles,
                };
                match serde_json::to_string_pretty(&output) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize profiles: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print!(
                    "{}",
                    format_profile_list_text(
                        &active_profile_id,
                        &profiles,
                        model_info.is_some(),
                        has_cached_builtins,
                        partial_cache.as_ref(),
                    )
                );
            }
            ExitCode::SUCCESS
        }
        ProfileCommand::Suggest {
            model,
            goal,
            engine_bin,
            json,
        } => {
            let model_info = match read_model_info(&model) {
                Ok(m) => m,
                Err(err) => {
                    eprintln!("Error reading model '{}': {err}", model.display());
                    return ExitCode::FAILURE;
                }
            };
            let settings = load_cli_settings(&paths);
            let hardware = gather_hardware_for_paths(&paths, engine_bin.as_deref());
            let supported = resolve_supported_flags(&paths, engine_bin.as_deref());
            let result: HeuristicResult = suggest_config(
                &hardware,
                Some(&model_info),
                goal.into(),
                supported.as_ref(),
                &settings.host,
                settings.port,
            );
            if json {
                match serde_json::to_string_pretty(&result) {
                    Ok(out) => println!("{out}"),
                    Err(err) => {
                        eprintln!("Failed to serialize suggestion: {err}");
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                print!("{}", format_profile_suggest_text(&result));
            }
            ExitCode::SUCCESS
        }
        ProfileCommand::Use { id } => {
            let mut store = load_cli_profiles(&paths);
            let canonical = if let Some(goal) = builtin_goal_for_id(&id) {
                speedia_core::profile::builtin_id_for_goal(goal).to_owned()
            } else if store.custom_profiles.iter().any(|p| p.id == id) {
                id
            } else {
                eprintln!("Profile '{id}' was not found.");
                return ExitCode::FAILURE;
            };
            store.active_profile_id = canonical.clone();
            if let Err(err) = store.save_to_path(&paths.profiles_path()) {
                eprintln!("Failed to save active profile: {err}");
                return ExitCode::FAILURE;
            }
            println!("Active profile set to '{canonical}'.");
            ExitCode::SUCCESS
        }
        ProfileCommand::Export {
            id,
            output,
            model,
            engine_bin,
        } => {
            let store = load_cli_profiles(&paths);
            let settings = load_cli_settings(&paths);
            let model_info = match model.as_deref() {
                Some(path) => match read_model_info(path) {
                    Ok(m) => Some(m),
                    Err(err) => {
                        eprintln!("Error reading model '{}': {err}", path.display());
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            let hardware = gather_hardware_for_paths(&paths, engine_bin.as_deref());
            let probe_ctx = resolve_cli_engine_probe_context(&paths, engine_bin.as_deref());
            let resolution_ctx = CliProfileResolutionContext {
                paths: &paths,
                hardware: &hardware,
                model: model_info.as_ref(),
                server_probe: probe_ctx.server_probe.as_ref(),
                cache_identity: &probe_ctx.cache_identity,
                host: &settings.host,
                port: settings.port,
            };
            let profile = match resolve_profile_by_id(&store, &id, &resolution_ctx) {
                Ok(resolved) => resolved.profile,
                Err(err) => {
                    eprintln!("Export failed: {err}");
                    return ExitCode::FAILURE;
                }
            };
            if let Err(err) = profile.export_to_path(&output) {
                eprintln!("Failed to write '{}': {err}", output.display());
                return ExitCode::FAILURE;
            }
            println!(
                "Exported profile '{}' to '{}'.",
                profile.id,
                output.display()
            );
            ExitCode::SUCCESS
        }
        ProfileCommand::Import { input } => {
            let profile = match Profile::import_from_path(&input) {
                Ok(p) => p,
                Err(err) => {
                    eprintln!("Invalid profile file '{}': {err}", input.display());
                    return ExitCode::FAILURE;
                }
            };
            let mut store = load_cli_profiles(&paths);
            let assigned_id = match store.import_profile(profile) {
                Ok(id) => id,
                Err(err) => {
                    eprintln!("Import failed: {err}");
                    return ExitCode::FAILURE;
                }
            };
            if let Err(err) = store.save_to_path(&paths.profiles_path()) {
                eprintln!("Failed to save profiles: {err}");
                return ExitCode::FAILURE;
            }
            println!("Imported profile as '{assigned_id}'.");
            ExitCode::SUCCESS
        }
    }
}
