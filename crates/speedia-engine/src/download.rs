//! Runtime discovery and verified downloading of `ggml-org/llama.cpp` GitHub releases.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, Once};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::redirect::Policy as RedirectPolicy;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use speedia_core::{
    APP_NAME, APP_VERSION, CoreError, ensure_writable_schema, read_bounded_utf8_file,
    validate_schema, write_atomic_unique,
};
use tar::Archive;
use zip::ZipArchive;

use crate::EngineError;
use crate::paths::SpeediaPaths;

/// GitHub Releases API endpoint for `ggml-org/llama.cpp`.
pub const LLAMA_RELEASES_API_URL: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=15";

/// Official HTTPS hosts allowed for GitHub release API queries, asset downloads, and redirects.
pub const ALLOWED_GITHUB_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

const LLAMA_RELEASE_PATH_PREFIX: &str = "/ggml-org/llama.cpp/releases/download/";
const MAX_REDIRECT_HOPS: usize = 10;

/// Maximum JSON payload size read from GitHub Releases API (4 MiB).
pub const MAX_CATALOG_JSON_BYTES: u64 = 4 * 1024 * 1024;

/// Maximum allowed single release asset download size (2 GiB).
pub const MAX_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Default maximum number of entries permitted in a release archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 2_000;

/// Default maximum decompressed bytes permitted for a single archive entry (1 GiB).
pub const MAX_ARCHIVE_ENTRY_BYTES: u64 = 1024 * 1024 * 1024;

/// Default maximum total decompressed bytes permitted for an archive (4 GiB).
pub const MAX_ARCHIVE_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;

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

/// Versioned schema identifier for [`InstalledEngineManifest`].
pub const INSTALLED_ENGINES_SCHEMA_V1: &str = "speedia.installed_engines.v1";

static INIT_TLS_PROVIDER: Once = Once::new();
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

struct FileCleanupGuard {
    path: PathBuf,
    armed: bool,
}

impl FileCleanupGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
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

struct DirCleanupGuard {
    path: PathBuf,
    armed: bool,
}

impl DirCleanupGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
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

/// Ensures the `rustls` crypto provider is installed once per process.
///
/// NOTE (`H2-11`): `rustls 0.23.48` deprecated its built-in `ring` feature in favor
/// of `aws-lc-rs`, but `aws-lc-sys` requires `cmake` and `nasm` on Windows MSVC
/// toolchains (not installed by default on developer hosts). We intentionally keep
/// `ring` (`0.17.14`, patched) until an external `rustls 0.24` provider or
/// zero-toolchain-dependency alternative is viable across Windows/Linux/macOS.
pub(crate) fn ensure_rustls_provider() {
    INIT_TLS_PROVIDER.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClassifiedAsset {
    os: TargetOs,
    arch: TargetArch,
    backend: EngineBackend,
    backend_detail: String,
    is_cudart_companion: bool,
}

fn strip_archive_extension(name: &str) -> Option<&str> {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".tar.gz") {
        Some(&name[..name.len() - ".tar.gz".len()])
    } else if lower.ends_with(".tgz") {
        Some(&name[..name.len() - ".tgz".len()])
    } else if lower.ends_with(".zip") {
        Some(&name[..name.len() - ".zip".len()])
    } else {
        None
    }
}

/// Validates that a release asset filename is a single safe path component
/// (no separators, `..`, drive/ADS colons, control characters, or Windows reserved names).
pub fn validate_asset_name(name: &str) -> Result<(), EngineError> {
    if name.is_empty() || name.len() > 255 {
        return Err(EngineError::VerificationFailed(
            "asset name must be 1..=255 bytes".to_owned(),
        ));
    }
    if name.trim() != name
        || name.ends_with('.')
        || name.ends_with(' ')
        || name.chars().any(char::is_control)
        || name.contains('/')
        || name.contains('\\')
        || name.contains(':')
    {
        return Err(EngineError::VerificationFailed(format!(
            "unsafe asset name '{name}'"
        )));
    }
    let mut components = Path::new(name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(part)), None) if part.to_str() == Some(name) => {}
        _ => {
            return Err(EngineError::VerificationFailed(format!(
                "asset name '{name}' must be a single path component"
            )));
        }
    }
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    let is_windows_reserved = matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_windows_reserved {
        return Err(EngineError::VerificationFailed(format!(
            "asset name '{name}' uses a reserved Windows device name"
        )));
    }
    Ok(())
}

/// Validates that a release tag is a safe, bounded identifier with no path traversal tokens.
pub fn validate_release_tag(tag: &str) -> Result<(), EngineError> {
    if tag.is_empty() || tag.len() > 128 {
        return Err(EngineError::VerificationFailed(
            "release tag must be 1..=128 bytes".to_owned(),
        ));
    }
    if tag.trim() != tag
        || tag.chars().any(|c| c.is_control() || c.is_whitespace())
        || tag.contains('/')
        || tag.contains('\\')
        || tag.contains(':')
        || tag.contains("..")
    {
        return Err(EngineError::VerificationFailed(format!(
            "unsafe release tag '{tag}'"
        )));
    }
    Ok(())
}

fn classify_asset(name: &str) -> Option<ClassifiedAsset> {
    if validate_asset_name(name).is_err() {
        return None;
    }
    let stem = strip_archive_extension(name)?;
    let lower = stem.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split(['-', '_']).collect();

    let first = tokens.first().copied()?;
    if first != "llama" && first != "cudart" {
        return None;
    }
    if !tokens.contains(&"bin") {
        return None;
    }

    if tokens.iter().any(|t| {
        matches!(
            *t,
            "android"
                | "ios"
                | "xcframework"
                | "ui"
                | "kompute"
                | "cann"
                | "musa"
                | "rpc"
                | "symbols"
                | "debug"
                | "src"
        )
    }) {
        return None;
    }

    let is_cudart_companion = first == "cudart";

    let os = if tokens.iter().any(|t| matches!(*t, "win" | "windows")) {
        TargetOs::Windows
    } else if tokens.iter().any(|t| matches!(*t, "ubuntu" | "linux")) {
        TargetOs::Linux
    } else if tokens
        .iter()
        .any(|t| matches!(*t, "macos" | "darwin" | "osx"))
    {
        TargetOs::MacOs
    } else {
        return None;
    };

    let arch = if tokens
        .iter()
        .any(|t| matches!(*t, "x64" | "x86_64" | "amd64"))
    {
        TargetArch::X86_64
    } else if tokens.iter().any(|t| matches!(*t, "arm64" | "aarch64")) {
        TargetArch::Aarch64
    } else {
        return None;
    };

    let mut backend = None;
    let mut backend_detail = String::new();

    for (idx, tok) in tokens.iter().enumerate() {
        match *tok {
            "vulkan" => {
                backend = Some(EngineBackend::Vulkan);
                backend_detail = "vulkan".to_owned();
                break;
            }
            "cuda" => {
                backend = Some(EngineBackend::Cuda);
                if let Some(ver) = tokens.get(idx + 1)
                    && ver.chars().next().is_some_and(|c| c.is_ascii_digit())
                {
                    backend_detail = format!("cuda-{ver}");
                } else {
                    backend_detail = "cuda".to_owned();
                }
                break;
            }
            "rocm" | "hip" => {
                backend = Some(EngineBackend::Rocm);
                if let Some(ver) = tokens.get(idx + 1)
                    && (ver.chars().next().is_some_and(|c| c.is_ascii_digit()) || *ver == "radeon")
                {
                    backend_detail = format!("{tok}-{ver}");
                } else {
                    backend_detail = (*tok).to_owned();
                }
                break;
            }
            "sycl" => {
                backend = Some(EngineBackend::Sycl);
                backend_detail = "sycl".to_owned();
                break;
            }
            "opencl" => {
                backend = Some(EngineBackend::OpenCl);
                backend_detail = "opencl".to_owned();
                break;
            }
            "openvino" => {
                backend = Some(EngineBackend::OpenVino);
                if let Some(ver) = tokens.get(idx + 1)
                    && ver.chars().next().is_some_and(|c| c.is_ascii_digit())
                {
                    backend_detail = format!("openvino-{ver}");
                } else {
                    backend_detail = "openvino".to_owned();
                }
                break;
            }
            "cpu" => {
                backend = Some(EngineBackend::Cpu);
                backend_detail = "cpu".to_owned();
                break;
            }
            "avx512" | "avx2" | "avx" | "noavx" => {
                backend = Some(EngineBackend::Cpu);
                backend_detail = format!("cpu-{tok}");
                break;
            }
            _ => {}
        }
    }

    let backend = match backend {
        Some(b) => b,
        None if os == TargetOs::MacOs && arch == TargetArch::Aarch64 => {
            backend_detail = "metal".to_owned();
            EngineBackend::Metal
        }
        // Linux and macOS x64 release builds often omit the explicit `cpu` token (e.g., `llama-bNNNNN-bin-ubuntu-x64.tar.gz`).
        None if matches!(os, TargetOs::Linux | TargetOs::MacOs) => {
            backend_detail = "cpu".to_owned();
            EngineBackend::Cpu
        }
        None => return None,
    };

    Some(ClassifiedAsset {
        os,
        arch,
        backend,
        backend_detail,
        is_cudart_companion,
    })
}

