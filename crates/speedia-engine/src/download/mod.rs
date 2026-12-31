//! Runtime discovery and verified downloading of `ggml-org/llama.cpp` GitHub releases.

mod catalog;
mod extract;
mod install;
#[cfg(test)]
mod tests;
mod types;
mod verify;

use std::sync::Once;
use std::sync::atomic::AtomicU64;

pub use self::catalog::{
    fetch_llama_release_catalog, list_compatible_assets, select_asset_for_backend,
    validate_asset_name, validate_release_tag,
};
pub use self::extract::{extract_archive_safe, extract_archive_safe_with_limits};
pub use self::install::{
    accept_installed_engine, download_and_install_asset, load_installed_manifest,
    save_installed_manifest,
};
pub use self::types::{
    CompanionAsset, EngineBackend, ExtractLimits, GithubAsset, GithubRelease, InstalledEngineEntry,
    InstalledEngineManifest, ReleaseAssetOption, ReleaseCatalog, TargetArch, TargetOs,
};
pub use self::verify::{
    ensure_allowed_github_url, ensure_https_url, ensure_llama_release_download_url,
    parse_sha256_digest, verify_downloaded_bytes_and_hash,
};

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

/// Versioned schema identifier for [`InstalledEngineManifest`].
pub const INSTALLED_ENGINES_SCHEMA_V1: &str = "speedia.installed_engines.v1";

/// Maximum size permitted when loading `installed_engines.json` (1 MiB).
pub const MAX_INSTALLED_MANIFEST_BYTES: u64 = 1024 * 1024;

///
/// NOTE (`H2-11`): `rustls 0.23.48` deprecated its built-in `ring` feature in favor
/// of `aws-lc-rs`, but `aws-lc-sys` requires `cmake` and `nasm` on Windows MSVC
/// toolchains (not installed by default on developer hosts). We intentionally keep
/// `ring` (`0.17.14`, patched) until an external `rustls 0.24` provider or
/// zero-toolchain-dependency alternative is viable across Windows/Linux/macOS.
pub(super) static INIT_TLS_PROVIDER: Once = Once::new();
pub(super) static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Ensures the `rustls` crypto provider is installed once per process.
pub(crate) fn ensure_rustls_provider() {
    INIT_TLS_PROVIDER.call_once(|| {
        #[allow(deprecated)]
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}
