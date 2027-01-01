#!/usr/bin/env python3
"""Measure production line coverage from LLVM/cargo-llvm-cov output.

Rust inline test items (attributes such as ``#[cfg(test)]`` and ``#[test]``)
are excluded using source item boundaries before counting LLVM line records.
Production items that follow test modules are kept. In workspace mode,
integration test source files (``crates/*/tests``) are not production code.

Usage:
  python3 scripts/coverage_production.py --mode unit
  python3 scripts/coverage_production.py --mode unit --fail-under-lines 90
  python3 scripts/coverage_production.py --mode workspace
  python3 scripts/coverage_production.py --lcov target/coverage/unit.lcov

Run ``cargo llvm-cov clean --workspace`` before an isolated measurement.
"""
from __future__ import annotations

import argparse
import math
import os
import re
import subprocess
import sys
import tempfile
from dataclasses import dataclass, field
from pathlib import Path
from typing import Dict, List, Optional, Sequence, Set, Tuple

ROOT = Path(__file__).resolve().parent.parent


class CoverageError(Exception):
    """A coverage measurement or gate failure that must be reported visibly."""


@dataclass
class Token:
    kind: str
    value: str
    line: int


@dataclass
class LcovRecord:
    path: Path
    lines: Dict[int, int] = field(default_factory=dict)
    branches: List[Tuple[int, int, int, str]] = field(default_factory=list)
    lf: Optional[int] = None
    lh: Optional[int] = None


@dataclass
class FileCoverage:
    path: str
    covered: int
    total: int
    branch_covered: int = 0
    branch_total: int = 0

    @property
    def percent(self) -> float:
        return 0.0 if self.total == 0 else 100.0 * self.covered / self.total

    @property
    def branch_percent(self) -> float:
        return 0.0 if self.branch_total == 0 else 100.0 * self.branch_covered / self.branch_total


@dataclass
class CoverageResult:
    files: List[FileCoverage]
    raw_covered: int
    raw_total: int
    branch_enabled: bool

    @property
    def covered(self) -> int:
        return sum(f.covered for f in self.files)

    @property
    def total(self) -> int:
        return sum(f.total for f in self.files)

    @property
    def percent(self) -> float:
        return 0.0 if self.total == 0 else 100.0 * self.covered / self.total

    @property
    def branch_covered(self) -> int:
        return sum(f.branch_covered for f in self.files)

    @property
    def branch_total(self) -> int:
        return sum(f.branch_total for f in self.files)

    @property
    def branch_percent(self) -> float:
        return 0.0 if self.branch_total == 0 else 100.0 * self.branch_covered / self.branch_total


# ---------------------------------------------------------------------------
# Rust source item boundaries
# ---------------------------------------------------------------------------

_RAW_STRING = re.compile(r'(?:br|cr|r)(#*)"')


def _is_ident_start(ch: str) -> bool:
    return ch == "_" or ch.isalpha() or ord(ch) >= 128


def _is_ident_continue(ch: str) -> bool:
    return ch == "_" or ch.isalnum() or ord(ch) >= 128


