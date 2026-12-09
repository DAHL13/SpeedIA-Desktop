# Security Policy

## Privacy & Local-Only Design

SpeedIA is designed to keep your hardware data, models, prompts, and benchmark results strictly on your machine:

- **Zero telemetry:** SpeedIA never sends usage analytics or telemetry.
- **Loopback only:** Managed engine servers and any optional local web panel bind exclusively to `127.0.0.1`.
- **Minimal network access:** Network requests are limited to checking/downloading official `llama.cpp` releases and downloading models explicitly requested by the user.
- **Verified downloads:** Release downloads enforce HTTPS and verify file size and published SHA-256 checksums before execution, requiring explicit user confirmation.
- **Reversible OS changes:** Temporary system adjustments (such as power plans or process priority) are recorded in a restoration journal and reverted on exit or recovery.

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, report vulnerabilities privately through **GitHub Security Advisories** for this repository:
- <https://github.com/DAHL13/SpeedIA-local-AI-tuner-launcher/security/advisories/new>

Include steps to reproduce, affected version/commit, and any potential impact. We will acknowledge reports promptly and coordinate a fix before public disclosure.
