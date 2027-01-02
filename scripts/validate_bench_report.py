#!/usr/bin/env python3
"""Strict zero-dependency validator for `speedia.bench_report.v1` reports.

Mirrors `crates/speedia-core/src/bench_report.rs` and `hw_profile.rs` 1:1.
Uses only the Python 3 standard library.
"""

from __future__ import annotations

import argparse
import datetime
import json
import math
import os
import re
import sys
import urllib.error
import urllib.parse
import urllib.request
from typing import Any

BENCH_REPORT_SCHEMA_ID = "speedia.bench_report.v1"
BENCH_REPORT_SCHEMA_VERSION = 1
HW_PROFILE_SCHEMA_ID = "speedia-hw-profile"
HW_PROFILE_SCHEMA_VERSION = 1
MAX_BENCH_REPORT_BYTES = 8192

COMMENT_MARKER = "<!-- speedia-bench-validator -->"

MAX_GPU_NAME_LEN = 80
MAX_CPU_MODEL_LEN = 80
MAX_MODEL_NAME_LEN = 96
MAX_SPEEDIA_VERSION_LEN = 32
MAX_ARCH_LEN = 64
MAX_SIZE_LABEL_LEN = 32
MAX_QUANTIZATION_LEN = 48
MAX_ENGINE_VERSION_LEN = 80
MAX_BACKEND_NAME_LEN = 32
MAX_BACKENDS = 8
MAX_CPU_ARCH_LEN = 32

MAX_MODEL_FILE_SIZE_BYTES = 2_000_000_000_000
MAX_EXPERT_COUNT = 4096
MIN_RAM_SPEED_MTS = 100
MAX_RAM_SPEED_MTS = 30_000
MIN_RAM_CHANNELS = 1
MAX_RAM_CHANNELS = 16
MAX_WORKLOAD_TOKENS = 1_048_576
MAX_WORKLOAD_REPS = 100
MAX_TG_TPS = 5_000.0
MAX_PP_TPS = 50_000.0
DELTA_COHERENCE_TOLERANCE_PP = 0.5

TOP_REQUIRED_KEYS = {
    "schema",
    "schemaVersion",
    "speediaVersion",
    "createdAtUtc",
    "hardware",
    "model",
    "engine",
    "workload",
    "results",
    "winningConfig",
}

HARDWARE_REQUIRED_KEYS = {
    "profile",
    "osFamily",
    "cpuArch",
    "powerState",
    "hardwareHash",
}
HARDWARE_OPTIONAL_KEYS = {
    "ramSpeedMts",
    "ramChannels",
    "gpuName",
    "gpuBackend",
}

HW_PROFILE_REQUIRED_KEYS = {
    "schema",
    "schemaVersion",
    "ramGb",
    "gpuMemoryType",
}
HW_PROFILE_OPTIONAL_KEYS = {
    "ramType",
    "vramGb",
    "cpuVendor",
    "cpuCores",
    "cpuModel",
}

MODEL_REQUIRED_KEYS = {
    "modelFastHash",
    "name",
    "architecture",
    "quantization",
    "fileSizeBytes",
    "isMoe",
}
MODEL_OPTIONAL_KEYS = {
    "sizeLabel",
    "expertCount",
    "expertUsedCount",
}

ENGINE_REQUIRED_KEYS = {"kind", "version", "backends"}

WORKLOAD_REQUIRED_KEYS = {
    "goal",
    "workloadSignature",
    "allowKvQualityLoss",
    "extendedThermalTest",
    "completed",
    "throttlingDetected",
}

RESULTS_REQUIRED_KEYS = {
    "heuristicPpTps",
    "heuristicTgTps",
    "chosenPpTps",
    "chosenTgTps",
    "defaultsWereAlreadyBest",
    "heuristicWasAlreadyBest",
}
RESULTS_OPTIONAL_KEYS = {
    "defaultsPpTps",
    "defaultsTgTps",
    "tgDeltaVsDefaultsPercent",
    "ppDeltaVsDefaultsPercent",
}

WINNING_CONFIG_KEYS = {
    "threads",
    "gpuLayers",
    "ctxSize",
    "batchSize",
    "ubatchSize",
    "flashAttn",
    "cacheTypeK",
    "cacheTypeV",
    "noMmap",
    "mlock",
    "noOpOffload",
    "cpuMoe",
    "nCpuMoe",
}

VALID_RAM_TYPES = {"ddr4", "ddr5", "lpddr", "unified", "unknown"}
VALID_GPU_MEMORY_TYPES = {"dedicated", "uma", "unified", "none"}
VALID_CPU_VENDORS = {"intel", "amd", "apple", "other"}
VALID_OS_FAMILIES = {"windows", "linux", "macos", "other"}
VALID_POWER_STATES = {"ac", "battery", "unknown"}
VALID_GOALS = {"fast", "long_context", "lightweight"}
VALID_FLASH_ATTN = {"auto", "on", "off"}
VALID_KV_TYPES = {"f16", "q8_0", "q4_0"}

UNIX_PATH_MARKERS = (
    "/users/",
    "/home/",
    "/root/",
    "/volumes/",
    "/mnt/",
    "/tmp/",
    "/var/",
    "/etc/",
    "/opt/",
    "/library/",
    "/private/",
    "/proc/",
    "/sys/",
)

BIDI_CODEPOINTS = {0x061C, 0x200E, 0x200F}

HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
DATE_RE = re.compile(r"^([0-9]{4})-([0-9]{2})-([0-9]{2})$")
BACKEND_RE = re.compile(r"^[a-z0-9_+-]+$")
CPU_ARCH_RE = re.compile(r"^[a-z0-9_-]+$")
SPEEDIA_VERSION_RE = re.compile(r"^[A-Za-z0-9.+-]+$")
WORKLOAD_SIG_RE = re.compile(r"^p([0-9]+)_g([0-9]+)_r([0-9]+)$")
WINDOWS_DRIVE_RE = re.compile(r"[A-Za-z]:/")
REPO_RE = re.compile(r"^[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+$")
FENCED_JSON_RE = re.compile(r"```json[ \t]*\r?\n(.*?)\r?\n?```", re.DOTALL | re.IGNORECASE)
FENCED_ANY_RE = re.compile(r"```[ \t]*\r?\n(.*?)\r?\n?```", re.DOTALL)

LABEL_COLORS = {
    "bench-valid": "0e8a16",
    "bench-invalid": "d93f0b",
    "bench-battery": "fbca04",
    "bench-throttled": "b60205",
}


def has_control_or_bidi(text: str) -> bool:
    for ch in text:
        code = ord(ch)
        if (
            code <= 0x1F
            or 0x7F <= code <= 0x9F
            or code in BIDI_CODEPOINTS
            or 0x202A <= code <= 0x202E
            or 0x2066 <= code <= 0x2069
        ):
            return True
    return False


def _is_email_char(ch: str) -> bool:
    return ch.isascii() and (ch.isalnum() or ch in "._%+-")


def contains_email(text: str) -> bool:
    n = len(text)
    for idx, ch in enumerate(text):
        if ch != "@":
            continue
        start = idx
        while start > 0 and _is_email_char(text[start - 1]):
            start -= 1
        end = idx + 1
        while end < n and text[end].isascii() and (text[end].isalnum() or text[end] in ".-"):
            end += 1
        if start == idx or end <= idx + 1:
            continue
        domain = text[idx + 1 : end]
        if "." not in domain:
            continue
        prefix, tld = domain.rsplit(".", 1)
        if prefix and len(tld) >= 2 and tld.isascii() and tld.isalpha():
            return True
    return False


def contains_ipv4(text: str) -> bool:
    i = 0
    n = len(text)
    while i < n:
        if not (text[i].isascii() and text[i].isdigit()):
            i += 1
            continue
        start = i
        while i < n and text[i].isascii() and (text[i].isalnum() or text[i] == "."):
            i += 1
        token = text[start:i]
        parts = token.split(".")
        if len(parts) != 4:
            continue
        valid = True
        for part in parts:
            if not (1 <= len(part) <= 3 and part.isascii() and part.isdigit()):
                valid = False
                break
            if int(part) > 255:
                valid = False
                break
        if valid:
            return True
    return False


def contains_local_path_or_pii(text: str) -> str | None:
    if "\\" in text:
        return "backslash path"
    if WINDOWS_DRIVE_RE.search(text):
        return "Windows drive path"
    trimmed = text.lstrip()
    if (
        trimmed.startswith("/")
        or trimmed.startswith("~/")
        or trimmed.startswith("./")
        or trimmed.startswith("../")
    ):
        return "local filesystem path"
    lower = text.lower()
    if "file://" in lower or "http://" in lower or "https://" in lower:
        return "URL or file URI"
    for marker in UNIX_PATH_MARKERS:
        if marker in lower:
            return "Unix filesystem path"
    if contains_email(text):
        return "email address"
    if contains_ipv4(text):
        return "IPv4 address"
    return None


def _is_int(val: Any) -> bool:
    return isinstance(val, int) and not isinstance(val, bool)


def _is_num(val: Any) -> bool:
    return isinstance(val, (int, float)) and not isinstance(val, bool) and math.isfinite(float(val))


def _check_keys(
    obj: Any,
    label: str,
    required: set[str],
    optional: set[str],
    errors: list[str],
) -> bool:
    if not isinstance(obj, dict):
        errors.append(f"{label} must be a JSON object.")
        return False
    keys = set(obj.keys())
    missing = sorted(required - keys)
    unknown = sorted(keys - (required | optional))
    if missing:
        errors.append(f"{label} is missing required field(s): {', '.join(missing)}.")
    if unknown:
        errors.append(f"{label} contains unknown field(s): {', '.join(unknown)}.")
    return not missing


def _validate_safe_text(val: Any, field: str, max_len: int, errors: list[str]) -> None:
    if not isinstance(val, str):
        errors.append(f"bench report field '{field}' must be a string.")
        return
    if has_control_or_bidi(val):
        errors.append(
            f"bench report field '{field}' must not contain control or bidirectional characters."
        )
        return
    length = len(val.strip())
    if length == 0 or length > max_len:
        errors.append(f"bench report field '{field}' length must be 1..={max_len}.")
        return
    reason = contains_local_path_or_pii(val)
    if reason is not None:
        errors.append(f"bench report field '{field}' rejected because it contains a {reason}.")


def _validate_tps(val: Any, field: str, max_val: float, errors: list[str]) -> float | None:
    if not _is_num(val):
        errors.append(f"bench report field '{field}' must be a finite number.")
        return None
    fval = float(val)
    if fval <= 0.0 or fval > max_val:
        errors.append(f"bench report field '{field}' must be in (0, {max_val}], got {fval}.")
        return None
    return fval


def _validate_opt_int_range(
    obj: dict[str, Any], key: str, min_val: int, max_val: int, errors: list[str]
) -> int | None:
    val = obj.get(key)
    if val is None:
        return None
    if not _is_int(val):
        errors.append(f"winningConfig.{key} must be an integer or null.")
        return None
    if val < min_val or val > max_val:
        errors.append(f"winningConfig.{key} must be within {min_val}..={max_val}, got {val}.")
        return None
    return val


def _no_duplicate_keys_hook(pairs: list[tuple[str, Any]]) -> dict[str, Any]:
    result: dict[str, Any] = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"Duplicate JSON key '{key}'.")
        result[key] = value
    return result


