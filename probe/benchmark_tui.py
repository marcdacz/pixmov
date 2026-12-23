#!/usr/bin/env python3
"""Compare plain vs TUI presentation overhead under a real pseudo-terminal.

Both modes process the same synthetic source with the same release binary and
run under /usr/bin/time -l. Output: evidence/pm-01e/tui-benchmark.txt.
"""
import fcntl
import os
import pty
import re
import select
import shutil
import struct
import subprocess
import tempfile
import termios
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BIN = ROOT / "target" / "release" / "pixmov"
OUT = ROOT / "evidence" / "pm-01e" / "tui-benchmark.txt"
FILES = [
    ROOT / "probe/section8/card/a/IMG_0001.JPG",
    ROOT / "probe/section8/card/b/IMG_0002.jpg",
    ROOT / "probe/section8/card/b/clip.MOV",
    ROOT / "probe/section8/card/unknown.png",
    ROOT / "probe/section8/card/notes.txt",
]
COPIES = 50  # 250 source entries


def set_winsize(fd, rows=40, cols=120):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def run_pty(cmd, cwd):
    master, slave = pty.openpty()
    set_winsize(slave)
    env = dict(os.environ)
    env["TERM"] = "xterm-256color"
    start = time.monotonic()
    proc = subprocess.Popen(
        cmd, cwd=str(cwd), stdin=slave, stdout=slave, stderr=slave,
        env=env, start_new_session=True, close_fds=True,
    )
    os.close(slave)
    while True:
        r, _, _ = select.select([master], [], [], 0.05)
        if r:
            try:
                os.read(master, 65536)
            except OSError:
                pass
        if proc.poll() is not None:
            break
    elapsed = time.monotonic() - start
    os.close(master)
    return proc.wait(), elapsed


def parse_time(path):
    text = path.read_text() if path.exists() else ""
    out = {}
    for key, pat in [
        ("user", r"([\d.]+)\s+user"),
        ("sys", r"([\d.]+)\s+sys"),
        ("peak_rss_bytes", r"(\d+)\s+maximum resident set size"),
    ]:
        m = re.search(pat, text)
        if m:
            out[key] = float(m.group(1)) if key != "peak_rss_bytes" else int(m.group(1))
    return out


def main():
    if not BIN.exists():
        raise SystemExit(f"missing release binary: {BIN}")
    work = Path(tempfile.mkdtemp(prefix="pixmov-tui-bench-"))
    try:
        src = work / "card"
        src.mkdir()
        for c in range(COPIES):
            for i, f in enumerate(FILES):
                shutil.copyfile(f, src / f"c{c:02d}_{i}_{f.name}")
        report = [
            "Pixmov TUI vs plain presentation overhead benchmark",
            f"source_entries: {COPIES * len(FILES)} (synthetic copies from section-8 fixtures)",
            "workload: dry-run (--missing-date skip --keep-bursts), same release binary, real PTY 120x40",
            "timing: Python wall clock + /usr/bin/time -l user/sys CPU and peak RSS",
            "",
        ]
        for mode in ("plain", "tui"):
            tfile = work / f"time-{mode}.txt"
            dest = work / f"Events-{mode}"
            cmd = [
                "/usr/bin/time", "-l", "-o", str(tfile), str(BIN),
                str(src), str(dest), "--dry-run", "--missing-date", "skip",
                "--keep-bursts", "--output", mode,
            ]
            code, wall = run_pty(cmd, work)
            tm = parse_time(tfile)
            rss_mb = tm.get("peak_rss_bytes", 0) / (1024 * 1024)
            report.append(f"=== {mode} (exit {code}) ===")
            report.append(f"wall_seconds: {wall:.3f}")
            report.append(f"user_seconds: {tm.get('user', 0):.3f}")
            report.append(f"sys_seconds: {tm.get('sys', 0):.3f}")
            report.append(f"cpu_seconds: {tm.get('user', 0) + tm.get('sys', 0):.3f}")
            report.append(f"peak_rss_mb: {rss_mb:.2f}")
            report.append(f"entries_per_sec: {COPIES * len(FILES) / wall:.1f}")
            report.append("")
            if code != 0:
                raise SystemExit(f"{mode} run exited {code}")
        OUT.write_text("\n".join(report) + "\n")
        print("\n".join(report))
    finally:
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    main()
