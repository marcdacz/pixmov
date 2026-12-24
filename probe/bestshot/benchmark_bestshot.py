#!/usr/bin/env python3
"""Benchmark basic/smart best-shot selection on a 10-frame 11.25 MP burst.

Requires ffmpeg, exiftool, and a built pixmov release binary (PIXMOV_BIN or
target/release/pixmov). Uses the public-domain sample portrait by default.
Run from the repository root:
    python3 probe/bestshot/benchmark_bestshot.py
"""
import os
import re
import statistics
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BIN = Path(os.environ.get("PIXMOV_BIN", ROOT / "target/release/pixmov"))
SAMPLE = ROOT / "probe/bestshot/samples/jonny_kim_open.jpg"
RUNS = int(os.environ.get("PIXMOV_BENCH_RUNS", "5"))


def run(cmd):
    return subprocess.run(cmd, check=True, text=True, capture_output=True)


def make_burst(root):
    src = root / "src"
    dest = root / "dest"
    src.mkdir()
    dest.mkdir()
    for i in range(10):
        out = src / f"f{i}.jpg"
        vf = "scale=3000:3750:flags=bicubic"
        if i:
            vf += f",eq=brightness=0.{i * 2:02d}:contrast=0.85"
        run(["ffmpeg", "-loglevel", "error", "-y", "-i", str(SAMPLE),
             "-vf", vf, "-q:v", "3", str(out)])
        run(["exiftool", "-overwrite_original", "-MakerNotes:all=", "-all=", str(out)])
        run(["exiftool", "-overwrite_original",
             "-DateTimeOriginal=2017:08:22 10:00:10",
             "-CreateDate=2017:08:22 10:00:10",
             f"-SubSecTimeOriginal={i}",
             "-Make=NASA", "-Model=DemoCam", "-SerialNumber=X1", str(out)])
    return src, dest


def run_mode(src, dest, mode):
    times, rss, selected = [], [], None
    for _ in range(RUNS):
        proc = subprocess.run(
            ["/usr/bin/time", "-l", str(BIN), str(src), str(dest),
             "--best-shot", mode, "--dry-run", "--output", "plain"],
            text=True, capture_output=True,
        )
        if proc.returncode != 0:
            raise RuntimeError(proc.stderr)
        m = re.search(r"BEST-SHOT .* selected=(\S+).* score=([0-9.]+)", proc.stdout)
        if m:
            selected = (m.group(1), float(m.group(2)))
        times.append(float(re.search(r"([0-9.]+) real", proc.stderr).group(1)))
        rss.append(int(re.search(r"(\d+) +maximum resident set size", proc.stderr).group(1)))
    return times, rss, selected


def main():
    if not BIN.exists():
        sys.exit(f"missing binary: {BIN}")
    with tempfile.TemporaryDirectory(prefix="pixmov-bestshot-bench-") as td:
        src, dest = make_burst(Path(td))
        for mode in ("basic", "smart"):
            times, rss, selected = run_mode(src, dest, mode)
            ordered = sorted(times)
            p95 = ordered[min(len(ordered) - 1, int(round(0.95 * (len(ordered) - 1))))]
            print(f"{mode}: runs={RUNS} median={statistics.median(times):.2f}s "
                  f"min={min(times):.2f}s max={max(times):.2f}s p95={p95:.2f}s "
                  f"peak_rss={max(rss)/1e6:.1f}MB selected={selected[0]} score={selected[1]}")


if __name__ == "__main__":
    main()