def tokenize_rust(source: str) -> List[Token]:
    """Tokenize enough Rust syntax to locate attributes and balanced items."""
    tokens: List[Token] = []
    i = 0
    n = len(source)
    line = 1
    while i < n:
        ch = source[i]
        if ch == "\n":
            line += 1
            i += 1
            continue
        if ch.isspace():
            i += 1
            continue
        if source.startswith("//", i):
            while i < n and source[i] != "\n":
                i += 1
            continue
        if source.startswith("/*", i):
            depth = 1
            i += 2
            while i < n and depth:
                if source.startswith("/*", i):
                    depth += 1
                    i += 2
                elif source.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    if source[i] == "\n":
                        line += 1
                    i += 1
            if depth:
                raise CoverageError("unterminated block comment in Rust source")
            continue
        raw = _RAW_STRING.match(source, i)
        if raw:
            start_line = line
            hashes = raw.group(1)
            i = raw.end()
            closing = '"' + "#" * len(hashes)
            end = source.find(closing, i)
            if end == -1:
                raise CoverageError("unterminated raw string in Rust source")
            line += source[i:end].count("\n")
            i = end + len(closing)
            tokens.append(Token("string", "", start_line))
            continue
        if ch == '"' or (ch in "bc" and i + 1 < n and source[i + 1] == '"'):
            start_line = line
            i += 1 if ch == '"' else 2
            while i < n:
                c = source[i]
                if c == "\\":
                    if i + 1 < n and source[i + 1] == "\n":
                        line += 1
                    i += 2
                    continue
                if c == '"':
                    i += 1
                    break
                if c == "\n":
                    line += 1
                i += 1
            tokens.append(Token("string", "", start_line))
            continue
        if ch == "'" or (ch in "bc" and i + 1 < n and source[i + 1] == "'"):
            prefix = 1 if ch == "'" else 2
            quote_pos = i + prefix - 1
            body = quote_pos + 1
            literal_end = _char_literal_end(source, body)
            if literal_end is not None:
                i = literal_end
                tokens.append(Token("char", "", line))
                continue
            # A lifetime: emit the apostrophe and continue with the identifier.
            tokens.append(Token("punct", "'", line))
            i = quote_pos + 1
            continue
        if _is_ident_start(ch):
            start = i
            i += 1
            while i < n and _is_ident_continue(source[i]):
                i += 1
            tokens.append(Token("ident", source[start:i], line))
            continue
        if ch.isdigit():
            start = i
            i += 1
            while i < n and (source[i].isalnum() or source[i] == "_"):
                i += 1
            tokens.append(Token("other", source[start:i], line))
            continue
        tokens.append(Token("punct", ch, line))
        i += 1
    return tokens


def _char_literal_end(source: str, body: int) -> Optional[int]:
    """Return the offset after a char literal starting at body, or None."""
    n = len(source)
    if body >= n or source[body] == "\n":
        return None
    if source[body] == "\\":
        k = body + 1
        while k < n and source[k] != "\n" and k - body <= 16:
            if source[k] == "'":
                return k + 1
            k += 1
        return None
    # One Unicode scalar followed by a closing apostrophe.
    if body + 1 < n and source[body + 1] == "'":
        return body + 2
    return None


def _collect_bracket(tokens: Sequence[Token], start: int) -> Tuple[List[Token], int]:
    """Collect tokens inside ``[...]`` starting at start; return inner and next."""
    depth = 0
    inner: List[Token] = []
    i = start
    while i < len(tokens):
        tok = tokens[i]
        if tok.kind == "punct" and tok.value == "[":
            depth += 1
            if depth > 1:
                inner.append(tok)
        elif tok.kind == "punct" and tok.value == "]":
            depth -= 1
            if depth == 0:
                return inner, i + 1
            inner.append(tok)
        else:
            if depth >= 1:
                inner.append(tok)
        i += 1
    raise CoverageError("unterminated attribute in Rust source")


def _parse_cfg_test_only(tokens: Sequence[Token], pos: int = 0) -> Tuple[bool, int]:
    """Classify a cfg predicate as requiring test; return (test_only, next_pos)."""
    if pos >= len(tokens) or tokens[pos].kind != "ident":
        return False, pos + 1
    name = tokens[pos].value
    pos += 1
    if name == "test":
        return True, pos
    if pos < len(tokens) and tokens[pos].kind == "punct" and tokens[pos].value == "(":
        pos += 1
        children: List[bool] = []
        while pos < len(tokens) and tokens[pos].value != ")":
            if tokens[pos].value == ",":
                pos += 1
                continue
            child, pos = _parse_cfg_test_only(tokens, pos)
            children.append(child)
            if pos < len(tokens) and tokens[pos].value == ",":
                pos += 1
        if pos < len(tokens) and tokens[pos].value == ")":
            pos += 1
        if name == "all":
            return (any(children) if children else False), pos
        if name == "any":
            return (bool(children) and all(children)), pos
        # not(test) and unknown predicates are not test-only.
        return False, pos
    # Predicates with values such as `feature = "x"`: skip the value.
    if pos < len(tokens) and tokens[pos].kind == "punct" and tokens[pos].value == "=":
        pos += 2
    return False, pos