/// Extracts a normalized 64-character lowercase SHA-256 hex digest from GitHub's `digest` field.
pub fn parse_sha256_digest(digest: Option<&str>) -> Option<String> {
    let raw = digest?.trim();
    let hex = raw
        .strip_prefix("sha256:")
        .or_else(|| raw.strip_prefix("SHA256:"))
        .unwrap_or(raw)
        .trim();
    if hex.len() == 64 && hex.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(hex.to_ascii_lowercase())
    } else {
        None
    }
}

/// Validates that a remote URL strictly uses HTTPS with a valid host.
pub fn ensure_https_url(url: &str) -> Result<(), EngineError> {
    let trimmed = url.trim();
    let parsed = Url::parse(trimmed)
        .map_err(|_| EngineError::VerificationFailed(format!("invalid URL '{trimmed}'")))?;
    if parsed.scheme() == "https" && parsed.host_str().is_some() {
        Ok(())
    } else {
        Err(EngineError::VerificationFailed(format!(
            "refusing non-HTTPS URL '{trimmed}'"
        )))
    }
}

/// Validates that a URL uses HTTPS on an official GitHub / GitHub CDN host without userinfo.
pub fn ensure_allowed_github_url(url: &str) -> Result<Url, EngineError> {
    let trimmed = url.trim();
    let parsed = Url::parse(trimmed)
        .map_err(|_| EngineError::VerificationFailed(format!("invalid URL '{trimmed}'")))?;
    if parsed.scheme() != "https" {
        return Err(EngineError::VerificationFailed(format!(
            "refusing non-HTTPS URL '{trimmed}'"
        )));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(EngineError::VerificationFailed(format!(
            "refusing URL with embedded credentials '{trimmed}'"
        )));
    }
    if let Some(port) = parsed.port()
        && port != 443
    {
        return Err(EngineError::VerificationFailed(format!(
            "refusing non-standard HTTPS port {port} in '{trimmed}'"
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| EngineError::VerificationFailed(format!("URL missing host '{trimmed}'")))?
        .to_ascii_lowercase();
    if !ALLOWED_GITHUB_HOSTS.contains(&host.as_str()) {
        return Err(EngineError::VerificationFailed(format!(
            "refusing download URL on untrusted host '{host}'"
        )));
    }
    Ok(parsed)
}

/// Validates that an initial asset download URL points strictly to an official
/// `ggml-org/llama.cpp` release URL on `github.com` (SPD-08).
///
/// CDN redirect hosts (`*.githubusercontent.com`) remain permitted exclusively via
/// [`ensure_allowed_github_url`] when following `302` redirects.
pub fn ensure_llama_release_download_url(url: &str) -> Result<Url, EngineError> {
    let parsed = ensure_allowed_github_url(url)?;
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    if host != "github.com" {
        return Err(EngineError::VerificationFailed(format!(
            "refusing initial download URL outside github.com: '{url}'"
        )));
    }
    if !parsed.path().starts_with(LLAMA_RELEASE_PATH_PREFIX) {
        return Err(EngineError::VerificationFailed(format!(
            "refusing github.com download outside {LLAMA_RELEASE_PATH_PREFIX}: '{url}'"
        )));
    }
    Ok(parsed)
}

/// Selects the newest non-draft release containing compatible assets for `(os, arch)`.
///
/// Orders eligible releases by `published_at` descending (breaking ties by preferring
/// non-prerelease releases, then API order) so an older stable release never shadows
/// a newer `bNNNNN` release build.
pub fn list_compatible_assets(
    releases: &[GithubRelease],
    os: TargetOs,
    arch: TargetArch,
) -> Result<ReleaseCatalog, EngineError> {
    let mut candidates: Vec<(usize, &GithubRelease, Vec<ReleaseAssetOption>)> = releases
        .iter()
        .enumerate()
        .filter(|(_, r)| !r.draft)
        .filter_map(|(idx, release)| {
            let options = extract_release_options(release, os, arch);
            (!options.is_empty()).then_some((idx, release, options))
        })
        .collect();

    candidates.sort_by(|(idx_a, a, _), (idx_b, b, _)| {
        b.published_at
            .as_deref()
            .unwrap_or("")
            .cmp(a.published_at.as_deref().unwrap_or(""))
            .then_with(|| a.prerelease.cmp(&b.prerelease))
            .then_with(|| idx_a.cmp(idx_b))
    });

    let Some((_, release, assets)) = candidates.into_iter().next() else {
        return Err(EngineError::NotFound {
            engine: format!("llama.cpp release for {os:?}/{arch:?}"),
        });
    };

    Ok(ReleaseCatalog {
        tag: release.tag_name.clone(),
        published_at: release.published_at.clone(),
        prerelease: release.prerelease,
        os,
        arch,
        assets,
    })
}

fn extract_release_options(
    release: &GithubRelease,
    os: TargetOs,
    arch: TargetArch,
) -> Vec<ReleaseAssetOption> {
    let mut primaries = Vec::new();
    let mut companions = Vec::new();

    for asset in &release.assets {
        if validate_asset_name(&asset.name).is_err()
            || asset.size == 0
            || ensure_llama_release_download_url(&asset.browser_download_url).is_err()
        {
            continue;
        }
        // Reject malformed or non-SHA-256 digests rather than silently degrading to `None`.
        let parsed_sha = match asset.digest.as_deref() {
            Some(raw) => match parse_sha256_digest(Some(raw)) {
                Some(hex) => Some(hex),
                None => continue,
            },
            None => None,
        };
        let Some(class) = classify_asset(&asset.name) else {
            continue;
        };
        if class.os != os || class.arch != arch {
            continue;
        }
        if class.is_cudart_companion {
            companions.push((class, asset, parsed_sha));
        } else {
            primaries.push((class, asset, parsed_sha));
        }
    }

    let mut options: Vec<ReleaseAssetOption> = primaries
        .into_iter()
        .map(|(class, asset, parsed_sha)| {
            let companion_asset = if class.backend == EngineBackend::Cuda {
                companions
                    .iter()
                    .find(|(c_class, _, _)| c_class.backend_detail == class.backend_detail)
                    .map(|(_, c_asset, c_sha)| CompanionAsset {
                        asset_name: c_asset.name.clone(),
                        size_bytes: c_asset.size,
                        sha256: c_sha.clone(),
                        download_url: c_asset.browser_download_url.clone(),
                    })
            } else {
                None
            };

            ReleaseAssetOption {
                tag: release.tag_name.clone(),
                published_at: release.published_at.clone(),
                prerelease: release.prerelease,
                asset_name: asset.name.clone(),
                backend: class.backend,
                backend_detail: class.backend_detail,
                size_bytes: asset.size,
                sha256: parsed_sha,
                download_url: asset.browser_download_url.clone(),
                companion_asset,
            }
        })
        .collect();

    options.sort_by(|a, b| {
        a.backend
            .cmp(&b.backend)
            .then_with(|| {
                // Prioritize standard generic "cpu" build before specialized SIMD variants like "cpu-avx512".
                let a_generic_cpu = a.backend == EngineBackend::Cpu && a.backend_detail == "cpu";
                let b_generic_cpu = b.backend == EngineBackend::Cpu && b.backend_detail == "cpu";
                b_generic_cpu.cmp(&a_generic_cpu)
            })
            .then_with(|| version_cmp_desc(&a.backend_detail, &b.backend_detail))
            .then_with(|| a.asset_name.cmp(&b.asset_name))
    });

    options
}

fn version_cmp_desc(a: &str, b: &str) -> std::cmp::Ordering {
    let parse_nums = |s: &str| -> Vec<u32> {
        s.split(|c: char| !c.is_ascii_digit())
            .filter(|p| !p.is_empty())
            .filter_map(|p| p.parse::<u32>().ok())
            .collect()
    };
    parse_nums(b).cmp(&parse_nums(a))
}

/// Picks the best matching asset option for `backend` from a [`ReleaseCatalog`].
pub fn select_asset_for_backend(
    catalog: &ReleaseCatalog,
    backend: EngineBackend,
) -> Option<&ReleaseAssetOption> {
    catalog.assets.iter().find(|opt| opt.backend == backend)
}

#[derive(Debug, Clone)]
struct CachedGithubReleases {
    etag: String,
    releases: Vec<GithubRelease>,
}

static RELEASES_ETAG_CACHE: Mutex<Option<CachedGithubReleases>> = Mutex::new(None);

fn fetch_releases_with_etag_cache(
    client: &Client,
    api_url: &str,
    cache: &Mutex<Option<CachedGithubReleases>>,
) -> Result<Vec<GithubRelease>, EngineError> {
    let cached_etag = cache
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .as_ref()
        .map(|entry| entry.etag.clone());

    let mut req = client.get(api_url);
    if let Some(etag) = cached_etag.as_deref() {
        req = req.header(reqwest::header::IF_NONE_MATCH, etag);
    }

    let response = req.send().map_err(|err| {
        EngineError::Runtime(format!("failed to query llama.cpp releases: {err}"))
    })?;

    ensure_allowed_github_url(response.url().as_str())?;
    if response.status() == reqwest::StatusCode::NOT_MODIFIED {
        if let Some(cached) = cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .as_ref()
        {
            return Ok(cached.releases.clone());
        }
        return Err(EngineError::Runtime(
            "GitHub Releases API returned 304 Not Modified without a cached catalog".to_owned(),
        ));
    }
    if !response.status().is_success() {
        return Err(EngineError::Runtime(format!(
            "GitHub Releases API returned HTTP {}",
            response.status()
        )));
    }

    let next_etag = response
        .headers()
        .get(reqwest::header::ETAG)
        .and_then(|val| val.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .map(str::to_owned);

    let mut body = Vec::new();
    let mut limited = response.take(MAX_CATALOG_JSON_BYTES.saturating_add(1));
    limited.read_to_end(&mut body).map_err(|err| {
        EngineError::Runtime(format!("failed to read GitHub Releases response: {err}"))
    })?;
    if body.len() as u64 > MAX_CATALOG_JSON_BYTES {
        return Err(EngineError::VerificationFailed(format!(
            "GitHub Releases API response exceeded {MAX_CATALOG_JSON_BYTES} byte limit"
        )));
    }

    let releases: Vec<GithubRelease> = serde_json::from_slice(&body).map_err(|err| {
        EngineError::Runtime(format!("failed to parse GitHub Releases JSON: {err}"))
    })?;

    if let Some(etag) = next_etag {
        *cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(CachedGithubReleases {
            etag,
            releases: releases.clone(),
        });
    }

    Ok(releases)
}

/// Queries the live GitHub Releases API for `ggml-org/llama.cpp` (using `ETag` caching to
/// preserve API rate limit quota) and returns compatible assets.
pub fn fetch_llama_release_catalog(
    os: TargetOs,
    arch: TargetArch,
) -> Result<ReleaseCatalog, EngineError> {
    ensure_allowed_github_url(LLAMA_RELEASES_API_URL)?;
    let client = build_https_client(Duration::from_secs(30))?;
    let releases =
        fetch_releases_with_etag_cache(&client, LLAMA_RELEASES_API_URL, &RELEASES_ETAG_CACHE)?;
    list_compatible_assets(&releases, os, arch)
}

/// Maximum size permitted when loading `installed_engines.json` (1 MiB).
pub const MAX_INSTALLED_MANIFEST_BYTES: u64 = 1024 * 1024;

/// Loads the SpeedIA-managed installed-engines manifest with size bounds, returning empty if absent.
pub fn load_installed_manifest(
    paths: &SpeediaPaths,
) -> Result<InstalledEngineManifest, EngineError> {
    let path = paths.installed_manifest_path();
    if !path.is_file() {
        return Ok(InstalledEngineManifest::default());
    }
    let content = read_bounded_utf8_file(&path, MAX_INSTALLED_MANIFEST_BYTES).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to read installed engines manifest '{}': {err}",
            path.display()
        ))
    })?;
    let manifest: InstalledEngineManifest = serde_json::from_str(&content).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to parse installed engines manifest '{}': {err}",
            path.display()
        ))
    })?;
    validate_schema(&manifest.schema, INSTALLED_ENGINES_SCHEMA_V1)
        .map_err(|err| EngineError::Runtime(err.to_string()))?;
    Ok(manifest)
}

