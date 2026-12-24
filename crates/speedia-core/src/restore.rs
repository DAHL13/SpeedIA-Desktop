//! Pure system restoration journal (`restore.json`), process priority enum, and safety reporting types.
//!
//! Implements the OS-independent domain model for Section 6.4 (system reversibility and safety).

use std::fmt;
use std::fs;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{CoreError, validate_schema};

/// Versioned schema identifier for persisted `restore.json` journals.
pub const RESTORE_JOURNAL_SCHEMA_V1: &str = "speedia.restore_journal.v1";

/// Maximum file size accepted when reading `restore.json` from disk (64 KiB).
pub const MAX_RESTORE_JOURNAL_BYTES: u64 = 64 * 1024;

/// Maximum number of entries accepted inside a single `restore.json` journal.
pub const MAX_RESTORE_JOURNAL_ENTRIES: usize = 64;

/// Validates a canonical `8-4-4-4-12` hexadecimal Windows power scheme GUID.
pub fn is_valid_power_guid(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        let is_hyphen = matches!(idx, 8 | 13 | 18 | 23);
        if is_hyphen {
            if b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Validates a Linux `power-profiles-daemon` (`powerprofilesctl`) profile identifier.
pub fn is_valid_linux_power_profile(id: &str) -> bool {
    matches!(id, "power-saver" | "balanced" | "performance")
}

/// Validates a supported OS power plan identifier (Windows GUID or Linux `powerprofilesctl` profile).
pub fn is_valid_power_plan_id(id: &str) -> bool {
    is_valid_power_guid(id) || is_valid_linux_power_profile(id)
}

/// Returns the current wall-clock timestamp in Unix milliseconds.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Process scheduling priority levels supported by SpeedIA.
///
/// `REALTIME` is omitted by design to avoid starving critical OS threads (safety rule 6.4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessPriority {
    #[default]
    Normal,
    AboveNormal,
    High,
}

impl fmt::Display for ProcessPriority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Normal => f.write_str("normal"),
            Self::AboveNormal => f.write_str("above_normal"),
            Self::High => f.write_str("high"),
        }
    }
}

/// Reversible OS-level change modeled as an action and its inverse state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RestoreAction {
    /// OS power scheme change storing both original and target scheme descriptors.
    PowerPlan {
        original_plan_id: String,
        original_plan_name: String,
        target_plan_id: String,
        target_plan_name: Option<String>,
    },
    /// Engine process priority change storing original and target priorities.
    ProcessPriority {
        pid: u32,
        original_priority: ProcessPriority,
        target_priority: ProcessPriority,
    },
}

/// Individual entry recorded in `restore.json` before mutating the host system.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreEntry {
    pub id: String,
    pub created_at_unix_ms: u64,
    pub owner_pid: u32,
    #[serde(default)]
    pub session_id: Option<String>,
    pub engine_pid: Option<u32>,
    #[serde(default)]
    pub engine_process_created_at_100ns: Option<u64>,
    #[serde(default)]
    pub engine_image_name: Option<String>,
    pub action: RestoreAction,
}

impl RestoreEntry {
    /// Returns `true` when this entry belongs to `(owner_pid, session_id)`.
    ///
    /// Legacy entries without a recorded `session_id` match by `owner_pid` alone.
    pub fn owned_by(&self, owner_pid: u32, session_id: &str) -> bool {
        match self.session_id.as_deref() {
            Some(recorded_session) => self.owner_pid == owner_pid && recorded_session == session_id,
            None => self.owner_pid == owner_pid,
        }
    }
}

/// Persistent journal (`restore.json`) guaranteeing every temporary OS change can be reverted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RestoreJournal {
    pub schema: String,
    pub entries: Vec<RestoreEntry>,
}

impl Default for RestoreJournal {
    fn default() -> Self {
        Self::new()
    }
}

impl RestoreJournal {
    /// Creates an empty v1 [`RestoreJournal`].
    pub fn new() -> Self {
        Self {
            schema: RESTORE_JOURNAL_SCHEMA_V1.to_owned(),
            entries: Vec::new(),
        }
    }

