#!/usr/bin/env python3
"""Generate or verify the deterministic evidence tables in REPORT.md.

Reads:
  evidence/pm-01e/gates.txt
  evidence/pm-01e/coverage-summary.txt

Usage:
  python3 probe/update_evidence.py                 # print summary
  python3 probe/update_evidence.py --check         # verify REPORT.md
  python3 probe/update_evidence.py --write         # update totals/tables in REPORT.md
"""
from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
EVIDENCE = ROOT / "evidence" / "pm-01e"
GATES = EVIDENCE / "gates.txt"
COVERAGE = EVIDENCE / "coverage-summary.txt"
REPORT = EVIDENCE / "REPORT.md"


def parse_tests(path: Path):
    """Return (total, core_unit, cli_unit, integration_total, integration_map)."""
    pending = None
    core_unit = cli_unit = 0
    integration: dict[str, int] = {}
    lines = path.read_text().splitlines()
    for line in lines:
        if "Running " in line and ("target/build/" in line or "target/" in line):
            pending = line
            continue
        m = re.search(r"test result: ok\. (\d+) passed", line)
        if m and pending is not None:
            count = int(m.group(1))
            if "unittests src/main.rs" in pending and "pixmov-cli" in pending:
                cli_unit = count
            elif "unittests src/lib.rs" in pending and "pixmov-core" in pending:
                core_unit = count
            else:
                tm = re.search(r"tests/([^ )]+)\.rs", pending)
                if tm and count > 0:
                    integration[tm.group(1) + ".rs"] = count
            pending = None
    integration_total = sum(integration.values())
    total = core_unit + cli_unit + integration_total
    return total, core_unit, cli_unit, integration_total, integration


def pct(covered: int, total: int) -> str:
    return f"{(100.0 * covered / total) if total else 0.0:.2f}%"


def parse_coverage(path: Path):
    rows = []
    for line in path.read_text().splitlines():
        if not line.startswith("pixmov-"):
            continue
        parts = line.split()
        # Filename Regions MissedRegion Cover Functions MissedFn Executed Lines MissedLines Cover Branches MissedBr Cover
        if len(parts) < 13:
            continue
        name = parts[0]
        regions, missed_regions = int(parts[1]), int(parts[2])
        funcs, missed_funcs = int(parts[4]), int(parts[5])
        lines, missed_lines = int(parts[7]), int(parts[8])
        rows.append({
            "file": name,
            "regions": regions, "missed_regions": missed_regions,
            "functions": funcs, "missed_functions": missed_funcs,
            "lines": lines, "missed_lines": missed_lines,
        })
    def summarize(selected):
        r = sum(x["regions"] for x in selected)
        mr = sum(x["missed_regions"] for x in selected)
        f = sum(x["functions"] for x in selected)
        mf = sum(x["missed_functions"] for x in selected)
        l = sum(x["lines"] for x in selected)
        ml = sum(x["missed_lines"] for x in selected)
        return {
            "lines_covered": l - ml, "lines": l,
            "line_pct": pct(l - ml, l),
            "region_pct": pct(r - mr, r),
            "function_pct": pct(f - mf, f),
        }
    totals = {
        "core": summarize([x for x in rows if x["file"].startswith("pixmov-core/")]),
        "cli": summarize([x for x in rows if x["file"].startswith("pixmov-cli/")]),
        "workspace": summarize(rows),
    }
    return rows, totals


def coverage_markdown(rows, totals):
    out = []
    for x in rows:
        lc = x["lines"] - x["missed_lines"]
        out.append(
            f"| {x['file']} | {lc} / {x['lines']} | {pct(lc, x['lines'])} | "
            f"{pct(x['regions'] - x['missed_regions'], x['regions'])} | "
            f"{pct(x['functions'] - x['missed_functions'], x['functions'])} |"
        )
    for key, label in [("core", "Core crate total"), ("cli", "CLI crate total"), ("workspace", "Workspace total")]:
        t = totals[key]
        out.append(
            f"| **{label}** | **{t['lines_covered']} / {t['lines']}** | "
            f"**{t['line_pct']}** | **{t['region_pct']}** | **{t['function_pct']}** |"
        )
    return out


