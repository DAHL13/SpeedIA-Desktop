//! Discovery and runtime device/flag probing for `llama.cpp` binaries.

use std::path::{Path, PathBuf};
use std::process::Command;

use speedia_core::hardware::{EngineDeviceInfo, parse_llama_list_devices};

use crate::EngineError;

/// Fit-related runtime capabilities detected from an installed `llama.cpp` build.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EngineFitCapability {
    pub has_fit_flag: bool,
    pub fit_params_binary: Option<PathBuf>,
}

/// Locates a `llama.cpp` executable from an explicit path or system `PATH`.
pub fn discover_llama_binary(explicit_path: Option<&Path>) -> Option<PathBuf> {
    if let Some(path) = explicit_path {
        return path.is_file().then(|| path.to_path_buf());
    }

    let candidates = if cfg!(target_os = "windows") {
        &["llama-cli.exe", "llama-server.exe", "llama-bench.exe"][..]
    } else {
        &["llama-cli", "llama-server", "llama-bench"][..]
    };

    find_first_in_path(candidates)
}

/// Queries `--help` and runs `--list-devices` when supported by `binary_path`.
pub fn probe_engine_devices(binary_path: &Path) -> Result<Vec<EngineDeviceInfo>, EngineError> {
    if !binary_path.is_file() {
        return Err(EngineError::NotFound {
            engine: binary_path.display().to_string(),
        });
    }

    let help_output = run_capture(binary_path, &["--help"])?;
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
    let has_fit_flag = run_capture(binary_path, &["--help"])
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

/// Checks whether `--help` text advertises a given CLI flag token.
pub fn help_supports_flag(help_output: &str, flag: &str) -> bool {
    help_output.split_whitespace().any(|tok| {
        let cleaned = tok.trim_matches(|c: char| matches!(c, ',' | ';' | ')' | '(' | '[' | ']'));
        cleaned == flag
    })
}

fn run_capture(binary_path: &Path, args: &[&str]) -> Result<String, EngineError> {
    let output = Command::new(binary_path)
        .args(args)
        .output()
        .map_err(|err| {
            EngineError::Runtime(format!(
                "failed to execute '{}' with {:?}: {err}",
                binary_path.display(),
                args
            ))
        })?;

    let mut combined = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.stderr.is_empty() {
        if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(&String::from_utf8_lossy(&output.stderr));
    }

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
