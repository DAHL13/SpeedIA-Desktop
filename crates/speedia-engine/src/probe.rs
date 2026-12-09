//! Discovery and runtime device/flag probing for `llama.cpp` binaries.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use speedia_core::engine_config::{SupportedFlags, parse_llama_help, parse_llama_version};
use speedia_core::hardware::{EngineDeviceInfo, parse_llama_list_devices};

use crate::EngineError;
use crate::discovery::{discover_engines, load_settings};
use crate::paths::SpeediaPaths;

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

/// Locates a `llama.cpp` executable from an explicit path, accepted managed installs, or `PATH`.
pub fn discover_llama_binary(explicit_path: Option<&Path>) -> Option<PathBuf> {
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
            return Some(path.to_path_buf());
        }
        return None;
    }

    let paths = SpeediaPaths::resolve();
    let settings = load_settings(&paths).unwrap_or_default();
    if let Some(found) = discover_engines(&paths, &settings)
        .into_iter()
        .find(|e| e.accepted && e.binary_path.is_file())
    {
        return Some(found.binary_path);
    }

    find_first_in_path(candidates)
}

/// Queries `--help` and runs `--list-devices` when supported by `binary_path`.
pub fn probe_engine_devices(binary_path: &Path) -> Result<Vec<EngineDeviceInfo>, EngineError> {
    if !binary_path.is_file() {
        return Err(EngineError::NotFound {
            engine: binary_path.display().to_string(),
        });
    }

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

/// Checks whether the installed `llama.cpp` build exposes `--fit` or `llama-fit-params`.
pub fn probe_fit_capability(binary_path: &Path) -> EngineFitCapability {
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

/// Probes version, supported CLI flags (`--help`), compute devices, and `--fit` support.
pub fn probe_llama_server(binary_path: &Path) -> Result<EngineProbeResult, EngineError> {
    if !binary_path.is_file() {
        return Err(EngineError::NotFound {
            engine: binary_path.display().to_string(),
        });
    }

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

/// Checks whether `--help` text advertises a given CLI flag token.
pub fn help_supports_flag(help_output: &str, flag: &str) -> bool {
    help_output.split_whitespace().any(|tok| {
        let cleaned = tok.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '(' | '[' | ']'));
        cleaned == flag
    })
}

fn run_capture(binary_path: &Path, args: &[&str]) -> Result<String, EngineError> {
    let mut cmd = Command::new(binary_path);
    cmd.args(args);
    configure_background_command(&mut cmd);

    let output = cmd.output().map_err(|err| {
        EngineError::Runtime(format!(
            "failed to execute '{}' with {:?}: {err}",
            binary_path.display(),
            args
        ))
    })?;

    let combined = combine_stdout_stderr(&output.stdout, &output.stderr);
    if !output.status.success() {
        return Err(EngineError::Runtime(format!(
            "'{}' {:?} exited with {}: {}",
            binary_path.display(),
            args,
            output.status,
            combined.trim()
        )));
    }
    Ok(combined)
}

fn run_capture_allow_help(binary_path: &Path, args: &[&str]) -> Result<String, EngineError> {
    let mut cmd = Command::new(binary_path);
    cmd.args(args);
    configure_background_command(&mut cmd);

    let output = cmd.output().map_err(|err| {
        EngineError::Runtime(format!(
            "failed to execute '{}' with {:?}: {err}",
            binary_path.display(),
            args
        ))
    })?;

    let combined = combine_stdout_stderr(&output.stdout, &output.stderr);
    // Some llama.cpp builds exit with code 0 or 1 on `--help`; accept if output clearly contains options.
    if output.status.success() || combined.contains("--host") || combined.contains("--help") {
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

fn run_capture_lossy(binary_path: &Path, args: &[&str]) -> Result<String, EngineError> {
    let mut cmd = Command::new(binary_path);
    cmd.args(args);
    configure_background_command(&mut cmd);

    let output = cmd.output().map_err(|err| {
        EngineError::Runtime(format!(
            "failed to execute '{}' with {:?}: {err}",
            binary_path.display(),
            args
        ))
    })?;
    Ok(combine_stdout_stderr(&output.stdout, &output.stderr))
}

fn combine_stdout_stderr(stdout: &[u8], stderr: &[u8]) -> String {
    let mut combined = String::from_utf8_lossy(stdout).into_owned();
    if !stderr.is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&String::from_utf8_lossy(stderr));
    }
    combined
}

fn find_first_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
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
}
