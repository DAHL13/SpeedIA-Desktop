//! Runtime discovery and verified downloading of `ggml-org/llama.cpp` GitHub releases.

use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Once;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use speedia_core::{APP_NAME, APP_VERSION, validate_schema};
use tar::Archive;
use zip::ZipArchive;

use crate::EngineError;
use crate::paths::SpeediaPaths;

/// GitHub Releases API endpoint for `ggml-org/llama.cpp`.
pub const LLAMA_RELEASES_API_URL: &str =
    "https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=15";

/// Versioned schema identifier for [`InstalledEngineManifest`].
pub const INSTALLED_ENGINES_SCHEMA_V1: &str = "speedia.installed_engines.v1";

static INIT_TLS_PROVIDER: Once = Once::new();

/// Ensures the `rustls` ring crypto provider is installed once per process.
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

fn classify_asset(name: &str) -> Option<ClassifiedAsset> {
    let stem = strip_archive_extension(name)?;
    let lower = stem.to_ascii_lowercase();
    let tokens: Vec<&str> = lower.split(['-', '_']).collect();

    if tokens
        .iter()
        .any(|t| matches!(*t, "android" | "ios" | "xcframework" | "ui"))
    {
        return None;
    }

    let is_cudart_companion = tokens.first() == Some(&"cudart");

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
            "rocm" => {
                backend = Some(EngineBackend::Rocm);
                if let Some(ver) = tokens.get(idx + 1)
                    && ver.chars().next().is_some_and(|c| c.is_ascii_digit())
                {
                    backend_detail = format!("rocm-{ver}");
                } else {
                    backend_detail = "rocm".to_owned();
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
            _ => {}
        }
    }

    let backend = match backend {
        Some(b) => b,
        None if os == TargetOs::MacOs && arch == TargetArch::Aarch64 => {
            backend_detail = "metal".to_owned();
            EngineBackend::Metal
        }
        None => {
            backend_detail = "cpu".to_owned();
            EngineBackend::Cpu
        }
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

/// Validates that a remote URL strictly uses HTTPS.
pub fn ensure_https_url(url: &str) -> Result<(), EngineError> {
    let trimmed = url.trim();
    if trimmed.starts_with("https://") {
        Ok(())
    } else {
        Err(EngineError::VerificationFailed(format!(
            "refusing non-HTTPS URL '{trimmed}'"
        )))
    }
}

/// Selects the newest non-draft release containing compatible assets for `(os, arch)`.
///
/// Prefers non-prerelease releases if they contain binary assets; otherwise falls back to
/// the newest non-draft build release (since `ggml-org/llama.cpp` publishes `bNNNNN` binary
/// builds as prereleases while `releases/latest` may hold only metadata).
pub fn list_compatible_assets(
    releases: &[GithubRelease],
    os: TargetOs,
    arch: TargetArch,
) -> Result<ReleaseCatalog, EngineError> {
    let non_draft: Vec<&GithubRelease> = releases.iter().filter(|r| !r.draft).collect();

    let mut chosen: Option<(&GithubRelease, Vec<ReleaseAssetOption>)> = None;

    for stable_only in [true, false] {
        for release in &non_draft {
            if stable_only && release.prerelease {
                continue;
            }
            let options = extract_release_options(release, os, arch);
            if !options.is_empty() {
                chosen = Some((release, options));
                break;
            }
        }
        if chosen.is_some() {
            break;
        }
    }

    let Some((release, assets)) = chosen else {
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
        let Some(class) = classify_asset(&asset.name) else {
            continue;
        };
        if class.os != os || class.arch != arch {
            continue;
        }
        if class.is_cudart_companion {
            companions.push((class, asset));
        } else {
            primaries.push((class, asset));
        }
    }

    let mut options: Vec<ReleaseAssetOption> = primaries
        .into_iter()
        .map(|(class, asset)| {
            let companion_asset = if class.backend == EngineBackend::Cuda {
                companions
                    .iter()
                    .find(|(c_class, _)| c_class.backend_detail == class.backend_detail)
                    .map(|(_, c_asset)| CompanionAsset {
                        asset_name: c_asset.name.clone(),
                        size_bytes: c_asset.size,
                        sha256: parse_sha256_digest(c_asset.digest.as_deref()),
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
                sha256: parse_sha256_digest(asset.digest.as_deref()),
                download_url: asset.browser_download_url.clone(),
                companion_asset,
            }
        })
        .collect();

    options.sort_by(|a, b| {
        a.backend
            .cmp(&b.backend)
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

/// Queries the live GitHub Releases API for `ggml-org/llama.cpp` and returns compatible assets.
pub fn fetch_llama_release_catalog(
    os: TargetOs,
    arch: TargetArch,
) -> Result<ReleaseCatalog, EngineError> {
    ensure_https_url(LLAMA_RELEASES_API_URL)?;
    let client = build_https_client(Duration::from_secs(30))?;

    let response = client.get(LLAMA_RELEASES_API_URL).send().map_err(|err| {
        EngineError::Runtime(format!("failed to query llama.cpp releases: {err}"))
    })?;

    ensure_https_url(response.url().as_str())?;
    if !response.status().is_success() {
        return Err(EngineError::Runtime(format!(
            "GitHub Releases API returned HTTP {}",
            response.status()
        )));
    }

    let releases: Vec<GithubRelease> = response.json().map_err(|err| {
        EngineError::Runtime(format!("failed to parse GitHub Releases JSON: {err}"))
    })?;

    list_compatible_assets(&releases, os, arch)
}

/// Loads the SpeedIA-managed installed-engines manifest, returning empty if not created yet.
pub fn load_installed_manifest(
    paths: &SpeediaPaths,
) -> Result<InstalledEngineManifest, EngineError> {
    let path = paths.installed_manifest_path();
    if !path.is_file() {
        return Ok(InstalledEngineManifest::default());
    }
    let content = std::fs::read_to_string(&path).map_err(|err| {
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

/// Saves the SpeedIA-managed installed-engines manifest atomically-ish via write+rename.
pub fn save_installed_manifest(
    paths: &SpeediaPaths,
    manifest: &InstalledEngineManifest,
) -> Result<(), EngineError> {
    paths.ensure_dirs()?;
    let path = paths.installed_manifest_path();
    let json = serde_json::to_string_pretty(manifest)
        .map_err(|err| EngineError::Runtime(format!("failed to serialize manifest: {err}")))?;
    std::fs::write(&path, json).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to write installed engines manifest '{}': {err}",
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

/// Downloads, verifies (HTTPS, size, SHA-256), and extracts a selected `llama.cpp` release asset.
///
/// If the asset has a companion runtime bundle (e.g. `cudart-*`), it is also downloaded, verified,
/// and extracted into the same installation directory.
pub fn download_and_install_asset(
    paths: &SpeediaPaths,
    option: &ReleaseAssetOption,
    accepted_by_user: bool,
) -> Result<InstalledEngineEntry, EngineError> {
    paths.ensure_dirs()?;

    let safe_dir_name = sanitize_id(&format!("{}-{}", option.tag, option.backend_detail));
    let install_dir = paths.engines_dir.join("llama.cpp").join(&safe_dir_name);

    // Stage into a fresh temp directory first, then move/replace on success.
    let staging_dir = paths
        .cache_dir
        .join(format!("extract_{safe_dir_name}_{}", now_unix_secs()));
    if staging_dir.exists() {
        let _ = std::fs::remove_dir_all(&staging_dir);
    }
    std::fs::create_dir_all(&staging_dir).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to create staging dir '{}': {err}",
            staging_dir.display()
        ))
    })?;

    let result = (|| -> Result<InstalledEngineEntry, EngineError> {
        let archive_path = paths.cache_dir.join(&option.asset_name);
        let sha256 = download_verified_file(
            &option.download_url,
            &archive_path,
            option.size_bytes,
            option.sha256.as_deref(),
        )?;
        extract_archive_safe(&archive_path, &staging_dir)?;
        let _ = std::fs::remove_file(&archive_path);

        if let Some(companion) = &option.companion_asset {
            let comp_path = paths.cache_dir.join(&companion.asset_name);
            download_verified_file(
                &companion.download_url,
                &comp_path,
                companion.size_bytes,
                companion.sha256.as_deref(),
            )?;
            extract_archive_safe(&comp_path, &staging_dir)?;
            let _ = std::fs::remove_file(&comp_path);
        }

        if install_dir.exists() {
            std::fs::remove_dir_all(&install_dir).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to replace existing engine dir '{}': {err}",
                    install_dir.display()
                ))
            })?;
        }
        if let Some(parent) = install_dir.parent() {
            std::fs::create_dir_all(parent).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create engines parent dir '{}': {err}",
                    parent.display()
                ))
            })?;
        }
        move_dir_with_fallback(&staging_dir, &install_dir)?;

        let server_name = if cfg!(target_os = "windows") {
            "llama-server.exe"
        } else {
            "llama-server"
        };
        let binary_path = find_file_recursive(&install_dir, server_name).ok_or_else(|| {
            EngineError::VerificationFailed(format!(
                "archive '{}' did not contain '{server_name}'",
                option.asset_name
            ))
        })?;

        let entry = InstalledEngineEntry {
            id: format!("managed:{safe_dir_name}"),
            tag: option.tag.clone(),
            backend: option.backend,
            backend_detail: option.backend_detail.clone(),
            asset_name: option.asset_name.clone(),
            install_dir: install_dir.clone(),
            binary_path,
            sha256,
            size_bytes: option.size_bytes,
            accepted_by_user,
            installed_at_unix: now_unix_secs(),
        };

        let mut manifest = load_installed_manifest(paths)?;
        manifest.entries.retain(|e| e.id != entry.id);
        manifest.entries.push(entry.clone());
        save_installed_manifest(paths, &manifest)?;

        Ok(entry)
    })();

    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging_dir);
    }

    result
}

