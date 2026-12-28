## Summary

<!-- Briefly describe what this PR changes and why. -->

## Type of Change

- [ ] Bug fix
- [ ] New feature
- [ ] UI / accessibility improvement
- [ ] Security hardening
- [ ] Documentation / chore
- [ ] Refactor

## Hardware / OS Tested (if applicable)

- **OS:** <!-- e.g. Windows 11 26300 / Ubuntu 24.04 / macOS 15 arm64 -->
- **CPU / RAM:** <!-- e.g. Ryzen 5 7530U / 32 GiB DDR4 -->
- **GPU / Backend:** <!-- e.g. Integrated AMD Radeon (Vulkan) / NVIDIA CUDA / CPU -->
- **Engine:** <!-- e.g. llama.cpp b13091 / Ollama x.y.z -->

## Verification Checklist

- [ ] `cargo fmt --all -- --check`
- [ ] `cargo clippy --workspace --all-targets -- -D warnings`
- [ ] `cargo test --workspace`
- [ ] `cd ui && npm run typecheck && npm test && npm run build`
- [ ] UI changes maintain EN/ES i18n key parity, WCAG 2.1 AA contrast, and **zero** inline `style=` attributes (`style-src 'self'`)
- [ ] If dependencies changed: `npm audit --audit-level=moderate`, `cargo audit`, `cargo deny check`, and `python scripts/generate-third-party-licenses.py --check`
- [ ] No personal paths, credentials, tokens, or unrelated files included

## Screenshots (for UI changes)

<!-- Attach before/after screenshots if applicable. -->