def _attribute_is_test(tokens: Sequence[Token]) -> bool:
    """Whether an attribute applies only to test builds or marks a test."""
    if not tokens:
        return False
    first = tokens[0]
    if first.kind != "ident":
        return False
    if first.value == "cfg":
        # Locate the cfg arguments after an optional `cfg`.
        pos = 1
        if pos < len(tokens) and tokens[pos].value == "(":
            test_only, _ = _parse_cfg_test_only(tokens, pos + 1)
            return test_only
        return False
    # #[test] or #[path::to::test] (for example #[tokio::test]).
    names = [t.value for t in tokens if t.kind == "ident"]
    return bool(names) and names[-1] == "test"


def _matching_brace(tokens: Sequence[Token], start: int) -> int:
    depth = 0
    i = start
    while i < len(tokens):
        tok = tokens[i]
        if tok.kind == "punct" and tok.value == "{":
            depth += 1
        elif tok.kind == "punct" and tok.value == "}":
            depth -= 1
            if depth == 0:
                return i
        i += 1
    raise CoverageError("unbalanced braces in Rust source")


def _item_end(tokens: Sequence[Token], start: int) -> int:
    """Index of the last token of the item/statement starting at start."""
    paren = 0
    bracket = 0
    i = start
    while i < len(tokens):
        tok = tokens[i]
        if tok.kind == "punct":
            if tok.value == "(":
                paren += 1
            elif tok.value == ")":
                paren = max(0, paren - 1)
            elif tok.value == "[":
                bracket += 1
            elif tok.value == "]":
                bracket = max(0, bracket - 1)
            elif paren == 0 and bracket == 0:
                if tok.value == "{":
                    end = _matching_brace(tokens, i)
                    if (
                        end + 1 < len(tokens)
                        and tokens[end + 1].kind == "punct"
                        and tokens[end + 1].value == ";"
                    ):
                        return end + 1
                    return end
                if tok.value == ";":
                    return i
        i += 1
    return len(tokens) - 1


def _merge_ranges(ranges: Sequence[Tuple[int, int]]) -> List[Tuple[int, int]]:
    merged: List[Tuple[int, int]] = []
    for start, end in sorted(ranges):
        if merged and start <= merged[-1][1] + 1:
            merged[-1] = (merged[-1][0], max(merged[-1][1], end))
        else:
            merged.append((start, end))
    return merged


def test_item_ranges(source: str) -> List[Tuple[int, int]]:
    """Return inclusive line ranges of test-only attributes and their items."""
    tokens = tokenize_rust(source)
    max_line = source.count("\n") + (0 if source.endswith("\n") else 1)
    ranges: List[Tuple[int, int]] = []
    pending: List[Tuple[int, bool]] = []
    i = 0
    while i < len(tokens):
        tok = tokens[i]
        if tok.kind == "punct" and tok.value == "#":
            j = i + 1
            inner = False
            if j < len(tokens) and tokens[j].kind == "punct" and tokens[j].value == "!":
                inner = True
                j += 1
            if j < len(tokens) and tokens[j].kind == "punct" and tokens[j].value == "[":
                attr_tokens, nxt = _collect_bracket(tokens, j)
                is_test = _attribute_is_test(attr_tokens)
                if inner:
                    if is_test:
                        return [(1, max_line)]
                    i = nxt
                    continue
                pending.append((tok.line, is_test))
                i = nxt
                continue
        if pending:
            end_idx = _item_end(tokens, i)
            if any(flag for _, flag in pending):
                start_line = min(line for line, _ in pending)
                ranges.append((start_line, tokens[end_idx].line))
            pending = []
            i = end_idx + 1
            continue
        i += 1
    return _merge_ranges(ranges)


def excluded_lines(source: str) -> Set[int]:
    lines: Set[int] = set()
    for start, end in test_item_ranges(source):
        lines.update(range(start, end + 1))
    return lines


# ---------------------------------------------------------------------------
# LCOV and annotated output parsing
# ---------------------------------------------------------------------------


