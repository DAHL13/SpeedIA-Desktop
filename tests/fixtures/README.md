# Test Fixtures

This directory holds deterministic fixtures for unit and integration tests without requiring large GGUF model files in CI:

- **Stage 1:** Sample GGUF headers and metadata blobs for testing `speedia-core`'s GGUF reader and memory planner.
- **Stage 2:** Mock `llama-bench` and `llama-server` executables/scripts for testing engine discovery, flag compatibility detection, and lifecycle management.