/// Saves the SpeedIA-managed installed-engines manifest atomically via unique temp file, `sync_all`, and `rename`.
/// Refuses to overwrite newer-schema files (D18).
pub fn save_installed_manifest(
    paths: &SpeediaPaths,
    manifest: &InstalledEngineManifest,
) -> Result<(), EngineError> {
    paths.ensure_dirs()?;
    let path = paths.installed_manifest_path();
    if let Err(err) =
        ensure_writable_schema(&path, MAX_INSTALLED_MANIFEST_BYTES, "installed_engines", 1)
    {
        return Err(match err {
            CoreError::NewerSchema {
                file_name,
                expected,
                found,
            } => EngineError::NewerSchema {
                file_name,
                expected,
                found,
            },
            other => EngineError::Runtime(other.to_string()),
        });
    }
    let json = serde_json::to_string_pretty(manifest)
        .map_err(|err| EngineError::Runtime(format!("failed to serialize manifest: {err}")))?;
    write_atomic_unique(&path, json.as_bytes()).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to replace installed engines manifest '{}': {err}",
            path.display()
        ))
    })
}

/// Marks a previously downloaded managed engine entry as accepted by the user.
pub fn accept_installed_engine(
    paths: &SpeediaPaths,
    entry_id: &str,
) -> Result<InstalledEngineEntry, EngineError> {
    let mut manifest = load_installed_manifest(paths)?;
    let entry = manifest
        .entries
        .iter_mut()
        .find(|e| e.id == entry_id)
        .ok_or_else(|| EngineError::NotFound {
            engine: entry_id.to_owned(),
        })?;
    entry.accepted_by_user = true;
    let updated = entry.clone();
    save_installed_manifest(paths, &manifest)?;
    Ok(updated)
}

/// Downloads, verifies (official GitHub HTTPS, non-zero size, required SHA-256), and extracts
/// a selected `llama.cpp` release asset.
///
/// Always persists `accepted_by_user: false` (explicit acceptance is required in a separate step).
/// If the asset has a companion runtime bundle (e.g. `cudart-*`), it is also downloaded, verified,
/// and extracted into the same installation directory.
pub fn download_and_install_asset(
    paths: &SpeediaPaths,
    option: &ReleaseAssetOption,
) -> Result<InstalledEngineEntry, EngineError> {
    validate_release_tag(&option.tag)?;
    validate_asset_name(&option.asset_name)?;
    ensure_llama_release_download_url(&option.download_url)?;
    if option.size_bytes == 0 || option.size_bytes > MAX_DOWNLOAD_BYTES {
        return Err(EngineError::VerificationFailed(format!(
            "refusing release asset with out-of-range size {} bytes (allowed 1..={MAX_DOWNLOAD_BYTES})",
            option.size_bytes
        )));
    }
    let expected_sha256 = option
        .sha256
        .as_deref()
        .and_then(|s| parse_sha256_digest(Some(s)))
        .ok_or_else(|| {
            EngineError::VerificationFailed(format!(
                "refusing release asset '{}' without a valid SHA-256 digest",
                option.asset_name
            ))
        })?;

    let companion_expected_sha256 = if let Some(companion) = &option.companion_asset {
        validate_asset_name(&companion.asset_name)?;
        ensure_llama_release_download_url(&companion.download_url)?;
        if companion.size_bytes == 0 || companion.size_bytes > MAX_DOWNLOAD_BYTES {
            return Err(EngineError::VerificationFailed(format!(
                "refusing companion asset with out-of-range size {} bytes (allowed 1..={MAX_DOWNLOAD_BYTES})",
                companion.size_bytes
            )));
        }
        let sha = companion
            .sha256
            .as_deref()
            .and_then(|s| parse_sha256_digest(Some(s)))
            .ok_or_else(|| {
                EngineError::VerificationFailed(format!(
                    "refusing companion asset '{}' without a valid SHA-256 digest",
                    companion.asset_name
                ))
            })?;
        Some(sha)
    } else {
        None
    };

    paths.ensure_dirs()?;

    let safe_dir_name = sanitize_id(&format!("{}-{}", option.tag, option.backend_detail));
    let install_dir = paths.engines_dir.join("llama.cpp").join(&safe_dir_name);

    // Stage into a unique temp directory first, cleaned up automatically on any error.
    let nonce = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let staging_dir = paths.cache_dir.join(format!(
        "extract_{safe_dir_name}_{}_{}_{}",
        std::process::id(),
        now_unix_secs(),
        nonce
    ));
    std::fs::create_dir(&staging_dir).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to create staging dir '{}': {err}",
            staging_dir.display()
        ))
    })?;
    let mut staging_guard = DirCleanupGuard::new(staging_dir.clone());

    let entry_id = format!("managed:{safe_dir_name}");
    // Validate manifest writability and revoke any prior acceptance BEFORE promoting new binaries
    // so an interrupted install can never leave unaccepted files marked accepted_by_user: true.
    let mut pre_manifest = load_installed_manifest(paths)?;
    let had_existing = pre_manifest.entries.iter().any(|e| e.id == entry_id);
    if had_existing {
        for existing in &mut pre_manifest.entries {
            if existing.id == entry_id {
                existing.accepted_by_user = false;
            }
        }
        save_installed_manifest(paths, &pre_manifest)?;
    }

    let archive_nonce = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let archive_path = paths.cache_dir.join(format!(
        "dl_{}_{}_{}_{}",
        std::process::id(),
        now_unix_secs(),
        archive_nonce,
        option.asset_name
    ));
    let _archive_guard = FileCleanupGuard::new(archive_path.clone());
    let sha256 = download_verified_file(
        &option.download_url,
        &archive_path,
        option.size_bytes,
        Some(&expected_sha256),
    )?;
    extract_archive_safe(&archive_path, &staging_dir)?;

    let mut companion_record: Option<(String, String)> = None;
    if let (Some(companion), Some(comp_sha)) = (
        &option.companion_asset,
        companion_expected_sha256.as_deref(),
    ) {
        let comp_nonce = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let comp_path = paths.cache_dir.join(format!(
            "dl_{}_{}_{}_{}",
            std::process::id(),
            now_unix_secs(),
            comp_nonce,
            companion.asset_name
        ));
        let _comp_guard = FileCleanupGuard::new(comp_path.clone());
        let comp_actual_sha = download_verified_file(
            &companion.download_url,
            &comp_path,
            companion.size_bytes,
            Some(comp_sha),
        )?;
        extract_archive_safe(&comp_path, &staging_dir)?;
        companion_record = Some((companion.asset_name.clone(), comp_actual_sha));
    }

    let server_name = crate::discovery::server_exe_name();
    let binary_path =
        promote_staged_install(&staging_dir, &install_dir, server_name, &option.asset_name)?;
    staging_guard.disarm();

    let (companion_asset_name, companion_sha256) = match companion_record {
        Some((name, sha)) => (Some(name), Some(sha)),
        None => (None, None),
    };

    let entry = InstalledEngineEntry {
        id: entry_id,
        tag: option.tag.clone(),
        backend: option.backend,
        backend_detail: option.backend_detail.clone(),
        asset_name: option.asset_name.clone(),
        install_dir,
        binary_path,
        sha256,
        sha256_verified: true,
        companion_asset_name,
        companion_sha256,
        size_bytes: option.size_bytes,
        accepted_by_user: false,
        installed_at_unix: now_unix_secs(),
    };

    let mut manifest = load_installed_manifest(paths)?;
    manifest.entries.retain(|e| e.id != entry.id);
    manifest.entries.push(entry.clone());
    save_installed_manifest(paths, &manifest)?;

    Ok(entry)
}

