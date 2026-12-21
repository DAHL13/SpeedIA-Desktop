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

    /// Renders a deterministic bilingual Markdown glossary (`docs/PARAMETERS.md`)
    /// directly from this catalog so documentation stays strictly in sync with `param_catalog.json`.
    pub fn render_markdown_glossary(&self) -> String {
        use std::fmt::Write as _;

        let mut out = String::new();
        out.push_str("# SpeedIA — Parameter Glossary\n\n");
        out.push_str(
            "> **Auto-generated from [`crates/speedia-core/data/param_catalog.json`](../crates/speedia-core/data/param_catalog.json).** Do not edit by hand — regenerate with `cargo run -p speedia-cli -- catalog --markdown > docs/PARAMETERS.md` (verified automatically by `speedia-core` tests).\n\n",
        );
        let _ = writeln!(out, "- **Schema:** `{}`", self.schema);
        let _ = writeln!(
            out,
            "- **Total parameters:** {} ({} editable in Advanced Mode, {} internal/runtime-managed)",
            self.parameters.len(),
            self.advanced_parameters().len(),
            self.parameters
                .len()
                .saturating_sub(self.advanced_parameters().len()),
        );
        out.push_str(
            "- **Runtime flag compatibility:** SpeedIA inspects `llama-server --help` and `llama-bench --help` at runtime. If a flag is absent on the installed `llama.cpp` build, SpeedIA omits or adapts it (for example `-lm` replacing `--no-mmap`/`--mlock`) and displays a warning.\n\n",
        );
        out.push_str("## Risk Levels\n\n");
        out.push_str("| Risk | Meaning |\n");
        out.push_str("| --- | --- |\n");
        out.push_str("| `safe` | Safe to tune on any system without degrading output quality. |\n");
        out.push_str("| `advanced` | Memory, offload, or hardware-specific tuning; may increase load time or fail if memory is tight. |\n");
        out.push_str("| `may_reduce_quality` | Quantizes internal KV cache states to save memory at a possible minor accuracy trade-off. |\n\n");

        let categories: &[(ParamCategory, &str)] = &[
            (ParamCategory::Compute, "Compute & Offload"),
            (ParamCategory::Memory, "Memory & Context"),
            (ParamCategory::AttentionKv, "Attention & KV Cache"),
            (ParamCategory::Moe, "Mixture of Experts (MoE)"),
            (ParamCategory::Network, "Local Endpoint"),
            (ParamCategory::Internal, "Internal & Runtime-Managed"),
        ];

        for (cat, heading) in categories {
            let group: Vec<&ParamDefinition> = self
                .parameters
                .iter()
                .filter(|p| p.category == *cat)
                .collect();
            if group.is_empty() {
                continue;
            }
            let _ = writeln!(out, "## {heading}\n");
            for param in group {
                let _ = writeln!(
                    out,
                    "### `{}` — {} / {}\n",
                    param.flag, param.label.en, param.label.es
                );
                let aliases = param
                    .aliases
                    .iter()
                    .map(|a| format!("`{a}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let type_str = match param.param_type {
                    ParamType::Integer => "integer",
                    ParamType::Boolean => "boolean",
                    ParamType::Enum => "enum",
                    ParamType::String => "string",
                    ParamType::StringList => "string_list",
                };
                let risk_str = match param.risk {
                    ParamRisk::Safe => "safe",
                    ParamRisk::Advanced => "advanced",
                    ParamRisk::MayReduceQuality => "may_reduce_quality",
                };
                let range_or_opts = if let Some(range) = &param.range {
                    match range.step {
                        Some(step) => format!("`{}..={}` (step `{step}`)", range.min, range.max),
                        None => format!("`{}..={}`", range.min, range.max),
                    }
                } else if !param.options.is_empty() {
                    param
                        .options
                        .iter()
                        .map(|o| format!("`{}`", o.value))
                        .collect::<Vec<_>>()
                        .join(", ")
                } else {
                    "—".to_owned()
                };
                let default_str = if param.default.is_null() {
                    "`null` (auto)".to_owned()
                } else {
                    format!("`{}`", param.default)
                };

                out.push_str("| Property | Value |\n");
                out.push_str("| --- | --- |\n");
                let _ = writeln!(out, "| Internal ID | `{}` |", param.id);
                let _ = writeln!(out, "| Primary flag & aliases | {aliases} |");
                let _ = writeln!(
                    out,
                    "| Type / Nullable | `{type_str}` / `{}` |",
                    param.nullable
                );
                let _ = writeln!(out, "| Range / Options | {range_or_opts} |");
                let _ = writeln!(out, "| Default | {default_str} |");
                let _ = writeln!(out, "| Risk level | `{risk_str}` |");
                let _ = writeln!(
                    out,
                    "| Benchmarked by autotuner | `{}` |",
                    param.benchmarked
                );
                let _ = writeln!(
                    out,
                    "| Editable in Advanced Mode | `{}` |\n",
                    param.visible_in_advanced
                );
                let _ = writeln!(out, "- **EN:** {}", param.description.en);
                let _ = writeln!(out, "- **ES:** {}\n", param.description.es);
            }
        }

        out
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

    #[test]
    fn every_catalog_parameter_has_non_empty_bilingual_labels_and_descriptions() {
        let catalog = ParamCatalog::default_catalog();
        for param in &catalog.parameters {
            assert!(
                !param.label.en.trim().is_empty(),
                "missing English label for parameter '{}'",
                param.id
            );
            assert!(
                !param.label.es.trim().is_empty(),
                "missing Spanish label for parameter '{}'",
                param.id
            );
            assert!(
                !param.description.en.trim().is_empty(),
                "missing English description for parameter '{}'",
                param.id
            );
            assert!(
                !param.description.es.trim().is_empty(),
                "missing Spanish description for parameter '{}'",
                param.id
            );
            for opt in &param.options {
                assert!(
                    !opt.label.en.trim().is_empty() && !opt.label.es.trim().is_empty(),
                    "missing localized option label for parameter '{}' option '{}'",
                    param.id,
                    opt.value
                );
            }
        }
        let md = catalog.render_markdown_glossary();
        for param in &catalog.parameters {
            assert!(
                md.contains(&param.id),
                "generated glossary missing parameter '{}'",
                param.id
            );
            assert!(
                md.contains(&param.description.en) && md.contains(&param.description.es),
                "generated glossary missing bilingual descriptions for '{}'",
                param.id
            );
        }
    }

    #[test]
    fn docs_parameters_md_matches_generated_catalog_glossary() {
        let docs_path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("docs")
            .join("PARAMETERS.md");
        let on_disk = std::fs::read_to_string(&docs_path)
            .expect("docs/PARAMETERS.md must exist")
            .replace("\r\n", "\n");
        let generated = ParamCatalog::default_catalog().render_markdown_glossary();
        assert_eq!(
            on_disk.trim_end(),
            generated.trim_end(),
            "docs/PARAMETERS.md is out of sync with param_catalog.json; regenerate with `cargo run -p speedia-cli -- catalog --markdown`"
        );
    }
}
