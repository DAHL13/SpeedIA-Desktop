//! Compile-time embedded UI assets served by the local web panel (Decision D28).
//!
//! Zero filesystem access occurs at runtime: every request is matched strictly against
//! the static asset table generated from `ui/dist` at build time.

include!(concat!(env!("OUT_DIR"), "/embedded_ui_assets.rs"));

/// Validates a raw URI path and looks up an exact compile-time embedded UI resource.
///
/// Rejects any traversal attempts (`..`), percent-encoded segments (`%`), backslashes (`\`),
/// NUL bytes, control characters, query strings, or fragments before matching.
pub fn lookup_embedded_asset(raw_path: &str) -> Option<(&'static str, &'static [u8])> {
    if !is_safe_static_path(raw_path) {
        return None;
    }
    let normalized = if raw_path == "/" {
        "/index.html"
    } else {
        raw_path
    };
    EMBEDDED_UI_ASSETS
        .iter()
        .find(|(path, _, _)| *path == normalized)
        .map(|(_, mime, bytes)| (*mime, *bytes))
}

/// Strict static path validator rejecting directory traversal, encodings, backslashes, and control chars.
pub fn is_safe_static_path(raw_path: &str) -> bool {
    if raw_path.is_empty() || !raw_path.starts_with('/') || raw_path.len() > 256 {
        return false;
    }
    if raw_path.contains("..")
        || raw_path.contains('\\')
        || raw_path.contains('%')
        || raw_path.contains('\0')
        || raw_path.contains('?')
        || raw_path.contains('#')
        || raw_path.contains("//")
    {
        return false;
    }
    if raw_path.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    true
}