def parse_lcov(path: Path) -> List[LcovRecord]:
    if not path.exists() or not path.is_file():
        raise CoverageError(f"missing coverage file: {path} (did the coverage run produce a profile?)")
    text = path.read_text()
    if not text.strip():
        raise CoverageError(f"empty coverage file: {path} (missing LLVM profiles?)")
    records: List[LcovRecord] = []
    current: Optional[LcovRecord] = None
    for raw in text.splitlines():
        line = raw.strip()
        if not line:
            continue
        if line.startswith("SF:"):
            if current is not None:
                raise CoverageError(f"missing end_of_record before SF in {path}")
            current = LcovRecord(path=Path(line[3:]))
        elif line == "end_of_record":
            if current is None:
                raise CoverageError(f"unexpected end_of_record in {path}")
            records.append(current)
            current = None
        elif current is None:
            raise CoverageError(f"coverage data outside SF record in {path}: {line[:40]!r}")
        elif line.startswith("DA:"):
            parts = line[3:].split(",")
            if len(parts) < 2:
                raise CoverageError(f"malformed DA record in {path}: {line}")
            try:
                lineno = int(parts[0])
                hits = int(parts[1])
            except ValueError as exc:
                raise CoverageError(f"malformed DA record in {path}: {line}") from exc
            current.lines[lineno] = hits
        elif line.startswith("BRDA:"):
            parts = line[5:].split(",")
            if len(parts) < 4:
                raise CoverageError(f"malformed BRDA record in {path}: {line}")
            try:
                lineno = int(parts[0])
                block = int(parts[1])
                branch = int(parts[2])
            except ValueError as exc:
                raise CoverageError(f"malformed BRDA record in {path}: {line}") from exc
            current.branches.append((lineno, block, branch, parts[3]))
        elif line.startswith("LF:"):
            try:
                current.lf = int(line[3:])
            except ValueError as exc:
                raise CoverageError(f"malformed LF record in {path}: {line}") from exc
        elif line.startswith("LH:"):
            try:
                current.lh = int(line[3:])
            except ValueError as exc:
                raise CoverageError(f"malformed LH record in {path}: {line}") from exc
        else:
            continue
    if current is not None:
        raise CoverageError(f"unterminated SF record in {path}")
    if not records:
        raise CoverageError(f"coverage file has no source records: {path}")
    if not any(record.lines for record in records):
        raise CoverageError(f"coverage file has no line records: {path} (missing LLVM profiles?)")
    return records


def _resolve_record_path(path: Path, root: Path) -> Path:
    return path if path.is_absolute() else (root / path)


def _is_integration_test_source(relative: Path) -> bool:
    parts = relative.parts
    return len(parts) >= 4 and parts[0] == "crates" and parts[2] in ("tests", "benches", "examples")


def _display_path(path: Path, root: Path) -> str:
    try:
        rel = path.resolve().relative_to(root.resolve())
        return rel.as_posix()
    except ValueError:
        return path.as_posix()


