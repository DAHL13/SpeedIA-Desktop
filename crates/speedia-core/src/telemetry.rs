//! Pure telemetry domain types and Prometheus `/metrics` parser for `llama-server` (Stage 6).
//!
//! Verified against `llama-server.exe b13091` (`--metrics` -> `GET http://127.0.0.1:<port>/metrics`):
//! - `llamacpp:predicted_tokens_seconds` (gauge)
//! - `llamacpp:prompt_tokens_seconds` (gauge)
//! - `llamacpp:tokens_predicted_total` (counter)
//! - `llamacpp:tokens_predicted_seconds_total` (counter)
//! - `llamacpp:prompt_tokens_total` (counter)
//! - `llamacpp:prompt_seconds_total` (counter)
//! - `llamacpp:requests_processing` (gauge)
//! - `llamacpp:requests_deferred` (gauge)

use serde::{Deserialize, Serialize};

use crate::hardware::Detected;

/// Maximum bounded payload size accepted when reading `http://127.0.0.1:<port>/metrics` (256 KiB).
pub const MAX_METRICS_RESPONSE_BYTES: usize = 256 * 1024;

/// Maximum number of historical telemetry points kept in memory (5-10 minutes at 1-2s cadence).
pub const TELEMETRY_HISTORY_CAPACITY: usize = 300;

/// Machine-readable reason code when a telemetry metric is unavailable on the current device/state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelemetryUnavailableCode {
    EngineNotRunning,
    MetricsUnsupportedByBuild,
    MetricsNotExposedByOllama,
    MetricsEndpointError,
    GpuTelemetryUnavailable,
    GpuTemperatureUnavailable,
    SystemTemperatureUnavailable,
    PlatformUnsupported,
}

/// Platform-supplied best-effort GPU and temperature reading returned behind `Platform`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HardwareTelemetrySample {
    pub gpu_name: Option<String>,
    pub gpu_utilization_percent: Detected<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_utilization_unavailable_code: Option<TelemetryUnavailableCode>,
    pub gpu_vram_used_bytes: Detected<u64>,
    pub gpu_vram_total_bytes: Detected<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_vram_unavailable_code: Option<TelemetryUnavailableCode>,
    pub gpu_temperature_celsius: Detected<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_temperature_unavailable_code: Option<TelemetryUnavailableCode>,
    pub system_temperature_celsius: Detected<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_temperature_unavailable_code: Option<TelemetryUnavailableCode>,
    pub gpu_source: Option<String>,
    pub temperature_source: Option<String>,
}

impl HardwareTelemetrySample {
    /// Constructs a sample where all GPU and temperature sensors report unavailable with `code`.
    pub fn all_unavailable(reason: impl Into<String>, code: TelemetryUnavailableCode) -> Self {
        let msg = reason.into();
        Self {
            gpu_name: None,
            gpu_utilization_percent: Detected::unknown(msg.clone()),
            gpu_utilization_unavailable_code: Some(code),
            gpu_vram_used_bytes: Detected::unknown(msg.clone()),
            gpu_vram_total_bytes: Detected::unknown(msg.clone()),
            gpu_vram_unavailable_code: Some(code),
            gpu_temperature_celsius: Detected::unknown(msg.clone()),
            gpu_temperature_unavailable_code: Some(code),
            system_temperature_celsius: Detected::unknown(msg),
            system_temperature_unavailable_code: Some(code),
            gpu_source: None,
            temperature_source: None,
        }
    }
}

/// Raw Prometheus metrics extracted from `llama-server`'s `GET /metrics` endpoint.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LlamaServerMetrics {
    pub prompt_tokens_total: Option<f64>,
    pub prompt_seconds_total: Option<f64>,
    pub tokens_predicted_total: Option<f64>,
    pub tokens_predicted_seconds_total: Option<f64>,
    pub prompt_tokens_seconds: Option<f64>,
    pub predicted_tokens_seconds: Option<f64>,
    pub requests_processing: Option<u64>,
    pub requests_deferred: Option<u64>,
}

