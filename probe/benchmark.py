#!/usr/bin/env python3
"""PM-01E E3 benchmark: 100,000-entry destination index + large test video.

Phases (all through the compiled release CLI, real filesystem):
  cold     - destination has 100,000 nested media files, no SQLite index;
             import a 64 MiB video (destination scan inserts 100k rows).
  populate - import a 468-byte valid JPEG matching the synthetic size;
             hashes all 100,000 uncached destination candidates and caches
             their BLAKE3 digests (SQL-only-ish scalability measurement).
  warm     - import a 64 MiB duplicate of the copied video with a warm cache;
             default lookup must read zero destination payload bytes.
  strict   - import another 64 MiB duplicate with --verify-duplicates;
             byte-compares only the matched destination file.

The synthetic archive files are tiny; actual media throughput is represented
by the 64 MiB video copies, while the 100k-file phases measure scan/index cost.
"""
import argparse
import json
import os
import platform
import re
import shutil
import stat
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BIN = ROOT / "target" / "release" / "pixmov"
FIX = ROOT / "probe" / "fixtures"
SMALL_SIZE = 468          # photo_exif.jpg size
NESTED_GROUPS = 100
FILES_PER_GROUP = 1000    # 100,000 archive media files
DEST_INITIAL_FILES = NESTED_GROUPS * FILES_PER_GROUP
VIDEO_BYTES = 64 * 1024 * 1024


def run(cmd, **kwargs):
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          text=True, **kwargs)
    return proc


def timed_pixmov(args, workdir):
    """Run release pixmov under /usr/bin/time -l, returning metrics."""
    time_file = workdir / "time.txt"
    cmd = ["/usr/bin/time", "-l", "-o", str(time_file), str(BIN)] + [str(a) for a in args]
    start = time.perf_counter()
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    elapsed = time.perf_counter() - start
    time_text = time_file.read_text() if time_file.exists() else ""
    rss_bytes = None
    m = re.search(r"(\d+)\s+maximum resident set size", time_text)
    if m:
        rss_bytes = int(m.group(1))
    return {
        "code": proc.returncode,
        "stdout": proc.stdout,
        "stderr": proc.stderr,
        "elapsed_s": elapsed,
        "peak_rss_bytes": rss_bytes,
    }


def parse_diagnostics(stdout):
    keys = {
        "Destination media paths inspected": "destination_paths_inspected",
        "Cached digests reused during refresh": "cached_digests_reused",
        "Destination digests newly computed": "destination_digests_computed",
        "Source payload bytes read for preflight hashing": "source_hash_bytes_read",
        "Destination payload bytes read for duplicate hashing": "destination_hash_bytes_read",
        "Strict comparison bytes read from destination": "strict_compare_bytes_read",
        "New copy verification bytes read": "copy_verify_bytes_read",
        "Bytes transferred": "bytes_transferred",
        "Bytes planned": "bytes_planned",
        "Scanned": "scanned",
        "Transferred": "transferred",
        "Duplicates": "duplicates",
        "Failed": "failed",
        "Run errors": "run_errors",
        "Index diagnostics": None,
        "Status": "status",
    }
    out = {}
    for line in stdout.splitlines():
        if ":" not in line:
            continue
        key, val = line.split(":", 1)
        key = key.strip()
        if key in keys:
            name = keys[key]
            if name is None:
                continue
            val = val.strip()
            if name == "status":
                out[name] = val
            else:
                m = re.match(r"(\d+)", val)
                if m:
                    out[name] = int(m.group(1))
    return out


def make_archive(dest: Path):
    """Create 100,000 nested media files with unique 468-byte contents."""
    for g in range(NESTED_GROUPS):
        gdir = dest / "archive" / f"g{g:03d}"
        gdir.mkdir(parents=True, exist_ok=True)
        for i in range(FILES_PER_GROUP):
            idx = g * FILES_PER_GROUP + i
            content = f"{idx:016d}".encode() + b"\x00" * (SMALL_SIZE - 16)
            (gdir / f"f{idx:06d}.jpg").write_bytes(content)


