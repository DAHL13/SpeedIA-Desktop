# Test Fixtures

This directory holds deterministic fixtures for unit and integration tests without requiring large GGUF model files in CI:

- **Stage 1:** Sample GGUF v3 header + metadata blobs (0 tensor payload bytes) for testing `speedia-core`'s GGUF reader and memory planner:
  - `small_3b_q4_k_m.gguf`: Llama 3.2 3B Q4_K_M metadata (28 layers, `n_embd=3072`, `n_head=24`, `n_head_kv=8`, `ctx=131072`).
  - `large_70b_q4_k_m.gguf`: Llama 3.3 70B Q4_K_M metadata (80 layers, `n_embd=8192`, `n_head=64`, `n_head_kv=8`, `ctx=131072`).
  - `moe_mixtral_8x7b_q4_k_m.gguf`: Mixtral 8x7B Q4_K_M MoE metadata (32 layers, `n_embd=4096`, `n_head=32`, `n_head_kv=8`, `expert_count=8`, `expert_used_count=2`).
  - `gemma_sliding_q8_0.gguf`: Gemma 2 2B Q8_0 metadata (26 layers, explicit `key_length=256`, `value_length=256`, `sliding_window=4096`, plus `tokenizer.ggml.tokens` string array).
- **Stage 2:**
  - `fake_llama_server.rs`: Pure-`std` mock `llama-server` executable compiled on the fly by `crates/speedia-engine/tests/lifecycle.rs` (`--version`, `--help`, `--list-devices`, `GET /health` with optional `--simulate-loading`, `GET /slots`, `POST /completion`, and `--crash-after-ms` for testing auto-restart and Windows Job Object cleanup without downloading binaries in CI).
- **Stage 5:**
  - `fake_llama_bench.rs`: Pure-`std` mock `llama-bench` executable compiled on the fly by `crates/speedia-engine/tests/bench_integration.rs` (`--version`, `--help`, `--list-devices`, `-o json` with `samples_ts` and `avg_ts`, plus `SPEEDIA_FAKE_BENCH_OOM_NGL`, `SPEEDIA_FAKE_BENCH_DELAY_MS`, `SPEEDIA_FAKE_BENCH_HEURISTIC_BEST`, and `SPEEDIA_FAKE_BENCH_THROTTLE` env controls for deterministic autotuner, OOM backoff, cancellation/resume, and cache tests).