fn build_https_client(timeout: Duration) -> Result<Client, EngineError> {
    ensure_rustls_provider();
    let user_agent = format!("{APP_NAME}/{APP_VERSION}");
    let redirect_policy = RedirectPolicy::custom(|attempt| {
        if attempt.previous().len() >= MAX_REDIRECT_HOPS {
            return attempt.error("too many redirects");
        }
        if let Err(err) = ensure_allowed_github_url(attempt.url().as_str()) {
            return attempt.error(err.to_string());
        }
        attempt.follow()
    });
    Client::builder()
        .user_agent(user_agent)
        .timeout(timeout)
        .https_only(true)
        .redirect(redirect_policy)
        .build()
        .map_err(|err| EngineError::Runtime(format!("failed to build HTTPS client: {err}")))
}

fn download_verified_file(
    url: &str,
    dest_path: &Path,
    expected_size: u64,
    expected_sha256: Option<&str>,
) -> Result<String, EngineError> {
    ensure_llama_release_download_url(url)?;
    if expected_size == 0 || expected_size > MAX_DOWNLOAD_BYTES {
        return Err(EngineError::VerificationFailed(format!(
            "expected download size must be within 1..={MAX_DOWNLOAD_BYTES} bytes"
        )));
    }
    let normalized_expected_sha = expected_sha256
        .and_then(|s| parse_sha256_digest(Some(s)))
        .ok_or_else(|| {
            EngineError::VerificationFailed("missing or invalid required SHA-256 digest".to_owned())
        })?;

    let client = build_https_client(Duration::from_secs(600))?;

    let mut response = client
        .get(url)
        .send()
        .map_err(|err| EngineError::Runtime(format!("download failed for '{url}': {err}")))?;

    ensure_allowed_github_url(response.url().as_str())?;
    if !response.status().is_success() {
        return Err(EngineError::Runtime(format!(
            "download returned HTTP {} for '{url}'",
            response.status()
        )));
    }

    let nonce = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut tmp_os = dest_path.as_os_str().to_os_string();
    tmp_os.push(format!(".{}.{}.part", std::process::id(), nonce));
    let tmp_path = PathBuf::from(tmp_os);
    let mut tmp_guard = FileCleanupGuard::new(tmp_path.clone());

    let mut file = File::create(&tmp_path).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to create temp file '{}': {err}",
            tmp_path.display()
        ))
    })?;

    let mut hasher = Sha256::new();
    let mut downloaded: u64 = 0;
    let mut buf = [0_u8; 64 * 1024];

    loop {
        let n = response.read(&mut buf).map_err(|err| {
            EngineError::Runtime(format!("stream read error downloading '{url}': {err}"))
        })?;
        if n == 0 {
            break;
        }
        downloaded = downloaded.saturating_add(n as u64);
        if downloaded > expected_size {
            return Err(EngineError::VerificationFailed(format!(
                "download exceeded declared size of {expected_size} bytes"
            )));
        }
        file.write_all(&buf[..n])
            .map_err(|err| EngineError::Runtime(format!("disk write error: {err}")))?;
        hasher.update(&buf[..n]);
    }

    file.sync_all()
        .map_err(|err| EngineError::Runtime(format!("failed to flush temp file: {err}")))?;
    drop(file);

    let digest = hasher.finalize();
    let actual_sha256: String = digest.iter().map(|b| format!("{b:02x}")).collect();

    verify_downloaded_bytes_and_hash(
        downloaded,
        expected_size,
        &actual_sha256,
        Some(&normalized_expected_sha),
    )?;

    if dest_path.exists() {
        let _ = std::fs::remove_file(dest_path);
    }
    std::fs::rename(&tmp_path, dest_path).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to finalize downloaded file '{}': {err}",
            dest_path.display()
        ))
    })?;
    tmp_guard.disarm();

    Ok(actual_sha256)
}

/// Verifies downloaded byte count (non-zero, exact match) and required SHA-256 hex digest.
pub fn verify_downloaded_bytes_and_hash(
    actual_size: u64,
    expected_size: u64,
    actual_sha256: &str,
    expected_sha256: Option<&str>,
) -> Result<(), EngineError> {
    if expected_size == 0 || expected_size > MAX_DOWNLOAD_BYTES {
        return Err(EngineError::VerificationFailed(format!(
            "expected download size must be within 1..={MAX_DOWNLOAD_BYTES} bytes"
        )));
    }
    if actual_size != expected_size {
        return Err(EngineError::VerificationFailed(format!(
            "size mismatch: expected {expected_size} bytes, downloaded {actual_size} bytes"
        )));
    }
    let expected = expected_sha256.ok_or_else(|| {
        EngineError::VerificationFailed(
            "missing required SHA-256 digest for release verification".to_owned(),
        )
    })?;
    let normalized_expected = parse_sha256_digest(Some(expected)).ok_or_else(|| {
        EngineError::VerificationFailed(format!(
            "invalid expected SHA-256 digest format '{expected}'"
        ))
    })?;
    if !actual_sha256.eq_ignore_ascii_case(&normalized_expected) {
        return Err(EngineError::VerificationFailed(format!(
            "SHA-256 mismatch: expected {normalized_expected}, computed {actual_sha256}"
        )));
    }
    Ok(())
}

/// Safely extracts a `.zip`, `.tar.gz`, or `.tgz` archive into `dest_dir`, rejecting path traversal
/// and enforcing [`ExtractLimits::default()`].
pub fn extract_archive_safe(archive_path: &Path, dest_dir: &Path) -> Result<(), EngineError> {
    extract_archive_safe_with_limits(archive_path, dest_dir, ExtractLimits::default())
}

/// Safely extracts a `.zip`, `.tar.gz`, or `.tgz` archive into `dest_dir` with explicit resource bounds.
pub fn extract_archive_safe_with_limits(
    archive_path: &Path,
    dest_dir: &Path,
    limits: ExtractLimits,
) -> Result<(), EngineError> {
    let lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if lower.ends_with(".zip") {
        extract_zip_safe_with_limits(archive_path, dest_dir, limits)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        extract_tar_gz_safe_with_limits(archive_path, dest_dir, limits)
    } else {
        Err(EngineError::VerificationFailed(format!(
            "unsupported archive format '{}'",
            archive_path.display()
        )))
    }
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn validate_relative_archive_path(rel: &Path) -> Result<PathBuf, EngineError> {
    let mut clean = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.contains(':')
                    || s.chars().any(char::is_control)
                    || s.ends_with('.')
                    || s.ends_with(' ')
                    || is_windows_reserved_device_name(&s)
                {
                    return Err(EngineError::VerificationFailed(format!(
                        "unsafe archive entry path '{}'",
                        rel.display()
                    )));
                }
                clean.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(EngineError::VerificationFailed(format!(
                    "unsafe archive entry path '{}'",
                    rel.display()
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(EngineError::VerificationFailed(
            "empty archive entry path".to_owned(),
        ));
    }
    Ok(clean)
}

fn copy_bounded<R: Read, W: Write>(
    reader: &mut R,
    writer: &mut W,
    max_file_bytes: u64,
    remaining_total: u64,
    entry_display: &Path,
) -> Result<u64, EngineError> {
    let cap = max_file_bytes.min(remaining_total);
    let mut limited = reader.take(cap.saturating_add(1));
    let written = std::io::copy(&mut limited, writer).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to extract '{}': {err}",
            entry_display.display()
        ))
    })?;
    if written > max_file_bytes {
        return Err(EngineError::VerificationFailed(format!(
            "archive entry '{}' exceeds max file size ({max_file_bytes} bytes)",
            entry_display.display()
        )));
    }
    if written > remaining_total {
        return Err(EngineError::VerificationFailed(format!(
            "archive exceeds total decompressed size limit while extracting '{}'",
            entry_display.display()
        )));
    }
    Ok(written)
}

