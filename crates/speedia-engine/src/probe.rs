//! Discovery and runtime device/flag probing for `llama.cpp` binaries.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use speedia_core::engine_config::{SupportedFlags, parse_llama_help, parse_llama_version};
use speedia_core::hardware::{EngineDeviceInfo, parse_llama_list_devices};

use crate::EngineError;
use crate::discovery::{ApprovedEngineBinary, discover_engines, load_settings_or_quarantine};
use crate::job_object::{ProcessJobGuard, poll_child_exit_and_cleanup, terminate_child_and_guard};
use crate::paths::SpeediaPaths;

/// Maximum time allowed for short engine probe commands (`--version`, `--help`, `--list-devices`).
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum bytes retained from each stdout/stderr pipe during a probe command (4 MiB).
const MAX_PROBE_PIPE_BYTES: usize = 4 * 1024 * 1024;

/// Windows creation flag to prevent console window flashes in GUI apps.
#[cfg(target_os = "windows")]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Configures a child `Command` so console windows do not flash on Windows.
pub(crate) fn configure_background_command(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = cmd;
}

/// Fit-related runtime capabilities detected from an installed `llama.cpp` build.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineFitCapability {
    pub has_fit_flag: bool,
    pub fit_params_binary: Option<PathBuf>,
}

/// Full runtime capability probe result for a `llama-server` executable.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineProbeResult {
    pub binary_path: PathBuf,
    pub version: Option<String>,
    pub supported_flags: SupportedFlags,
    pub devices: Vec<EngineDeviceInfo>,
    pub backends: Vec<String>,
    pub fit: EngineFitCapability,
}

/// Locates an approved `llama.cpp` executable against `paths` from an explicit path,
/// accepted managed installs, or `PATH`.
pub fn discover_llama_binary_for_paths(
    paths: &SpeediaPaths,
    explicit_path: Option<&Path>,
) -> Option<ApprovedEngineBinary> {
    let candidates = if cfg!(target_os = "windows") {
        &["llama-server.exe", "llama-cli.exe", "llama-bench.exe"][..]
    } else {
        &["llama-server", "llama-cli", "llama-bench"][..]
    };

    if let Some(path) = explicit_path {
        if crate::discovery::validate_local_path(path).is_err() {
            return None;
        }
        if path.is_file()
            && candidates
                .iter()
                .any(|name| crate::discovery::matches_exe_name(path, name))
        {
            return ApprovedEngineBinary::verify(paths, path).ok();
        }
        return None;
    }

    let (settings, _) = load_settings_or_quarantine(paths);
    if let Some(found) = discover_engines(paths, &settings)
        .into_iter()
        .find(|e| e.accepted && e.binary_path.is_file())
        && let Ok(approved) = ApprovedEngineBinary::verify(paths, &found.binary_path)
    {
        return Some(approved);
    }

    find_first_in_path(candidates)
        .and_then(|candidate| ApprovedEngineBinary::verify(paths, &candidate).ok())
}

/// Locates an approved `llama.cpp` executable using default [`SpeediaPaths`].
pub fn discover_llama_binary(explicit_path: Option<&Path>) -> Option<PathBuf> {
    let paths = SpeediaPaths::resolve().ok()?;
    discover_llama_binary_for_paths(&paths, explicit_path).map(ApprovedEngineBinary::into_path_buf)
}

/// Queries `--help` and runs `--list-devices` on an already-approved binary.
pub fn probe_engine_devices_approved(
    binary: &ApprovedEngineBinary,
) -> Result<Vec<EngineDeviceInfo>, EngineError> {
    let binary_path = binary.as_path();
    let help_output = run_capture_allow_help(binary_path, &["--help"])?;
    if !help_supports_flag(&help_output, "--list-devices") {
        return Err(EngineError::Unsupported {
            engine: binary_path.display().to_string(),
            operation: "--list-devices",
        });
    }

    let devices_output = run_capture(binary_path, &["--list-devices"])?;
    Ok(parse_llama_list_devices(&devices_output))
}

