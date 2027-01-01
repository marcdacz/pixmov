#!/usr/bin/env python3
"""Tests for scripts/check_platform_test_inventory.py."""
from __future__ import annotations

import importlib.util
import sys
import unittest
from pathlib import Path
from typing import Any, Dict, Set

TEST_FILE = Path(__file__).resolve()
ROOT = TEST_FILE.parents[2]
SCRIPT = ROOT / "scripts" / "check_platform_test_inventory.py"

SPEC = importlib.util.spec_from_file_location("check_platform_test_inventory", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
check_platform_test_inventory = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = check_platform_test_inventory
SPEC.loader.exec_module(check_platform_test_inventory)
cpi = check_platform_test_inventory

UNIX_ONLY_TEST = "platform_path::tests::unix_raw_bytes_roundtrip"
WINDOWS_ONLY_TEST = "platform_path::tests::windows_wtf8_path_roundtrip"
UNIX_SIGINT_TEST = (
    "unix::sigint_during_startup_metadata_check_reports_early_cancellation"
)
WINDOWS_CTRL_BREAK_TEST = (
    "windows::ctrl_break_during_import_exits_130_cleans_stages_and_retries"
)
REQUIRED_TEST = "platform_path::tests::portable_relative_path_normalizes_separators"


def make_manifest() -> Dict[str, Any]:
    """Manifest fixture matching the small synthetic listings below."""
    return {
        "expected_counts": {"unix": 3, "windows": 3},
        "exclusions": [
            {"platform": "unix", "test": UNIX_ONLY_TEST, "reason": "unix only"},
            {"platform": "windows", "test": WINDOWS_ONLY_TEST, "reason": "windows only"},
            {"platform": "unix", "test": UNIX_SIGINT_TEST, "reason": "posix sigint"},
            {
                "platform": "windows",
                "test": WINDOWS_CTRL_BREAK_TEST,
                "reason": "windows ctrl break",
            },
        ],
        "required_tests": [REQUIRED_TEST],
    }


class ParseTestListingTests(unittest.TestCase):
    def test_collects_names_and_ignores_other_output(self):
        listing = (
            "\n"
            "     Running unittests src/lib.rs (target/debug/deps/core-123)\n"
            "alpha::tests::one: test\n"
            "beta::tests::two: test\n"
            "\n"
            "87 tests, 0 benchmarks\n"
            "   Doc-tests pixmov_core\n"
        )
        self.assertEqual(
            cpi.parse_test_listing(listing), {"alpha::tests::one", "beta::tests::two"}
        )

    def test_empty_listing_yields_empty_set(self):
        self.assertEqual(cpi.parse_test_listing(""), set())


class VerifyInventoryTests(unittest.TestCase):
    def unix_tests(self) -> Set[str]:
        return {UNIX_ONLY_TEST, UNIX_SIGINT_TEST, REQUIRED_TEST}

    def windows_tests(self) -> Set[str]:
        return {WINDOWS_ONLY_TEST, WINDOWS_CTRL_BREAK_TEST, REQUIRED_TEST}

    def test_valid_unix_listing_passes(self):
        errors = cpi.verify_inventory(make_manifest(), self.unix_tests(), "unix")
        self.assertEqual(errors, [])

    def test_valid_windows_listing_passes(self):
        errors = cpi.verify_inventory(make_manifest(), self.windows_tests(), "windows")
        self.assertEqual(errors, [])

    def test_missing_current_platform_exclusion_fails(self):
        tests = self.unix_tests()
        tests.remove(UNIX_SIGINT_TEST)
        errors = cpi.verify_inventory(make_manifest(), tests, "unix")
        self.assertTrue(
            any(UNIX_SIGINT_TEST in error for error in errors),
            f"expected an error naming {UNIX_SIGINT_TEST}, got {errors}",
        )

    def test_other_platform_excluded_test_present_fails(self):
        tests = self.unix_tests() | {WINDOWS_ONLY_TEST}
        errors = cpi.verify_inventory(make_manifest(), tests, "unix")
        self.assertTrue(
            any(WINDOWS_ONLY_TEST in error and "leaked" in error for error in errors),
            f"expected a leak error for {WINDOWS_ONLY_TEST}, got {errors}",
        )

    def test_count_mismatch_fails(self):
        tests = self.unix_tests() | {"extra::tests::unlisted"}
        errors = cpi.verify_inventory(make_manifest(), tests, "unix")
        self.assertTrue(
            any("expected 3" in error and "discovered 4" in error for error in errors),
            f"expected a count mismatch error, got {errors}",
        )

    def test_missing_required_fails(self):
        tests = self.unix_tests()
        tests.remove(REQUIRED_TEST)
        errors = cpi.verify_inventory(make_manifest(), tests, "unix")
        self.assertTrue(
            any(REQUIRED_TEST in error and "required" in error for error in errors),
            f"expected a required test error for {REQUIRED_TEST}, got {errors}",
        )


if __name__ == "__main__":
    unittest.main()
