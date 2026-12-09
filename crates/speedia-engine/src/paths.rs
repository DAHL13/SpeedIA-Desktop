//! Standard and portable data directory resolution for SpeedIA (Section 4.1).

use std::path::{Path, PathBuf};

use directories::ProjectDirs;

use crate::EngineError;

/// File placed next to the SpeedIA executable to enable portable `data/` storage.
pub const PORTABLE_FLAG_FILE: &str = "portable.flag";

/// Resolved filesystem paths for configuration, cache, logs, and managed engines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeediaPaths {
    pub config_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub engines_dir: PathBuf,
    pub portable: bool,
}

impl SpeediaPaths {
    /// Resolves paths using `portable.flag` next to the current executable or OS project dirs.
    pub fn resolve() -> Self {
        if let Ok(exe) = std::env::current_exe()
            && let Some(exe_dir) = exe.parent()
            && exe_dir.join(PORTABLE_FLAG_FILE).is_file()
        {
            return Self::portable_under(&exe_dir.join("data"));
        }

        if let Some(proj) = ProjectDirs::from("io.github.dahl13", "SpeedIA", "SpeedIA") {
            let data_dir = proj.data_local_dir();
            return Self {
                config_dir: proj.config_local_dir().to_path_buf(),
                cache_dir: proj.cache_dir().to_path_buf(),
                logs_dir: data_dir.join("logs"),
                engines_dir: data_dir.join("engines"),
                portable: false,
            };
        }

        Self::from_base_dir(&std::env::temp_dir().join("speedia"))
    }

    /// Resolves paths relative to an explicit executable directory (honoring `portable.flag`).
    pub fn resolve_for_exe_dir(exe_dir: &Path) -> Option<Self> {
        if exe_dir.join(PORTABLE_FLAG_FILE).is_file() {
            Some(Self::portable_under(&exe_dir.join("data")))
        } else {
            None
        }
    }

    /// Builds an isolated non-portable directory layout under `base` (useful for tests).
    pub fn from_base_dir(base: &Path) -> Self {
        Self {
            config_dir: base.join("config"),
            cache_dir: base.join("cache"),
            logs_dir: base.join("logs"),
            engines_dir: base.join("engines"),
            portable: false,
        }
    }

    fn portable_under(data_dir: &Path) -> Self {
        Self {
            config_dir: data_dir.join("config"),
            cache_dir: data_dir.join("cache"),
            logs_dir: data_dir.join("logs"),
            engines_dir: data_dir.join("engines"),
            portable: true,
        }
    }

    /// Creates all SpeedIA directories if they do not exist yet.
    pub fn ensure_dirs(&self) -> Result<(), EngineError> {
        for dir in [
            &self.config_dir,
            &self.cache_dir,
            &self.logs_dir,
            &self.engines_dir,
        ] {
            std::fs::create_dir_all(dir).map_err(|err| {
                EngineError::Runtime(format!(
                    "failed to create directory '{}': {err}",
                    dir.display()
                ))
            })?;
        }
        Ok(())
    }

    /// Path to the persisted managed-engines manifest JSON.
    pub fn installed_manifest_path(&self) -> PathBuf {
        self.config_dir.join("installed_engines.json")
    }

    /// Path to persisted engine settings JSON.
    pub fn engine_settings_path(&self) -> PathBuf {
        self.config_dir.join("engine.json")
    }

    /// Path to the Section 6.4 system restoration journal (`restore.json`).
    pub fn restore_journal_path(&self) -> PathBuf {
        self.config_dir.join("restore.json")
    }

    /// Path to persisted tuning profiles JSON (`profiles.json`).
    pub fn profiles_path(&self) -> PathBuf {
        self.config_dir.join("profiles.json")
    }

    /// Path to persisted autotuner benchmark cache (`bench_cache.json`).
    pub fn bench_cache_path(&self) -> PathBuf {
        self.cache_dir.join("bench_cache.json")
    }

    /// Path to resumable autotuner checkpoint (`tuner_checkpoint.json`).
    pub fn tuner_checkpoint_path(&self) -> PathBuf {
        self.cache_dir.join("tuner_checkpoint.json")
    }

    /// Default active log file path for `llama-server`.
    pub fn default_log_path(&self) -> PathBuf {
        self.logs_dir.join("llama-server.log")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_portable_layout_when_flag_is_present() {
        let root = std::env::temp_dir().join(format!(
            "speedia_paths_portable_test_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("create temp dir");

        assert_eq!(SpeediaPaths::resolve_for_exe_dir(&root), None);

        std::fs::write(root.join(PORTABLE_FLAG_FILE), b"").expect("write portable.flag");
        let resolved = SpeediaPaths::resolve_for_exe_dir(&root).expect("portable paths");
        assert!(resolved.portable);
        assert_eq!(resolved.config_dir, root.join("data").join("config"));
        assert_eq!(resolved.cache_dir, root.join("data").join("cache"));
        assert_eq!(resolved.logs_dir, root.join("data").join("logs"));
        assert_eq!(resolved.engines_dir, root.join("data").join("engines"));
        assert_eq!(
            resolved.restore_journal_path(),
            root.join("data").join("config").join("restore.json")
        );
        assert_eq!(
            resolved.profiles_path(),
            root.join("data").join("config").join("profiles.json")
        );
        assert_eq!(
            resolved.bench_cache_path(),
            root.join("data").join("cache").join("bench_cache.json")
        );
        assert_eq!(
            resolved.tuner_checkpoint_path(),
            root.join("data")
                .join("cache")
                .join("tuner_checkpoint.json")
        );

        resolved.ensure_dirs().expect("ensure dirs");
        assert!(resolved.engines_dir.is_dir());

        let _ = std::fs::remove_dir_all(&root);
    }
}
