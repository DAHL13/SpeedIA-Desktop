use std::io::Read;
use std::path::{Component, Path};
use std::sync::Mutex;
use std::time::Duration;

use reqwest::blocking::Client;

use crate::EngineError;

use super::types::{
    CompanionAsset, EngineBackend, GithubRelease, ReleaseAssetOption, ReleaseCatalog, TargetArch,
    TargetOs,
};
use super::verify::{
    build_https_client, ensure_allowed_github_url, ensure_llama_release_download_url,
    parse_sha256_digest,
};
use super::{LLAMA_RELEASES_API_URL, MAX_CATALOG_JSON_BYTES};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ClassifiedAsset {
    pub(super) os: TargetOs,
    pub(super) arch: TargetArch,
    pub(super) backend: EngineBackend,
    pub(super) backend_detail: String,
    pub(super) is_cudart_companion: bool,
}

pub(super) fn strip_archive_extension(name: &str) -> Option<&str> {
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

pub(super) fn classify_asset(name: &str) -> Option<ClassifiedAsset> {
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

pub(super) fn extract_release_options(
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

pub(super) fn version_cmp_desc(a: &str, b: &str) -> std::cmp::Ordering {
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
pub(super) struct CachedGithubReleases {
    pub(super) etag: String,
    pub(super) releases: Vec<GithubRelease>,
}

static RELEASES_ETAG_CACHE: Mutex<Option<CachedGithubReleases>> = Mutex::new(None);

pub(super) fn fetch_releases_with_etag_cache(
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
