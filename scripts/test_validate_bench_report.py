#!/usr/bin/env python3
"""Unit tests for `scripts/validate_bench_report.py` (stdlib unittest only)."""

from __future__ import annotations

import datetime
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS_DIR = Path(__file__).resolve().parent
if str(SCRIPTS_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPTS_DIR))

import validate_bench_report as vbr  # noqa: E402


FIXED_TODAY = datetime.date(2027, 1, 2)


def make_valid_report() -> dict:
    return {
        "schema": "speedia.bench_report.v1",
        "schemaVersion": 1,
        "speediaVersion": "0.2.3",
        "createdAtUtc": "2027-01-02",
        "hardware": {
            "profile": {
                "schema": "speedia-hw-profile",
                "schemaVersion": 1,
                "ramGb": 30.0,
                "ramType": "ddr4",
                "gpuMemoryType": "uma",
                "cpuVendor": "amd",
                "cpuCores": 6,
                "cpuModel": "AMD Ryzen 5 7530U",
            },
            "osFamily": "windows",
            "cpuArch": "x86_64",
            "ramSpeedMts": 3200,
            "ramChannels": 2,
            "gpuName": "AMD Radeon Graphics",
            "gpuBackend": "vulkan",
            "powerState": "ac",
            "hardwareHash": "a1b2c3d4e5f60718293a4b5c6d7e8f90a1b2c3d4e5f60718293a4b5c6d7e8f90",
        },
        "model": {
            "modelFastHash": "9f8e7d6c5b4a392817162534435261709f8e7d6c5b4a39281716253443526170",
            "name": "gpt-oss-20b",
            "architecture": "gptoss",
            "sizeLabel": "20B",
            "quantization": "MXFP4_MOE",
            "fileSizeBytes": 12109566496,
            "isMoe": True,
            "expertCount": 32,
            "expertUsedCount": 4,
        },
        "engine": {
            "kind": "llama_cpp",
            "version": "b13091",
            "backends": ["vulkan"],
        },
        "workload": {
            "goal": "fast",
            "workloadSignature": "p512_g128_r3",
            "allowKvQualityLoss": False,
            "extendedThermalTest": False,
            "completed": True,
            "throttlingDetected": False,
        },
        "results": {
            "defaultsPpTps": 81.2,
            "defaultsTgTps": 11.2,
            "heuristicPpTps": 79.1,
            "heuristicTgTps": 13.4,
            "chosenPpTps": 79.3,
            "chosenTgTps": 13.52,
            "tgDeltaVsDefaultsPercent": 20.71,
            "ppDeltaVsDefaultsPercent": -2.34,
            "defaultsWereAlreadyBest": False,
            "heuristicWasAlreadyBest": False,
        },
        "winningConfig": {
            "threads": 6,
            "gpuLayers": 0,
            "ctxSize": 8192,
            "batchSize": 512,
            "ubatchSize": 512,
            "flashAttn": "on",
            "cacheTypeK": "f16",
            "cacheTypeV": "f16",
            "noMmap": False,
            "mlock": False,
            "noOpOffload": False,
            "cpuMoe": False,
            "nCpuMoe": None,
        },
    }


def validate(report: dict) -> dict:
    return vbr.validate_bench_report_json(json.dumps(report), today_utc=FIXED_TODAY)