fn validate_relative_symlink_target(
    entry_rel: &Path,
    link_target: &Path,
) -> Result<PathBuf, EngineError> {
    let raw = link_target.to_string_lossy();
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.starts_with('\\')
        || raw.chars().any(char::is_control)
        || link_target.is_absolute()
    {
        return Err(EngineError::VerificationFailed(format!(
            "unsafe symlink target '{}' in archive",
            link_target.display()
        )));
    }
    let mut clean = PathBuf::new();
    for component in link_target.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(EngineError::VerificationFailed(format!(
                    "unsafe symlink target '{}' in archive",
                    link_target.display()
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(EngineError::VerificationFailed(
            "empty symlink target in archive".to_owned(),
        ));
    }
    // Verify the resolved target remains within the archive root (no escape via parent traversal).
    let mut resolved_depth: usize = entry_rel
        .parent()
        .map(|p| p.components().count())
        .unwrap_or(0);
    for component in clean.components() {
        if let Component::Normal(_) = component {
            resolved_depth = resolved_depth.saturating_add(1);
        }
    }
    if resolved_depth == 0 {
        return Err(EngineError::VerificationFailed(format!(
            "unsafe symlink target '{}' in archive",
            link_target.display()
        )));
    }
    Ok(clean)
}

fn extract_zip_safe_with_limits(
    archive_path: &Path,
    dest_dir: &Path,
    limits: ExtractLimits,
) -> Result<(), EngineError> {
    let file = File::open(archive_path).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to open zip '{}': {err}",
            archive_path.display()
        ))
    })?;
    let mut archive = ZipArchive::new(BufReader::new(file)).map_err(|err| {
        EngineError::VerificationFailed(format!(
            "invalid zip archive '{}': {err}",
            archive_path.display()
        ))
    })?;

    if archive.len() > limits.max_entries {
        return Err(EngineError::VerificationFailed(format!(
            "zip archive contains {} entries, exceeding limit of {}",
            archive.len(),
            limits.max_entries
        )));
    }

    let mut total_extracted: u64 = 0;

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|err| {
            EngineError::VerificationFailed(format!("corrupt zip entry #{idx}: {err}"))
        })?;
        if entry.is_symlink() {
            return Err(EngineError::VerificationFailed(format!(
                "symlinks are not permitted in zip archives (entry #{idx})"
            )));
        }
        let Some(enclosed) = entry.enclosed_name() else {
            return Err(EngineError::VerificationFailed(format!(
                "unsafe zip entry path '{}'",
                entry
                    .name()
                    .map(|n| n.into_owned())
                    .unwrap_or_else(|_| "<invalid>".to_owned())
            )));
        };
        let rel = validate_relative_archive_path(&enclosed)?;
        let out_path = dest_dir.join(rel);

        if entry.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create dir '{}': {err}",
                    out_path.display()
                ))
            })?;
        } else {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    EngineError::Runtime(format!(
                        "failed to create parent dir '{}': {err}",
                        parent.display()
                    ))
                })?;
            }
            let remaining = limits.max_total_bytes.saturating_sub(total_extracted);
            let mut out_file = File::create(&out_path).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create extracted file '{}': {err}",
                    out_path.display()
                ))
            })?;
            let written = copy_bounded(
                &mut entry,
                &mut out_file,
                limits.max_file_bytes,
                remaining,
                &out_path,
            )?;
            total_extracted = total_extracted.saturating_add(written);
            apply_unix_permissions(&out_path, entry.unix_mode());
        }
    }

    Ok(())
}

fn extract_tar_gz_safe_with_limits(
    archive_path: &Path,
    dest_dir: &Path,
    limits: ExtractLimits,
) -> Result<(), EngineError> {
    let file = File::open(archive_path).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to open tar.gz '{}': {err}",
            archive_path.display()
        ))
    })?;
    const TAR_HEADER_ALLOWANCE_BYTES: u64 = 64 * 1024 * 1024;
    let decoder = GzDecoder::new(BufReader::new(file)).take(
        limits
            .max_total_bytes
            .saturating_add(TAR_HEADER_ALLOWANCE_BYTES),
    );
    let mut archive = Archive::new(decoder);

    let entries = archive.entries().map_err(|err| {
        EngineError::VerificationFailed(format!(
            "invalid tar.gz archive '{}': {err}",
            archive_path.display()
        ))
    })?;

    let mut entry_count: usize = 0;
    let mut total_extracted: u64 = 0;

    for item in entries {
        entry_count = entry_count.saturating_add(1);
        if entry_count > limits.max_entries {
            return Err(EngineError::VerificationFailed(format!(
                "tar.gz archive exceeds max entry count ({})",
                limits.max_entries
            )));
        }

        let mut entry = item.map_err(|err| {
            EngineError::VerificationFailed(format!("corrupt tar.gz entry: {err}"))
        })?;
        let raw_path = entry.path().map_err(|err| {
            EngineError::VerificationFailed(format!("invalid tar entry path: {err}"))
        })?;
        let rel = validate_relative_archive_path(&raw_path)?;
        let out_path = dest_dir.join(&rel);

        let entry_type = entry.header().entry_type();
        if !entry_type.is_file() && entry.header().size().unwrap_or(0) > 0 {
            return Err(EngineError::VerificationFailed(format!(
                "non-file tar entry '{}' declares unexpected payload size",
                rel.display()
            )));
        }
        if entry_type.is_hard_link() {
            return Err(EngineError::VerificationFailed(format!(
                "hard links are not allowed in archive ('{}')",
                rel.display()
            )));
        }
        if entry_type.is_symlink() {
            let link_target = entry
                .link_name()
                .map_err(|err| {
                    EngineError::VerificationFailed(format!("invalid symlink target: {err}"))
                })?
                .ok_or_else(|| {
                    EngineError::VerificationFailed(format!(
                        "symlink entry '{}' missing link target",
                        rel.display()
                    ))
                })?;
            let clean_target = validate_relative_symlink_target(&rel, &link_target)?;
            #[cfg(unix)]
            {
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent).map_err(|err| {
                        EngineError::Runtime(format!(
                            "failed to create parent dir '{}': {err}",
                            parent.display()
                        ))
                    })?;
                }
                if out_path.symlink_metadata().is_ok() {
                    let _ = std::fs::remove_file(&out_path);
                }
                std::os::unix::fs::symlink(&clean_target, &out_path).map_err(|err| {
                    EngineError::Runtime(format!(
                        "failed to create symlink '{}' -> '{}': {err}",
                        out_path.display(),
                        clean_target.display()
                    ))
                })?;
            }
            #[cfg(not(unix))]
            let _ = clean_target;
            continue;
        }

        if entry_type.is_dir() {
            std::fs::create_dir_all(&out_path).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create dir '{}': {err}",
                    out_path.display()
                ))
            })?;
        } else if entry_type.is_file() {
            if let Some(parent) = out_path.parent() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    EngineError::Runtime(format!(
                        "failed to create parent dir '{}': {err}",
                        parent.display()
                    ))
                })?;
            }
            let remaining = limits.max_total_bytes.saturating_sub(total_extracted);
            let mut out_file = File::create(&out_path).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create extracted file '{}': {err}",
                    out_path.display()
                ))
            })?;
            let written = copy_bounded(
                &mut entry,
                &mut out_file,
                limits.max_file_bytes,
                remaining,
                &out_path,
            )?;
            total_extracted = total_extracted.saturating_add(written);
            apply_unix_permissions(&out_path, entry.header().mode().ok());
        } else {
            return Err(EngineError::VerificationFailed(format!(
                "unsupported special archive entry type {:?} for '{}'",
                entry_type,
                rel.display()
            )));
        }
    }

    Ok(())
}

/// Masks Unix file permissions to owner-only (`0o700` executable / `0o600` regular),
/// stripping SUID (`0o4000`), SGID (`0o2000`), sticky (`0o1000`), and group/other bits (`0o077`).
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn sanitize_unix_mode(mode: u32) -> u32 {
    if (mode & 0o100) != 0 { 0o700 } else { 0o600 }
}

#[cfg(unix)]
fn apply_unix_permissions(path: &Path, mode: Option<u32>) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(m) = mode {
        let safe_mode = sanitize_unix_mode(m);
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(safe_mode));
    }
}

#[cfg(not(unix))]
fn apply_unix_permissions(_path: &Path, _mode: Option<u32>) {}

/// Verifies that `staging_dir` contains `server_name` BEFORE replacing `install_dir`,
/// swapping via a temporary backup directory so any failure preserves the previous installation.
fn promote_staged_install(
    staging_dir: &Path,
    install_dir: &Path,
    server_name: &str,
    asset_name: &str,
) -> Result<PathBuf, EngineError> {
    promote_staged_install_with_mover(
        staging_dir,
        install_dir,
        server_name,
        asset_name,
        &mut move_dir_with_fallback,
    )
}

