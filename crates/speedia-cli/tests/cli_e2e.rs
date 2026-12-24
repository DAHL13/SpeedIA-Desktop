use std::process::Command;

use serde_json::Value;
use speedia_core::gguf::GgufFixtureBuilder;
use speedia_core::hardware::HARDWARE_SCHEMA_V1;
use speedia_core::planner::PLAN_SCHEMA_V1;

fn cli_bin() -> &'static str {
    env!("CARGO_BIN_EXE_speedia-cli")
}

#[test]
fn cli_info_detect_plan_system_status_and_profile_list_end_to_end() {
    // 1. info
    let info_out = Command::new(cli_bin())
        .arg("info")
        .output()
        .expect("run speedia-cli info");
    assert!(
        info_out.status.success(),
        "info failed: {}",
        String::from_utf8_lossy(&info_out.stderr)
    );
    let info_stdout = String::from_utf8_lossy(&info_out.stdout);
    assert!(
        info_stdout.contains("SpeedIA"),
        "expected SpeedIA in info output: {info_stdout}"
    );

    // 2. detect --json
    let detect_out = Command::new(cli_bin())
        .args(["detect", "--json"])
        .output()
        .expect("run speedia-cli detect --json");
    assert!(
        detect_out.status.success(),
        "detect --json failed: {}",
        String::from_utf8_lossy(&detect_out.stderr)
    );
    let detect_json: Value = serde_json::from_slice(&detect_out.stdout).expect("parse detect JSON");
    assert_eq!(detect_json["schema"], HARDWARE_SCHEMA_V1);

    // 3. plan <fixture.gguf> --json
    let temp_dir = std::env::temp_dir().join(format!("speedia_cli_e2e_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir).expect("create temp dir");
    let gguf_path = temp_dir.join("e2e-test-Q4_K_M.gguf");
    let blob = GgufFixtureBuilder::new()
        .string("general.architecture", "llama")
        .string("general.name", "CLI E2E Demo")
        .u32("general.file_type", 15)
        .u32("llama.block_count", 16)
        .u32("llama.embedding_length", 2048)
        .u32("llama.attention.head_count", 16)
        .u32("llama.attention.head_count_kv", 8)
        .u32("llama.context_length", 8192)
        .build();
    std::fs::write(&gguf_path, &blob).expect("write gguf fixture");

    let plan_out = Command::new(cli_bin())
        .args(["plan", gguf_path.to_str().expect("utf8 path"), "--json"])
        .output()
        .expect("run speedia-cli plan --json");
    let _ = std::fs::remove_dir_all(&temp_dir);
    assert!(
        plan_out.status.success(),
        "plan --json failed: {}",
        String::from_utf8_lossy(&plan_out.stderr)
    );
    let plan_json: Value = serde_json::from_slice(&plan_out.stdout).expect("parse plan JSON");
    assert_eq!(plan_json["plan"]["schema"], PLAN_SCHEMA_V1);
    assert_eq!(plan_json["model"]["metadata"]["architecture"], "llama");

    // 4. system status --json
    let sys_out = Command::new(cli_bin())
        .args(["system", "status", "--json"])
        .output()
        .expect("run speedia-cli system status --json");
    assert!(
        sys_out.status.success(),
        "system status --json failed: {}",
        String::from_utf8_lossy(&sys_out.stderr)
    );
    let sys_json: Value =
        serde_json::from_slice(&sys_out.stdout).expect("parse system status JSON");
    assert!(sys_json["platform_name"].is_string());

    // 5. profile list --json
    let prof_out = Command::new(cli_bin())
        .args(["profile", "list", "--json"])
        .output()
        .expect("run speedia-cli profile list --json");
    assert!(
        prof_out.status.success(),
        "profile list --json failed: {}",
        String::from_utf8_lossy(&prof_out.stderr)
    );
    let prof_json: Value =
        serde_json::from_slice(&prof_out.stdout).expect("parse profile list JSON");
    let profiles = prof_json["profiles"]
        .as_array()
        .expect("profiles array in profile list");
    assert!(
        profiles
            .iter()
            .any(|p| p["profile"]["id"] == "builtin:fast" && p["source"] == "heuristic"),
        "expected builtin:fast with heuristic source in profile list"
    );
    assert!(
        profiles
            .iter()
            .any(|p| p["profile"]["id"] == "builtin:long_context" && p["source"] == "heuristic"),
        "expected builtin:long_context with heuristic source in profile list"
    );
    assert!(
        profiles
            .iter()
            .any(|p| p["profile"]["id"] == "builtin:lightweight" && p["source"] == "heuristic"),
        "expected builtin:lightweight with heuristic source in profile list"
    );

    // 6. profile list (text mode) reports cache vs heuristic source
    let prof_text_out = Command::new(cli_bin())
        .args(["profile", "list"])
        .output()
        .expect("run speedia-cli profile list");
    assert!(
        prof_text_out.status.success(),
        "profile list failed: {}",
        String::from_utf8_lossy(&prof_text_out.stderr)
    );
    let prof_text = String::from_utf8_lossy(&prof_text_out.stdout);
    assert!(
        prof_text.contains("(builtin, heuristic)"),
        "expected heuristic source label in profile list text output: {prof_text}"
    );
}

#[test]
fn cli_plan_compare_log_rejects_oversized_file() {
    let temp_dir =
        std::env::temp_dir().join(format!("speedia_cli_compare_log_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir).expect("create temp dir");
    let gguf_path = temp_dir.join("small-Q4_K_M.gguf");
    let blob = GgufFixtureBuilder::new()
        .string("general.architecture", "llama")
        .string("general.name", "Log Cap Test")
        .u32("general.file_type", 15)
        .u32("llama.block_count", 8)
        .u32("llama.embedding_length", 1024)
        .u32("llama.attention.head_count", 8)
        .u32("llama.attention.head_count_kv", 4)
        .u32("llama.context_length", 4096)
        .build();
    std::fs::write(&gguf_path, &blob).expect("write gguf fixture");

    let oversized_log = temp_dir.join("huge.log");
    let f = std::fs::File::create(&oversized_log).expect("create oversized log");
    f.set_len(8 * 1024 * 1024 + 1)
        .expect("set oversized length");

    let out = Command::new(cli_bin())
        .args([
            "plan",
            gguf_path.to_str().expect("utf8 gguf path"),
            "--compare-log",
            oversized_log.to_str().expect("utf8 log path"),
        ])
        .output()
        .expect("run speedia-cli plan --compare-log");
    let _ = std::fs::remove_dir_all(&temp_dir);

    assert!(
        !out.status.success(),
        "oversized --compare-log file must be rejected"
    );
}
