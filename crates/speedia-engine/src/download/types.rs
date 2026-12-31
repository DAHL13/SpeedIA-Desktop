use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::EngineError;

use super::{
    INSTALLED_ENGINES_SCHEMA_V1, MAX_ARCHIVE_ENTRIES, MAX_ARCHIVE_ENTRY_BYTES,
    MAX_ARCHIVE_TOTAL_BYTES,
};

/// Extraction resource limits preventing zip/gzip bombs and excessive file counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtractLimits {
    pub max_entries: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for ExtractLimits {
    fn default() -> Self {
        Self {
            max_entries: MAX_ARCHIVE_ENTRIES,
            max_file_bytes: MAX_ARCHIVE_ENTRY_BYTES,
            max_total_bytes: MAX_ARCHIVE_TOTAL_BYTES,
        }
    }
}

pub(super) struct FileCleanupGuard {
    pub(super) path: PathBuf,
    pub(super) armed: bool,
}

impl FileCleanupGuard {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for FileCleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub(super) struct DirCleanupGuard {
    pub(super) path: PathBuf,
    pub(super) armed: bool,
}

impl DirCleanupGuard {
    pub(super) fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    pub(super) fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for DirCleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }
}

/// Target operating system used to match release archives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetOs {
    Windows,
    Linux,
    MacOs,
}

impl TargetOs {
    /// Returns the host operating system at runtime.
    pub fn current() -> Result<Self, EngineError> {
        if cfg!(target_os = "windows") {
            Ok(Self::Windows)
        } else if cfg!(target_os = "linux") {
            Ok(Self::Linux)
        } else if cfg!(target_os = "macos") {
            Ok(Self::MacOs)
        } else {
            Err(EngineError::Unsupported {
                engine: "llama.cpp".to_owned(),
                operation: "release download for current OS",
            })
        }
    }
}

/// Target CPU architecture used to match release archives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetArch {
    X86_64,
    Aarch64,
}

impl TargetArch {
    /// Returns the host CPU architecture at runtime.
    pub fn current() -> Result<Self, EngineError> {
        if cfg!(target_arch = "x86_64") {
            Ok(Self::X86_64)
        } else if cfg!(target_arch = "aarch64") {
            Ok(Self::Aarch64)
        } else {
            Err(EngineError::Unsupported {
                engine: "llama.cpp".to_owned(),
                operation: "release download for current CPU architecture",
            })
        }
    }
}

/// Compute backend offered by a `llama.cpp` release build.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineBackend {
    Vulkan,
    Metal,
    Cuda,
    Rocm,
    Sycl,
    OpenCl,
    OpenVino,
    Cpu,
}

impl EngineBackend {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Vulkan => "vulkan",
            Self::Metal => "metal",
            Self::Cuda => "cuda",
            Self::Rocm => "rocm",
            Self::Sycl => "sycl",
            Self::OpenCl => "opencl",
            Self::OpenVino => "openvino",
            Self::Cpu => "cpu",
        }
    }
}

impl std::fmt::Display for EngineBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl std::str::FromStr for EngineBackend {
    type Err = EngineError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "cpu" => Ok(Self::Cpu),
            "vulkan" => Ok(Self::Vulkan),
            "cuda" => Ok(Self::Cuda),
            "rocm" => Ok(Self::Rocm),
            "sycl" => Ok(Self::Sycl),
            "opencl" => Ok(Self::OpenCl),
            "openvino" => Ok(Self::OpenVino),
            "metal" => Ok(Self::Metal),
            other => Err(EngineError::InvalidConfig(format!(
                "unknown backend '{other}'; expected one of: cpu, vulkan, cuda, rocm, sycl, opencl, openvino, metal"
            ))),
        }
    }
}

/// Subset of GitHub Release API JSON fields needed for asset selection and verification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubRelease {
    pub tag_name: String,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<GithubAsset>,
}

/// Subset of GitHub Release Asset API JSON fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubAsset {
    pub name: String,
    pub size: u64,
    pub browser_download_url: String,
    #[serde(default)]
    pub digest: Option<String>,
}

/// Optional companion runtime archive (e.g. `cudart-llama-...` DLL bundle for CUDA).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionAsset {
    pub asset_name: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    pub download_url: String,
}

/// Compatible release archive option presented to the user for selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAssetOption {
    pub tag: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub asset_name: String,
    pub backend: EngineBackend,
    pub backend_detail: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    pub download_url: String,
    pub companion_asset: Option<CompanionAsset>,
}

/// Catalog of compatible assets from the newest eligible `llama.cpp` release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseCatalog {
    pub tag: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub os: TargetOs,
    pub arch: TargetArch,
    pub assets: Vec<ReleaseAssetOption>,
}

/// Persisted record of a SpeedIA-managed `llama.cpp` installation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledEngineEntry {
    pub id: String,
    pub tag: String,
    pub backend: EngineBackend,
    pub backend_detail: String,
    pub asset_name: String,
    pub install_dir: PathBuf,
    pub binary_path: PathBuf,
    pub sha256: String,
    #[serde(default)]
    pub sha256_verified: bool,
    #[serde(default)]
    pub companion_asset_name: Option<String>,
    #[serde(default)]
    pub companion_sha256: Option<String>,
    pub size_bytes: u64,
    pub accepted_by_user: bool,
    pub installed_at_unix: u64,
}

/// Manifest of SpeedIA-managed downloaded `llama.cpp` installations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstalledEngineManifest {
    pub schema: String,
    pub entries: Vec<InstalledEngineEntry>,
}

impl Default for InstalledEngineManifest {
    fn default() -> Self {
        Self {
            schema: INSTALLED_ENGINES_SCHEMA_V1.to_owned(),
            entries: Vec::new(),
        }
    }
}