/// Verifies approval against `paths` and runs `--list-devices` when supported.
pub fn probe_engine_devices_for_paths(
    paths: &SpeediaPaths,
    binary_path: &Path,
) -> Result<Vec<EngineDeviceInfo>, EngineError> {
    let approved = ApprovedEngineBinary::verify(paths, binary_path)?;
    probe_engine_devices_approved(&approved)
}

/// Queries `--help` and runs `--list-devices` when supported by `binary_path` (verifying approval).
pub fn probe_engine_devices(binary_path: &Path) -> Result<Vec<EngineDeviceInfo>, EngineError> {
    let paths = SpeediaPaths::resolve()?;
    probe_engine_devices_for_paths(&paths, binary_path)
}

/// Checks whether an already-approved `llama.cpp` build exposes `--fit` or `llama-fit-params`.
pub fn probe_fit_capability_approved(binary: &ApprovedEngineBinary) -> EngineFitCapability {
    let binary_path = binary.as_path();
    let has_fit_flag = run_capture_allow_help(binary_path, &["--help"])
        .map(|help| help_supports_flag(&help, "--fit"))
        .unwrap_or(false);

    let fit_name = if cfg!(target_os = "windows") {
        "llama-fit-params.exe"
    } else {
        "llama-fit-params"
    };

    let sibling = binary_path
        .parent()
        .map(|dir| dir.join(fit_name))
        .filter(|path| path.is_file());
    let fit_params_binary = sibling.or_else(|| find_first_in_path(&[fit_name]));

    EngineFitCapability {
        has_fit_flag,
        fit_params_binary,
    }
}

/// Checks whether the installed `llama.cpp` build exposes `--fit` or `llama-fit-params` (verifying approval).
pub fn probe_fit_capability(binary_path: &Path) -> EngineFitCapability {
    let Ok(paths) = SpeediaPaths::resolve() else {
        return EngineFitCapability::default();
    };
    let Ok(approved) = ApprovedEngineBinary::verify(&paths, binary_path) else {
        return EngineFitCapability::default();
    };
    probe_fit_capability_approved(&approved)
}

/// Probes version, supported CLI flags (`--help`), compute devices, and `--fit` support
/// on an already-approved `llama-server` executable.
pub fn probe_llama_server_approved(
    binary: &ApprovedEngineBinary,
) -> Result<EngineProbeResult, EngineError> {
    let binary_path = binary.as_path();

    let version = run_capture_lossy(binary_path, &["--version"])
        .ok()
        .and_then(|out| parse_llama_version(&out));

    let help_output = run_capture_allow_help(binary_path, &["--help"])?;
    let supported_flags = parse_llama_help(&help_output);

    let devices = if supported_flags.supports("--list-devices") {
        run_capture(binary_path, &["--list-devices"])
            .map(|out| parse_llama_list_devices(&out))
            .unwrap_or_default()
    } else {
        Vec::new()
    };

    let mut backend_set = BTreeSet::new();
    for dev in &devices {
        if !dev.backend.is_empty() {
            backend_set.insert(dev.backend.clone());
        }
    }
    if backend_set.is_empty() {
        backend_set.insert("cpu".to_owned());
    }

    let fit_name = if cfg!(target_os = "windows") {
        "llama-fit-params.exe"
    } else {
        "llama-fit-params"
    };
    let fit_params_binary = binary_path
        .parent()
        .map(|dir| dir.join(fit_name))
        .filter(|p| p.is_file())
        .or_else(|| find_first_in_path(&[fit_name]));

    let fit = EngineFitCapability {
        has_fit_flag: supported_flags.supports("--fit"),
        fit_params_binary,
    };

    Ok(EngineProbeResult {
        binary_path: binary_path.to_path_buf(),
        version,
        supported_flags,
        devices,
        backends: backend_set.into_iter().collect(),
        fit,
    })
}

/// Verifies approval against `paths` and probes a `llama-server` executable.
pub fn probe_llama_server_for_paths(
    paths: &SpeediaPaths,
    binary_path: &Path,
) -> Result<EngineProbeResult, EngineError> {
    let approved = ApprovedEngineBinary::verify(paths, binary_path)?;
    probe_llama_server_approved(&approved)
}

