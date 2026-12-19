//! Data-driven parameter catalog (Section 5.4) serving as the single source of truth
//! for the UI, tuner, and command builder.

use std::collections::HashSet;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{CoreError, validate_schema};

/// Versioned schema identifier for [`ParamCatalog`].
pub const PARAM_CATALOG_SCHEMA_V1: &str = "speedia.param_catalog.v1";

/// Embedded JSON source of truth for the parameter catalog.
pub const PARAM_CATALOG_JSON: &str = include_str!("../data/param_catalog.json");

static DEFAULT_CATALOG: OnceLock<ParamCatalog> = OnceLock::new();

/// Bilingual UI text entry (`en` and `es`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalizedText {
    pub en: String,
    pub es: String,
}

impl LocalizedText {
    fn is_valid(&self) -> bool {
        !self.en.trim().is_empty() && !self.es.trim().is_empty()
    }
}

/// Value type of a catalog parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamType {
    Integer,
    Boolean,
    Enum,
    String,
    StringList,
}

/// Risk classification surfaced in Advanced Mode (Section 5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamRisk {
    Safe,
    Advanced,
    MayReduceQuality,
}

/// Logical grouping of parameters in Advanced Mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamCategory {
    Compute,
    Memory,
    AttentionKv,
    Moe,
    Network,
    Internal,
}

/// Selectable option for `ParamType::Enum` parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamOption {
    pub value: String,
    pub label: LocalizedText,
}

/// Inclusive numeric bounds for `ParamType::Integer` parameters.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamRange {
    pub min: i64,
    pub max: i64,
    pub step: Option<u32>,
}

/// Single parameter specification in [`ParamCatalog`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamDefinition {
    pub id: String,
    pub flag: String,
    pub aliases: Vec<String>,
    pub param_type: ParamType,
    pub nullable: bool,
    pub range: Option<ParamRange>,
    pub options: Vec<ParamOption>,
    pub default: Value,
    pub risk: ParamRisk,
    pub category: ParamCategory,
    pub benchmarked: bool,
    pub visible_in_advanced: bool,
    pub label: LocalizedText,
    pub description: LocalizedText,
}

/// Full parameter catalog loaded from `crates/speedia-core/data/param_catalog.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParamCatalog {
    pub schema: String,
    pub parameters: Vec<ParamDefinition>,
}