def _reject_constant(token: str) -> Any:
    raise ValueError(f"Invalid non-finite JSON number '{token}'.")


def parse_json_strict(raw: str) -> tuple[dict[str, Any] | None, list[str]]:
    errors: list[str] = []
    if not raw or not raw.strip():
        return None, ["bench report JSON must not be empty."]
    raw_bytes = raw.encode("utf-8")
    if len(raw_bytes) > MAX_BENCH_REPORT_BYTES:
        return None, [
            f"bench report exceeds maximum allowed size of {MAX_BENCH_REPORT_BYTES} bytes "
            f"(got {len(raw_bytes)} bytes)."
        ]
    try:
        parsed = json.loads(
            raw,
            object_pairs_hook=_no_duplicate_keys_hook,
            parse_constant=_reject_constant,
        )
    except (ValueError, json.JSONDecodeError) as exc:
        return None, [f"Invalid JSON: {exc}"]
    if not isinstance(parsed, dict):
        return None, ["bench report must be a JSON object."]
    return parsed, errors


def extract_json_from_issue_body(body: str) -> str | None:
    if not body:
        return None
    match = FENCED_JSON_RE.search(body)
    if match:
        candidate = match.group(1).strip()
        if candidate:
            return candidate
    for match in FENCED_ANY_RE.finditer(body):
        candidate = match.group(1).strip()
        if candidate.startswith("{"):
            return candidate
    brace_idx = body.find("{")
    if brace_idx < 0:
        return None
    decoder = json.JSONDecoder()
    try:
        _, end_idx = decoder.raw_decode(body[brace_idx:])
        return body[brace_idx : brace_idx + end_idx].strip()
    except json.JSONDecodeError:
        return body[brace_idx:].strip()


def sanitize_md(value: Any, max_len: int = 120) -> str:
    """Escapes untrusted text for safe interpolation in Markdown tables/comments."""
    if value is None:
        return "—"
    text = str(value)
    cleaned_chars: list[str] = []
    for ch in text:
        code = ord(ch)
        if (
            code <= 0x1F
            or 0x7F <= code <= 0x9F
            or code in BIDI_CODEPOINTS
            or 0x202A <= code <= 0x202E
            or 0x2066 <= code <= 0x2069
        ):
            cleaned_chars.append(" ")
        else:
            cleaned_chars.append(ch)
    cleaned = " ".join("".join(cleaned_chars).split())
    if len(cleaned) > max_len:
        cleaned = cleaned[: max_len - 1] + "…"
    for src, dst in (
        ("\\", "\\\\"),
        ("|", "\\|"),
        ("`", "\\`"),
        ("<", "&lt;"),
        (">", "&gt;"),
        ("[", "\\["),
        ("]", "\\]"),
    ):
        cleaned = cleaned.replace(src, dst)
    return cleaned if cleaned else "—"


def _fmt_num(val: Any, suffix: str = "") -> str:
    if not _is_num(val):
        return "—"
    return f"{float(val):.2f}{suffix}"


def _fmt_delta(val: Any) -> str:
    if not _is_num(val):
        return "—"
    fval = float(val)
    sign = "+" if fval > 0 else ""
    return f"{sign}{fval:.2f}%"


