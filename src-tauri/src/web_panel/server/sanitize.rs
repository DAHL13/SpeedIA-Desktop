use speedia_core::hardware::Detected;
use speedia_core::restore::SafetyWarning;
use speedia_core::telemetry::HardwareTelemetrySample;
use speedia_engine::{
    EngineKind, EngineRuntimeSnapshot, EngineStatus, LogEntry, TelemetrySample, TelemetrySnapshot,
};

use crate::web_panel::dto::WebStatusResponse;
use crate::web_panel::security::redact_local_paths;

use super::handlers::is_model_path_in_configured_folders;
use super::state::{SharedServerState, lock_unpoisoned};
use super::{MAX_WEB_LOG_LINE_BYTES, MAX_WEB_LOGS_TOTAL_BYTES, WEB_LOG_TRUNCATION_SUFFIX};

impl SharedServerState {
    pub fn sanitize_text(&self, text: &str) -> String {
        let roots = lock_unpoisoned(&self.redaction_roots);
        redact_local_paths(text, &roots)
    }

    pub(super) fn sanitize_detected<T: Clone>(&self, val: &Detected<T>) -> Detected<T> {
        match val {
            Detected::Known { value } => Detected::Known {
                value: value.clone(),
            },
            Detected::Unknown { reason } => Detected::Unknown {
                reason: self.sanitize_text(reason),
            },
        }
    }

    pub(super) fn sanitize_engine_status(&self, status: &EngineStatus) -> EngineStatus {
        match status {
            EngineStatus::Unhealthy { reason } => EngineStatus::Unhealthy {
                reason: self.sanitize_text(reason),
            },
            EngineStatus::Failed { reason } => EngineStatus::Failed {
                reason: self.sanitize_text(reason),
            },
            other => other.clone(),
        }
    }

    pub fn sanitize_telemetry_sample(&self, sample: &TelemetrySample) -> TelemetrySample {
        TelemetrySample {
            timestamp_unix_ms: sample.timestamp_unix_ms,
            engine_status: self.sanitize_engine_status(&sample.engine_status),
            engine_pid: sample.engine_pid,
            system_cpu_percent: self.sanitize_detected(&sample.system_cpu_percent),
            system_ram_used_bytes: self.sanitize_detected(&sample.system_ram_used_bytes),
            system_ram_total_bytes: self.sanitize_detected(&sample.system_ram_total_bytes),
            engine_cpu_percent: sample.engine_cpu_percent,
            engine_ram_bytes: sample.engine_ram_bytes,
            tokens_per_sec: self.sanitize_detected(&sample.tokens_per_sec),
            prompt_tokens_per_sec: self.sanitize_detected(&sample.prompt_tokens_per_sec),
            tokens_unavailable_code: sample.tokens_unavailable_code,
            requests_processing: sample.requests_processing,
            hardware: HardwareTelemetrySample {
                gpu_name: sample
                    .hardware
                    .gpu_name
                    .as_deref()
                    .map(|s| self.sanitize_text(s)),
                gpu_utilization_percent: self
                    .sanitize_detected(&sample.hardware.gpu_utilization_percent),
                gpu_utilization_unavailable_code: sample.hardware.gpu_utilization_unavailable_code,
                gpu_vram_used_bytes: self.sanitize_detected(&sample.hardware.gpu_vram_used_bytes),
                gpu_vram_total_bytes: self.sanitize_detected(&sample.hardware.gpu_vram_total_bytes),
                gpu_vram_unavailable_code: sample.hardware.gpu_vram_unavailable_code,
                gpu_temperature_celsius: self
                    .sanitize_detected(&sample.hardware.gpu_temperature_celsius),
                gpu_temperature_unavailable_code: sample.hardware.gpu_temperature_unavailable_code,
                system_temperature_celsius: self
                    .sanitize_detected(&sample.hardware.system_temperature_celsius),
                system_temperature_unavailable_code: sample
                    .hardware
                    .system_temperature_unavailable_code,
                gpu_source: sample
                    .hardware
                    .gpu_source
                    .as_deref()
                    .map(|s| self.sanitize_text(s)),
                temperature_source: sample
                    .hardware
                    .temperature_source
                    .as_deref()
                    .map(|s| self.sanitize_text(s)),
            },
        }
    }

