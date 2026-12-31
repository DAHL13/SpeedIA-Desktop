use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::Duration;

use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::redirect::Policy as RedirectPolicy;
use sha2::{Digest, Sha256};
use speedia_core::{APP_NAME, APP_VERSION};

use crate::EngineError;

use super::types::FileCleanupGuard;
use super::{
    ALLOWED_GITHUB_HOSTS, LLAMA_RELEASE_PATH_PREFIX, MAX_DOWNLOAD_BYTES, MAX_REDIRECT_HOPS,
    TEMP_FILE_COUNTER, ensure_rustls_provider,
};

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

pub(super) fn build_https_client(timeout: Duration) -> Result<Client, EngineError> {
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

pub(super) fn download_verified_file(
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
