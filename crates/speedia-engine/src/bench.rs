//! `llama-bench` binary discovery, probing, and subprocess driver for Stage 5 autotuning.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use speedia_core::CoreError;
use speedia_core::engine_config::{SupportedFlags, parse_llama_version};
use speedia_core::gguf::ModelInfo;
use speedia_core::hardware::{HardwareFingerprint, parse_llama_list_devices};
use speedia_core::tuner::{
    BenchCapabilities, BenchFailureKind, BenchMeasurement, BenchRunParams, BenchRunner,
    DEFAULT_TRIAL_TIMEOUT_SECS, MAX_TIME_BUDGET_SECS, TunerInput, TunerOptions, TunerOutcome,
    TunerProgressEvent, build_llama_bench_args, is_oom_output, parse_llama_bench_json,
    run_autotune_with_io_lock,
};

use speedia_platform::InstanceLock;

use crate::EngineError;
use crate::discovery::{
    ApprovedEngineBinary, discover_engines, load_settings_or_quarantine,
    resolve_active_server_binary,
};
use crate::job_object::ProcessJobGuard;
use crate::paths::SpeediaPaths;
use crate::probe::{DEFAULT_PROBE_TIMEOUT, configure_background_command, run_probe_command};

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

/// Resolves and verifies an [`ApprovedEngineBinary`] for `llama-bench`.
pub fn resolve_approved_bench_binary(
    paths: &SpeediaPaths,
    explicit: Option<&Path>,
) -> Result<ApprovedEngineBinary, EngineError> {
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
            let (settings, _) = load_settings_or_quarantine(paths);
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

    ApprovedEngineBinary::verify(paths, &resolved)
}

/// Resolves a `llama-bench` executable from an explicit path (file or directory),
/// sibling of the active/discovered `llama-server`, or system `PATH`.
///
/// Enforces fail-closed user acceptance if the resolved binary lives inside a managed install dir.
pub fn resolve_bench_binary(
    paths: &SpeediaPaths,
    explicit: Option<&Path>,
) -> Result<PathBuf, EngineError> {
    resolve_approved_bench_binary(paths, explicit).map(ApprovedEngineBinary::into_path_buf)
}

fn find_bench_near(path: &Path, bench_name: &str) -> Option<PathBuf> {
    if crate::discovery::validate_local_path(path).is_err() {
        return None;
    }
    if path.is_file() {
        if crate::discovery::matches_exe_name(path, bench_name) {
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

/// Probes an already-approved `llama-bench` binary for `--version`, `--help`, and `--list-devices`.
pub fn probe_llama_bench_approved(
    binary: &ApprovedEngineBinary,
) -> Result<BenchBinaryProbe, EngineError> {
    probe_llama_bench_approved_with_cancel(binary, None)
}

/// Probes an approved `llama-bench` binary while honoring an optional cooperative `cancel_flag`.
pub fn probe_llama_bench_approved_with_cancel(
    binary: &ApprovedEngineBinary,
    cancel_flag: Option<&AtomicBool>,
) -> Result<BenchBinaryProbe, EngineError> {
    let binary_path = binary.as_path();

    let version = run_simple_capture(binary_path, &["--version"], true, cancel_flag)
        .ok()
        .and_then(|out| parse_llama_version(&out));

    let help_text = run_simple_capture(binary_path, &["--help"], true, cancel_flag)?;
    let preliminary = BenchCapabilities::from_help(&help_text, version.clone(), Vec::new());

    let mut backend_set = BTreeSet::new();
    if preliminary.supported_flags.supports("--list-devices")
        && let Ok(devs_out) =
            run_simple_capture(binary_path, &["--list-devices"], false, cancel_flag)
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

/// Probes `llama-bench` for `--version`, `--help`, and `--list-devices` after verifying approval.
pub fn probe_llama_bench(binary_path: &Path) -> Result<BenchBinaryProbe, EngineError> {
    let paths = SpeediaPaths::resolve()?;
    let approved = ApprovedEngineBinary::verify(&paths, binary_path)?;
    probe_llama_bench_approved(&approved)
}

fn run_simple_capture(
    binary_path: &Path,
    args: &[&str],
    allow_help_exit: bool,
    cancel_flag: Option<&AtomicBool>,
) -> Result<String, EngineError> {
    let (status, stdout, stderr) =
        run_probe_command(binary_path, args, DEFAULT_PROBE_TIMEOUT, cancel_flag)?;
    let combined = if stderr.is_empty() {
        stdout
    } else if stdout.is_empty() {
        stderr
    } else {
        format!("{stdout}\n{stderr}")
    };

    if status.success()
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
            status,
            combined.trim()
        )))
    }
}