    pub fn sanitize_telemetry_snapshot(&self, snap: &TelemetrySnapshot) -> TelemetrySnapshot {
        TelemetrySnapshot {
            sampling_active: snap.sampling_active,
            panel_visible: snap.panel_visible,
            engine_active: snap.engine_active,
            web_clients: snap.web_clients,
            sample_count: snap.sample_count,
            history: snap
                .history
                .iter()
                .map(|s| self.sanitize_telemetry_sample(s))
                .collect(),
            latest: snap
                .latest
                .as_ref()
                .map(|s| self.sanitize_telemetry_sample(s)),
        }
    }

    pub fn sanitize_log_entry(&self, entry: &LogEntry) -> LogEntry {
        let redacted = self.sanitize_text(&entry.line);
        LogEntry {
            seq: entry.seq,
            timestamp_unix_ms: entry.timestamp_unix_ms,
            stream: entry.stream,
            line: truncate_utf8_with_marker(&redacted, MAX_WEB_LOG_LINE_BYTES),
        }
    }

    pub fn sanitize_status(&self, snap: &EngineRuntimeSnapshot) -> WebStatusResponse {
        let active_model_name = match snap.engine_kind {
            EngineKind::Ollama => snap
                .active_model
                .as_deref()
                .map(|p| self.sanitize_text(&p.to_string_lossy())),
            EngineKind::LlamaCpp => snap
                .active_model
                .as_deref()
                .and_then(|p| p.file_stem().or_else(|| p.file_name()))
                .map(|s| s.to_string_lossy().into_owned()),
        };

        let preferred_engine_settings = self.app_state.load_settings_synchronized();
        let active_model_id = if snap.engine_kind == EngineKind::Ollama {
            None
        } else {
            snap.active_model.as_deref().and_then(|p| {
                // Read-only lookup and folder check: never expose unindexed or removed-folder models (H4-08).
                if !is_model_path_in_configured_folders(p, &preferred_engine_settings.model_folders)
                {
                    return None;
                }
                let reg = lock_unpoisoned(&self.opaque_ids);
                reg.lookup_model_id(p)
            })
        };

        let active_profile_real = self
            .app_state
            .load_profiles_synchronized()
            .resolve_active_profile_id();
        let active_profile_id = {
            let mut reg = lock_unpoisoned(&self.opaque_ids);
            Some(reg.register_profile(&active_profile_real))
        };

        let status = self.sanitize_engine_status(&snap.status);

        let last_note = snap.last_note.as_deref().map(|s| self.sanitize_text(s));
        let safety_warnings = snap
            .safety_warnings
            .iter()
            .map(|w| SafetyWarning {
                code: w.code,
                message: self.sanitize_text(&w.message),
            })
            .collect();

        let chat_proxy_available = snap.engine_kind == EngineKind::LlamaCpp
            && matches!(snap.status, EngineStatus::Running { .. });

        WebStatusResponse {
            engine_kind: snap.engine_kind,
            preferred_engine_kind: preferred_engine_settings.active_engine_kind,
            status,
            endpoint: snap.endpoint.clone(),
            pid: snap.pid,
            active_model_name,
            active_model_id,
            active_profile_id,
            restart_attempts: snap.restart_attempts,
            max_restart_attempts: snap.max_restart_attempts,
            auto_restart_enabled: snap.auto_restart_enabled,
            idle_timeout_secs: snap.idle_timeout_secs,
            idle_remaining_secs: snap.idle_remaining_secs,
            last_note,
            last_note_code: snap.last_note_code.clone(),
            safety_warnings,
            metrics_enabled: snap.metrics_enabled,
            tuner_running: self.app_state.tuner.is_running(),
            chat_proxy_available,
        }
    }
}

pub(super) fn truncate_utf8_with_marker(s: &str, max_bytes: usize) -> String {
    if s.len() <= max_bytes {
        return s.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + WEB_LOG_TRUNCATION_SUFFIX.len());
    out.push_str(&s[..end]);
    out.push_str(WEB_LOG_TRUNCATION_SUFFIX);
    out
}

pub(super) fn build_bounded_web_logs(
    shared: &SharedServerState,
    entries: &[LogEntry],
) -> Vec<LogEntry> {
    let mut total_bytes = 0usize;
    let mut rev_out = Vec::with_capacity(entries.len());
    for entry in entries.iter().rev() {
        let sanitized = shared.sanitize_log_entry(entry);
        let approx_bytes = sanitized.line.len().saturating_add(64);
        if !rev_out.is_empty()
            && total_bytes.saturating_add(approx_bytes) > MAX_WEB_LOGS_TOTAL_BYTES
        {
            break;
        }
        total_bytes = total_bytes.saturating_add(approx_bytes);
        rev_out.push(sanitized);
    }
    rev_out.reverse();
    rev_out
}