impl ParamCatalog {
    /// Returns the validated, cached embedded parameter catalog.
    pub fn default_catalog() -> &'static Self {
        DEFAULT_CATALOG.get_or_init(|| {
            Self::from_json_str(PARAM_CATALOG_JSON)
                .expect("embedded param_catalog.json must be valid")
        })
    }

    /// Parses and validates a catalog from raw JSON text.
    pub fn from_json_str(raw: &str) -> Result<Self, CoreError> {
        let catalog: Self = serde_json::from_str(raw)?;
        catalog.validate()?;
        Ok(catalog)
    }

    /// Validates schema version, ID uniqueness, flag aliases, localized text, and Section 5.3 invariants.
    pub fn validate(&self) -> Result<(), CoreError> {
        validate_schema(&self.schema, PARAM_CATALOG_SCHEMA_V1)?;
        if self.parameters.is_empty() {
            return Err(CoreError::Validation(
                "param catalog must contain at least one parameter".to_owned(),
            ));
        }

        let mut seen_ids = HashSet::new();
        for param in &self.parameters {
            let id = param.id.trim();
            if id.is_empty() {
                return Err(CoreError::Validation(
                    "parameter id must not be empty".to_owned(),
                ));
            }
            if !seen_ids.insert(id.to_owned()) {
                return Err(CoreError::Validation(format!(
                    "duplicate parameter id '{id}' in catalog"
                )));
            }
            if param.flag.trim().is_empty() || !param.flag.starts_with('-') {
                return Err(CoreError::Validation(format!(
                    "parameter '{id}' has invalid primary flag '{}'",
                    param.flag
                )));
            }
            if param.aliases.is_empty()
                || param.aliases.iter().any(|a| !a.starts_with('-'))
                || !param.aliases.iter().any(|a| a == &param.flag)
            {
                return Err(CoreError::Validation(format!(
                    "parameter '{id}' aliases must be non-empty CLI flags containing '{}'",
                    param.flag
                )));
            }
            if !param.label.is_valid() || !param.description.is_valid() {
                return Err(CoreError::Validation(format!(
                    "parameter '{id}' must define non-empty en/es label and description"
                )));
            }
            if let Some(range) = &param.range
                && range.min > range.max
            {
                return Err(CoreError::Validation(format!(
                    "parameter '{id}' has invalid range ({} > {})",
                    range.min, range.max
                )));
            }
            if param.param_type == ParamType::Enum && param.options.is_empty() {
                return Err(CoreError::Validation(format!(
                    "enum parameter '{id}' must define at least one option"
                )));
            }
            for opt in &param.options {
                if opt.value.trim().is_empty() || !opt.label.is_valid() {
                    return Err(CoreError::Validation(format!(
                        "parameter '{id}' has an option with empty value or localized label"
                    )));
                }
            }
            // Section 5.3: mmap, mlock, and MoE split are decided by the memory planner, never benchmarked.
            if matches!(
                id,
                "no_mmap" | "mlock" | "load_mode" | "cpu_moe" | "n_cpu_moe" | "override_tensors"
            ) && param.benchmarked
            {
                return Err(CoreError::Validation(format!(
                    "parameter '{id}' must have benchmarked=false per Section 5.3"
                )));
            }
        }

        Ok(())
    }

    /// Looks up a parameter definition by internal ID.
    pub fn get(&self, id: &str) -> Option<&ParamDefinition> {
        self.parameters.iter().find(|p| p.id == id)
    }

    /// Returns all parameters surfaced in the Advanced Mode UI.
    pub fn advanced_parameters(&self) -> Vec<&ParamDefinition> {
        self.parameters
            .iter()
            .filter(|p| p.visible_in_advanced)
            .collect()
    }

    /// Returns all parameters eligible for Stage 5 auto-tuning benchmarks.
    pub fn benchmarked_parameters(&self) -> Vec<&ParamDefinition> {
        self.parameters.iter().filter(|p| p.benchmarked).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_catalog_loads_and_validates() {
        let catalog = ParamCatalog::default_catalog();
        assert_eq!(catalog.schema, PARAM_CATALOG_SCHEMA_V1);
        assert_eq!(catalog.parameters.len(), 19);
        assert_eq!(catalog.advanced_parameters().len(), 16);

        let metrics = catalog.get("metrics").expect("metrics param");
        assert_eq!(metrics.flag, "--metrics");
        assert_eq!(metrics.aliases, vec!["--metrics"]);
        assert!(!metrics.visible_in_advanced);
        assert!(!metrics.benchmarked);

        let no_op = catalog.get("no_op_offload").expect("no_op_offload param");
        assert_eq!(no_op.flag, "--no-op-offload");
        assert_eq!(no_op.aliases, vec!["--no-op-offload", "-nopo"]);
        assert_eq!(no_op.risk, ParamRisk::Advanced);
        assert!(no_op.benchmarked);

        let threads = catalog.get("threads").expect("threads param");
        assert_eq!(threads.flag, "-t");
        assert_eq!(threads.aliases, vec!["-t", "--threads"]);
        assert!(threads.benchmarked);

        let ngl = catalog.get("gpu_layers").expect("gpu_layers param");
        assert_eq!(ngl.aliases, vec!["-ngl", "--gpu-layers", "--n-gpu-layers"]);

        let non_benchmarked: Vec<&str> = catalog
            .parameters
            .iter()
            .filter(|p| !p.benchmarked)
            .map(|p| p.id.as_str())
            .collect();
        assert!(non_benchmarked.contains(&"no_mmap"));
        assert!(non_benchmarked.contains(&"mlock"));
        assert!(non_benchmarked.contains(&"cpu_moe"));
        assert!(non_benchmarked.contains(&"n_cpu_moe"));
        assert!(non_benchmarked.contains(&"override_tensors"));

        assert!(!catalog.benchmarked_parameters().is_empty());
    }

    #[test]
    fn catalog_rejects_invalid_schema_and_section_5_3_violations() {
        let bad_schema = PARAM_CATALOG_JSON.replacen(PARAM_CATALOG_SCHEMA_V1, "speedia.v0", 1);
        assert!(matches!(
            ParamCatalog::from_json_str(&bad_schema),
            Err(CoreError::InvalidSchema { .. })
        ));

        let mut cloned = ParamCatalog::default_catalog().clone();
        cloned
            .parameters
            .iter_mut()
            .find(|p| p.id == "mlock")
            .expect("mlock")
            .benchmarked = true;
        assert!(matches!(cloned.validate(), Err(CoreError::Validation(_))));
    }
}