/// Probes version, supported CLI flags (`--help`), compute devices, and `--fit` support
/// after verifying approval against default [`SpeediaPaths`].
pub fn probe_llama_server(binary_path: &Path) -> Result<EngineProbeResult, EngineError> {
    let paths = SpeediaPaths::resolve()?;
    probe_llama_server_for_paths(&paths, binary_path)
}

/// Checks whether `--help` text advertises a given CLI flag token.
pub fn help_supports_flag(help_output: &str, flag: &str) -> bool {
    help_output.split_whitespace().any(|tok| {
        let cleaned = tok.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '(' | '[' | ']'));
        cleaned == flag
    })
}

fn read_bounded_bytes<R: Read>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut chunk = [0_u8; 4096];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() < max_bytes {
                    let remaining = max_bytes - out.len();
                    out.extend_from_slice(&chunk[..n.min(remaining)]);
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    out
}

/// Runs a short probe command (`--version`, `--help`, `--list-devices`) inside a Windows Job Object
/// with a strict timeout, bounded pipe capture, and optional cooperative cancellation.
pub(crate) fn run_probe_command(
    binary_path: &Path,
    args: &[&str],
    timeout: Duration,
    cancel_flag: Option<&AtomicBool>,
) -> Result<(ExitStatus, String, String), EngineError> {
    if cancel_flag.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
        return Err(EngineError::Runtime(format!(
            "probe '{}' {:?} cancelled before start",
            binary_path.display(),
            args
        )));
    }

    let mut cmd = Command::new(binary_path);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(parent) = binary_path.parent()
        && !parent.as_os_str().is_empty()
    {
        cmd.current_dir(parent);
    }
    configure_background_command(&mut cmd);

    let (mut child, mut job_guard) = ProcessJobGuard::spawn_attached(&mut cmd).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to execute '{}' with {:?}: {err}",
            binary_path.display(),
            args
        ))
    })?;

    let (stdout_tx, stdout_rx) = std::sync::mpsc::sync_channel(1);
    let (stderr_tx, stderr_rx) = std::sync::mpsc::sync_channel(1);
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    std::thread::spawn(move || {
        let bytes = stdout_pipe
            .map(|r| read_bounded_bytes(r, MAX_PROBE_PIPE_BYTES))
            .unwrap_or_default();
        let _ = stdout_tx.send(bytes);
    });
    std::thread::spawn(move || {
        let bytes = stderr_pipe
            .map(|r| read_bounded_bytes(r, MAX_PROBE_PIPE_BYTES))
            .unwrap_or_default();
        let _ = stderr_tx.send(bytes);
    });

    const PIPE_JOIN_TIMEOUT: Duration = Duration::from_millis(250);
    let started = Instant::now();
    let status = loop {
        if cancel_flag.is_some_and(|flag| flag.load(Ordering::SeqCst)) {
            terminate_child_and_guard(&mut child, Some(&mut job_guard));
            let _ = stdout_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
            let _ = stderr_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
            return Err(EngineError::Runtime(format!(
                "probe '{}' {:?} cancelled",
                binary_path.display(),
                args
            )));
        }
        if started.elapsed() >= timeout {
            terminate_child_and_guard(&mut child, Some(&mut job_guard));
            let _ = stdout_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
            let _ = stderr_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
            return Err(EngineError::Runtime(format!(
                "probe '{}' {:?} timed out after {} ms",
                binary_path.display(),
                args,
                timeout.as_millis()
            )));
        }
        match poll_child_exit_and_cleanup(&mut child, Some(&mut job_guard)) {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(err) => {
                terminate_child_and_guard(&mut child, Some(&mut job_guard));
                let _ = stdout_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
                let _ = stderr_rx.recv_timeout(PIPE_JOIN_TIMEOUT);
                return Err(EngineError::Runtime(format!(
                    "failed waiting for '{}' {:?}: {err}",
                    binary_path.display(),
                    args
                )));
            }
        }
    };

    job_guard.terminate_and_disarm();
    let stdout_bytes = stdout_rx
        .recv_timeout(PIPE_JOIN_TIMEOUT)
        .unwrap_or_default();
    let stderr_bytes = stderr_rx
        .recv_timeout(PIPE_JOIN_TIMEOUT)
        .unwrap_or_default();
    Ok((
        status,
        String::from_utf8_lossy(&stdout_bytes).into_owned(),
        String::from_utf8_lossy(&stderr_bytes).into_owned(),
    ))
}