def build_result(
    valid: bool,
    errors: list[str],
    data: dict[str, Any] | None,
) -> dict[str, Any]:
    labels_add: list[str] = []
    labels_remove: list[str] = []

    if valid and data is not None:
        labels_add.append("bench-valid")
        labels_remove.append("bench-invalid")

        power_state = data.get("hardware", {}).get("powerState")
        if power_state == "battery":
            labels_add.append("bench-battery")
        else:
            labels_remove.append("bench-battery")

        throttled = data.get("workload", {}).get("throttlingDetected")
        if throttled is True:
            labels_add.append("bench-throttled")
        else:
            labels_remove.append("bench-throttled")

        hw = data["hardware"]
        prof = hw["profile"]
        model = data["model"]
        engine = data["engine"]
        workload = data["workload"]
        results = data["results"]
        cfg = data["winningConfig"]

        gpu_text = hw.get("gpuName") or prof.get("gpuMemoryType")
        if hw.get("gpuBackend"):
            gpu_text = f"{gpu_text} ({hw['gpuBackend']})"
        ram_text = f"{float(prof['ramGb']):.1f} GiB"
        if prof.get("ramType"):
            ram_text += f" {str(prof['ramType']).upper()}"
        if hw.get("ramSpeedMts"):
            ram_text += f"-{hw['ramSpeedMts']}"
        if hw.get("ramChannels"):
            ram_text += f" ({hw['ramChannels']}ch)"

        cfg_parts: list[str] = []
        for k, flag in (
            ("threads", "-t"),
            ("gpuLayers", "-ngl"),
            ("ctxSize", "-c"),
            ("batchSize", "-b"),
            ("ubatchSize", "-ub"),
            ("flashAttn", "-fa"),
            ("cacheTypeK", "-ctk"),
            ("cacheTypeV", "-ctv"),
            ("nCpuMoe", "-ncmoe"),
        ):
            v = cfg.get(k)
            if v is not None:
                cfg_parts.append(f"{flag} {v}")
        for k, flag in (
            ("noMmap", "--no-mmap"),
            ("mlock", "--mlock"),
            ("noOpOffload", "--no-op-offload"),
            ("cpuMoe", "--cpu-moe"),
        ):
            if cfg.get(k) is True:
                cfg_parts.append(flag)
        cfg_summary = " ".join(cfg_parts) if cfg_parts else "defaults"

        notices: list[str] = []
        if power_state == "battery":
            notices.append("- Run recorded on **battery power** (`bench-battery`).")
        if throttled is True:
            notices.append("- Thermal/power **throttling detected** (`bench-throttled`).")
        notices_block = ("\n" + "\n".join(notices) + "\n") if notices else ""

        comment_lines = [
            COMMENT_MARKER,
            "### Benchmark report valid (`speedia.bench_report.v1`)",
            "",
            "| Field | Value |",
            "| --- | --- |",
            f"| Model | {sanitize_md(model['name'])} ({sanitize_md(model['quantization'])}, {sanitize_md(model['architecture'])}) |",
            f"| CPU | {sanitize_md(prof.get('cpuModel') or prof.get('cpuVendor') or 'unknown')} ({sanitize_md(prof.get('cpuCores'))} cores, {sanitize_md(hw['cpuArch'])}) |",
            f"| GPU | {sanitize_md(gpu_text)} |",
            f"| RAM | {sanitize_md(ram_text)} |",
            f"| Engine | {sanitize_md(engine['kind'])} {sanitize_md(engine['version'])} ({sanitize_md(', '.join(engine['backends']))}) |",
            f"| OS / Power | {sanitize_md(hw['osFamily'])} / {sanitize_md(power_state)} |",
            f"| Workload | {sanitize_md(workload['goal'])} (`{sanitize_md(workload['workloadSignature'])}`) |",
            f"| Generation (`tg`) | **{sanitize_md(_fmt_num(results['chosenTgTps'], ' tok/s'))}** (defaults: {sanitize_md(_fmt_num(results.get('defaultsTgTps'), ' tok/s'))}, Δ {sanitize_md(_fmt_delta(results.get('tgDeltaVsDefaultsPercent')))}) |",
            f"| Prompt (`pp`) | **{sanitize_md(_fmt_num(results['chosenPpTps'], ' tok/s'))}** (defaults: {sanitize_md(_fmt_num(results.get('defaultsPpTps'), ' tok/s'))}, Δ {sanitize_md(_fmt_delta(results.get('ppDeltaVsDefaultsPercent')))}) |",
            f"| Winning config | `{sanitize_md(cfg_summary, 200)}` |",
            f"| SpeedIA / Date | {sanitize_md(data['speediaVersion'])} / {sanitize_md(data['createdAtUtc'])} |",
        ]
        if notices_block:
            comment_lines.append(notices_block.rstrip())
        comment_lines.extend(
            [
                "",
                "Thank you for contributing an anonymous benchmark report! If you edit this issue, this summary updates automatically.",
            ]
        )
        comment_markdown = "\n".join(comment_lines)
    else:
        labels_add.append("bench-invalid")
        labels_remove.extend(["bench-valid", "bench-battery", "bench-throttled"])
        bullet_errors = "\n".join(f"- {sanitize_md(err, 240)}" for err in errors[:20])
        if len(errors) > 20:
            bullet_errors += f"\n- ... and {len(errors) - 20} more error(s)."
        comment_markdown = "\n".join(
            [
                COMMENT_MARKER,
                "### Benchmark report invalid (`speedia.bench_report.v1`)",
                "",
                "Please fix the following issue(s) by editing this issue with an unmodified JSON exported from SpeedIA Desktop:",
                "",
                bullet_errors,
                "",
                "When you save your edit, this validation check will re-run automatically.",
            ]
        )

    return {
        "valid": valid,
        "errors": errors,
        "labels_add": labels_add,
        "labels_remove": labels_remove,
        "comment_markdown": comment_markdown,
    }