/// Parses `llama-server`'s Prometheus text exposition body into [`LlamaServerMetrics`].
///
/// Tolerates comments (`# HELP`, `# TYPE`), optional Prometheus label blocks (`{...}`),
/// optional trailing timestamps, and ignores unknown or non-finite lines safely.
pub fn parse_llama_metrics(body: &str) -> Option<LlamaServerMetrics> {
    let mut out = LlamaServerMetrics::default();
    let mut matched_any = false;

    for raw_line in body.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let Some((metric_name, rest)) = split_metric_name_and_value(line) else {
            continue;
        };
        let Some(value_str) = rest.split_whitespace().next() else {
            continue;
        };
        let Ok(value) = value_str.parse::<f64>() else {
            continue;
        };
        if !value.is_finite() || value < 0.0 {
            continue;
        }

        match metric_name {
            "llamacpp:prompt_tokens_total" => {
                out.prompt_tokens_total = Some(value);
                matched_any = true;
            }
            "llamacpp:prompt_seconds_total" => {
                out.prompt_seconds_total = Some(value);
                matched_any = true;
            }
            "llamacpp:tokens_predicted_total" => {
                out.tokens_predicted_total = Some(value);
                matched_any = true;
            }
            "llamacpp:tokens_predicted_seconds_total" => {
                out.tokens_predicted_seconds_total = Some(value);
                matched_any = true;
            }
            "llamacpp:prompt_tokens_seconds" => {
                out.prompt_tokens_seconds = Some(value);
                matched_any = true;
            }
            "llamacpp:predicted_tokens_seconds" => {
                out.predicted_tokens_seconds = Some(value);
                matched_any = true;
            }
            "llamacpp:requests_processing" => {
                out.requests_processing = Some(value.round().clamp(0.0, u64::MAX as f64) as u64);
                matched_any = true;
            }
            "llamacpp:requests_deferred" => {
                out.requests_deferred = Some(value.round().clamp(0.0, u64::MAX as f64) as u64);
                matched_any = true;
            }
            _ => {}
        }
    }

    matched_any.then_some(out)
}

fn split_metric_name_and_value(line: &str) -> Option<(&str, &str)> {
    if let Some(open_brace) = line.find('{') {
        let close_brace = line[open_brace + 1..].find('}')?;
        let name = line[..open_brace].trim();
        let after = line[open_brace + 1 + close_brace + 1..].trim_start();
        if name.is_empty() || after.is_empty() {
            return None;
        }
        Some((name, after))
    } else {
        let mut parts = line.splitn(2, char::is_whitespace);
        let name = parts.next()?.trim();
        let rest = parts.next()?.trim_start();
        if name.is_empty() || rest.is_empty() {
            return None;
        }
        Some((name, rest))
    }
}

/// Computes effective `(generation_tps, prompt_tps)` from a current and optional previous
/// [`LlamaServerMetrics`] snapshot (using instantaneous counter deltas when new tokens were
/// generated since the previous sample, otherwise falling back to the server gauge).
pub fn compute_effective_throughput(
    current: &LlamaServerMetrics,
    previous: Option<&LlamaServerMetrics>,
) -> (Option<f64>, Option<f64>) {
    let gen_delta = previous.and_then(|prev| {
        let dt = current.tokens_predicted_total? - prev.tokens_predicted_total?;
        let ds = current.tokens_predicted_seconds_total? - prev.tokens_predicted_seconds_total?;
        (dt > 0.0 && ds > 0.0 && (dt / ds).is_finite()).then_some(dt / ds)
    });
    let gen_tps = gen_delta
        .or(current.predicted_tokens_seconds)
        .map(round_tenths);

    let prompt_delta = previous.and_then(|prev| {
        let dt = current.prompt_tokens_total? - prev.prompt_tokens_total?;
        let ds = current.prompt_seconds_total? - prev.prompt_seconds_total?;
        (dt > 0.0 && ds > 0.0 && (dt / ds).is_finite()).then_some(dt / ds)
    });
    let prompt_tps = prompt_delta
        .or(current.prompt_tokens_seconds)
        .map(round_tenths);

    (gen_tps, prompt_tps)
}

