#!/usr/bin/env python3
"""Tests for scripts/coverage_production.py."""
from __future__ import annotations

import importlib.util
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from typing import Dict, Iterable, List, Optional, Sequence, Tuple

TEST_FILE = Path(__file__).resolve()
ROOT = TEST_FILE.parents[2]
SCRIPT = ROOT / "scripts" / "coverage_production.py"
FIXTURES = ROOT / "scripts" / "tests" / "fixtures" / "coverage"
SAMPLE_RS = FIXTURES / "sample.rs"
SAMPLE_LCOV = FIXTURES / "sample.lcov"

SPEC = importlib.util.spec_from_file_location("coverage_production", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
coverage_production = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = coverage_production
SPEC.loader.exec_module(coverage_production)
cp = coverage_production


def make_lcov(
    source: Path,
    lines: Dict[int, int],
    branches: Sequence[Tuple[int, int, int, str]] = (),
    lf: Optional[int] = None,
    lh: Optional[int] = None,
) -> str:
    out = [f"SF:{source}"]
    for lineno in sorted(lines):
        out.append(f"DA:{lineno},{lines[lineno]}")
    for lineno, block, branch, taken in branches:
        out.append(f"BRDA:{lineno},{block},{branch},{taken}")
    out.append(f"LF:{len(lines) if lf is None else lf}")
    out.append(f"LH:{sum(1 for v in lines.values() if v > 0) if lh is None else lh}")
    out.append("end_of_record")
    return "\n".join(out) + "\n"


def write_lcov(directory: Path, name: str, text: str) -> Path:
    path = directory / name
    path.write_text(text)
    return path


def annotated_text(records: Sequence[cp.LcovRecord], root: Path) -> str:
    out: List[str] = []
    for record in records:
        resolved = cp._resolve_record_path(record.path, root).resolve()
        out.append(f"{resolved}:")
        for lineno, hits in sorted(record.lines.items()):
            out.append(f"{lineno:>5}|{hits:>7}|source")
    return "\n".join(out) + "\n"


class ProductionCounterTests(unittest.TestCase):
    def test_fixture_counts_exclude_tests_keep_items_after_tests_and_branches(self) -> None:
        records = cp.parse_lcov(SAMPLE_LCOV)
        result = cp.analyze_records(records, ROOT, branch_enabled=True)
        self.assertEqual(len(result.files), 1)
        stats = result.files[0]
        # Production lines: 2,3,6,7,10,11,12,13,14,35,36 = 11.
        # Covered production: 2,3,10,11,12,35,36 = 7; production_after_tests is kept.
        self.assertEqual(stats.total, 11)
        self.assertEqual(stats.covered, 7)
        self.assertAlmostEqual(stats.percent, 63.6363636, places=5)
        # Only production branches at line 11 are counted; repeated outcomes merge.
        self.assertEqual(stats.branch_total, 2)
        self.assertEqual(stats.branch_covered, 1)
        # Raw LF/LH still includes all test lines.
        self.assertEqual(result.raw_total, 22)
        self.assertEqual(result.raw_covered, 18)

    def test_multiple_test_modules_and_production_items_after_tests(self) -> None:
        source = SAMPLE_RS.read_text()
        ranges = cp.test_item_ranges(source)
        self.assertEqual(len(ranges), 2, ranges)
        excluded = cp.excluded_lines(source)
        self.assertIn(18, excluded)
        self.assertIn(32, excluded)
        self.assertNotIn(35, excluded)
        self.assertNotIn(36, excluded)
        # Braces/attributes inside strings and comments do not confuse boundaries.
        extra = (
            'fn text_holder() -> &\'static str {\n'
            '    "{ #[cfg(test)] }"\n'
            '}\n'
            '// #[cfg(test)] mod commented_out {\n'
            '#[cfg(any(test, unix))]\n'
            'fn available_on_unix() {}\n'
            '#[cfg(all(test, unix))]\n'
            'fn test_only_on_unix() {}\n'
        )
        ranges2 = cp.test_item_ranges(extra)
        # Only the all(test, unix) item is test-only; any(test, unix) stays production.
        self.assertEqual(len(ranges2), 1, ranges2)
        self.assertIn(7, cp.excluded_lines(extra))
        self.assertNotIn(5, cp.excluded_lines(extra))

    def test_adding_test_only_lines_keeps_production_denominator(self) -> None:
        base_records = cp.parse_lcov(SAMPLE_LCOV)
        base = cp.analyze_records(base_records, ROOT, branch_enabled=True)
        source = SAMPLE_RS.read_text()
        extra = (
            "#[cfg(test)]\n"
            "mod added_tests {\n"
            "    #[test]\n"
            "    fn added_test_only_lines() {\n"
            "        assert_eq!(1 + 1, 2);\n"
            "    }\n"
            "}\n"
        )
        modified = source + extra
        first_added = len(source.splitlines()) + 1
        added_lines = {
            first_added + offset: 1 for offset in range(len(extra.splitlines()))
        }
        with tempfile.TemporaryDirectory(prefix="pixmov-cov-test-") as tmp_name:
            tmp = Path(tmp_name)
            source_path = tmp / "sample.rs"
            source_path.write_text(modified)
            original_lines = base_records[0].lines
            combined_lines = dict(original_lines)
            combined_lines.update(added_lines)
            lcov_path = write_lcov(tmp, "added.lcov", make_lcov(source_path, combined_lines))
            records = cp.parse_lcov(lcov_path)
            result = cp.analyze_records(records, ROOT, branch_enabled=True)
        self.assertEqual(result.files[0].total, base.files[0].total)
        self.assertEqual(result.files[0].covered, base.files[0].covered)
        self.assertGreater(result.raw_total, base.raw_total)

    def test_annotated_output_verifies_lcov_line_records(self) -> None:
        records = cp.parse_lcov(SAMPLE_LCOV)
        text = annotated_text(records, ROOT)
        checked = cp.verify_annotated(records, text, ROOT)
        self.assertEqual(checked, 22)
        broken = text.replace("|      1|", "|      0|", 1)
        with self.assertRaises(cp.CoverageError):
            cp.verify_annotated(records, broken, ROOT)

    def test_missing_empty_and_test_only_inputs_fail_visibly(self) -> None:
        with tempfile.TemporaryDirectory(prefix="pixmov-cov-test-") as tmp_name:
            tmp = Path(tmp_name)
            with self.assertRaisesRegex(cp.CoverageError, "missing coverage file"):
                cp.parse_lcov(tmp / "missing.lcov")
            empty = write_lcov(tmp, "empty.lcov", "")
            with self.assertRaisesRegex(cp.CoverageError, "empty coverage file"):
                cp.parse_lcov(empty)
            with self.assertRaisesRegex(cp.CoverageError, "missing LLVM profile data"):
                cp._ensure_profile_data(tmp)
            source = tmp / "only_tests.rs"
            source.write_text("#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n")
            lcov = write_lcov(
                tmp,
                "tests_only.lcov",
                make_lcov(source, {1: 1, 2: 1, 3: 1, 4: 1}),
            )
            records = cp.parse_lcov(lcov)
            with self.assertRaisesRegex(cp.CoverageError, "empty production line count"):
                cp.analyze_records(records, ROOT)

    def test_90_percent_gate_passes_and_fails_with_fixtures(self) -> None:
        with tempfile.TemporaryDirectory(prefix="pixmov-cov-test-") as tmp_name:
            tmp = Path(tmp_name)
            source = tmp / "gate.rs"
            source.write_text("".join(f"fn f{i}() {{}}\n" for i in range(10)))
            passing = write_lcov(
                tmp,
                "pass.lcov",
                make_lcov(source, {i: (1 if i <= 9 else 0) for i in range(1, 11)}),
            )
            failing = write_lcov(
                tmp,
                "fail.lcov",
                make_lcov(source, {i: (1 if i <= 8 else 0) for i in range(1, 11)}),
            )
            base = [sys.executable, str(SCRIPT), "--fail-under-lines", "90"]
            pass_proc = subprocess.run(
                base + ["--lcov", str(passing)],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertEqual(pass_proc.returncode, 0, pass_proc.stderr)
            self.assertIn("Production line gate (90.00%): PASS", pass_proc.stdout)
            fail_proc = subprocess.run(
                base + ["--lcov", str(failing)],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertEqual(fail_proc.returncode, 1)
            self.assertIn("Production line gate (90.00%): FAIL", fail_proc.stdout)
            self.assertIn("below the 90.00% gate", fail_proc.stderr)
            self.assertIn("need 1 more covered production lines", fail_proc.stderr)
            self.assertIn("percentage points", fail_proc.stderr)


if __name__ == "__main__":
    unittest.main()