fn build_https_client(timeout: Duration) -> Result<Client, EngineError> {
    ensure_rustls_provider();
    let user_agent = format!("{APP_NAME}/{APP_VERSION}");
    Client::builder()
        .user_agent(user_agent)
        .timeout(timeout)
        .https_only(true)
        .build()
        .map_err(|err| EngineError::Runtime(format!("failed to build HTTPS client: {err}")))
}

fn download_verified_file(
    url: &str,
    dest_path: &Path,
    expected_size: u64,
    expected_sha256: Option<&str>,
) -> Result<String, EngineError> {
    ensure_https_url(url)?;
    let client = build_https_client(Duration::from_secs(600))?;

    let mut response = client
        .get(url)
        .send()
        .map_err(|err| EngineError::Runtime(format!("download failed for '{url}': {err}")))?;

    ensure_https_url(response.url().as_str())?;
    if !response.status().is_success() {
        return Err(EngineError::Runtime(format!(
            "download returned HTTP {} for '{url}'",
            response.status()
        )));
    }

    let tmp_path = dest_path.with_extension("part");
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
            let _ = std::fs::remove_file(&tmp_path);
            EngineError::Runtime(format!("stream read error downloading '{url}': {err}"))
        })?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|err| {
            let _ = std::fs::remove_file(&tmp_path);
            EngineError::Runtime(format!("disk write error: {err}"))
        })?;
        hasher.update(&buf[..n]);
        downloaded = downloaded.saturating_add(n as u64);
    }

    drop(file);

    let digest = hasher.finalize();
    let actual_sha256: String = digest.iter().map(|b| format!("{b:02x}")).collect();

    if let Err(err) =
        verify_downloaded_bytes_and_hash(downloaded, expected_size, &actual_sha256, expected_sha256)
    {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }

    if dest_path.exists() {
        let _ = std::fs::remove_file(dest_path);
    }
    std::fs::rename(&tmp_path, dest_path).map_err(|err| {
        let _ = std::fs::remove_file(&tmp_path);
        EngineError::Runtime(format!(
            "failed to finalize downloaded file '{}': {err}",
            dest_path.display()
        ))
    })?;

    Ok(actual_sha256)
}

