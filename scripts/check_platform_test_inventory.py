#!/usr/bin/env python3
"""Verify the cargo test inventory against the platform exclusions manifest.

The manifest (scripts/platform_test_exclusions.json) pins the expected test
count per platform, lists platform-specific exclusions, and names the
cross-platform portability tests that must be discovered on every OS. This
script discovers the current test inventory (from --list-file or from
`cargo test --locked --workspace -- --list`) and reports any mismatch:

  * an exclusion for the current platform whose test is missing
  * an exclusion for another platform whose test leaked onto this platform
  * a required test that is missing
  * a discovered count that differs from the expected count

Exits 0 when the inventory matches the manifest and 1 on any verification
error (or when cargo itself fails).
"""
from __future__ import annotations

import argparse
import json
import os
import subprocess
import sys
from pathlib import Path
from typing import Any, Dict, List, Set

DEFAULT_MANIFEST = Path("scripts") / "platform_test_exclusions.json"
TEST_SUFFIX = ": test"


def current_platform() -> str:
    """Return "windows" on Windows hosts and "unix" everywhere else."""
    if os.name == "nt" or sys.platform.startswith("win"):
        return "windows"
    return "unix"


def parse_test_listing(text: str) -> Set[str]:
    """Collect test names from `cargo test -- --list` output.

    Only lines ending with ": test" are collected and the suffix is removed.
    Blank lines and other output (test counts, runner banners, doc-test
    notices) are ignored.
    """
    tests: Set[str] = set()
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped:
            continue
        if stripped.endswith(TEST_SUFFIX):
            tests.add(stripped[: -len(TEST_SUFFIX)])
    return tests


def verify_inventory(manifest: Dict[str, Any], tests: Set[str], platform: str) -> List[str]:
    """Return human readable errors for the manifest checked against tests."""
    errors: List[str] = []

    for entry in manifest.get("exclusions", []):
        name = entry.get("test", "<missing test name>")
        entry_platform = entry.get("platform")
        if entry_platform == platform:
            if name not in tests:
                errors.append(
                    f"{platform} exclusion missing from discovered tests: {name}"
                )
        else:
            if name in tests:
                errors.append(
                    f"excluded {entry_platform} test leaked onto {platform}: {name}"
                )

    for name in manifest.get("required_tests", []):
        if name not in tests:
            errors.append(f"required test missing from discovered tests: {name}")

    expected_counts = manifest.get("expected_counts", {})
    if platform not in expected_counts:
        errors.append(f"expected_counts has no entry for platform: {platform}")
    elif len(tests) != expected_counts[platform]:
        errors.append(
            f"discovered {len(tests)} tests on {platform}, "
            f"expected {expected_counts[platform]}"
        )

    return errors


def discover_tests(list_file: str | None) -> Set[str]:
    """Read the test listing from a file or by running cargo."""
    if list_file is not None:
        return parse_test_listing(Path(list_file).read_text(encoding="utf-8"))

    proc = subprocess.run(
        ["cargo", "test", "--locked", "--workspace", "--", "--list"],
        capture_output=True,
        text=True,
        check=True,
    )
    return parse_test_listing(proc.stdout)


def main(argv: List[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Verify the discovered cargo test inventory against the platform "
            "test exclusions manifest."
        )
    )
    parser.add_argument(
        "--manifest",
        default=str(DEFAULT_MANIFEST),
        help="Path to the platform test exclusions manifest JSON.",
    )
    parser.add_argument(
        "--list-file",
        default=None,
        help=(
            "Read the cargo test listing from this file instead of running "
            "`cargo test --locked --workspace -- --list` (local testing)."
        ),
    )
    args = parser.parse_args(argv)

    try:
        tests = discover_tests(args.list_file)
    except FileNotFoundError as exc:
        print(f"list file not found: {exc.filename}", file=sys.stderr)
        return 1
    except subprocess.CalledProcessError as exc:
        print(exc.stderr, file=sys.stderr)
        return exc.returncode if exc.returncode else 1

    manifest = json.loads(Path(args.manifest).read_text(encoding="utf-8"))
    platform = current_platform()

    errors = verify_inventory(manifest, tests, platform)
    if errors:
        for error in errors:
            print(error, file=sys.stderr)
        return 1

    print(f"Discovered {len(tests)} tests on {platform}; inventory matches manifest.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