def env_text():
    versions = []
    tools = [
        ("rustc", ["rustc", "--version"]),
        ("cargo", ["cargo", "--version"]),
        ("cargo-llvm-cov", ["cargo", "llvm-cov", "--version"]),
        ("exiftool", ["exiftool", "-ver"]),
    ]
    for name, cmd in tools:
        p = run(cmd)
        versions.append(f"{name}: {(p.stdout or p.stderr).strip()}")
    return "\n".join([
        f"date_utc: {time.strftime('%Y-%m-%dT%H:%M:%SZ', time.gmtime())}",
        f"host: {platform.platform()} {platform.machine()}",
        *versions,
        f"video_bytes: {VIDEO_BYTES}",
        f"archive_files: {DEST_INITIAL_FILES}",
        f"archive_file_bytes: {SMALL_SIZE}",
    ])


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--output", default=str(ROOT / "evidence" / "pm-01e" / "benchmark.txt"))
    ap.add_argument("--keep", action="store_true")
    args = ap.parse_args()

    if not BIN.exists():
        sys.exit(f"missing release binary: {BIN} (run cargo build --workspace --release)")

    work = Path(tempfile.mkdtemp(prefix="pixmov-bench-"))
    report = []
    report.append("Pixmov E3 benchmark (synthetic collection + large test video)")
    report.append(env_text())
    report.append("")

    try:
        dest = work / "Events"
        dest.mkdir()
        archive_start = time.perf_counter()
        make_archive(dest)
        archive_elapsed = time.perf_counter() - archive_start
        report.append(f"fixture_creation: {archive_elapsed:.3f}s for {DEST_INITIAL_FILES} files")

        # Source media.
        big_bytes = (FIX / "video_keys.mp4").read_bytes()
        big_bytes = big_bytes + b"\x00" * (VIDEO_BYTES - len(big_bytes))
        src_cold = work / "card-cold"; src_cold.mkdir()
        (src_cold / "big.mp4").write_bytes(big_bytes)

        small_bytes = (FIX / "photo_malformed.jpg").read_bytes()
        assert len(small_bytes) == SMALL_SIZE
        src_pop = work / "card-populate"; src_pop.mkdir()
        (src_pop / "candidate.jpg").write_bytes(small_bytes)

        src_warm = work / "card-warm"; src_warm.mkdir()
        (src_warm / "big-copy.mp4").write_bytes(big_bytes)
        src_strict = work / "card-strict"; src_strict.mkdir()
        (src_strict / "big-copy2.mp4").write_bytes(big_bytes)

        index_path = dest / ".pixmov" / "index.sqlite3"

        def phase(name, src, extra, files_expected):
            res = timed_pixmov([src, dest, "--verbose"] + extra, work)
            diag = parse_diagnostics(res["stdout"])
            stats = {
                "phase": name,
                "exit_code": res["code"],
                "elapsed_s": round(res["elapsed_s"], 4),
                "peak_rss_mb": round(res["peak_rss_bytes"] / (1024 * 1024), 2)
                if res["peak_rss_bytes"] is not None else None,
                "files_per_sec_dest_scan": round(
                    diag.get("destination_paths_inspected", 0) / res["elapsed_s"], 1)
                if res["elapsed_s"] > 0 else None,
                "index_bytes": index_path.stat().st_size if index_path.exists() else None,
                "dest_media_files_after": files_expected,
                "diagnostics": diag,
            }
            report.append(json.dumps(stats, indent=2, sort_keys=True))
            report.append("")
            return res, diag

        cold_res, cold = phase("cold", src_cold, ["--log-file", work / "cold.log"],
                               DEST_INITIAL_FILES + 1)
        assert cold_res["code"] == 0, cold_res["stderr"] + cold_res["stdout"][-2000:]

        pop_res, pop = phase("populate-digests", src_pop, ["--log-file", work / "pop.log"],
                             DEST_INITIAL_FILES + 2)
        assert pop_res["code"] == 0, pop_res["stderr"] + pop_res["stdout"][-2000:]

        warm_res, warm = phase("warm-default-duplicate", src_warm,
                               ["--log-file", work / "warm.log"],
                               DEST_INITIAL_FILES + 2)
        assert warm_res["code"] == 0, warm_res["stderr"] + warm_res["stdout"][-2000:]

        strict_res, strict = phase("warm-strict-duplicate", src_strict,
                                   ["--verify-duplicates", "--log-file", work / "strict.log"],
                                   DEST_INITIAL_FILES + 2)
        assert strict_res["code"] == 0, strict_res["stderr"] + strict_res["stdout"][-2000:]

        # Key invariants.
        checks = {
            "cold_transferred_bytes": cold.get("bytes_transferred") == VIDEO_BYTES,
            "cold_dest_paths_inspected": cold.get("destination_paths_inspected") == DEST_INITIAL_FILES,
            "populate_all_candidates_hashed":
                pop.get("destination_digests_computed") == DEST_INITIAL_FILES
                and pop.get("destination_hash_bytes_read") == DEST_INITIAL_FILES * SMALL_SIZE,
            "warm_default_zero_destination_reads":
                warm.get("destination_hash_bytes_read") == 0
                and warm.get("strict_compare_bytes_read") == 0
                and warm.get("copy_verify_bytes_read") == 0
                and warm.get("bytes_transferred") == 0,
            "warm_cached_digests_reused":
                warm.get("cached_digests_reused") == DEST_INITIAL_FILES + 2,
            "warm_default_one_source_read": warm.get("source_hash_bytes_read") == VIDEO_BYTES,
            "strict_reads_only_matched_candidate":
                strict.get("strict_compare_bytes_read") == VIDEO_BYTES
                and strict.get("destination_hash_bytes_read") == 0
                and strict.get("copy_verify_bytes_read") == 0,
            "copy_verification_bytes": cold.get("copy_verify_bytes_read") == VIDEO_BYTES,
            "bounded_memory_under_256mb": all(
                r["peak_rss_bytes"] is not None and r["peak_rss_bytes"] < 256 * 1024 * 1024
                for r in (cold_res, pop_res, warm_res, strict_res)),
        }
        report.append("INVARIANTS")
        for k, v in checks.items():
            report.append(f"  {k}: {'PASS' if v else 'FAIL'}")
        report.append("  bounded_memory_note: peak RSS measured with /usr/bin/time -l "
                      "while copying/hashing a 64 MiB video; bounded 64 KiB streaming buffers.")
        report.append("")
        report.append("LOGS")
        for logname in ("cold.log", "pop.log", "warm.log", "strict.log"):
            p = work / logname
            if p.exists():
                report.append(f"--- {logname} ---")
                report.append(p.read_text())
        out = Path(args.output)
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text("\n".join(report) + "\n")
        print("\n".join(report[: len(report) - sum(len((work / n).read_text().splitlines()) + 2
              for n in ("cold.log", "pop.log", "warm.log", "strict.log") if (work / n).exists())]))
        if not all(checks.values()):
            sys.exit(1)
    finally:
        if not args.keep:
            shutil.rmtree(work, ignore_errors=True)
        else:
            print(f"kept benchmark workspace: {work}")


if __name__ == "__main__":
    main()
