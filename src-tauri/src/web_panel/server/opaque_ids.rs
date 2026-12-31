use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::web_panel::security::{SecretToken, derive_opaque_id};

/// In-memory opaque identifier maps ensuring file paths never cross the HTTP boundary (Decision D23).
pub(crate) struct OpaqueIdRegistry {
    secret: SecretToken,
    model_id_to_path: HashMap<String, PathBuf>,
    path_to_model_id: HashMap<String, String>,
    profile_id_to_real: HashMap<String, String>,
    real_to_profile_id: HashMap<String, String>,
}

impl OpaqueIdRegistry {
    pub(super) fn new() -> Result<Self, String> {
        Ok(Self {
            secret: SecretToken::generate()?,
            model_id_to_path: HashMap::new(),
            path_to_model_id: HashMap::new(),
            profile_id_to_real: HashMap::new(),
            real_to_profile_id: HashMap::new(),
        })
    }

    pub(super) fn register_model(&mut self, path: &Path) -> String {
        let key = normalize_path_key(path);
        if let Some(existing) = self.path_to_model_id.get(&key) {
            return existing.clone();
        }
        let id = derive_opaque_id('m', self.secret.raw_bytes(), "model", &key);
        self.model_id_to_path.insert(id.clone(), path.to_path_buf());
        self.path_to_model_id.insert(key, id.clone());
        id
    }

    pub(super) fn lookup_model_id(&self, path: &Path) -> Option<String> {
        let key = normalize_path_key(path);
        self.path_to_model_id.get(&key).cloned()
    }

    pub(super) fn lookup_model_path(&self, opaque_id: &str) -> Option<PathBuf> {
        self.model_id_to_path.get(opaque_id).cloned()
    }

    pub(super) fn retain_models(&mut self, valid_keys: &HashSet<String>) {
        let stale_keys: Vec<String> = self
            .path_to_model_id
            .keys()
            .filter(|k| !valid_keys.contains(*k))
            .cloned()
            .collect();
        for key in stale_keys {
            if let Some(id) = self.path_to_model_id.remove(&key) {
                self.model_id_to_path.remove(&id);
            }
        }
    }

    pub(super) fn register_profile(&mut self, real_id: &str) -> String {
        if let Some(existing) = self.real_to_profile_id.get(real_id) {
            return existing.clone();
        }
        let id = derive_opaque_id('p', self.secret.raw_bytes(), "profile", real_id);
        self.profile_id_to_real
            .insert(id.clone(), real_id.to_owned());
        self.real_to_profile_id
            .insert(real_id.to_owned(), id.clone());
        id
    }

    pub(super) fn lookup_profile_real_id(&self, opaque_id: &str) -> Option<String> {
        self.profile_id_to_real.get(opaque_id).cloned()
    }

    pub(super) fn retain_profiles(&mut self, valid_real_ids: &HashSet<String>) {
        let stale_real: Vec<String> = self
            .real_to_profile_id
            .keys()
            .filter(|k| !valid_real_ids.contains(*k))
            .cloned()
            .collect();
        for real_id in stale_real {
            if let Some(id) = self.real_to_profile_id.remove(&real_id) {
                self.profile_id_to_real.remove(&id);
            }
        }
    }

    pub(super) fn reset(&mut self) -> Result<(), String> {
        self.secret = SecretToken::generate()?;
        self.model_id_to_path.clear();
        self.path_to_model_id.clear();
        self.profile_id_to_real.clear();
        self.real_to_profile_id.clear();
        Ok(())
    }
}

pub(super) fn normalize_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if cfg!(windows) {
        raw.replace('/', "\\").to_ascii_lowercase()
    } else {
        raw.into_owned()
    }
}
