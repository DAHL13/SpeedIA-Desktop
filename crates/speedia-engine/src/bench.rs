//! `llama-bench` binary discovery, probing, and subprocess driver for Stage 5 autotuning.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use speedia_core::CoreError;
use speedia_core::engine_config::{SupportedFlags, parse_llama_version};
use speedia_core::gguf::ModelInfo;
use speedia_core::hardware::{HardwareFingerprint, parse_llama_list_devices};
use speedia_core::tuner::{
    BenchCapabilities, BenchFailureKind, BenchMeasurement, BenchRunParams, BenchRunner, TunerInput,
    TunerOptions, TunerOutcome, TunerProgressEvent, build_llama_bench_args, is_oom_output,
    parse_llama_bench_json, run_autotune,
};

use crate::EngineError;
use crate::discovery::{discover_engines, load_settings, resolve_active_server_binary};
use crate::download::load_installed_manifest;
use crate::job_object::ProcessJobGuard;
use crate::paths::SpeediaPaths;
use crate::probe::configure_background_command;

/// Probe summary for a discovered `llama-bench` executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BenchBinaryProbe {
    pub binary_path: PathBuf,
    pub capabilities: BenchCapabilities,
}

fn bench_exe_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "llama-bench.exe"
    } else {
        "llama-bench"
    }
}

/// Resolves a `llama-bench` executable from an explicit path (file or directory),
/// sibling of the active/discovered `llama-server`, or system `PATH`.
///
/// Enforces user acceptance if the resolved binary lives inside a SpeedIA-managed install dir.
pub fn resolve_bench_binary(
    paths: &SpeediaPaths,
    explicit: Option<&Path>,
) -> Result<PathBuf, EngineError> {
    let bench_name = bench_exe_name();

    let resolved = if let Some(path) = explicit {
        find_bench_near(path, bench_name).ok_or_else(|| EngineError::NotFound {
            engine: format!("llama-bench near '{}'", path.display()),
        })?
    } else {
        let from_active = resolve_active_server_binary(paths, None)
            .ok()
            .and_then(|srv| find_bench_near(&srv, bench_name));

        let from_discovered = if from_active.is_some() {
            from_active
        } else {
            let settings = load_settings(paths).unwrap_or_default();
            discover_engines(paths, &settings)
                .into_iter()
                .filter(|e| e.accepted)
                .find_map(|e| find_bench_near(&e.binary_path, bench_name))
        };

        from_discovered
            .or_else(|| find_bench_in_path(bench_name))
            .ok_or_else(|| EngineError::NotFound {
                engine: bench_name.to_owned(),
            })?
    };

    verify_bench_execution_allowed(paths, &resolved)?;
    Ok(resolved)
}