def analyze_records(
    records: Sequence[LcovRecord],
    root: Path,
    branch_enabled: bool = False,
) -> CoverageResult:
    files: List[FileCoverage] = []
    raw_covered = 0
    raw_total = 0
    source_cache: Dict[Path, str] = {}
    saw_production_source = False
    for record in records:
        resolved = _resolve_record_path(record.path, root)
        if record.lf is not None:
            raw_total += record.lf
            raw_covered += record.lh or 0
        else:
            raw_total += len(record.lines)
            raw_covered += sum(1 for hits in record.lines.values() if hits > 0)

        if resolved.suffix != ".rs":
            continue
        display_rel = resolved.resolve().relative_to(root.resolve()) if resolved.resolve().is_relative_to(root.resolve()) else resolved
        if _is_integration_test_source(Path(display_rel)):
            continue
        if not resolved.exists():
            raise CoverageError(f"coverage references missing source file: {resolved}")
        saw_production_source = True
        source = source_cache.get(resolved)
        if source is None:
            source = resolved.read_text()
            source_cache[resolved] = source
        line_count = len(source.splitlines())
        for lineno in record.lines:
            if lineno > line_count:
                raise CoverageError(
                    f"coverage line {lineno} is beyond {resolved} ({line_count} lines); "
                    "the lcov file is stale or does not match the source"
                )
        excluded = excluded_lines(source)
        production_lines = {
            lineno: hits for lineno, hits in record.lines.items() if lineno not in excluded
        }
        if not production_lines:
            continue

        branch_covered = 0
        branch_total = 0
        if branch_enabled or record.branches:
            # Combine repeated outcomes at the same source location.
            outcomes: Dict[Tuple[int, int, int], bool] = {}
            for lineno, block, branch, taken in record.branches:
                if lineno in excluded:
                    continue
                if lineno > line_count:
                    raise CoverageError(
                        f"branch line {lineno} is beyond {resolved} ({line_count} lines)"
                    )
                covered = taken.strip() not in ("", "-") and int(taken) > 0
                key = (lineno, block, branch)
                outcomes[key] = outcomes.get(key, False) or covered
            branch_total = len(outcomes)
            branch_covered = sum(1 for covered in outcomes.values() if covered)

        files.append(
            FileCoverage(
                path=_display_path(resolved, root),
                covered=sum(1 for hits in production_lines.values() if hits > 0),
                total=len(production_lines),
                branch_covered=branch_covered,
                branch_total=branch_total,
            )
        )
    files.sort(key=lambda item: item.path)
    if not files:
        if saw_production_source:
            raise CoverageError("empty production line count after excluding test items")
        raise CoverageError("no production source files found in coverage data")
    result = CoverageResult(
        files=files,
        raw_covered=raw_covered,
        raw_total=raw_total,
        branch_enabled=branch_enabled,
    )
    if result.total == 0:
        raise CoverageError("empty production line count after excluding test items")
    return result


_ANNOTATED_LINE = re.compile(r"^\s*(\d+)\|([^|]*)\|(.*)$")


def parse_annotated_text(text: str) -> Dict[Path, Dict[int, bool]]:
    """Parse llvm-cov show text: map source path to instrumented line states."""
    sections: Dict[Path, Dict[int, bool]] = {}
    current: Optional[Path] = None
    for raw in text.splitlines():
        if raw.startswith("/") and raw.endswith(":") and "|" not in raw:
            current = Path(raw[:-1])
            sections.setdefault(current, {})
            continue
        if current is None:
            continue
        match = _ANNOTATED_LINE.match(raw)
        if not match:
            continue
        count = match.group(2).strip()
        if not count:
            continue
        covered = any(part.strip() not in ("", "0") for part in count.split(","))
        sections[current][int(match.group(1))] = covered
    return sections


def verify_annotated(records: Sequence[LcovRecord], annotated_text: str, root: Path) -> int:
    """Cross-check LCOV per-line records against LLVM's annotated output."""
    annotated = parse_annotated_text(annotated_text)
    checked = 0
    by_resolved = {path.resolve(): lines for path, lines in annotated.items()}
    for record in records:
        resolved = _resolve_record_path(record.path, root).resolve()
        expected = {lineno: hits > 0 for lineno, hits in record.lines.items()}
        actual = by_resolved.get(resolved)
        if actual is None:
            raise CoverageError(f"annotated output is missing source file {resolved}")
        if set(actual) != set(expected):
            missing = sorted(set(expected) - set(actual))[:5]
            extra = sorted(set(actual) - set(expected))[:5]
            raise CoverageError(
                f"annotated output line mismatch for {resolved}: "
                f"missing {missing}, extra {extra}"
            )
        for lineno, covered in expected.items():
            if actual[lineno] != covered:
                raise CoverageError(
                    f"annotated output coverage mismatch for {resolved}:{lineno}: "
                    f"lcov={covered}, annotated={actual[lineno]}"
                )
        checked += len(expected)
    return checked


# ---------------------------------------------------------------------------
# Measurement and reporting
# ---------------------------------------------------------------------------


def _tool_version(command: Sequence[str]) -> str:
    try:
        proc = subprocess.run(command, capture_output=True, text=True, check=True)
    except (OSError, subprocess.CalledProcessError) as exc:
        return f"unavailable ({exc})"
    return proc.stdout.strip().splitlines()[0] if proc.stdout.strip() else "unavailable"