fn round_tenths(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// Converts a Windows ACPI thermal zone reading (either tenths of Kelvin such as `3372` or whole
/// Kelvin such as `337`) into Celsius, rejecting implausible/dummy readings outside `5..=99.5 °C`.
pub fn parse_acpi_kelvin_to_celsius(raw: f64) -> Option<f32> {
    if !raw.is_finite() || raw <= 0.0 {
        return None;
    }
    let kelvin = if raw >= 1000.0 { raw / 10.0 } else { raw };
    let celsius = kelvin - 273.15;
    if (5.0..=99.5).contains(&celsius) {
        Some(((celsius * 10.0).round() / 10.0) as f32)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_llama_server_b13091_metrics_output() {
        let sample = "\
# HELP llamacpp:prompt_tokens_total Number of prompt tokens processed, excluding cached tokens
# TYPE llamacpp:prompt_tokens_total counter
llamacpp:prompt_tokens_total 7
# HELP llamacpp:prompt_seconds_total Total time spent processing prompts
# TYPE llamacpp:prompt_seconds_total counter
llamacpp:prompt_seconds_total 1.95112
# HELP llamacpp:tokens_predicted_total Number of generation tokens processed
# TYPE llamacpp:tokens_predicted_total counter
llamacpp:tokens_predicted_total 16
# HELP llamacpp:tokens_predicted_seconds_total Total time spent generating tokens
# TYPE llamacpp:tokens_predicted_seconds_total counter
llamacpp:tokens_predicted_seconds_total 1.82259
# HELP llamacpp:prompt_tokens_seconds Average prompt throughput in tokens/s
# TYPE llamacpp:prompt_tokens_seconds gauge
llamacpp:prompt_tokens_seconds 3.58768
# HELP llamacpp:predicted_tokens_seconds Average generation throughput in tokens/s
# TYPE llamacpp:predicted_tokens_seconds gauge
llamacpp:predicted_tokens_seconds 8.23005
# HELP llamacpp:requests_processing Number of requests processing
# TYPE llamacpp:requests_processing gauge
llamacpp:requests_processing 1
# HELP llamacpp:requests_deferred Number of requests deferred
# TYPE llamacpp:requests_deferred gauge
llamacpp:requests_deferred 0
";
        let parsed = parse_llama_metrics(sample).expect("parse real metrics");
        assert_eq!(parsed.prompt_tokens_total, Some(7.0));
        assert_eq!(parsed.tokens_predicted_total, Some(16.0));
        assert_eq!(parsed.predicted_tokens_seconds, Some(8.23005));
        assert_eq!(parsed.prompt_tokens_seconds, Some(3.58768));
        assert_eq!(parsed.requests_processing, Some(1));
        assert_eq!(parsed.requests_deferred, Some(0));
    }

    #[test]
    fn parses_metrics_with_prometheus_labels_and_rejects_garbage() {
        let labeled = "llamacpp:predicted_tokens_seconds{model=\"llama3\"} 24.5 1700000000\n\
                       llamacpp:prompt_tokens_seconds{slot=\"0\"} NaN\n";
        let parsed = parse_llama_metrics(labeled).expect("parse labeled metric");
        assert_eq!(parsed.predicted_tokens_seconds, Some(24.5));
        assert_eq!(parsed.prompt_tokens_seconds, None);

        assert!(parse_llama_metrics("<html>501 Not Implemented</html>").is_none());
    }

    #[test]
    fn compute_effective_throughput_uses_delta_when_active_and_gauge_when_idle() {
        let prev = LlamaServerMetrics {
            tokens_predicted_total: Some(10.0),
            tokens_predicted_seconds_total: Some(1.0),
            predicted_tokens_seconds: Some(10.0),
            prompt_tokens_total: Some(50.0),
            prompt_seconds_total: Some(0.5),
            prompt_tokens_seconds: Some(100.0),
            ..Default::default()
        };
        let curr_active = LlamaServerMetrics {
            tokens_predicted_total: Some(30.0),
            tokens_predicted_seconds_total: Some(2.0),
            predicted_tokens_seconds: Some(15.0),
            prompt_tokens_total: Some(50.0),
            prompt_seconds_total: Some(0.5),
            prompt_tokens_seconds: Some(100.0),
            ..Default::default()
        };
        // Delta = (30-10)/(2-1) = 20.0 tok/s (instantaneous), prompt falls back to gauge 100.0
        assert_eq!(
            compute_effective_throughput(&curr_active, Some(&prev)),
            (Some(20.0), Some(100.0))
        );
        // Idle (no delta): falls back to gauges
        assert_eq!(
            compute_effective_throughput(&curr_active, Some(&curr_active)),
            (Some(15.0), Some(100.0))
        );
    }

    #[test]
    fn acpi_kelvin_conversion_accepts_live_zone_and_filters_dummy_101c_zone() {
        // Real verified Ryzen 7530U ACPI zones: _TZ.TZS1 = 3372 (~64.1 C), _TZ.TZS0 = 3742 (101.05 C dummy)
        assert_eq!(parse_acpi_kelvin_to_celsius(3372.0), Some(64.1));
        assert_eq!(parse_acpi_kelvin_to_celsius(337.0), Some(63.9));
        assert_eq!(parse_acpi_kelvin_to_celsius(3742.0), None);
        assert_eq!(parse_acpi_kelvin_to_celsius(0.0), None);
        assert_eq!(parse_acpi_kelvin_to_celsius(f64::NAN), None);
    }

    #[test]
    fn parse_llama_metrics_skips_malformed_lines_and_keeps_valid_values() {
        let body = "\
llamacpp:prompt_tokens_total 42
this_is_a_malformed_line_without_value
another:broken:line
llamacpp:tokens_predicted_total 128
llamacpp:predicted_tokens_seconds 25.5
";
        let parsed = parse_llama_metrics(body).expect("valid metrics preserved");
        assert_eq!(parsed.prompt_tokens_total, Some(42.0));
        assert_eq!(parsed.tokens_predicted_total, Some(128.0));
        assert_eq!(parsed.predicted_tokens_seconds, Some(25.5));
    }
}