fn promote_staged_install_with_mover<F>(
    staging_dir: &Path,
    install_dir: &Path,
    server_name: &str,
    asset_name: &str,
    move_dir: &mut F,
) -> Result<PathBuf, EngineError>
where
    F: FnMut(&Path, &Path) -> Result<(), EngineError>,
{
    let staged_binary = find_file_recursive(staging_dir, server_name).ok_or_else(|| {
        EngineError::VerificationFailed(format!(
            "archive '{asset_name}' did not contain '{server_name}'"
        ))
    })?;
    let rel_binary = staged_binary
        .strip_prefix(staging_dir)
        .map(Path::to_path_buf)
        .map_err(|_| {
            EngineError::VerificationFailed(format!(
                "failed to resolve relative binary path inside archive '{asset_name}'"
            ))
        })?;

    if let Some(parent) = install_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            EngineError::Runtime(format!(
                "failed to create engines parent dir '{}': {err}",
                parent.display()
            ))
        })?;
    }

    let backup_dir = if install_dir.exists() {
        let nonce = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let mut bak_os = install_dir.as_os_str().to_os_string();
        bak_os.push(format!(".{}.{}.old", std::process::id(), nonce));
        let bak_path = PathBuf::from(bak_os);
        move_dir(install_dir, &bak_path)?;
        Some(bak_path)
    } else {
        None
    };

    let rollback = |move_dir: &mut F| {
        let _ = std::fs::remove_dir_all(install_dir);
        if let Some(bak) = &backup_dir {
            let _ = move_dir(bak, install_dir);
        }
    };

    if let Err(err) = move_dir(staging_dir, install_dir) {
        rollback(move_dir);
        return Err(err);
    }

    let final_binary = install_dir.join(rel_binary);
    if !final_binary.is_file() {
        rollback(move_dir);
        return Err(EngineError::VerificationFailed(format!(
            "promoted archive '{asset_name}' missing expected '{server_name}'"
        )));
    }

    if let Some(bak) = backup_dir {
        let _ = std::fs::remove_dir_all(bak);
    }

    Ok(final_binary)
}

fn move_dir_with_fallback(src: &Path, dst: &Path) -> Result<(), EngineError> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_dir_recursive(src, dst)?;
    std::fs::remove_dir_all(src).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to remove staging directory '{}': {err}",
            src.display()
        ))
    })?;
    Ok(())
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> Result<(), EngineError> {
    std::fs::create_dir_all(dst).map_err(|err| {
        EngineError::Runtime(format!("failed to create dir '{}': {err}", dst.display()))
    })?;
    for entry in std::fs::read_dir(src).map_err(|err| {
        EngineError::Runtime(format!("failed to read dir '{}': {err}", src.display()))
    })? {
        let entry = entry.map_err(|err| EngineError::Runtime(err.to_string()))?;
        let file_type = entry
            .file_type()
            .map_err(|err| EngineError::Runtime(err.to_string()))?;
        let target = dst.join(entry.file_name());
        if file_type.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else if file_type.is_file() {
            std::fs::copy(entry.path(), &target).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to copy '{}' to '{}': {err}",
                    entry.path().display(),
                    target.display()
                ))
            })?;
        } else if file_type.is_symlink() {
            #[cfg(unix)]
            {
                let link_target = std::fs::read_link(entry.path()).map_err(|err| {
                    EngineError::Runtime(format!(
                        "failed to read symlink '{}': {err}",
                        entry.path().display()
                    ))
                })?;
                std::os::unix::fs::symlink(&link_target, &target).map_err(|err| {
                    EngineError::Runtime(format!(
                        "failed to copy symlink '{}': {err}",
                        target.display()
                    ))
                })?;
            }
        }
    }
    Ok(())
}

fn find_file_recursive(root: &Path, file_name: &str) -> Option<PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    let mut visited = BTreeSet::new();
    while let Some(dir) = stack.pop() {
        if !visited.insert(dir.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(file_name))
            {
                return Some(path);
            } else if ft.is_dir() {
                stack.push(path);
            }
        }
    }
    None
}