def _ensure_profile_data(root: Path) -> None:
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR", str(root / "target")))
    if not target_dir.is_absolute():
        target_dir = root / target_dir
    llvm_dir = target_dir / "llvm-cov-target"
    profiles = list(llvm_dir.glob("*.profdata")) if llvm_dir.is_dir() else []
    if not profiles:
        raise CoverageError(
            f"missing LLVM profile data under {llvm_dir}; the coverage run produced no profiles"
        )


def run_cargo_coverage(
    mode: str,
    root: Path,
    lcov_path: Path,
    annotated_path: Path,
    branch_enabled: bool,
) -> None:
    cmd = ["cargo", "llvm-cov", "--workspace"]
    if mode == "unit":
        cmd += ["--lib", "--bins"]
    if branch_enabled:
        cmd.append("--branch")
    cmd += ["--lcov", "--output-path", str(lcov_path)]
    try:
        proc = subprocess.run(cmd, cwd=str(root))
    except OSError as exc:
        raise CoverageError(f"failed to run {' '.join(cmd)}: {exc}") from exc
    if proc.returncode != 0:
        raise CoverageError(f"coverage command failed (exit {proc.returncode}): {' '.join(cmd)}")
    _ensure_profile_data(root)
    cmd_report = [
        "cargo",
        "llvm-cov",
        "report",
        "--text",
        "--output-path",
        str(annotated_path),
    ]
    try:
        proc = subprocess.run(cmd_report, cwd=str(root), capture_output=True, text=True)
    except OSError as exc:
        raise CoverageError(f"failed to run {' '.join(cmd_report)}: {exc}") from exc
    if proc.returncode != 0:
        detail = (proc.stderr or proc.stdout).strip()
        raise CoverageError(f"annotated report failed (exit {proc.returncode}): {detail}")
    if not annotated_path.exists() or not annotated_path.read_text().strip():
        raise CoverageError(f"annotated report is missing or empty: {annotated_path}")


def check_gate(result: CoverageResult, minimum: float) -> None:
    if result.percent + 1e-9 < minimum:
        required = math.ceil(minimum * result.total / 100.0 - 1e-9)
        needed = max(0, required - result.covered)
        deficit = minimum - result.percent
        raise CoverageError(
            f"production line coverage {result.percent:.2f}% is below the "
            f"{minimum:.2f}% gate; need {needed} more covered production lines "
            f"({deficit:.2f} percentage points)"
        )


def format_report(
    result: CoverageResult,
    scope: str,
    versions: Sequence[str],
    verified_lines: Optional[int] = None,
) -> str:
    lines: List[str] = [
        "Pixmov production line coverage",
        f"scope: {scope}",
        *versions,
        f"branch instrumentation: {'enabled (experimental)' if result.branch_enabled else 'disabled'}",
    ]
    if verified_lines is not None:
        lines.append(f"LLVM annotated output verified: all {verified_lines} instrumented lines")
    lines.append("")
    if result.branch_enabled:
        lines.append(
            f"{'File':<58} {'Covered':>8} {'Lines':>7} {'Line %':>8} "
            f"{'BrCov':>6} {'BrTot':>6} {'Br %':>8}"
        )
        lines.append("-" * 112)
        for item in result.files:
            lines.append(
                f"{item.path:<58} {item.covered:>8} {item.total:>7} {item.percent:>7.2f}% "
                f"{item.branch_covered:>6} {item.branch_total:>6} {item.branch_percent:>7.2f}%"
            )
        lines.append("-" * 112)
        lines.append(
            f"{'TOTAL':<58} {result.covered:>8} {result.total:>7} {result.percent:>7.2f}% "
            f"{result.branch_covered:>6} {result.branch_total:>6} {result.branch_percent:>7.2f}%"
        )
    else:
        lines.append(f"{'File':<58} {'Covered':>8} {'Lines':>7} {'Percent':>9}")
        lines.append("-" * 85)
        for item in result.files:
            lines.append(
                f"{item.path:<58} {item.covered:>8} {item.total:>7} {item.percent:>8.2f}%"
            )
        lines.append("-" * 85)
        lines.append(
            f"{'TOTAL':<58} {result.covered:>8} {result.total:>7} {result.percent:>8.2f}%"
        )
    raw_percent = 0.0 if result.raw_total == 0 else 100.0 * result.raw_covered / result.raw_total
    lines += [
        "",
        f"LLVM exported lines including tests (LF/LH): "
        f"{result.raw_covered}/{result.raw_total} ({raw_percent:.2f}%)",
    ]
    return "\n".join(lines)