/// Verifies downloaded byte count and optional expected SHA-256 hex digest.
pub fn verify_downloaded_bytes_and_hash(
    actual_size: u64,
    expected_size: u64,
    actual_sha256: &str,
    expected_sha256: Option<&str>,
) -> Result<(), EngineError> {
    if expected_size > 0 && actual_size != expected_size {
        return Err(EngineError::VerificationFailed(format!(
            "size mismatch: expected {expected_size} bytes, downloaded {actual_size} bytes"
        )));
    }
    if let Some(expected) = expected_sha256 {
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
    }
    Ok(())
}

/// Safely extracts a `.zip`, `.tar.gz`, or `.tgz` archive into `dest_dir`, rejecting path traversal.
pub fn extract_archive_safe(archive_path: &Path, dest_dir: &Path) -> Result<(), EngineError> {
    let lower = archive_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();

    if lower.ends_with(".zip") {
        extract_zip_safe(archive_path, dest_dir)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        extract_tar_gz_safe(archive_path, dest_dir)
    } else {
        Err(EngineError::VerificationFailed(format!(
            "unsupported archive format '{}'",
            archive_path.display()
        )))
    }
}

fn validate_relative_archive_path(rel: &Path) -> Result<PathBuf, EngineError> {
    let mut clean = PathBuf::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => clean.push(part),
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

fn extract_zip_safe(archive_path: &Path, dest_dir: &Path) -> Result<(), EngineError> {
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

    for idx in 0..archive.len() {
        let mut entry = archive.by_index(idx).map_err(|err| {
            EngineError::VerificationFailed(format!("corrupt zip entry #{idx}: {err}"))
        })?;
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
            let mut out_file = File::create(&out_path).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create extracted file '{}': {err}",
                    out_path.display()
                ))
            })?;
            std::io::copy(&mut entry, &mut out_file).map_err(|err| {
                EngineError::Runtime(format!("failed to extract '{}': {err}", out_path.display()))
            })?;
            apply_unix_permissions(&out_path, entry.unix_mode());
        }
    }

    Ok(())
}