fn find_bench_near(path: &Path, bench_name: &str) -> Option<PathBuf> {
    if path.is_file() {
        let is_bench = path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_ascii_lowercase().contains("llama-bench"));
        if is_bench {
            return Some(path.to_path_buf());
        }
        if let Some(parent) = path.parent() {
            let sibling = parent.join(bench_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
        return None;
    }

    if path.is_dir() {
        let direct = path.join(bench_name);
        if direct.is_file() {
            return Some(direct);
        }
        let in_bin = path.join("build").join("bin").join(bench_name);
        if in_bin.is_file() {
            return Some(in_bin);
        }
    }
    None
}

fn find_bench_in_path(bench_name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bench_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn verify_bench_execution_allowed(
    paths: &SpeediaPaths,
    binary_path: &Path,
) -> Result<(), EngineError> {
    if !binary_path.is_file() {
        return Err(EngineError::NotFound {
            engine: binary_path.display().to_string(),
        });
    }
    let Ok(manifest) = load_installed_manifest(paths) else {
        return Ok(());
    };
    let target_canon =
        std::fs::canonicalize(binary_path).unwrap_or_else(|_| binary_path.to_path_buf());
    for entry in &manifest.entries {
        let dir_canon =
            std::fs::canonicalize(&entry.install_dir).unwrap_or_else(|_| entry.install_dir.clone());
        if target_canon.starts_with(&dir_canon) && !entry.accepted_by_user {
            return Err(EngineError::NotAccepted {
                path: binary_path.display().to_string(),
            });
        }
    }
    Ok(())
}

/// Probes `llama-bench` for `--version`, `--help`, and `--list-devices`.
pub fn probe_llama_bench(binary_path: &Path) -> Result<BenchBinaryProbe, EngineError> {
    if !binary_path.is_file() {
        return Err(EngineError::NotFound {
            engine: binary_path.display().to_string(),
        });
    }

    let version = run_simple_capture(binary_path, &["--version"], true)
        .ok()
        .and_then(|out| parse_llama_version(&out));

    let help_text = run_simple_capture(binary_path, &["--help"], true)?;
    let preliminary = BenchCapabilities::from_help(&help_text, version.clone(), Vec::new());

    let mut backend_set = BTreeSet::new();
    if preliminary.supported_flags.supports("--list-devices")
        && let Ok(devs_out) = run_simple_capture(binary_path, &["--list-devices"], false)
    {
        for dev in parse_llama_list_devices(&devs_out) {
            if !dev.backend.is_empty() {
                backend_set.insert(dev.backend);
            }
        }
    }
    if backend_set.is_empty() {
        backend_set.insert("cpu".to_owned());
    }

    let capabilities =
        BenchCapabilities::from_help(&help_text, version, backend_set.into_iter().collect());

    Ok(BenchBinaryProbe {
        binary_path: binary_path.to_path_buf(),
        capabilities,
    })
}

fn run_simple_capture(
    binary_path: &Path,
    args: &[&str],
    allow_help_exit: bool,
) -> Result<String, EngineError> {
    let mut cmd = Command::new(binary_path);
    cmd.args(args);
    configure_background_command(&mut cmd);

    let output = cmd.output().map_err(|err| {
        EngineError::Runtime(format!(
            "failed to execute '{}' {:?}: {err}",
            binary_path.display(),
            args
        ))
    })?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = if stderr.is_empty() {
        stdout.into_owned()
    } else if stdout.is_empty() {
        stderr.into_owned()
    } else {
        format!("{stdout}\n{stderr}")
    };

    if output.status.success()
        || (allow_help_exit
            && (combined.contains("--help")
                || combined.contains("--model")
                || combined.contains("--version")))
    {
        Ok(combined)
    } else {
        Err(EngineError::Runtime(format!(
            "'{}' {:?} exited with {}: {}",
            binary_path.display(),
            args,
            output.status,
            combined.trim()
        )))
    }
}

/// Subprocess driver executing `llama-bench` with Job Object containment,
/// cancellation, timeout enforcement, warmup handling, and OOM detection.
#[derive(Debug, Clone)]
pub struct LlamaBenchDriver {
    pub binary_path: PathBuf,
    pub capabilities: BenchCapabilities,
    pub cancel_flag: Arc<AtomicBool>,
}

impl LlamaBenchDriver {
    /// Creates a new driver around a probed `llama-bench` binary and shared cancellation flag.
    pub fn new(
        binary_path: PathBuf,
        capabilities: BenchCapabilities,
        cancel_flag: Arc<AtomicBool>,
    ) -> Self {
        Self {
            binary_path,
            capabilities,
            cancel_flag,
        }
    }

    fn execute_once(
        &self,
        args: &[String],
        deadline: Instant,
    ) -> Result<(String, String, u64), BenchFailureKind> {
        if self.cancel_flag.load(Ordering::SeqCst) {
            return Err(BenchFailureKind::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(BenchFailureKind::Timeout);
        }

        let started = Instant::now();
        let mut cmd = Command::new(&self.binary_path);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_background_command(&mut cmd);

        let mut child = cmd.spawn().map_err(|err| BenchFailureKind::ProcessError {
            detail: format!("failed to spawn '{}': {err}", self.binary_path.display()),
        })?;
        let job_guard = ProcessJobGuard::attach(&child).ok();

        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();

        let stdout_handle = thread::spawn(move || read_pipe_all(stdout_pipe));
        let stderr_handle = thread::spawn(move || read_pipe_all(stderr_pipe));

        let exit_status = loop {
            if self.cancel_flag.load(Ordering::SeqCst) {
                let _ = child.kill();
                let _ = child.wait();
                drop(job_guard);
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(BenchFailureKind::Cancelled);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                drop(job_guard);
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(BenchFailureKind::Timeout);
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => thread::sleep(Duration::from_millis(50)),
                Err(err) => {
                    let _ = child.kill();
                    drop(job_guard);
                    return Err(BenchFailureKind::ProcessError {
                        detail: format!("failed polling llama-bench: {err}"),
                    });
                }
            }
        };

        drop(job_guard);
        let stdout = stdout_handle.join().unwrap_or_default();
        let stderr = stderr_handle.join().unwrap_or_default();
        let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        if is_oom_output(&stderr, &stdout) {
            let detail = stderr
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("out of memory")
                .trim()
                .to_owned();
            return Err(BenchFailureKind::OutOfMemory { detail });
        }

        if !exit_status.success() {
            let tail = stderr
                .lines()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(" | ");
            return Err(BenchFailureKind::ProcessError {
                detail: format!("exit {exit_status}: {tail}"),
            });
        }

        Ok((stdout, stderr, elapsed_ms))
    }
}

impl BenchRunner for LlamaBenchDriver {
    fn capabilities(&self) -> &BenchCapabilities {
        &self.capabilities
    }

    fn run_bench(
        &self,
        params: &BenchRunParams,
        remaining_budget: Duration,
    ) -> Result<BenchMeasurement, BenchFailureKind> {
        let deadline = Instant::now() + remaining_budget;

        // If `llama-bench` lacks built-in warmup (no `--no-warmup` flag), run 1 discarded warmup first.
        if !self.capabilities.has_no_warmup {
            let mut warmup_params = params.clone();
            warmup_params.repetitions = 1;
            let warmup_args =
                build_llama_bench_args(&warmup_params, Some(&self.capabilities), false);
            let _ = self.execute_once(&warmup_args, deadline)?;
        }

        // When `--no-warmup` IS advertised, omitting it lets `llama-bench` execute its native
        // discarded warmup run inside the same model load before collecting `-r <n>` repetitions.
        let args = build_llama_bench_args(params, Some(&self.capabilities), false);
        let (stdout, stderr, elapsed_ms) = self.execute_once(&args, deadline)?;
        let mut meas = parse_llama_bench_json(&stdout).map_err(|err| match err {
            BenchFailureKind::InvalidOutput { detail } if is_oom_output(&stderr, &stdout) => {
                BenchFailureKind::OutOfMemory { detail }
            }
            other => other,
        })?;
        meas.elapsed_ms = elapsed_ms;
        meas.warmup_discarded = true;
        Ok(meas)
    }

    fn is_cancelled(&self) -> bool {
        self.cancel_flag.load(Ordering::SeqCst)
    }
}

fn read_pipe_all<R: std::io::Read>(pipe: Option<R>) -> String {
    let Some(reader) = pipe else {
        return String::new();
    };
    let mut out = String::new();
    let mut buf = BufReader::new(reader);
    let mut line = String::new();
    while let Ok(n) = buf.read_line(&mut line) {
        if n == 0 {
            break;
        }
        out.push_str(&line);
        line.clear();
    }
    out
}

/// Convenience helper orchestrating `llama-bench` probing and `speedia_core::tuner::run_autotune`.
#[allow(clippy::too_many_arguments)]
pub fn run_autotune_with_engine<F>(
    paths: &SpeediaPaths,
    explicit_bench_or_server_bin: Option<&Path>,
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    supported_server_flags: Option<&SupportedFlags>,
    options: TunerOptions,
    cancel_flag: Arc<AtomicBool>,
    on_progress: F,
) -> Result<TunerOutcome, EngineError>
where
    F: FnMut(TunerProgressEvent),
{
    paths.ensure_dirs()?;
    let bench_bin = resolve_bench_binary(paths, explicit_bench_or_server_bin)?;
    let probe = probe_llama_bench(&bench_bin)?;
    let driver = LlamaBenchDriver::new(
        probe.binary_path.clone(),
        probe.capabilities.clone(),
        cancel_flag,
    );
    let input = TunerInput {
        hardware,
        model,
        supported_server_flags,
        engine_version: probe.capabilities.version.as_deref(),
        binary_path: &probe.binary_path,
        options,
        cache_path: Some(paths.bench_cache_path()),
        checkpoint_path: Some(paths.tuner_checkpoint_path()),
    };

    run_autotune(&input, &driver, on_progress).map_err(|err| match err {
        CoreError::Validation(msg) | CoreError::Gguf(msg) => EngineError::InvalidConfig(msg),
        other => EngineError::Runtime(other.to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::download::{
        EngineBackend, INSTALLED_ENGINES_SCHEMA_V1, InstalledEngineEntry, InstalledEngineManifest,
        save_installed_manifest,
    };

    #[test]
    fn resolve_bench_binary_blocks_unaccepted_managed_install() {
        let root =
            std::env::temp_dir().join(format!("speedia_bench_accept_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let install_dir = paths.engines_dir.join("b13091-vulkan");
        std::fs::create_dir_all(&install_dir).expect("create install dir");
        let server = install_dir.join(if cfg!(target_os = "windows") {
            "llama-server.exe"
        } else {
            "llama-server"
        });
        let bench = install_dir.join(bench_exe_name());
        std::fs::write(&server, b"srv").expect("write server");
        std::fs::write(&bench, b"bench").expect("write bench");

        let manifest = InstalledEngineManifest {
            schema: INSTALLED_ENGINES_SCHEMA_V1.to_owned(),
            entries: vec![InstalledEngineEntry {
                id: "managed:b13091-vulkan".to_owned(),
                tag: "b13091".to_owned(),
                backend: EngineBackend::Vulkan,
                backend_detail: "vulkan".to_owned(),
                asset_name: "llama-b13091-bin-win-vulkan-x64.zip".to_owned(),
                install_dir,
                binary_path: server,
                sha256: "0".repeat(64),
                size_bytes: 3,
                accepted_by_user: false,
                installed_at_unix: 1,
            }],
        };
        save_installed_manifest(&paths, &manifest).expect("save manifest");

        let err = resolve_bench_binary(&paths, Some(&bench)).expect_err("must require acceptance");
        assert!(matches!(err, EngineError::NotAccepted { .. }));

        crate::download::accept_installed_engine(&paths, "managed:b13091-vulkan").expect("accept");
        let ok = resolve_bench_binary(&paths, Some(&bench)).expect("accepted bench resolves");
        assert_eq!(ok, bench);

        let _ = std::fs::remove_dir_all(&root);
    }
}