def validate_bench_report_json(
    raw: str,
    today_utc: datetime.date | None = None,
) -> dict[str, Any]:
    data, parse_errors = parse_json_strict(raw)
    if parse_errors or data is None:
        return build_result(False, parse_errors, None)

    errors: list[str] = []
    _check_keys(data, "bench report", TOP_REQUIRED_KEYS, set(), errors)

    # Top-level metadata
    schema = data.get("schema")
    if schema != BENCH_REPORT_SCHEMA_ID:
        errors.append(
            f"Invalid schema: expected '{BENCH_REPORT_SCHEMA_ID}', got '{schema}'."
        )

    schema_version = data.get("schemaVersion")
    if not _is_int(schema_version) or schema_version != BENCH_REPORT_SCHEMA_VERSION:
        errors.append(
            f"bench report schemaVersion must be {BENCH_REPORT_SCHEMA_VERSION}, got {schema_version!r}."
        )

    speedia_version = data.get("speediaVersion")
    if (
        not isinstance(speedia_version, str)
        or not (1 <= len(speedia_version) <= MAX_SPEEDIA_VERSION_LEN)
        or not SPEEDIA_VERSION_RE.match(speedia_version)
    ):
        errors.append(f"bench report speediaVersion '{speedia_version}' is invalid.")

    created_at = data.get("createdAtUtc")
    if not isinstance(created_at, str):
        errors.append("bench report createdAtUtc must be a YYYY-MM-DD string.")
    else:
        m = DATE_RE.match(created_at)
        if not m:
            errors.append(
                f"bench report createdAtUtc '{created_at}' must be a valid YYYY-MM-DD UTC date."
            )
        else:
            year, month, day = int(m.group(1)), int(m.group(2)), int(m.group(3))
            if not (2020 <= year <= 2100):
                errors.append(f"bench report createdAtUtc year must be in 2020..=2100, got {year}.")
            else:
                try:
                    parsed_date = datetime.date(year, month, day)
                except ValueError:
                    errors.append(
                        f"bench report createdAtUtc '{created_at}' is not a valid calendar date."
                    )
                else:
                    ref_today = (
                        today_utc
                        if today_utc is not None
                        else datetime.datetime.now(datetime.timezone.utc).date()
                    )
                    max_allowed = ref_today + datetime.timedelta(days=1)
                    if parsed_date > max_allowed:
                        errors.append(
                            f"bench report createdAtUtc '{created_at}' is in the future "
                            f"(max allowed UTC date: {max_allowed.isoformat()})."
                        )

    # Hardware
    hw = data.get("hardware")
    if _check_keys(hw, "hardware", HARDWARE_REQUIRED_KEYS, HARDWARE_OPTIONAL_KEYS, errors):
        prof = hw.get("profile")
        if _check_keys(
            prof, "hardware.profile", HW_PROFILE_REQUIRED_KEYS, HW_PROFILE_OPTIONAL_KEYS, errors
        ):
            if prof.get("schema") != HW_PROFILE_SCHEMA_ID:
                errors.append(f"hw profile schema must be '{HW_PROFILE_SCHEMA_ID}'.")
            if not _is_int(prof.get("schemaVersion")) or prof.get("schemaVersion") != HW_PROFILE_SCHEMA_VERSION:
                errors.append(f"hw profile schemaVersion must be {HW_PROFILE_SCHEMA_VERSION}.")

            ram_gb = prof.get("ramGb")
            if not _is_num(ram_gb) or not (1.0 <= float(ram_gb) <= 1024.0):
                errors.append("hw profile ramGb must be between 1 and 1024.")

            if prof.get("ramType") is not None and prof.get("ramType") not in VALID_RAM_TYPES:
                errors.append(f"hw profile ramType '{prof.get('ramType')}' is invalid.")

            gpu_mem_type = prof.get("gpuMemoryType")
            if gpu_mem_type not in VALID_GPU_MEMORY_TYPES:
                errors.append(f"hw profile gpuMemoryType '{gpu_mem_type}' is invalid.")

            vram_gb = prof.get("vramGb")
            if vram_gb is not None:
                if not _is_num(vram_gb) or not (0.0 <= float(vram_gb) <= 512.0):
                    errors.append("hw profile vramGb must be between 0 and 512.")
            if gpu_mem_type == "dedicated":
                if not _is_num(vram_gb) or float(vram_gb) <= 0.0:
                    errors.append(
                        "hw profile vramGb must be > 0 when gpuMemoryType is 'dedicated'."
                    )

            if prof.get("cpuVendor") is not None and prof.get("cpuVendor") not in VALID_CPU_VENDORS:
                errors.append(f"hw profile cpuVendor '{prof.get('cpuVendor')}' is invalid.")

            cpu_cores = prof.get("cpuCores")
            if cpu_cores is not None:
                if not _is_int(cpu_cores) or not (1 <= cpu_cores <= 512):
                    errors.append("hw profile cpuCores must be between 1 and 512.")

            if prof.get("cpuModel") is not None:
                _validate_safe_text(
                    prof.get("cpuModel"), "hardware.profile.cpuModel", MAX_CPU_MODEL_LEN, errors
                )

        if hw.get("osFamily") not in VALID_OS_FAMILIES:
            errors.append(
                f"bench report hardware.osFamily '{hw.get('osFamily')}' must be one of windows|linux|macos|other."
            )
        cpu_arch = hw.get("cpuArch")
        if (
            not isinstance(cpu_arch, str)
            or not (1 <= len(cpu_arch) <= MAX_CPU_ARCH_LEN)
            or not CPU_ARCH_RE.match(cpu_arch)
        ):
            errors.append(f"bench report hardware.cpuArch '{cpu_arch}' is invalid.")

        ram_speed = hw.get("ramSpeedMts")
        if ram_speed is not None and (
            not _is_int(ram_speed) or not (MIN_RAM_SPEED_MTS <= ram_speed <= MAX_RAM_SPEED_MTS)
        ):
            errors.append(
                f"bench report hardware.ramSpeedMts must be in {MIN_RAM_SPEED_MTS}..={MAX_RAM_SPEED_MTS}."
            )
        ram_channels = hw.get("ramChannels")
        if ram_channels is not None and (
            not _is_int(ram_channels) or not (MIN_RAM_CHANNELS <= ram_channels <= MAX_RAM_CHANNELS)
        ):
            errors.append(
                f"bench report hardware.ramChannels must be in {MIN_RAM_CHANNELS}..={MAX_RAM_CHANNELS}."
            )
        if hw.get("gpuName") is not None:
            _validate_safe_text(hw.get("gpuName"), "hardware.gpuName", MAX_GPU_NAME_LEN, errors)
        gpu_backend = hw.get("gpuBackend")
        if gpu_backend is not None and (
            not isinstance(gpu_backend, str)
            or not (1 <= len(gpu_backend) <= MAX_BACKEND_NAME_LEN)
            or not BACKEND_RE.match(gpu_backend)
        ):
            errors.append(f"bench report hardware.gpuBackend '{gpu_backend}' is invalid.")
        if hw.get("powerState") not in VALID_POWER_STATES:
            errors.append(f"bench report hardware.powerState '{hw.get('powerState')}' is invalid.")
        hw_hash = hw.get("hardwareHash")
        if not isinstance(hw_hash, str) or not HEX64_RE.match(hw_hash):
            errors.append(
                "bench report hardware.hardwareHash must be 64 lowercase hex characters."
            )

    # Model
    model = data.get("model")
    if _check_keys(model, "model", MODEL_REQUIRED_KEYS, MODEL_OPTIONAL_KEYS, errors):
        model_hash = model.get("modelFastHash")
        if not isinstance(model_hash, str) or not HEX64_RE.match(model_hash):
            errors.append("bench report model.modelFastHash must be 64 lowercase hex characters.")
        _validate_safe_text(model.get("name"), "model.name", MAX_MODEL_NAME_LEN, errors)
        _validate_safe_text(model.get("architecture"), "model.architecture", MAX_ARCH_LEN, errors)
        if model.get("sizeLabel") is not None:
            _validate_safe_text(
                model.get("sizeLabel"), "model.sizeLabel", MAX_SIZE_LABEL_LEN, errors
            )
        _validate_safe_text(
            model.get("quantization"), "model.quantization", MAX_QUANTIZATION_LEN, errors
        )
        file_size = model.get("fileSizeBytes")
        if not _is_int(file_size) or not (1 <= file_size <= MAX_MODEL_FILE_SIZE_BYTES):
            errors.append(
                f"bench report model.fileSizeBytes must be in 1..={MAX_MODEL_FILE_SIZE_BYTES}."
            )
        is_moe = model.get("isMoe")
        if not isinstance(is_moe, bool):
            errors.append("bench report model.isMoe must be a boolean.")
        expert_count = model.get("expertCount")
        if expert_count is not None:
            if not _is_int(expert_count) or not (1 <= expert_count <= MAX_EXPERT_COUNT):
                errors.append(f"bench report model.expertCount must be in 1..={MAX_EXPERT_COUNT}.")
            elif isinstance(is_moe, bool):
                if is_moe and expert_count <= 1:
                    errors.append(
                        "bench report model.expertCount must be > 1 when isMoe is true."
                    )
                if not is_moe and expert_count > 1:
                    errors.append(
                        "bench report model.expertCount must be <= 1 when isMoe is false."
                    )
        expert_used = model.get("expertUsedCount")
        if expert_used is not None:
            if not _is_int(expert_used) or not (1 <= expert_used <= MAX_EXPERT_COUNT):
                errors.append(
                    f"bench report model.expertUsedCount must be in 1..={MAX_EXPERT_COUNT}."
                )
            elif _is_int(expert_count) and expert_used > expert_count:
                errors.append(
                    "bench report model.expertUsedCount must not exceed expertCount."
                )

    # Engine
    engine = data.get("engine")
    if _check_keys(engine, "engine", ENGINE_REQUIRED_KEYS, set(), errors):
        if engine.get("kind") != "llama_cpp":
            errors.append(f"bench report engine.kind must be 'llama_cpp', got {engine.get('kind')!r}.")
        _validate_safe_text(
            engine.get("version"), "engine.version", MAX_ENGINE_VERSION_LEN, errors
        )
        backends = engine.get("backends")
        if not isinstance(backends, list):
            errors.append("bench report engine.backends must be an array.")
        elif len(backends) > MAX_BACKENDS:
            errors.append(f"bench report engine.backends must contain at most {MAX_BACKENDS} items.")
        else:
            for item in backends:
                if (
                    not isinstance(item, str)
                    or not (1 <= len(item) <= MAX_BACKEND_NAME_LEN)
                    or not BACKEND_RE.match(item)
                ):
                    errors.append(
                        f"bench report engine.backends contains invalid value '{item}'."
                    )

    # Workload
    workload = data.get("workload")
    if _check_keys(workload, "workload", WORKLOAD_REQUIRED_KEYS, set(), errors):
        if workload.get("goal") not in VALID_GOALS:
            errors.append(f"bench report workload.goal '{workload.get('goal')}' is invalid.")
        sig = workload.get("workloadSignature")
        sig_match = WORKLOAD_SIG_RE.match(sig) if isinstance(sig, str) else None
        if not sig_match:
            errors.append(
                f"bench report workload.workloadSignature '{sig}' must match p<N>_g<N>_r<N>."
            )
        else:
            wp, wg, wr = (int(sig_match.group(1)), int(sig_match.group(2)), int(sig_match.group(3)))
            if not (1 <= wp <= MAX_WORKLOAD_TOKENS and 1 <= wg <= MAX_WORKLOAD_TOKENS and 1 <= wr <= MAX_WORKLOAD_REPS):
                errors.append(f"bench report workload.workloadSignature '{sig}' is out of range.")
        for bkey in ("allowKvQualityLoss", "extendedThermalTest", "throttlingDetected"):
            if not isinstance(workload.get(bkey), bool):
                errors.append(f"bench report workload.{bkey} must be a boolean.")
        completed = workload.get("completed")
        if completed is not True:
            errors.append(
                "bench report workload.completed must be true; finish the partial run with "
                "`speedia-cli bench <model.gguf> --resume` and re-export."
            )

    # Results
    results = data.get("results")
    if _check_keys(results, "results", RESULTS_REQUIRED_KEYS, RESULTS_OPTIONAL_KEYS, errors):
        def_pp_raw = results.get("defaultsPpTps")
        def_tg_raw = results.get("defaultsTgTps")
        if (def_pp_raw is None) != (def_tg_raw is None):
            errors.append(
                "bench report defaultsPpTps and defaultsTgTps must both be present or both omitted."
            )
        def_pp = (
            _validate_tps(def_pp_raw, "results.defaultsPpTps", MAX_PP_TPS, errors)
            if def_pp_raw is not None
            else None
        )
        def_tg = (
            _validate_tps(def_tg_raw, "results.defaultsTgTps", MAX_TG_TPS, errors)
            if def_tg_raw is not None
            else None
        )
        _validate_tps(results.get("heuristicPpTps"), "results.heuristicPpTps", MAX_PP_TPS, errors)
        _validate_tps(results.get("heuristicTgTps"), "results.heuristicTgTps", MAX_TG_TPS, errors)
        chosen_pp = _validate_tps(
            results.get("chosenPpTps"), "results.chosenPpTps", MAX_PP_TPS, errors
        )
        chosen_tg = _validate_tps(
            results.get("chosenTgTps"), "results.chosenTgTps", MAX_TG_TPS, errors
        )

        def_best = results.get("defaultsWereAlreadyBest")
        heur_best = results.get("heuristicWasAlreadyBest")
        if not isinstance(def_best, bool):
            errors.append("bench report results.defaultsWereAlreadyBest must be a boolean.")
        if not isinstance(heur_best, bool):
            errors.append("bench report results.heuristicWasAlreadyBest must be a boolean.")
        if def_best is True and heur_best is True:
            errors.append(
                "defaultsWereAlreadyBest and heuristicWasAlreadyBest cannot both be true."
            )
        if def_tg_raw is None and def_best is True:
            errors.append(
                "defaultsWereAlreadyBest cannot be true when defaults measurements are absent."
            )

        tg_delta = results.get("tgDeltaVsDefaultsPercent")
        if def_tg_raw is not None and tg_delta is None:
            errors.append(
                "results.tgDeltaVsDefaultsPercent is required when defaultsTgTps is present."
            )
        elif def_tg_raw is None and tg_delta is not None:
            errors.append(
                "results.tgDeltaVsDefaultsPercent must be omitted when defaultsTgTps is absent."
            )
        elif tg_delta is not None:
            if not _is_num(tg_delta):
                errors.append("results.tgDeltaVsDefaultsPercent must be finite.")
            elif def_tg is not None and chosen_tg is not None:
                expected_tg = ((chosen_tg - def_tg) / def_tg) * 100.0
                if abs(expected_tg - float(tg_delta)) > DELTA_COHERENCE_TOLERANCE_PP:
                    errors.append(
                        f"results.tgDeltaVsDefaultsPercent ({float(tg_delta):.2f}) does not match "
                        f"expected {expected_tg:.2f} (±{DELTA_COHERENCE_TOLERANCE_PP})."
                    )

        pp_delta = results.get("ppDeltaVsDefaultsPercent")
        if def_pp_raw is not None and pp_delta is None:
            errors.append(
                "results.ppDeltaVsDefaultsPercent is required when defaultsPpTps is present."
            )
        elif def_pp_raw is None and pp_delta is not None:
            errors.append(
                "results.ppDeltaVsDefaultsPercent must be omitted when defaultsPpTps is absent."
            )
        elif pp_delta is not None:
            if not _is_num(pp_delta):
                errors.append("results.ppDeltaVsDefaultsPercent must be finite.")
            elif def_pp is not None and chosen_pp is not None:
                expected_pp = ((chosen_pp - def_pp) / def_pp) * 100.0
                if abs(expected_pp - float(pp_delta)) > DELTA_COHERENCE_TOLERANCE_PP:
                    errors.append(
                        f"results.ppDeltaVsDefaultsPercent ({float(pp_delta):.2f}) does not match "
                        f"expected {expected_pp:.2f} (±{DELTA_COHERENCE_TOLERANCE_PP})."
                    )

    # Winning config (strict closed object)
    cfg = data.get("winningConfig")
    if _check_keys(cfg, "winningConfig", WINNING_CONFIG_KEYS, set(), errors):
        _validate_opt_int_range(cfg, "threads", 1, 256, errors)
        _validate_opt_int_range(cfg, "gpuLayers", 0, 999, errors)
        _validate_opt_int_range(cfg, "ctxSize", 128, 1_048_576, errors)
        batch = _validate_opt_int_range(cfg, "batchSize", 1, 16384, errors)
        ubatch = _validate_opt_int_range(cfg, "ubatchSize", 1, 8192, errors)
        _validate_opt_int_range(cfg, "nCpuMoe", 0, 256, errors)
        if batch is not None and ubatch is not None and ubatch > batch:
            errors.append(
                f"winningConfig.ubatchSize ({ubatch}) must not exceed batchSize ({batch})."
            )
        if cfg.get("flashAttn") is not None and cfg.get("flashAttn") not in VALID_FLASH_ATTN:
            errors.append(f"winningConfig.flashAttn '{cfg.get('flashAttn')}' is invalid.")
        if cfg.get("cacheTypeK") is not None and cfg.get("cacheTypeK") not in VALID_KV_TYPES:
            errors.append(f"winningConfig.cacheTypeK '{cfg.get('cacheTypeK')}' is invalid.")
        if cfg.get("cacheTypeV") is not None and cfg.get("cacheTypeV") not in VALID_KV_TYPES:
            errors.append(f"winningConfig.cacheTypeV '{cfg.get('cacheTypeV')}' is invalid.")
        for bkey in ("noMmap", "mlock", "noOpOffload", "cpuMoe"):
            if not isinstance(cfg.get(bkey), bool):
                errors.append(f"winningConfig.{bkey} must be a boolean.")

    return build_result(len(errors) == 0, errors, data)