fn extract_tar_gz_safe(archive_path: &Path, dest_dir: &Path) -> Result<(), EngineError> {
    let file = File::open(archive_path).map_err(|err| {
        EngineError::Runtime(format!(
            "failed to open tar.gz '{}': {err}",
            archive_path.display()
        ))
    })?;
    let decoder = GzDecoder::new(BufReader::new(file));
    let mut archive = Archive::new(decoder);

    let entries = archive.entries().map_err(|err| {
        EngineError::VerificationFailed(format!(
            "invalid tar.gz archive '{}': {err}",
            archive_path.display()
        ))
    })?;

    for item in entries {
        let mut entry = item.map_err(|err| {
            EngineError::VerificationFailed(format!("corrupt tar.gz entry: {err}"))
        })?;
        let raw_path = entry.path().map_err(|err| {
            EngineError::VerificationFailed(format!("invalid tar entry path: {err}"))
        })?;
        let rel = validate_relative_archive_path(&raw_path)?;
        let out_path = dest_dir.join(rel);

        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_hard_link() {
            // Skip or reject unsafe links pointing outside dest_dir; normal tarballs don't need external links,
            // though macOS/Linux builds may include versioned shared-library symlinks within the same directory.
            if let Ok(Some(link_target)) = entry.link_name()
                && (link_target.is_absolute()
                    || link_target
                        .components()
                        .any(|c| matches!(c, Component::ParentDir)))
            {
                return Err(EngineError::VerificationFailed(format!(
                    "unsafe symlink target '{}' in archive",
                    link_target.display()
                )));
            }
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
            let mut out_file = File::create(&out_path).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create extracted file '{}': {err}",
                    out_path.display()
                ))
            })?;
            std::io::copy(&mut entry, &mut out_file).map_err(|err| {
                EngineError::Runtime(format!("failed to extract '{}': {err}", out_path.display()))
            })?;
            apply_unix_permissions(&out_path, entry.header().mode().ok());
        }
    }

    Ok(())
}

#[cfg(unix)]
fn apply_unix_permissions(path: &Path, mode: Option<u32>) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(m) = mode {
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(m));
    }
}

#[cfg(not(unix))]
fn apply_unix_permissions(_path: &Path, _mode: Option<u32>) {}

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
            let path = entry.path();
            if path.is_file()
                && path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.eq_ignore_ascii_case(file_name))
            {
                return Some(path);
            } else if path.is_dir() {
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
                        browser_download_url: "https://example.com/cudart-13.5.zip".to_owned(),
                        digest: Some(format!("sha256:{}", "a".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-win-cpu-x64.zip".to_owned(),
                        size: 25_644_456,
                        browser_download_url: "https://example.com/win-cpu.zip".to_owned(),
                        digest: Some(format!("sha256:{}", "b".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-win-vulkan-x64.zip".to_owned(),
                        size: 38_726_362,
                        browser_download_url: "https://example.com/win-vulkan.zip".to_owned(),
                        digest: Some(format!("sha256:{}", "c".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-win-cuda-12.4-x64.zip".to_owned(),
                        size: 377_012_239,
                        browser_download_url: "https://example.com/win-cuda-12.4.zip".to_owned(),
                        digest: Some(format!("sha256:{}", "d".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-win-cuda-13.5-x64.zip".to_owned(),
                        size: 235_388_970,
                        browser_download_url: "https://example.com/win-cuda-13.5.zip".to_owned(),
                        digest: Some(format!("sha256:{}", "e".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-ubuntu-vulkan-x64.tar.gz".to_owned(),
                        size: 36_647_795,
                        browser_download_url: "https://example.com/linux-vulkan.tar.gz".to_owned(),
                        digest: Some(format!("sha256:{}", "f".repeat(64))),
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-ubuntu-x64.tar.gz".to_owned(),
                        size: 23_834_990,
                        browser_download_url: "https://example.com/linux-cpu.tar.gz".to_owned(),
                        digest: None,
                    },
                    GithubAsset {
                        name: "llama-b13090-bin-macos-arm64.tar.gz".to_owned(),
                        size: 17_239_878,
                        browser_download_url: "https://example.com/macos-arm64.tar.gz".to_owned(),
                        digest: None,
                    },
                    GithubAsset {
                        name: "llama-b13090-ui.tar.gz".to_owned(),
                        size: 2_732_809,
                        browser_download_url: "https://example.com/ui.tar.gz".to_owned(),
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
}