/// Subprocess driver executing an approved `llama-bench` binary with Job Object containment,
/// cancellation, timeout enforcement, warmup handling, and OOM detection.
#[derive(Debug, Clone)]
pub struct LlamaBenchDriver {
    pub binary: ApprovedEngineBinary,
    pub capabilities: BenchCapabilities,
    pub cancel_flag: Arc<AtomicBool>,
}

impl LlamaBenchDriver {
    /// Creates a new driver around an approved, probed `llama-bench` binary and shared cancellation flag.
    pub fn new(
        binary: ApprovedEngineBinary,
        capabilities: BenchCapabilities,
        cancel_flag: Arc<AtomicBool>,
    ) -> Self {
        Self {
            binary,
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
        let mut cmd = Command::new(self.binary.as_path());
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(parent) = self.binary.as_path().parent()
            && !parent.as_os_str().is_empty()
        {
            cmd.current_dir(parent);
        }
        configure_background_command(&mut cmd);

        let (mut child, job_guard) = ProcessJobGuard::spawn_attached(&mut cmd).map_err(|err| {
            BenchFailureKind::ProcessError {
                detail: format!(
                    "failed to spawn '{}' inside Job Object: {err}",
                    self.binary.as_path().display()
                ),
            }
        })?;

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
                    let _ = child.wait();
                    drop(job_guard);
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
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

        if !exit_status.success() {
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

fn compute_bench_deadline(now: Instant, remaining_budget: Duration) -> Instant {
    let capped = remaining_budget.min(Duration::from_secs(MAX_TIME_BUDGET_SECS));
    now.checked_add(capped)
        .or_else(|| now.checked_add(Duration::from_secs(DEFAULT_TRIAL_TIMEOUT_SECS)))
        .unwrap_or(now)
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
        let deadline = compute_bench_deadline(Instant::now(), remaining_budget);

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

/// Maximum bytes retained per line when draining `llama-bench` stdout/stderr (64 KiB).
pub const MAX_BENCH_PIPE_LINE_BYTES: usize = 64 * 1024;

/// Maximum total bytes retained from a `llama-bench` stdout/stderr pipe (8 MiB).
pub const MAX_BENCH_PIPE_TOTAL_BYTES: usize = 8 * 1024 * 1024;

fn read_pipe_all<R: std::io::Read>(pipe: Option<R>) -> String {
    read_pipe_bounded(pipe, MAX_BENCH_PIPE_LINE_BYTES, MAX_BENCH_PIPE_TOTAL_BYTES)
}

fn read_pipe_bounded<R: std::io::Read>(
    pipe: Option<R>,
    max_line_bytes: usize,
    max_total_bytes: usize,
) -> String {
    let Some(reader) = pipe else {
        return String::new();
    };
    let mut buf = BufReader::new(reader);
    let mut out = String::new();
    let mut line_buf: Vec<u8> = Vec::new();
    let mut line_truncated = false;

    loop {
        let available = match buf.fill_buf() {
            Ok([]) => break,
            Ok(data) => data,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };

        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            if out.len() < max_total_bytes && !line_truncated {
                let slice = &available[..nl_pos];
                let remaining = max_line_bytes.saturating_sub(line_buf.len());
                line_buf.extend_from_slice(&slice[..slice.len().min(remaining)]);
            }
            buf.consume(nl_pos + 1);
            append_lossy_bounded_line(&mut out, &mut line_buf, true, max_total_bytes);
            line_truncated = false;
        } else {
            let len = available.len();
            if out.len() < max_total_bytes && !line_truncated {
                let remaining = max_line_bytes.saturating_sub(line_buf.len());
                if len > remaining {
                    line_buf.extend_from_slice(&available[..remaining]);
                    line_truncated = true;
                } else {
                    line_buf.extend_from_slice(available);
                }
            }
            buf.consume(len);
        }
    }

    if !line_buf.is_empty() {
        append_lossy_bounded_line(&mut out, &mut line_buf, false, max_total_bytes);
    }
    out
}

fn append_lossy_bounded_line(
    out: &mut String,
    line_buf: &mut Vec<u8>,
    with_newline: bool,
    max_total_bytes: usize,
) {
    if out.len() < max_total_bytes {
        let text = String::from_utf8_lossy(line_buf);
        let remaining = max_total_bytes - out.len();
        if text.len() <= remaining {
            out.push_str(&text);
        } else {
            let mut cut = remaining;
            while cut > 0 && !text.is_char_boundary(cut) {
                cut -= 1;
            }
            out.push_str(&text[..cut]);
        }
        if with_newline && out.len() < max_total_bytes {
            out.push('\n');
        }
    }
    line_buf.clear();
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
    run_autotune_with_engine_and_io_lock(
        paths,
        explicit_bench_or_server_bin,
        hardware,
        model,
        supported_server_flags,
        options,
        cancel_flag,
        None,
        on_progress,
    )
}

/// Orchestrates `llama-bench` probing and `run_autotune_with_io_lock` while synchronizing every
/// cache/checkpoint disk operation against `bench_io_lock` (never held across `llama-bench` runs).
#[allow(clippy::too_many_arguments)]
pub fn run_autotune_with_engine_and_io_lock<F>(
    paths: &SpeediaPaths,
    explicit_bench_or_server_bin: Option<&Path>,
    hardware: &HardwareFingerprint,
    model: &ModelInfo,
    supported_server_flags: Option<&SupportedFlags>,
    options: TunerOptions,
    cancel_flag: Arc<AtomicBool>,
    bench_io_lock: Option<&Mutex<()>>,
    on_progress: F,
) -> Result<TunerOutcome, EngineError>
where
    F: FnMut(TunerProgressEvent),
{
    paths.ensure_dirs()?;
    let _instance_lock = InstanceLock::try_acquire(&paths.config_dir)
        .map_err(|err| EngineError::Runtime(err.to_string()))?;
    let bench_bin = resolve_approved_bench_binary(paths, explicit_bench_or_server_bin)?;
    let probe = probe_llama_bench_approved_with_cancel(&bench_bin, Some(cancel_flag.as_ref()))?;
    let driver = LlamaBenchDriver::new(bench_bin, probe.capabilities.clone(), cancel_flag);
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

    run_autotune_with_io_lock(&input, &driver, bench_io_lock, on_progress).map_err(
        |err| match err {
            CoreError::Validation(msg) | CoreError::Gguf(msg) => EngineError::InvalidConfig(msg),
            other => EngineError::Runtime(other.to_string()),
        },
    )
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
                sha256_verified: true,
                companion_asset_name: None,
                companion_sha256: None,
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

    #[test]
    fn read_pipe_all_survives_non_utf8_bytes_and_enforces_bounds() {
        let mut payload = Vec::new();
        payload.extend_from_slice(b"gpu: AMD M\xA0ximo \xFF\xFE device\n");
        payload.extend_from_slice(b"[{\"avg_ts\": 42.5}]\n");

        let captured = read_pipe_all(Some(std::io::Cursor::new(payload)));
        assert!(
            captured.contains("[{\"avg_ts\": 42.5}]"),
            "non-UTF-8 line prematurely terminated pipe reader: {captured:?}"
        );
        assert!(captured.contains('\u{FFFD}'));

        // Verify per-line cap, total cap, and full draining to EOF so child pipes never break.
        let mut huge = Vec::new();
        huge.extend_from_slice(&vec![b'X'; 400]);
        huge.push(b'\n');
        huge.extend_from_slice(&vec![b'Y'; 400]);
        huge.push(b'\n');
        let mut cursor = std::io::Cursor::new(huge.clone());
        let bounded = read_pipe_bounded(Some(&mut cursor), 64, 100);
        assert!(bounded.len() <= 100);
        assert_eq!(
            cursor.position() as usize,
            huge.len(),
            "bounded reader must still drain pipe to EOF"
        );
    }

    #[test]
    fn run_bench_does_not_panic_on_huge_remaining_budget() {
        let root =
            std::env::temp_dir().join(format!("speedia_bench_budget_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);
        paths.ensure_dirs().expect("ensure dirs");

        let custom_bench = root.join(bench_exe_name());
        std::fs::write(&custom_bench, b"dummy").expect("write dummy bench");
        let approved = ApprovedEngineBinary::verify(&paths, &custom_bench).expect("approve");
        let driver = LlamaBenchDriver::new(
            approved,
            BenchCapabilities::default(),
            Arc::new(AtomicBool::new(true)),
        );
        let params = BenchRunParams {
            model_path: "model.gguf".to_owned(),
            threads: Some(4),
            gpu_layers: Some(0),
            batch_size: Some(512),
            ubatch_size: Some(512),
            flash_attn: None,
            cache_type_k: None,
            cache_type_v: None,
            no_mmap: false,
            mlock: false,
            cpu_moe: false,
            n_cpu_moe: None,
            fallback_cpu_moe_layers: None,
            override_tensors: Vec::new(),
            n_prompt: 128,
            n_gen: 32,
            n_depth: 0,
            repetitions: 1,
        };

        let result = driver.run_bench(&params, Duration::MAX);
        let _ = std::fs::remove_dir_all(&root);
        assert!(matches!(result, Err(BenchFailureKind::Cancelled)));
    }
}