fn run_capture(binary_path: &Path, args: &[&str]) -> Result<String, EngineError> {
    let (status, stdout, stderr) =
        run_probe_command(binary_path, args, DEFAULT_PROBE_TIMEOUT, None)?;
    let combined = combine_stdout_stderr_str(&stdout, &stderr);
    if !status.success() {
        return Err(EngineError::Runtime(format!(
            "'{}' {:?} exited with {}: {}",
            binary_path.display(),
            args,
            status,
            combined.trim()
        )));
    }
    Ok(combined)
}

fn run_capture_allow_help(binary_path: &Path, args: &[&str]) -> Result<String, EngineError> {
    let (status, stdout, stderr) =
        run_probe_command(binary_path, args, DEFAULT_PROBE_TIMEOUT, None)?;
    let combined = combine_stdout_stderr_str(&stdout, &stderr);
    // Some llama.cpp builds exit with code 0 or 1 on `--help`; accept if output clearly contains options.
    if status.success() || combined.contains("--host") || combined.contains("--help") {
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

fn run_capture_lossy(binary_path: &Path, args: &[&str]) -> Result<String, EngineError> {
    let (_status, stdout, stderr) =
        run_probe_command(binary_path, args, DEFAULT_PROBE_TIMEOUT, None)?;
    Ok(combine_stdout_stderr_str(&stdout, &stderr))
}

fn combine_stdout_stderr_str(stdout: &str, stderr: &str) -> String {
    if stderr.is_empty() {
        stdout.to_owned()
    } else if stdout.is_empty() {
        stderr.to_owned()
    } else {
        format!("{stdout}\n{stderr}")
    }
}

fn find_first_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in crate::discovery::iter_absolute_path_dirs(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_supports_flag_matches_exact_flag_tokens() {
        let help = "\
options:
  -h, --help                show this help message and exit
      --list-devices        list available devices and exit
      --fit [on|off]        adjust parameters to fit available memory
";
        assert!(help_supports_flag(help, "--list-devices"));
        assert!(help_supports_flag(help, "--fit"));
        assert!(!help_supports_flag(help, "--fit-params"));
        assert!(!help_supports_flag(help, "--nonexistent"));
    }

    #[test]
    fn discover_llama_binary_rejects_missing_explicit_path() {
        let missing = PathBuf::from("nonexistent_llama_binary_12345.exe");
        assert_eq!(discover_llama_binary(Some(&missing)), None);
        assert!(matches!(
            probe_engine_devices(&missing),
            Err(EngineError::NotFound { .. })
        ));
    }

    #[test]
    fn run_probe_command_enforces_timeout_and_cancellation() {
        #[cfg(target_os = "windows")]
        let (program, args): (PathBuf, &[&str]) = (
            PathBuf::from("C:\\Windows\\System32\\ping.exe"),
            &["-n", "10", "127.0.0.1"],
        );
        #[cfg(not(target_os = "windows"))]
        let (program, args): (PathBuf, &[&str]) = (PathBuf::from("sleep"), &["10"]);

        let started = Instant::now();
        let timeout_err = run_probe_command(&program, args, Duration::from_millis(250), None)
            .expect_err("slow probe must time out");
        assert!(
            timeout_err.to_string().contains("timed out"),
            "unexpected timeout error: {timeout_err}"
        );
        assert!(started.elapsed() < Duration::from_secs(3));

        let cancel_flag = std::sync::Arc::new(AtomicBool::new(false));
        let trigger = std::sync::Arc::clone(&cancel_flag);
        let killer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            trigger.store(true, Ordering::SeqCst);
        });
        let started_cancel = Instant::now();
        let cancel_err = run_probe_command(
            &program,
            args,
            Duration::from_secs(10),
            Some(cancel_flag.as_ref()),
        )
        .expect_err("probe must abort when cancel_flag is set");
        let _ = killer.join();
        assert!(
            cancel_err.to_string().contains("cancelled"),
            "unexpected cancel error: {cancel_err}"
        );
        assert!(started_cancel.elapsed() < Duration::from_secs(3));
    }
}
