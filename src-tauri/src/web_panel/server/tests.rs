use std::sync::Arc;

use speedia_engine::LogEntry;

use crate::AppEngineState;
use crate::web_panel::dto::{WebLogsResponse, WebProfileSpeedSource, WebProfilesResponse};

use super::handlers::compute_profile_speed_source;
use super::sanitize::build_bounded_web_logs;
use super::{RunningWebPanel, WebPanelConfig};

#[test]
fn h4_09_web_log_redaction_truncates_oversized_lines() {
    let root = std::env::temp_dir().join(format!("speedia_h4_09_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let paths = speedia_engine::SpeediaPaths::from_base_dir(&root);
    let _ = paths.ensure_dirs();
    let platform: Arc<dyn speedia_platform::Platform> =
        Arc::new(speedia_platform::MockPlatform::windows_with_high_performance());
    let app_state = AppEngineState::with_platform(paths, platform);
    let panel =
        RunningWebPanel::start(app_state.clone(), WebPanelConfig::default()).expect("start panel");

    let huge_line = format!(
        r"loading C:\Users\Alice\secret.gguf {}",
        "a".repeat(60 * 1024)
    );
    let entry = LogEntry {
        seq: 1,
        timestamp_unix_ms: 1,
        stream: speedia_engine::LogStream::Stdout,
        line: huge_line,
    };
    let sanitized = panel.shared.sanitize_log_entry(&entry);
    assert!(
        !sanitized.line.contains("Alice"),
        "log line leaked local path"
    );
    assert!(
        sanitized.line.len() <= 4 * 1024 + 32,
        "oversized web log line must be capped near 4 KiB, got {} bytes",
        sanitized.line.len()
    );

    let entries: Vec<LogEntry> = (1..=200u64)
        .map(|seq| LogEntry {
            seq,
            timestamp_unix_ms: seq,
            stream: speedia_engine::LogStream::Stdout,
            line: format!(
                r"seq={seq} C:\Users\Alice\secret.gguf {}",
                "b".repeat(60 * 1024)
            ),
        })
        .collect();
    let bounded = build_bounded_web_logs(&panel.shared, &entries);
    let total_json = serde_json::to_vec(&WebLogsResponse {
        lines: bounded.clone(),
        next_seq: 201,
    })
    .expect("serialize bounded logs");
    assert!(
        total_json.len() < 320 * 1024,
        "total bounded logs JSON must stay < 320 KiB, got {} bytes",
        total_json.len()
    );
    assert_eq!(bounded.last().map(|l| l.seq), Some(200));
    for line in &bounded {
        assert!(!line.line.contains("Alice"));
    }

    panel.stop();
    app_state.telemetry.shutdown();
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn h6_07_profile_speed_source_and_partial_cache_serialization() {
    let cfg = speedia_core::engine_config::EngineConfig::default();
    let measured = speedia_core::profile::BenchResult {
        schema: speedia_core::profile::BENCH_RESULT_SCHEMA_V1.to_owned(),
        config: cfg.clone(),
        pp_tokens_per_sec: 200.0,
        tg_tokens_per_sec: 30.0,
        repetitions: 3,
        power_state: None,
        engine_version: None,
        is_estimated: false,
    };
    let estimated = speedia_core::profile::BenchResult {
        is_estimated: true,
        ..measured.clone()
    };

    assert_eq!(
        compute_profile_speed_source(None, true, true),
        WebProfileSpeedSource::None
    );
    assert_eq!(
        compute_profile_speed_source(Some(&estimated), true, true),
        WebProfileSpeedSource::Estimated
    );
    assert_eq!(
        compute_profile_speed_source(Some(&measured), true, true),
        WebProfileSpeedSource::Partial
    );
    assert_eq!(
        compute_profile_speed_source(Some(&measured), false, true),
        WebProfileSpeedSource::Measured
    );
    assert_eq!(
        compute_profile_speed_source(Some(&measured), true, false),
        WebProfileSpeedSource::Measured
    );

    let without_notice = serde_json::to_value(WebProfilesResponse {
        active_profile_id: "p_000000000000000000000001".to_owned(),
        profiles: Vec::new(),
        partial_cache: None,
    })
    .expect("serialize without partial_cache");
    assert!(without_notice.get("partial_cache").is_none());

    let with_notice = serde_json::to_value(WebProfilesResponse {
        active_profile_id: "p_000000000000000000000001".to_owned(),
        profiles: Vec::new(),
        partial_cache: Some(speedia_engine::PartialCacheNotice {
            steps_done: 3,
            steps_total: 6,
        }),
    })
    .expect("serialize with partial_cache");
    assert_eq!(with_notice["partial_cache"]["steps_done"], 3);
    assert_eq!(with_notice["partial_cache"]["steps_total"], 6);
}