class ValidateBenchReportTests(unittest.TestCase):
    def test_valid_ac_report(self) -> None:
        res = validate(make_valid_report())
        self.assertTrue(res["valid"], res["errors"])
        self.assertEqual(res["errors"], [])
        self.assertEqual(res["labels_add"], ["bench-valid"])
        self.assertIn("bench-invalid", res["labels_remove"])
        self.assertIn("bench-battery", res["labels_remove"])
        self.assertIn("bench-throttled", res["labels_remove"])
        self.assertTrue(res["comment_markdown"].startswith(vbr.COMMENT_MARKER))
        self.assertIn("gpt-oss-20b", res["comment_markdown"])
        self.assertIn("+20.71%", res["comment_markdown"])

    def test_valid_battery_and_throttled_labels(self) -> None:
        report = make_valid_report()
        report["hardware"]["powerState"] = "battery"
        report["workload"]["throttlingDetected"] = True
        res = validate(report)
        self.assertTrue(res["valid"], res["errors"])
        self.assertEqual(
            res["labels_add"],
            ["bench-valid", "bench-battery", "bench-throttled"],
        )
        self.assertIn("bench-battery", res["comment_markdown"])
        self.assertIn("bench-throttled", res["comment_markdown"])

    def test_extracts_json_from_real_issue_form_markdown(self) -> None:
        raw_json = json.dumps(make_valid_report(), indent=2)
        issue_body = (
            "### JSON del reporte (speedia.bench_report.v1)\n\n"
            "```json\n"
            f"{raw_json}\n"
            "```\n\n"
            "### Optional technical notes\n\n"
            "Plugged into AC, room 22C.\n\n"
            "### Confirmations\n\n"
            "- [X] El JSON proviene de una medición real.\n"
        )
        extracted = vbr.extract_json_from_issue_body(issue_body)
        self.assertIsNotNone(extracted)
        res = vbr.validate_bench_report_json(extracted or "", today_utc=FIXED_TODAY)
        self.assertTrue(res["valid"], res["errors"])

    def test_rejects_incomplete_report_with_resume_guidance(self) -> None:
        report = make_valid_report()
        report["workload"]["completed"] = False
        res = validate(report)
        self.assertFalse(res["valid"])
        self.assertEqual(res["labels_add"], ["bench-invalid"])
        self.assertIn("bench-valid", res["labels_remove"])
        self.assertTrue(any("--resume" in err for err in res["errors"]), res["errors"])

    def test_rejects_unknown_and_missing_keys_at_all_levels(self) -> None:
        # Top-level unknown
        r1 = make_valid_report()
        r1["hostname"] = "MY-LAPTOP"
        self.assertFalse(validate(r1)["valid"])

        # Nested hardware.profile unknown
        r2 = make_valid_report()
        r2["hardware"]["profile"]["user"] = "alice"
        self.assertFalse(validate(r2)["valid"])

        # winningConfig unknown (e.g. overrideTensors / host)
        r3 = make_valid_report()
        r3["winningConfig"]["host"] = "0.0.0.0"
        self.assertFalse(validate(r3)["valid"])

        # winningConfig missing required key
        r4 = make_valid_report()
        del r4["winningConfig"]["nCpuMoe"]
        self.assertFalse(validate(r4)["valid"])

    def test_rejects_pii_paths_and_bidi_controls(self) -> None:
        cases = [
            ("Windows backslash", r"C:\Users\alice\model.gguf"),
            ("Windows slash", "C:/Users/alice/model.gguf"),
            ("Unix home", "model in /home/alice/models"),
            ("Email", "alice@example.com"),
            ("IPv4", "node 192.168.1.42"),
            ("URL", "https://example.com/model"),
            ("BiDi override", "safe\u202Etxt"),
        ]
        for label, bad_val in cases:
            with self.subTest(case=label):
                report = make_valid_report()
                report["model"]["name"] = bad_val
                res = validate(report)
                self.assertFalse(res["valid"], f"Expected rejection for {label}")

    def test_rejects_oversized_payload_over_8192_bytes(self) -> None:
        report = make_valid_report()
        raw = json.dumps(report) + (" " * 8500)
        self.assertGreater(len(raw.encode("utf-8")), vbr.MAX_BENCH_REPORT_BYTES)
        res = vbr.validate_bench_report_json(raw, today_utc=FIXED_TODAY)
        self.assertFalse(res["valid"])
        self.assertTrue(any("8192" in err for err in res["errors"]))

    def test_date_validation_allows_plus_one_day_and_rejects_future(self) -> None:
        r_ok = make_valid_report()
        r_ok["createdAtUtc"] = "2027-01-03"  # UTC+14 tolerance
        self.assertTrue(validate(r_ok)["valid"])

        r_future = make_valid_report()
        r_future["createdAtUtc"] = "2027-01-04"
        res = validate(r_future)
        self.assertFalse(res["valid"])
        self.assertTrue(any("future" in err for err in res["errors"]))

    def test_rejects_manipulated_deltas(self) -> None:
        r_tg = make_valid_report()
        r_tg["results"]["tgDeltaVsDefaultsPercent"] = 99.0
        self.assertFalse(validate(r_tg)["valid"])

        r_pp = make_valid_report()
        r_pp["results"]["ppDeltaVsDefaultsPercent"] = 45.0
        self.assertFalse(validate(r_pp)["valid"])

    def test_rejects_boolean_for_numeric_fields_and_duplicate_keys(self) -> None:
        r_bool = make_valid_report()
        r_bool["winningConfig"]["threads"] = True
        self.assertFalse(validate(r_bool)["valid"])

        raw_dup = '{"schema": "speedia.bench_report.v1", "schema": "speedia.bench_report.v1"}'
        res_dup = vbr.validate_bench_report_json(raw_dup, today_utc=FIXED_TODAY)
        self.assertFalse(res_dup["valid"])
        self.assertTrue(any("Duplicate" in err for err in res_dup["errors"]))

    def test_dedicated_gpu_requires_positive_vram(self) -> None:
        report = make_valid_report()
        report["hardware"]["profile"]["gpuMemoryType"] = "dedicated"
        report["hardware"]["profile"].pop("vramGb", None)
        self.assertFalse(validate(report)["valid"])

        report["hardware"]["profile"]["vramGb"] = 8.0
        self.assertTrue(validate(report)["valid"])

    def test_comment_markdown_escapes_injection_characters(self) -> None:
        report = make_valid_report()
        report["model"]["name"] = "model|`<script>[x]\nsecond"
        res = validate(report)
        # Rejected due to control newline, so test error sanitization & direct helper
        self.assertFalse(res["valid"])
        self.assertTrue(res["comment_markdown"].startswith(vbr.COMMENT_MARKER))
        escaped = vbr.sanitize_md("a|b`c<script>[link]\nline2")
        self.assertNotIn("<script>", escaped)
        self.assertNotIn("\n", escaped)
        self.assertIn("\\|", escaped)
        self.assertIn("\\`", escaped)
        self.assertIn("&lt;script&gt;", escaped)
        self.assertIn("\\[link\\]", escaped)

    def test_cli_issue_body_env_writes_json_output(self) -> None:
        raw_json = json.dumps(make_valid_report())
        prev = os.environ.get("TEST_ISSUE_BODY_9A3")
        os.environ["TEST_ISSUE_BODY_9A3"] = f"```json\n{raw_json}\n```"
        try:
            with tempfile.TemporaryDirectory() as tmp:
                out_path = os.path.join(tmp, "result.json")
                rc = vbr.main(
                    ["--issue-body-env", "TEST_ISSUE_BODY_9A3", "--json-output", out_path]
                )
                self.assertEqual(rc, 0)
                with open(out_path, "r", encoding="utf-8") as fh:
                    result = json.load(fh)
                self.assertTrue(result["valid"], result["errors"])
                self.assertEqual(result["labels_add"], ["bench-valid"])
        finally:
            if prev is None:
                os.environ.pop("TEST_ISSUE_BODY_9A3", None)
            else:
                os.environ["TEST_ISSUE_BODY_9A3"] = prev


if __name__ == "__main__":
    unittest.main()
