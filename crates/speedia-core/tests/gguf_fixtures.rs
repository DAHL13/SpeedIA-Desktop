use std::path::PathBuf;

use speedia_core::gguf::{
    MODEL_SCHEMA_V1, QuantizationType, read_gguf_metadata_from_path, read_model_info,
};

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("tests")
        .join("fixtures")
        .join(name)
}

#[test]
fn reads_all_stage1_gguf_fixtures_from_disk() {
    let small = read_gguf_metadata_from_path(&fixture_path("small_3b_q4_k_m.gguf"))
        .expect("read small_3b fixture");
    assert_eq!(small.architecture, "llama");
    assert_eq!(small.name.as_deref(), Some("Llama-3.2-3B-Instruct"));
    assert_eq!(small.n_layer, 28);
    assert_eq!(small.n_embd, 3072);
    assert_eq!(small.n_head, 24);
    assert_eq!(small.n_head_kv, 8);
    assert_eq!(small.context_length, 131072);
    assert_eq!(small.quantization, QuantizationType::Q4KM);
    assert!(!small.is_moe());

    let large = read_gguf_metadata_from_path(&fixture_path("large_70b_q4_k_m.gguf"))
        .expect("read large_70b fixture");
    assert_eq!(large.n_layer, 80);
    assert_eq!(large.n_embd, 8192);
    assert_eq!(large.n_head, 64);
    assert_eq!(large.n_head_kv, 8);
    assert_eq!(large.quantization, QuantizationType::Q4KM);

    let moe = read_gguf_metadata_from_path(&fixture_path("moe_mixtral_8x7b_q4_k_m.gguf"))
        .expect("read moe fixture");
    assert_eq!(moe.n_layer, 32);
    assert_eq!(moe.expert_count, Some(8));
    assert_eq!(moe.expert_used_count, Some(2));
    assert!(moe.is_moe());

    let gemma = read_gguf_metadata_from_path(&fixture_path("gemma_sliding_q8_0.gguf"))
        .expect("read gemma fixture");
    assert_eq!(gemma.architecture, "gemma2");
    assert_eq!(gemma.n_layer, 26);
    assert_eq!(gemma.n_embd, 2304);
    assert_eq!(gemma.n_head, 8);
    assert_eq!(gemma.n_head_kv, 4);
    assert_eq!(gemma.key_length, Some(256));
    assert_eq!(gemma.value_length, Some(256));
    assert_eq!(gemma.head_dim_k(), 256);
    assert_eq!(gemma.head_dim_v(), 256);
    assert_eq!(gemma.sliding_window, Some(4096));
    assert!(gemma.has_sliding_window());
    assert_eq!(gemma.quantization, QuantizationType::Q8_0);
}

#[test]
fn read_model_info_sets_schema_and_deterministic_fast_hash() {
    let path = fixture_path("small_3b_q4_k_m.gguf");
    let first = read_model_info(&path).expect("first model info");
    let second = read_model_info(&path).expect("second model info");

    assert_eq!(first.schema, MODEL_SCHEMA_V1);
    assert!(first.file_size_bytes > 0);
    assert_eq!(first.fast_hash.len(), 64);
    assert_eq!(first.fast_hash, second.fast_hash);
}