def expected_lines(report: Path, tests, cov_rows, totals):
    total, core_unit, cli_unit, integration_total, integration = tests
    expected = [
        f"all pass, {total} tests total",
        f"- `pixmov-core` unit tests: {core_unit}",
        f"- `pixmov-cli` unit tests: {cli_unit}",
        f"bundled smart models): {integration_total}",
    ]
    expected.extend(coverage_markdown(cov_rows, totals))
    return expected


def verify(report: Path, tests, cov_rows, totals) -> list[str]:
    text = report.read_text()
    errors = []
    total, core_unit, cli_unit, integration_total, _ = tests
    checks = [
        (rf"all pass, {total} tests total", "test total"),
        (rf"- `pixmov-core` unit tests: {core_unit}", "core unit total"),
        (rf"- `pixmov-cli` unit tests: {cli_unit}", "CLI unit total"),
        (rf"bundled smart models\): {integration_total}", "integration total"),
    ]
    for pattern, label in checks:
        if not re.search(pattern, text):
            errors.append(f"REPORT missing/mismatched {label}: expected /{pattern}/")
    for line in coverage_markdown(cov_rows, totals):
        if line not in text:
            errors.append(f"REPORT coverage row mismatch or missing: {line}")
    return errors


def write(report: Path, tests, cov_rows, totals):
    total, core_unit, cli_unit, integration_total, integration = tests
    text = report.read_text()
    text = re.sub(r"all pass, \d+ tests total", f"all pass, {total} tests total", text, count=1)
    text = re.sub(r"- `pixmov-core` unit tests: \d+", f"- `pixmov-core` unit tests: {core_unit}", text, count=1)
    text = re.sub(r"- `pixmov-cli` unit tests: \d+", f"- `pixmov-cli` unit tests: {cli_unit}", text, count=1)
    text = re.sub(r"bundled smart models\): \d+", f"bundled smart models): {integration_total}", text, count=1)
    # Update existing per-file rows and crate total rows in place.
    by_file = {}
    for line in coverage_markdown(cov_rows, totals):
        if line.startswith("| pixmov-"):
            by_file[line.split("|")[1].strip()] = line
    lines = text.splitlines()
    for i, line in enumerate(lines):
        m = re.match(r"^\| (pixmov-[^ ]+\.rs) \|", line)
        if m and m.group(1) in by_file:
            lines[i] = by_file[m.group(1)]
        for key, label in [("core", "Core crate total"), ("cli", "CLI crate total"), ("workspace", "Workspace total")]:
            if line.startswith(f"| **{label}** |"):
                t = totals[key]
                lines[i] = (
                    f"| **{label}** | **{t['lines_covered']} / {t['lines']}** | "
                    f"**{t['line_pct']}** | **{t['region_pct']}** | **{t['function_pct']}** |"
                )
    report.write_text("\n".join(lines) + "\n")


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--check", action="store_true", help="verify REPORT.md matches generated evidence")
    ap.add_argument("--write", action="store_true", help="update totals/tables in REPORT.md")
    ap.add_argument("--report", type=Path, default=REPORT)
    args = ap.parse_args()
    tests = parse_tests(GATES)
    headers, totals = parse_coverage(COVERAGE)
    total, core_unit, cli_unit, integration_total, integration = tests
    print(f"tests total={total} core_unit={core_unit} cli_unit={cli_unit} integration={integration_total}")
    print(f"coverage lines={totals['workspace']['line_pct']} core={totals['core']['line_pct']} cli={totals['cli']['line_pct']}")
    if args.write:
        write(args.report, tests, headers, totals)
        print(f"updated {args.report}")
    if args.check:
        errors = verify(args.report, tests, headers, totals)
        if errors:
            print("EVIDENCE CHECK FAILED", file=sys.stderr)
            for e in errors:
                print(" -", e, file=sys.stderr)
            return 1
        print("evidence check passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