def _github_request(
    method: str,
    url: str,
    token: str,
    payload: dict[str, Any] | list[str] | None = None,
    accept_statuses: tuple[int, ...] = (),
) -> tuple[int, Any]:
    headers = {
        "Accept": "application/vnd.github+json",
        "Authorization": f"Bearer {token}",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "speedia-bench-validator",
    }
    body_bytes = None
    if payload is not None:
        body_bytes = json.dumps(payload).encode("utf-8")
        headers["Content-Type"] = "application/json"

    req = urllib.request.Request(url, data=body_bytes, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=20) as resp:
            raw = resp.read().decode("utf-8")
            return resp.status, (json.loads(raw) if raw.strip() else None)
    except urllib.error.HTTPError as exc:
        if exc.code in accept_statuses:
            return exc.code, None
        detail = exc.read().decode("utf-8", errors="replace")[:300]
        raise RuntimeError(f"GitHub API {method} failed with HTTP {exc.code}: {detail}") from exc


def apply_github_result(result_path: str) -> None:
    token = os.environ.get("GH_TOKEN", "").strip()
    repo = os.environ.get("GITHUB_REPOSITORY", "").strip()
    api_url = os.environ.get("GITHUB_API_URL", "https://api.github.com").strip().rstrip("/")
    issue_number_raw = os.environ.get("ISSUE_NUMBER", "").strip()

    if not token:
        raise RuntimeError("Missing GH_TOKEN environment variable.")
    if not REPO_RE.match(repo):
        raise RuntimeError(f"Invalid GITHUB_REPOSITORY value: {repo!r}")
    if not api_url.startswith("https://"):
        raise RuntimeError("GITHUB_API_URL must use https://.")
    if not issue_number_raw.isdigit() or int(issue_number_raw) <= 0:
        raise RuntimeError(f"Invalid ISSUE_NUMBER value: {issue_number_raw!r}")
    issue_number = int(issue_number_raw)

    with open(result_path, "r", encoding="utf-8") as fh:
        result = json.load(fh)

    labels_add: list[str] = list(result.get("labels_add", []))
    labels_remove: list[str] = list(result.get("labels_remove", []))
    comment_body: str = str(result.get("comment_markdown", ""))
    if not comment_body.startswith(COMMENT_MARKER):
        raise RuntimeError("Result comment_markdown missing validator marker.")

    base = f"{api_url}/repos/{repo}"

    # Ensure managed labels exist (ignore HTTP 422 when already present).
    for label in labels_add:
        color = LABEL_COLORS.get(label, "ededed")
        _github_request(
            "POST",
            f"{base}/labels",
            token,
            payload={"name": label, "color": color},
            accept_statuses=(422,),
        )

    # Remove stale/opposite labels (ignore HTTP 404 if not currently applied).
    for label in labels_remove:
        encoded = urllib.parse.quote(label, safe="")
        _github_request(
            "DELETE",
            f"{base}/issues/{issue_number}/labels/{encoded}",
            token,
            accept_statuses=(404,),
        )

    # Add resulting labels.
    if labels_add:
        _github_request(
            "POST",
            f"{base}/issues/{issue_number}/labels",
            token,
            payload={"labels": labels_add},
        )

    # Find existing sticky validator comment (paginate up to 5 pages / 500 comments).
    existing_comment_id: int | None = None
    for page in range(1, 6):
        _, comments = _github_request(
            "GET",
            f"{base}/issues/{issue_number}/comments?per_page=100&page={page}",
            token,
        )
        if not isinstance(comments, list) or not comments:
            break
        for item in comments:
            if isinstance(item, dict) and str(item.get("body", "")).startswith(COMMENT_MARKER):
                cid = item.get("id")
                if isinstance(cid, int):
                    existing_comment_id = cid
                    break
        if existing_comment_id is not None or len(comments) < 100:
            break

    if existing_comment_id is not None:
        _github_request(
            "PATCH",
            f"{base}/issues/comments/{existing_comment_id}",
            token,
            payload={"body": comment_body},
        )
    else:
        _github_request(
            "POST",
            f"{base}/issues/{issue_number}/comments",
            token,
            payload={"body": comment_body},
        )