    /// Validates the journal schema and invariants on all entries.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_schema(&self.schema, RESTORE_JOURNAL_SCHEMA_V1)?;
        if self.entries.len() > MAX_RESTORE_JOURNAL_ENTRIES {
            return Err(CoreError::Validation(format!(
                "restore journal exceeds maximum of {MAX_RESTORE_JOURNAL_ENTRIES} entries"
            )));
        }
        for entry in &self.entries {
            if entry.id.trim().is_empty() || entry.id.len() > 128 {
                return Err(CoreError::Validation(
                    "restore journal entry id must be non-empty and <= 128 chars".to_owned(),
                ));
            }
            if entry.owner_pid == 0 {
                return Err(CoreError::Validation(
                    "restore journal entry owner_pid must be greater than 0".to_owned(),
                ));
            }
            if entry.engine_pid == Some(0) {
                return Err(CoreError::Validation(
                    "restore journal entry engine_pid must be greater than 0".to_owned(),
                ));
            }
            match &entry.action {
                RestoreAction::PowerPlan {
                    original_plan_id,
                    target_plan_id,
                    ..
                } => {
                    if !is_valid_power_plan_id(original_plan_id)
                        || !is_valid_power_plan_id(target_plan_id)
                    {
                        return Err(CoreError::Validation(
                            "power plan restore entry IDs must be valid Windows GUIDs or Linux power-profiles-daemon profile names"
                                .to_owned(),
                        ));
                    }
                }
                RestoreAction::ProcessPriority { pid, .. } => {
                    if *pid == 0 {
                        return Err(CoreError::Validation(
                            "process priority restore entry pid must be greater than 0".to_owned(),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// Returns `true` when there are no pending restoration entries.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Appends a new restoration entry to the journal.
    pub fn push(&mut self, entry: RestoreEntry) {
        self.entries.push(entry);
    }

    /// Removes and returns the entry with matching `id`, if present.
    pub fn remove_by_id(&mut self, id: &str) -> Option<RestoreEntry> {
        let pos = self.entries.iter().position(|e| e.id == id)?;
        Some(self.entries.remove(pos))
    }

    /// Removes any process-priority entries targeting `pid`, returning how many were removed.
    pub fn remove_process_priority_for_pid(&mut self, pid: u32) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| {
            !matches!(
                entry.action,
                RestoreAction::ProcessPriority { pid: entry_pid, .. } if entry_pid == pid
            )
        });
        before.saturating_sub(self.entries.len())
    }

    /// Removes process-priority entries targeting `pid` owned by `(owner_pid, session_id)`.
    pub fn remove_process_priority_for_owner_and_pid(
        &mut self,
        owner_pid: u32,
        session_id: &str,
        pid: u32,
    ) -> usize {
        let before = self.entries.len();
        self.entries.retain(|entry| {
            !(entry.owned_by(owner_pid, session_id)
                && matches!(
                    entry.action,
                    RestoreAction::ProcessPriority { pid: entry_pid, .. } if entry_pid == pid
                ))
        });
        before.saturating_sub(self.entries.len())
    }

    /// Updates `engine_pid` and optional OS identity metadata across existing journal entries.
    pub fn update_engine_pid(&mut self, engine_pid: Option<u32>) {
        self.update_engine_process_identity(engine_pid, None, None);
    }

    /// Updates `engine_pid`, creation timestamp, and image name across existing journal entries.
    pub fn update_engine_process_identity(
        &mut self,
        engine_pid: Option<u32>,
        created_at_100ns: Option<u64>,
        image_name: Option<String>,
    ) {
        for entry in &mut self.entries {
            entry.engine_pid = engine_pid;
            entry.engine_process_created_at_100ns = created_at_100ns;
            entry.engine_image_name = image_name.clone();
        }
    }

    /// Updates `engine_pid` and identity metadata ONLY for entries owned by `(owner_pid, session_id)`.
    pub fn update_engine_process_identity_for_owner(
        &mut self,
        owner_pid: u32,
        session_id: &str,
        engine_pid: Option<u32>,
        created_at_100ns: Option<u64>,
        image_name: Option<String>,
    ) {
        for entry in &mut self.entries {
            if entry.owned_by(owner_pid, session_id) {
                entry.engine_pid = engine_pid;
                entry.engine_process_created_at_100ns = created_at_100ns;
                entry.engine_image_name = image_name.clone();
            }
        }
    }

    /// Loads and validates `restore.json` from `path`, returning an empty journal if absent.
    /// Returns [`CoreError::NewerSchema`] without touching the file if a newer schema is detected (D18).
    pub fn load_from_path(path: &Path) -> Result<Self, CoreError> {
        match fs::symlink_metadata(path) {
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(Self::new()),
            Err(err) => return Err(err.into()),
        }
        if let crate::StateFileSchemaStatus::Newer { found_schema, .. } =
            crate::inspect_state_file_schema(
                path,
                MAX_RESTORE_JOURNAL_BYTES,
                "restore_journal",
                1,
                None,
            )
        {
            return Err(CoreError::NewerSchema {
                file_name: path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("restore.json")
                    .to_owned(),
                expected: RESTORE_JOURNAL_SCHEMA_V1.to_owned(),
                found: found_schema,
            });
        }
        let raw = crate::read_bounded_utf8_file(path, MAX_RESTORE_JOURNAL_BYTES)?;
        let journal: Self = serde_json::from_str(&raw)?;
        journal.validate()?;
        Ok(journal)
    }

    /// Atomically persists the journal to `path` via a unique temp file, or deletes `path` when empty.
    /// Refuses to overwrite or delete newer-schema files (D18).
    pub fn save_to_path(&self, path: &Path) -> Result<(), CoreError> {
        crate::ensure_writable_schema(path, MAX_RESTORE_JOURNAL_BYTES, "restore_journal", 1)?;
        if self.entries.is_empty() {
            remove_if_exists(path)?;
            return Ok(());
        }

        self.validate()?;
        let payload = serde_json::to_string_pretty(self)?;
        crate::write_atomic_unique(path, payload.as_bytes())
    }
}

fn remove_if_exists(path: &Path) -> Result<(), CoreError> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(CoreError::Io(err.to_string())),
    }
}

/// Machine-readable warning codes emitted by system safety and restoration logic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SafetyWarningCode {
    PowerPlanMissing,
    PowerPlanSkippedOnBattery,
    PowerPlanUnsupported,
    PowerPlanAlreadyOptimal,
    PowerPlanSwitchFailed,
    PowerPlanRestoreFailed,
    ProcessPriorityUnsupported,
    ProcessPriorityFailed,
    MlockFallback,
    RecoverySkippedActiveEngine,
    DryRunSimulated,
    DirectoryPermissionsFailed,
}

/// Human-readable + i18n-keyed safety warning emitted during tuning or recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafetyWarning {
    pub code: SafetyWarningCode,
    pub message: String,
}