def parse_args(argv: Optional[Sequence[str]] = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--mode",
        choices=("unit", "workspace"),
        default="unit",
        help="unit runs --lib --bins; workspace runs all workspace tests",
    )
    parser.add_argument(
        "--lcov",
        type=Path,
        help="analyze an existing LCOV file instead of running cargo llvm-cov",
    )
    parser.add_argument(
        "--annotated",
        type=Path,
        help="verify an existing LLVM annotated text report against --lcov",
    )
    parser.add_argument(
        "--lcov-output",
        type=Path,
        help="save generated LCOV data at this path",
    )
    parser.add_argument(
        "--annotated-output",
        type=Path,
        help="save generated LLVM annotated text report at this path",
    )
    parser.add_argument(
        "--branch",
        action="store_true",
        help="enable experimental branch instrumentation (informational, not gated)",
    )
    parser.add_argument(
        "--fail-under-lines",
        type=float,
        default=None,
        metavar="PERCENT",
        help="exit 1 when production line coverage is below PERCENT",
    )
    parser.add_argument(
        "--output",
        type=Path,
        help="optional transcript output path",
    )
    return parser.parse_args(argv)


def run(argv: Optional[Sequence[str]] = None) -> int:
    args = parse_args(argv)
    root = ROOT
    branch_enabled = bool(args.branch)
    versions = [
        f"rustc: {_tool_version(['rustc', '--version'])}",
        f"cargo-llvm-cov: {_tool_version(['cargo', 'llvm-cov', '--version'])}",
    ]
    verified_lines: Optional[int] = None
    if args.lcov is None and branch_enabled and "nightly" not in versions[0]:
        raise CoverageError(
            "--branch requires a nightly Rust toolchain (experimental); "
            "line coverage works on the stable toolchain"
        )
    if args.lcov is not None:
        lcov_path = args.lcov
        if args.annotated is not None:
            if not args.annotated.exists():
                raise CoverageError(f"missing annotated report: {args.annotated}")
            records = parse_lcov(lcov_path)
            verified_lines = verify_annotated(records, args.annotated.read_text(), root)
        else:
            records = parse_lcov(lcov_path)
        result = analyze_records(records, root, branch_enabled=branch_enabled)
        scope = f"existing LCOV ({lcov_path})"
    else:
        mode = args.mode
        with tempfile.TemporaryDirectory(prefix="pixmov-coverage-") as tmp:
            tmp_path = Path(tmp)
            lcov_path = args.lcov_output or tmp_path / "coverage.lcov"
            annotated_path = args.annotated_output or tmp_path / "annotated.txt"
            lcov_path.parent.mkdir(parents=True, exist_ok=True)
            annotated_path.parent.mkdir(parents=True, exist_ok=True)
            run_cargo_coverage(mode, root, lcov_path, annotated_path, branch_enabled)
            records = parse_lcov(lcov_path)
            verified_lines = verify_annotated(records, annotated_path.read_text(), root)
            result = analyze_records(records, root, branch_enabled=branch_enabled)
        scope = "unit (--workspace --lib --bins)" if mode == "unit" else "workspace (all tests)"

    report = format_report(result, scope, versions, verified_lines=verified_lines)
    if args.fail_under_lines is not None:
        gate_line = (
            f"Production line gate ({args.fail_under_lines:.2f}%): "
            f"{'PASS' if result.percent + 1e-9 >= args.fail_under_lines else 'FAIL'}"
        )
        report += "\n" + gate_line
    print(report)
    if args.output is not None:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text(report + "\n")
    if args.fail_under_lines is not None:
        check_gate(result, args.fail_under_lines)
    return 0


def main() -> int:
    try:
        return run()
    except CoverageError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