def _write_json_output(path: str, result: dict[str, Any]) -> None:
    with open(path, "w", encoding="utf-8") as fh:
        json.dump(result, fh, indent=2, ensure_ascii=False)
        fh.write("\n")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Validate SpeedIA community benchmark reports (speedia.bench_report.v1)."
    )
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--file", help="Path to a local speedia.bench_report.v1 JSON file.")
    mode.add_argument(
        "--issue-body-env",
        help="Environment variable containing the raw GitHub Issue Markdown body.",
    )
    mode.add_argument(
        "--apply-github-result",
        help="Path to a validator JSON result to apply labels and sticky comment via GitHub API.",
    )
    parser.add_argument(
        "--json-output",
        help="Optional path to write structured validation result JSON.",
    )
    args = parser.parse_args(argv)

    if args.apply_github_result:
        try:
            apply_github_result(args.apply_github_result)
        except Exception as exc:
            print(f"ERROR: {exc}", file=sys.stderr)
            return 1
        print("Applied labels and validator comment to GitHub Issue.")
        return 0

    if args.file:
        try:
            with open(args.file, "rb") as fh:
                raw_bytes = fh.read(MAX_BENCH_REPORT_BYTES + 1)
        except OSError as exc:
            result = build_result(False, [f"Could not read file: {exc}"], None)
        else:
            if len(raw_bytes) > MAX_BENCH_REPORT_BYTES:
                result = build_result(
                    False,
                    [f"bench report exceeds maximum allowed size of {MAX_BENCH_REPORT_BYTES} bytes."],
                    None,
                )
            else:
                try:
                    raw_text = raw_bytes.decode("utf-8")
                except UnicodeDecodeError as exc:
                    result = build_result(False, [f"Invalid UTF-8 encoding: {exc}"], None)
                else:
                    result = validate_bench_report_json(raw_text)

        if args.json_output:
            _write_json_output(args.json_output, result)
        print(result["comment_markdown"])
        if not result["valid"]:
            for err in result["errors"]:
                print(f"ERROR: {err}", file=sys.stderr)
            return 1
        return 0

    # --issue-body-env mode (always exits 0 once result JSON is written so CI can post feedback)
    env_name = args.issue_body_env
    issue_body = os.environ.get(env_name, "")
    extracted = extract_json_from_issue_body(issue_body)
    if extracted is None:
        result = build_result(
            False,
            [
                "No JSON object found in the issue body. Please paste the unmodified "
                "`speedia.bench_report.v1` JSON exported from SpeedIA Desktop."
            ],
            None,
        )
    else:
        result = validate_bench_report_json(extracted)

    if args.json_output:
        _write_json_output(args.json_output, result)
    else:
        print(json.dumps(result, indent=2, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