/// Lifecycle phase recorded in `dry-run` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DryRunPhase {
    Apply,
    Restore,
    Recover,
}

/// Single simulated system action recorded in `dry-run` mode without touching the OS.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DryRunRecord {
    pub timestamp_unix_ms: u64,
    pub phase: DryRunPhase,
    pub description: String,
}

const fn default_true() -> bool {
    true
}

const fn default_process_priority_for_os() -> ProcessPriority {
    #[cfg(target_os = "windows")]
    {
        ProcessPriority::AboveNormal
    }
    #[cfg(not(target_os = "windows"))]
    {
        ProcessPriority::Normal
    }
}

/// User-configurable OS integration preferences applied while the engine runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemTuningOptions {
    #[serde(default = "default_true")]
    pub switch_power_plan: bool,
    #[serde(default)]
    pub switch_power_plan_on_battery: bool,
    #[serde(default = "default_process_priority_for_os")]
    pub process_priority: ProcessPriority,
    #[serde(default)]
    pub dry_run: bool,
}

impl Default for SystemTuningOptions {
    fn default() -> Self {
        Self {
            switch_power_plan: true,
            switch_power_plan_on_battery: false,
            process_priority: default_process_priority_for_os(),
            dry_run: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_journal_path(tag: &str) -> (std::path::PathBuf, std::path::PathBuf) {
        let dir =
            std::env::temp_dir().join(format!("speedia_restore_core_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let path = dir.join("restore.json");
        (dir, path)
    }

    #[test]
    fn schema_validation_accepts_v1_and_rejects_mismatch() {
        let valid = RestoreJournal::new();
        assert_eq!(valid.validate(), Ok(()));

        let invalid_schema = RestoreJournal {
            schema: "speedia.restore_journal.v0".to_owned(),
            entries: Vec::new(),
        };
        assert!(matches!(
            invalid_schema.validate(),
            Err(CoreError::InvalidSchema { .. })
        ));

        let empty_guid = RestoreJournal {
            schema: RESTORE_JOURNAL_SCHEMA_V1.to_owned(),
            entries: vec![RestoreEntry {
                id: "entry-1".to_owned(),
                created_at_unix_ms: 1,
                owner_pid: 100,
                session_id: None,
                engine_pid: Some(200),
                engine_process_created_at_100ns: None,
                engine_image_name: None,
                action: RestoreAction::PowerPlan {
                    original_plan_id: String::new(),
                    original_plan_name: "Balanced".to_owned(),
                    target_plan_id: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".to_owned(),
                    target_plan_name: None,
                },
            }],
        };
        assert!(matches!(
            empty_guid.validate(),
            Err(CoreError::Validation(_))
        ));
    }

    #[test]
    fn process_priority_round_trip_and_rejects_realtime() {
        for priority in [
            ProcessPriority::Normal,
            ProcessPriority::AboveNormal,
            ProcessPriority::High,
        ] {
            let json = serde_json::to_string(&priority).expect("serialize priority");
            let parsed: ProcessPriority = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(parsed, priority);
        }

        let err = serde_json::from_str::<ProcessPriority>("\"realtime\"").unwrap_err();
        assert!(err.is_data());
    }

    #[test]
    fn atomic_save_load_and_delete_when_empty() {
        let (dir, path) = temp_journal_path("roundtrip");
        assert_eq!(
            RestoreJournal::load_from_path(&path).expect("missing returns empty"),
            RestoreJournal::new()
        );

        let mut journal = RestoreJournal::new();
        journal.push(RestoreEntry {
            id: "power-1".to_owned(),
            created_at_unix_ms: 12345,
            owner_pid: 1000,
            session_id: Some("sess-1".to_owned()),
            engine_pid: Some(2000),
            engine_process_created_at_100ns: Some(133_500_000_000_000_000),
            engine_image_name: Some("C:\\SpeedIA\\llama-server.exe".to_owned()),
            action: RestoreAction::PowerPlan {
                original_plan_id: "381b4222-f694-41f0-9685-ff5bb260df2e".to_owned(),
                original_plan_name: "Balanced".to_owned(),
                target_plan_id: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".to_owned(),
                target_plan_name: Some("High performance".to_owned()),
            },
        });

        journal.save_to_path(&path).expect("save journal");
        assert!(path.is_file());
        // No leftover temp files remain in the journal directory.
        let leftover_tmps = fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(leftover_tmps, 0);

        let loaded = RestoreJournal::load_from_path(&path).expect("load journal");
        assert_eq!(loaded, journal);

        journal.remove_by_id("power-1");
        assert!(journal.is_empty());
        journal
            .save_to_path(&path)
            .expect("empty save removes file");
        assert!(!path.exists());

        fs::write(&path, "{not valid json").expect("write corrupt json");
        assert!(matches!(
            RestoreJournal::load_from_path(&path),
            Err(CoreError::Serialization(_))
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_engine_pid_and_remove_priority_entries() {
        let mut journal = RestoreJournal::new();
        journal.push(RestoreEntry {
            id: "power-1".to_owned(),
            created_at_unix_ms: 1,
            owner_pid: 10,
            session_id: Some("sess-a".to_owned()),
            engine_pid: Some(200),
            engine_process_created_at_100ns: None,
            engine_image_name: None,
            action: RestoreAction::PowerPlan {
                original_plan_id: "381b4222-f694-41f0-9685-ff5bb260df2e".to_owned(),
                original_plan_name: "Balanced".to_owned(),
                target_plan_id: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".to_owned(),
                target_plan_name: None,
            },
        });
        journal.push(RestoreEntry {
            id: "prio-200".to_owned(),
            created_at_unix_ms: 2,
            owner_pid: 10,
            session_id: Some("sess-a".to_owned()),
            engine_pid: Some(200),
            engine_process_created_at_100ns: None,
            engine_image_name: None,
            action: RestoreAction::ProcessPriority {
                pid: 200,
                original_priority: ProcessPriority::Normal,
                target_priority: ProcessPriority::AboveNormal,
            },
        });

        assert_eq!(journal.remove_process_priority_for_pid(200), 1);
        assert_eq!(journal.entries.len(), 1);
        journal.update_engine_pid(Some(300));
        assert_eq!(journal.entries[0].engine_pid, Some(300));
    }

    #[test]
    fn validate_rejects_invalid_guids_zero_pids_and_oversized_journal() {
        let bad_guid = RestoreJournal {
            schema: RESTORE_JOURNAL_SCHEMA_V1.to_owned(),
            entries: vec![RestoreEntry {
                id: "entry-1".to_owned(),
                created_at_unix_ms: 1,
                owner_pid: 100,
                session_id: None,
                engine_pid: Some(200),
                engine_process_created_at_100ns: None,
                engine_image_name: None,
                action: RestoreAction::PowerPlan {
                    original_plan_id: "not-a-valid-guid".to_owned(),
                    original_plan_name: "Balanced".to_owned(),
                    target_plan_id: "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c".to_owned(),
                    target_plan_name: None,
                },
            }],
        };
        assert!(
            bad_guid.validate().is_err(),
            "invalid GUID must fail validation"
        );

        let valid_linux = RestoreJournal {
            schema: RESTORE_JOURNAL_SCHEMA_V1.to_owned(),
            entries: vec![RestoreEntry {
                id: "entry-linux-1".to_owned(),
                created_at_unix_ms: 1,
                owner_pid: 100,
                session_id: None,
                engine_pid: Some(200),
                engine_process_created_at_100ns: None,
                engine_image_name: None,
                action: RestoreAction::PowerPlan {
                    original_plan_id: "balanced".to_owned(),
                    original_plan_name: "Balanced".to_owned(),
                    target_plan_id: "performance".to_owned(),
                    target_plan_name: Some("Performance".to_owned()),
                },
            }],
        };
        assert_eq!(
            valid_linux.validate(),
            Ok(()),
            "Linux powerprofilesctl profile IDs must pass validation"
        );

        let zero_pid = RestoreJournal {
            schema: RESTORE_JOURNAL_SCHEMA_V1.to_owned(),
            entries: vec![RestoreEntry {
                id: "entry-2".to_owned(),
                created_at_unix_ms: 1,
                owner_pid: 100,
                session_id: None,
                engine_pid: Some(200),
                engine_process_created_at_100ns: None,
                engine_image_name: None,
                action: RestoreAction::ProcessPriority {
                    pid: 0,
                    original_priority: ProcessPriority::Normal,
                    target_priority: ProcessPriority::AboveNormal,
                },
            }],
        };
        assert!(
            zero_pid.validate().is_err(),
            "pid == 0 must fail validation"
        );

        let (dir, path) = temp_journal_path("oversized");
        let huge = " ".repeat(70 * 1024);
        fs::write(&path, huge).expect("write oversized journal");
        assert!(
            matches!(
                RestoreJournal::load_from_path(&path),
                Err(CoreError::Validation(_))
            ),
            "oversized journal must fail with CoreError::Validation"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn e6_01_newer_schema_restore_journal_is_not_overwritten_or_deleted() {
        let (dir, path) = temp_journal_path("e6_01_newer");
        let v99_bytes = br#"{"schema":"speedia.restore_journal.v99","future_actions":[1]}"#;
        fs::write(&path, v99_bytes).expect("write v99 journal");

        assert!(matches!(
            RestoreJournal::load_from_path(&path),
            Err(CoreError::NewerSchema { .. })
        ));
        assert_eq!(fs::read(&path).expect("v99 intact after load"), v99_bytes);

        // Saving an empty journal must NOT delete a newer-schema file.
        let empty = RestoreJournal::new();
        assert!(matches!(
            empty.save_to_path(&path),
            Err(CoreError::NewerSchema { .. })
        ));
        assert_eq!(fs::read(&path).expect("v99 intact after save"), v99_bytes);

        let _ = fs::remove_dir_all(&dir);
    }
}
