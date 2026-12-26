#!/usr/bin/env python3
"""Two-consecutive-run idempotency smoke test for Pixmov.

Copies real burst fixtures into a temporary source, runs a real import
twice into a temporary destination, and verifies the second run transfers
nothing and leaves destination media unchanged. Also captures burst/similar
counters and index reuse from JSON events.

Usage:
  python3 scripts/idempotency_smoke.py [--binary PATH] [--output PATH]
"""
from __future__ import annotations

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ["similar_a.jpg", "similar_b.jpg", "dissimilar.jpg", "explicit_a.jpg", "explicit_b.jpg", "far_time.jpg"]


def media_files(root: Path) -> list[Path]:
    out = []
    for path in root.rglob("*"):
        if path.is_file() and ".pixmov" not in path.relative_to(root).parts:
            out.append(path)
    return sorted(out)


def run(binary: Path, src: Path, dest: Path, log: Path, mode: str | None = None):
    cmd = [str(binary), str(src), str(dest), "--output", "json", "--log-file", str(log)]
    if mode:
        cmd += ["--mode", mode]
    proc = subprocess.run(cmd, text=True, capture_output=True)
    if proc.returncode != 0:
        raise AssertionError(f"pixmov exit {proc.returncode}: {proc.stderr}")
    events = [json.loads(line) for line in proc.stdout.splitlines() if line.strip()]
    summary = next(e for e in events if e.get("type") == "summary")
    return summary, proc


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--binary", default=os.environ.get("PIXMOV_BIN") or str(ROOT / "target/release/pixmov"))
    ap.add_argument("--output", type=Path, help="optional transcript output path")
    args = ap.parse_args()
    binary = Path(args.binary)
    if not binary.exists():
        sys.exit(f"missing binary: {binary}")
    lines = ["Pixmov two-run idempotency smoke", ""]
    with tempfile.TemporaryDirectory(prefix="pixmov-idem-") as td:
        root = Path(td)
        src = root / "card"
        dest = root / "Events"
        src.mkdir()
        for name in FIXTURES:
            shutil.copyfile(ROOT / "fixtures" / "bursts" / name, src / name)
        s1, _ = run(binary, src, dest, root / "run1.log")
        files1 = [p.relative_to(dest) for p in media_files(dest)]
        s2, _ = run(binary, src, dest, root / "run2.log")
        files2 = [p.relative_to(dest) for p in media_files(dest)]
        c1, c2 = s1["counters"], s2["counters"]
        lines += [
            f"run1: scanned={c1['scanned']} transferred={c1['transferred']} bursts={c1['bursts']} similars={c1['similars']} files={len(files1)}",
            f"run2: scanned={c2['scanned']} transferred={c2['transferred']} duplicates={c2['duplicates']} bursts={c2['bursts']} similars={c2['similars']} files={len(files2)}",
            f"run2 index: inspected={s2['diagnostics']['destination_paths_inspected']} reused={s2['diagnostics']['cached_digests_reused']} computed={s2['diagnostics']['destination_digests_computed']}",
        ]
        checks = [
            ("run1 transferred > 0", c1["transferred"] > 0),
            ("run1 bursts > 0", c1["bursts"] > 0),
            ("run2 transferred == 0", c2["transferred"] == 0),
            ("run2 duplicates > 0", c2["duplicates"] > 0),
            ("run2 bursts == run1 bursts", c2["bursts"] == c1["bursts"]),
            ("destination media unchanged", files1 == files2),
            ("run2 reused existing digests", s2["diagnostics"]["cached_digests_reused"] == s2["diagnostics"]["destination_paths_inspected"]),
        ]
        for name, ok in checks:
            lines.append(f"{'PASS' if ok else 'FAIL'}: {name}")
        lines.append("")

        # Move mode: kept frame is removed from source, burst-skipped source
        # remains; a second move run must not move/copy anything again.
        move_src = root / "move-card"
        move_dest = root / "MoveEvents"
        move_src.mkdir()
        for name in ("similar_a.jpg", "similar_b.jpg"):
            shutil.copyfile(ROOT / "fixtures" / "bursts" / name, move_src / name)
        m1, _ = run(binary, move_src, move_dest, root / "move1.log", "move")
        mfiles1 = [p.relative_to(move_dest) for p in media_files(move_dest)]
        msrc1 = sorted(p.name for p in move_src.iterdir())
        m2, _ = run(binary, move_src, move_dest, root / "move2.log", "move")
        mfiles2 = [p.relative_to(move_dest) for p in media_files(move_dest)]
        msrc2 = sorted(p.name for p in move_src.iterdir())
        mc1, mc2 = m1["counters"], m2["counters"]
        lines += [
            f"move run1: scanned={mc1['scanned']} moved={mc1['moved']} bursts={mc1['bursts']} files={len(mfiles1)} source={msrc1}",
            f"move run2: scanned={mc2['scanned']} moved={mc2['moved']} transfers={mc2['transferred']} bursts={mc2['bursts']} files={len(mfiles2)} source={msrc2}",
        ]
        move_checks = [
            ("move run1 moved > 0", mc1["moved"] > 0),
            ("move run1 kept source removed, skipped source retained", msrc1 == ["similar_b.jpg"]),
            ("move run2 moved/transferred == 0", mc2["moved"] == 0 and mc2["transferred"] == 0),
            ("move run2 source unchanged", msrc2 == msrc1),
            ("move destination media unchanged", mfiles1 == mfiles2),
        ]
        for name, ok in move_checks:
            lines.append(f"{'PASS' if ok else 'FAIL'}: {name}")
        lines.append("")
        text = "\n".join(lines)
        print(text)
        if args.output:
            args.output.parent.mkdir(parents=True, exist_ok=True)
            args.output.write_text(text + "\n")
        if not all(ok for _, ok in checks + move_checks):
            sys.exit(1)


if __name__ == "__main__":
    main()