fn sanitize_id(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use zip::write::SimpleFileOptions;

    fn sample_releases() -> Vec<GithubRelease> {
        vec![
            GithubRelease {
                tag_name: "v1.1.1".to_owned(),
                published_at: Some("2026-12-04T08:21:49Z".to_owned()),
                prerelease: false,
                draft: false,
                assets: vec![GithubAsset {
                    name: "nightly-tag.txt".to_owned(),
                    size: 7,
                    browser_download_url:
                        "https://github.com/ggml-org/llama.cpp/releases/download/v1.1.1/nightly-tag.txt"
                            .to_owned(),
                    digest: Some(
                        "sha256:309288df91dc128bd9512ef5e754a11c08f2adf3fc2b9dbd5da345f1a666b847"
                            .to_owned(),
                    ),
                }],
            },
            GithubRelease {
                tag_name: "b13090".to_owned(),
                published_at: Some("2026-12-08T10:00:00Z".to_owned()),
                prerelease: true,
                draft: false,
                assets: vec![
                    GithubAsset {
                        name: "cudart-llama-bin-win-cuda-13.5-x64.zip".to_owned(),
                        size: 426_314_199,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/cudart-llama-bin-win-cuda-13.5-x64.zip".to_owned(),
                        digest: Some(format!("sha256:{}", "a".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                        size: 25_644_456,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                        digest: Some(format!("sha256:{}", "b".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
                        size: 38_726_362,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
                        digest: Some(format!("sha256:{}", "c".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-win-cuda-12.4-x64.zip".to_owned(),
                        size: 377_012_239,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cuda-12.4-x64.zip".to_owned(),
                        digest: Some(format!("sha256:{}", "d".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-win-cuda-13.5-x64.zip".to_owned(),
                        size: 235_388_970,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cuda-13.5-x64.zip".to_owned(),
                        digest: Some(format!("sha256:{}", "e".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-ubuntu-vulkan-x64.tar.gz".to_owned(),
                        size: 36_647_795,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-ubuntu-vulkan-x64.tar.gz".to_owned(),
                        digest: Some(format!("sha256:{}", "f".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-ubuntu-x64.tar.gz".to_owned(),
                        size: 23_834_990,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-ubuntu-x64.tar.gz".to_owned(),
                        digest: None,
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-macos-arm64.tar.gz".to_owned(),
                        size: 17_239_878,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-macos-arm64.tar.gz".to_owned(),
                        digest: None,
                    },
                    GithubAsset {
                        name: "llama-b13090-ui.tar.gz".to_owned(),
                        size: 2_732_809,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-ui.tar.gz".to_owned(),
                        digest: None,
                    },
                ],
            },
        ]
    }

    #[test]
    fn lists_and_selects_assets_dynamically_across_platforms() {
        let releases = sample_releases();

        let win = list_compatible_assets(&releases, TargetOs::Windows, TargetArch::X86_64)
            .expect("win catalog");
        assert_eq!(win.tag, "b13090");
        assert_eq!(win.assets.len(), 4);
        assert_eq!(win.assets[0].backend, EngineBackend::Vulkan);
        assert_eq!(
            select_asset_for_backend(&win, EngineBackend::Cpu)
                .expect("cpu")
                .asset_name,
            "llama-b13090-bin-win-cpu-x64.zip"
        );
        let cuda = select_asset_for_backend(&win, EngineBackend::Cuda).expect("cuda");
        assert_eq!(cuda.backend_detail, "cuda-13.5");
        assert_eq!(
            cuda.companion_asset.as_ref().map(|c| c.asset_name.as_str()),
            Some("cudart-llama-bin-win-cuda-13.5-x64.zip")
        );

        let linux = list_compatible_assets(&releases, TargetOs::Linux, TargetArch::X86_64)
            .expect("linux catalog");
        assert_eq!(linux.assets.len(), 2);
        assert!(select_asset_for_backend(&linux, EngineBackend::Cpu).is_some());
        assert!(select_asset_for_backend(&linux, EngineBackend::Vulkan).is_some());

        let mac = list_compatible_assets(&releases, TargetOs::MacOs, TargetArch::Aarch64)
            .expect("mac catalog");
        assert_eq!(mac.assets.len(), 1);
        assert_eq!(mac.assets[0].backend, EngineBackend::Metal);
    }

    #[test]
    fn enforces_https_size_and_sha256_verification() {
        assert!(ensure_https_url("https://github.com/foo").is_ok());
        assert!(ensure_https_url("http://github.com/foo").is_err());

        let digest = "a".repeat(64);
        assert_eq!(
            parse_sha256_digest(Some(&format!("sha256:{}", digest.to_uppercase()))),
            Some(digest.clone())
        );
        assert!(verify_downloaded_bytes_and_hash(100, 100, &digest, Some(&digest)).is_ok());
        assert!(matches!(
            verify_downloaded_bytes_and_hash(99, 100, &digest, Some(&digest)),
            Err(EngineError::VerificationFailed(_))
        ));
        assert!(matches!(
            verify_downloaded_bytes_and_hash(100, 100, &"b".repeat(64), Some(&digest)),
            Err(EngineError::VerificationFailed(_))
        ));
    }

    #[test]
    fn safe_zip_extraction_extracts_valid_and_rejects_traversal() {
        let root = std::env::temp_dir().join(format!("speedia_zip_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp");

        // Valid zip
        let valid_zip = root.join("valid.zip");
        {
            let file = File::create(&valid_zip).expect("create zip");
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("bin/llama-server.exe", SimpleFileOptions::default())
                .expect("start file");
            writer.write_all(b"dummy-binary").expect("write");
            writer.finish().expect("finish");
        }
        let dest_ok = root.join("ok");
        extract_archive_safe(&valid_zip, &dest_ok).expect("extract valid zip");
        assert_eq!(
            std::fs::read(dest_ok.join("bin").join("llama-server.exe")).expect("read"),
            b"dummy-binary"
        );

        // Traversal zip (build raw entry with `../evil.txt`)
        let bad_zip = root.join("evil.zip");
        {
            let mut buf = Cursor::new(Vec::new());
            {
                let mut writer = zip::ZipWriter::new(&mut buf);
                writer
                    .start_file("../evil.txt", SimpleFileOptions::default())
                    .expect("start evil");
                writer.write_all(b"pwn").expect("write evil");
                writer.finish().expect("finish evil");
            }
            std::fs::write(&bad_zip, buf.into_inner()).expect("write evil zip");
        }
        let dest_bad = root.join("bad");
        assert!(matches!(
            extract_archive_safe(&bad_zip, &dest_bad),
            Err(EngineError::VerificationFailed(_))
        ));
        assert!(!root.join("evil.txt").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_traversal_asset_names_zero_size_missing_sha256_and_untrusted_urls() {
        let digest = "a".repeat(64);
        assert!(matches!(
            verify_downloaded_bytes_and_hash(0, 0, &digest, None),
            Err(EngineError::VerificationFailed(_))
        ));
        assert!(matches!(
            verify_downloaded_bytes_and_hash(100, 0, &digest, Some(&digest)),
            Err(EngineError::VerificationFailed(_))
        ));
        assert!(matches!(
            verify_downloaded_bytes_and_hash(100, 100, &digest, None),
            Err(EngineError::VerificationFailed(_))
        ));

        let poisoned = vec![GithubRelease {
            tag_name: "b13090".to_owned(),
            published_at: Some("2026-12-08T10:00:00Z".to_owned()),
            prerelease: true,
            draft: false,
            assets: vec![
                GithubAsset {
                    name: "../../evil-bin-win-cpu-x64.zip".to_owned(),
                    size: 1234,
                    browser_download_url:
                        "https://github.com/ggml-org/llama.cpp/releases/download/b13090/a.zip"
                            .to_owned(),
                    digest: Some(format!("sha256:{digest}")),
                },
                GithubAsset {
                    name: "llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                    size: 1234,
                    browser_download_url: "https://attacker.tld/fake.zip".to_owned(),
                    digest: Some(format!("sha256:{digest}")),
                },
            ],
        }];
        assert!(list_compatible_assets(&poisoned, TargetOs::Windows, TargetArch::X86_64).is_err());

        for bad_name in [
            "",
            ".",
            "..",
            "../evil.zip",
            "a/b.zip",
            "a\\b.zip",
            "C:\\evil.zip",
            "foo:bar.zip",
            "CON",
            "CON.zip",
            "nul.tar.gz",
            "com1.zip",
            "lpt9.zip",
            "trailing.",
            " trailing.zip",
            "bad\nname.zip",
        ] {
            assert!(
                validate_asset_name(bad_name).is_err(),
                "asset_name '{bad_name}' must be rejected"
            );
        }
        assert!(validate_asset_name("llama-b13090-bin-win-vulkan-x64.zip").is_ok());

        assert!(
            ensure_llama_release_download_url(
                "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cpu-x64.zip"
            )
            .is_ok()
        );
        // SPD-08: CDN hosts are allowed for redirects, not as initial download URLs.
        assert!(
            ensure_allowed_github_url(
                "https://release-assets.githubusercontent.com/some/asset.zip"
            )
            .is_ok()
        );
        assert!(
            ensure_llama_release_download_url(
                "https://release-assets.githubusercontent.com/some/asset.zip"
            )
            .is_err()
        );
        assert!(
            ensure_llama_release_download_url(
                "https://objects.githubusercontent.com/some/asset.zip"
            )
            .is_err()
        );
        for bad_url in [
            "http://github.com/ggml-org/llama.cpp/releases/download/b13090/a.zip",
            "https://attacker.tld/a.zip",
            "https://github.com@attacker.tld/ggml-org/llama.cpp/releases/download/b13090/a.zip",
            "https://github.com/other/repo/releases/download/b13090/a.zip",
            "https://api.github.com/repos/ggml-org/llama.cpp/releases",
            "https://github.com:8443/ggml-org/llama.cpp/releases/download/b13090/a.zip",
        ] {
            assert!(
                ensure_llama_release_download_url(bad_url).is_err(),
                "URL '{bad_url}' must be rejected"
            );
        }

        // Verify download_and_install_asset fails early before any network or disk side effects
        // on traversal names, zero size, missing SHA-256, or untrusted URLs.
        let root = std::env::temp_dir().join(format!("speedia_h2_01_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = SpeediaPaths::from_base_dir(&root);

        let base_opt = ReleaseAssetOption {
            tag: "b13090".to_owned(),
            published_at: None,
            prerelease: true,
            asset_name: "llama-b13090-bin-win-cpu-x64.zip".to_owned(),
            backend: EngineBackend::Cpu,
            backend_detail: "cpu".to_owned(),
            size_bytes: 100,
            sha256: Some(digest.clone()),
            download_url:
                "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cpu-x64.zip"
                    .to_owned(),
            companion_asset: None,
        };

        let mut traversal_opt = base_opt.clone();
        traversal_opt.asset_name = "..\\escape.bat".to_owned();
        assert!(matches!(
            download_and_install_asset(&paths, &traversal_opt),
            Err(EngineError::VerificationFailed(_))
        ));

        let mut zero_size_opt = base_opt.clone();
        zero_size_opt.size_bytes = 0;
        assert!(matches!(
            download_and_install_asset(&paths, &zero_size_opt),
            Err(EngineError::VerificationFailed(_))
        ));

        let mut no_sha_opt = base_opt.clone();
        no_sha_opt.sha256 = None;
        assert!(matches!(
            download_and_install_asset(&paths, &no_sha_opt),
            Err(EngineError::VerificationFailed(_))
        ));

        let mut evil_url_opt = base_opt.clone();
        evil_url_opt.download_url = "https://attacker.tld/evil.zip".to_owned();
        assert!(matches!(
            download_and_install_asset(&paths, &evil_url_opt),
            Err(EngineError::VerificationFailed(_))
        ));

        // Verify RAII guard removes temporary file when dropped armed.
        std::fs::create_dir_all(&root).expect("create temp");
        let guarded_file = root.join("temp_artifact.zip");
        std::fs::write(&guarded_file, b"payload").expect("write temp");
        {
            let _guard = FileCleanupGuard::new(guarded_file.clone());
        }
        assert!(!guarded_file.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tar_gz_rejects_rooted_symlink_and_hard_links() {
        let root = std::env::temp_dir().join(format!("speedia_h2_04_tar_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp");

        // 1. Tarball with Windows rooted symlink (`\Windows\System32\evil`)
        let bad_sym_tgz = root.join("bad_sym.tar.gz");
        {
            let file = File::create(&bad_sym_tgz).expect("create tgz");
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Symlink);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_link(&mut header, "bin/lib.so", r"\Windows\System32\evil")
                .expect("append bad symlink");
            builder.finish().expect("finish tar");
        }
        assert!(
            matches!(
                extract_archive_safe(&bad_sym_tgz, &root.join("out_sym")),
                Err(EngineError::VerificationFailed(_))
            ),
            "rooted symlink target must be rejected"
        );

        // 2. Tarball with hard link
        let hard_link_tgz = root.join("hard_link.tar.gz");
        {
            let file = File::create(&hard_link_tgz).expect("create tgz");
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Link);
            header.set_size(0);
            header.set_cksum();
            builder
                .append_link(&mut header, "bin/hard", "bin/target")
                .expect("append hard link");
            builder.finish().expect("finish tar");
        }
        assert!(
            matches!(
                extract_archive_safe(&hard_link_tgz, &root.join("out_hard")),
                Err(EngineError::VerificationFailed(_))
            ),
            "hard links in archive must be rejected"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extraction_enforces_size_entry_limits_unix_mask_and_non_destructive_swap() {
        let root = std::env::temp_dir().join(format!("speedia_h2_04_lim_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp");

        // 1. Zip exceeding total byte limit (simulated zip bomb)
        let bomb_zip = root.join("bomb.zip");
        {
            let file = File::create(&bomb_zip).expect("create zip");
            let mut writer = zip::ZipWriter::new(file);
            writer
                .start_file("a.bin", SimpleFileOptions::default())
                .expect("start a");
            writer.write_all(&vec![b'A'; 4096]).expect("write a");
            writer.finish().expect("finish");
        }
        let tight = ExtractLimits {
            max_entries: 10,
            max_file_bytes: 1024,
            max_total_bytes: 2048,
        };
        assert!(matches!(
            extract_archive_safe_with_limits(&bomb_zip, &root.join("out_bomb"), tight),
            Err(EngineError::VerificationFailed(_))
        ));

        // 2. Zip exceeding entry count limit
        let many_zip = root.join("many.zip");
        {
            let file = File::create(&many_zip).expect("create zip");
            let mut writer = zip::ZipWriter::new(file);
            for i in 0..5 {
                writer
                    .start_file(format!("f{i}.txt"), SimpleFileOptions::default())
                    .expect("start");
                writer.write_all(b"x").expect("write");
            }
            writer.finish().expect("finish");
        }
        let max_three = ExtractLimits {
            max_entries: 3,
            max_file_bytes: 1024,
            max_total_bytes: 4096,
        };
        assert!(matches!(
            extract_archive_safe_with_limits(&many_zip, &root.join("out_many"), max_three),
            Err(EngineError::VerificationFailed(_))
        ));

        // 3. Tar.gz exceeding total byte limit
        let bomb_tgz = root.join("bomb.tar.gz");
        {
            let file = File::create(&bomb_tgz).expect("create tgz");
            let enc = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
            let mut builder = tar::Builder::new(enc);
            let payload = vec![b'B'; 4096];
            let mut header = tar::Header::new_gnu();
            header.set_size(payload.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder
                .append_data(&mut header, "bin/big.bin", &payload[..])
                .expect("append");
            builder.finish().expect("finish");
        }
        assert!(matches!(
            extract_archive_safe_with_limits(&bomb_tgz, &root.join("out_tgz_bomb"), tight),
            Err(EngineError::VerificationFailed(_))
        ));

        // 4. Unix permission masking strips SUID/SGID/sticky/group/other bits
        assert_eq!(sanitize_unix_mode(0o4777), 0o700);
        assert_eq!(sanitize_unix_mode(0o2755), 0o700);
        assert_eq!(sanitize_unix_mode(0o1666), 0o600);
        assert_eq!(sanitize_unix_mode(0o0644), 0o600);

        // 5. Non-destructive replacement preserves existing install_dir when staging lacks llama-server
        let existing_dir = root.join("install");
        std::fs::create_dir_all(&existing_dir).expect("create existing");
        let existing_srv = existing_dir.join(crate::discovery::server_exe_name());
        std::fs::write(&existing_srv, b"old-good-binary").expect("write existing");

        let bad_staging = root.join("bad_staging");
        std::fs::create_dir_all(&bad_staging).expect("create bad staging");
        std::fs::write(bad_staging.join("README.txt"), b"no binary here").expect("write readme");

        assert!(matches!(
            promote_staged_install(
                &bad_staging,
                &existing_dir,
                crate::discovery::server_exe_name(),
                "bad.zip"
            ),
            Err(EngineError::VerificationFailed(_))
        ));
        assert_eq!(
            std::fs::read(&existing_srv).expect("existing preserved"),
            b"old-good-binary"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn classify_and_select_rejects_malformed_digest_avoids_avx512_as_cpu_and_prefers_newer_release()
    {
        let digest = "c".repeat(64);
        let releases = vec![
            GithubRelease {
                tag_name: "b13090".to_owned(),
                published_at: Some("2026-12-08T10:00:00Z".to_owned()),
                prerelease: true,
                draft: false,
                assets: vec![
                    GithubAsset {
                        name: "llama-b13090-bin-win-avx512-x64.zip".to_owned(),
                        size: 25_000_000,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-avx512-x64.zip".to_owned(),
                        digest: Some(format!("sha256:{digest}")),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-win-hip-radeon-x64.zip".to_owned(),
                        size: 40_000_000,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-hip-radeon-x64.zip".to_owned(),
                        digest: Some(format!("sha256:{digest}")),
                    },
                    GithubAsset {
                        name: "random-tool-win-x64.zip".to_owned(),
                        size: 5_000_000,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/random-tool-win-x64.zip".to_owned(),
                        digest: Some(format!("sha256:{digest}")),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                        size: 25_644_456,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                        digest: Some(format!("sha256:{digest}")),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
                        size: 38_000_000,
                        browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/b13090/llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
                        digest: Some("sha512:notasha256".to_owned()),
                    },
                ],
            },
            GithubRelease {
                tag_name: "v1.0.0".to_owned(),
                published_at: Some("2025-01-01T00:00:00Z".to_owned()),
                prerelease: false,
                draft: false,
                assets: vec![GithubAsset {
                    name: "llama-v1.0.0-bin-win-cpu-x64.zip".to_owned(),
                    size: 20_000_000,
                    browser_download_url: "https://github.com/ggml-org/llama.cpp/releases/download/v1.0.0/llama-v1.0.0-bin-win-cpu-x64.zip".to_owned(),
                    digest: Some(format!("sha256:{digest}")),
                }],
            },
        ];

        let catalog = list_compatible_assets(&releases, TargetOs::Windows, TargetArch::X86_64)
            .expect("catalog");
        assert_eq!(
            catalog.tag, "b13090",
            "newer published release must beat older non-prerelease"
        );
        assert!(
            !catalog
                .assets
                .iter()
                .any(|a| a.asset_name == "random-tool-win-x64.zip"),
            "non-llama archive must be ignored"
        );
        assert!(
            !catalog
                .assets
                .iter()
                .any(|a| a.asset_name == "llama-b13090-bin-win-vulkan-x64.zip"),
            "asset with malformed/non-sha256 digest must not silently degrade"
        );
        let cpu = select_asset_for_backend(&catalog, EngineBackend::Cpu).expect("cpu asset");
        assert_eq!(
            cpu.asset_name, "llama-b13090-bin-win-cpu-x64.zip",
            "generic cpu asset must be selected over avx512 or hip-radeon"
        );
        assert!(
            catalog
                .assets
                .iter()
                .find(|a| a.asset_name == "llama-b13090-bin-win-hip-radeon-x64.zip")
                .is_none_or(|a| a.backend == EngineBackend::Rocm),
            "hip-radeon must never be classified as Cpu"
        );
    }

    #[test]
    fn promote_staged_install_rollback_clears_partial_install_dir_before_restoring_backup() {
        let root =
            std::env::temp_dir().join(format!("speedia_v13_rollback_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let install_dir = root.join("engines").join("llama");
        let staging_dir = root.join("cache").join("staging");
        std::fs::create_dir_all(&install_dir).expect("create old install_dir");
        std::fs::create_dir_all(&staging_dir).expect("create staging_dir");

        std::fs::write(install_dir.join("llama-server.exe"), b"old-good-binary")
            .expect("write old binary");
        std::fs::write(staging_dir.join("llama-server.exe"), b"new-staged-binary")
            .expect("write new binary");

        let mut fail_staging_move = |src: &Path, dst: &Path| -> Result<(), EngineError> {
            if src == staging_dir {
                std::fs::create_dir_all(dst).expect("partial install dir created");
                std::fs::write(dst.join("partial_junk.tmp"), b"half-copied")
                    .expect("write partial junk");
                return Err(EngineError::Runtime(
                    "simulated cross-device copy failure".to_owned(),
                ));
            }
            move_dir_with_fallback(src, dst)
        };

        let err = promote_staged_install_with_mover(
            &staging_dir,
            &install_dir,
            "llama-server.exe",
            "llama-test.zip",
            &mut fail_staging_move,
        )
        .expect_err("simulated staging failure must return Err");
        assert!(err.to_string().contains("cross-device copy failure"));
        assert!(
            !install_dir.join("partial_junk.tmp").exists(),
            "partial install_dir files must be removed before restoring backup"
        );
        assert_eq!(
            std::fs::read(install_dir.join("llama-server.exe")).expect("read restored binary"),
            b"old-good-binary"
        );

        let entries: Vec<String> = std::fs::read_dir(root.join("engines"))
            .expect("read engines dir")
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            entries,
            vec!["llama".to_owned()],
            "restored backup dir must not leave .old directories behind: {entries:?}"
        );

        // Also check when there was no prior install_dir: partial dir must not remain behind.
        let fresh_install_dir = root.join("engines").join("fresh_llama");
        let mut fail_fresh_move = |src: &Path, dst: &Path| -> Result<(), EngineError> {
            if src == staging_dir {
                std::fs::create_dir_all(dst).expect("partial fresh dir");
                std::fs::write(dst.join("partial_junk.tmp"), b"half-copied")
                    .expect("write partial junk");
                return Err(EngineError::Runtime(
                    "simulated cross-device copy failure".to_owned(),
                ));
            }
            move_dir_with_fallback(src, dst)
        };
        let _ = promote_staged_install_with_mover(
            &staging_dir,
            &fresh_install_dir,
            "llama-server.exe",
            "llama-test.zip",
            &mut fail_fresh_move,
        )
        .expect_err("fresh install failure returns Err");
        assert!(
            !fresh_install_dir.exists(),
            "partial fresh install_dir must be removed on failure"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn validate_relative_archive_path_rejects_reserved_ads_and_trailing_dots() {
        for bad in [
            "CON.txt",
            "dir/NUL",
            "com1.exe",
            "foo:ads",
            "trailing.",
            "trailing ",
            "bad\x07name.dll",
        ] {
            assert!(
                validate_relative_archive_path(Path::new(bad)).is_err(),
                "expected rejection for archive entry '{bad}'"
            );
        }
        assert!(validate_relative_archive_path(Path::new("bin/llama-server.exe")).is_ok());
    }
}
