#!/usr/bin/env python3
"""PTY smoke test/demo for Pixmov's interactive TUI.

Runs the release binary attached to a real pseudo-terminal, verifying:
1. TUI dry run on the worked-import fixture completes, restores the terminal, and
   leaves the readable summary in scrollback.
2. Sending 'q' during a real import requests cancellation and exits 130 with
   an interrupted summary.
Prints a readable ANSI-stripped transcript; pass --output PATH to save it.
"""
import fcntl
import os
import pty
import select
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import termios
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
BIN = ROOT / "target" / "release" / "pixmov"
ANSI_RE = None


def strip_ansi(text: str) -> str:
    import re
    return re.sub(r"\x1b\[[0-9;?]*[ -/]*[@-~]", "", text)


def set_winsize(fd, rows=40, cols=120):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def run_pty(args, cwd, send_q_after=None, timeout=60):
    master, slave = pty.openpty()
    set_winsize(slave)
    env = dict(os.environ)
    env["TERM"] = "xterm-256color"
    env.pop("NO_COLOR", None)
    proc = subprocess.Popen(
        [str(BIN)] + args,
        cwd=str(cwd),
        stdin=slave,
        stdout=slave,
        stderr=slave,
        env=env,
        start_new_session=True,
        close_fds=True,
    )
    os.close(slave)
    buf = bytearray()
    start = time.monotonic()
    sent = False
    while True:
        if send_q_after is not None and not sent and time.monotonic() - start >= send_q_after:
            try:
                os.write(master, b"q")
            except OSError:
                pass
            sent = True
        r, _, _ = select.select([master], [], [], 0.05)
        if r:
            try:
                data = os.read(master, 65536)
            except OSError:
                data = b""
            if data:
                buf.extend(data)
        if proc.poll() is not None:
            # Drain remaining output.
            while True:
                r, _, _ = select.select([master], [], [], 0.05)
                if not r:
                    break
                try:
                    data = os.read(master, 65536)
                except OSError:
                    break
                if not data:
                    break
                buf.extend(data)
            break
        if time.monotonic() - start > timeout:
            proc.kill()
            proc.wait()
            os.close(master)
            raise TimeoutError(f"pixmov PTY run timed out: {args}")
    code = proc.wait()
    os.close(master)
    return code, bytes(buf)


def copy_tree(src: Path, dst: Path):
    shutil.copytree(src, dst, ignore=shutil.ignore_patterns(".DS_Store"))


def main():
    import argparse
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--output", type=Path, help="optional transcript path")
    args = ap.parse_args()
    if not BIN.exists():
        sys.exit(f"missing release binary: {BIN}")
    lines = ["Pixmov TUI PTY smoke transcript", ""]
    work = Path(tempfile.mkdtemp(prefix="pixmov-tui-"))
    try:
        # 1. Dry-run TUI on worked scenario.
        card = work / "card"
        events = work / "Events"
        copy_tree(ROOT / "fixtures" / "worked_import" / "card", card)
        copy_tree(ROOT / "fixtures" / "worked_import" / "Events", events)
        code, raw = run_pty(
            [str(card), str(events), "--dry-run", "--missing-date", "skip", "--output", "tui"],
            work,
        )
        text = strip_ansi(raw.decode("utf-8", "replace"))
        lines.append("=== TUI dry-run (worked-import fixture) ===")
        lines.append(f"exit code: {code}")
        lines.append("contains dashboard sections: "
                     f"brand={'pixmov' in text and '█' in text} progress={'Overall' in text and 'progress' in text} "
                     f"stats={'Statistics' in text} activity={'Live' in text and 'activity' in text}")
        lines.append("contains completion summary: "
                     f"completed={'Pixmov completed successfully' in text} diagnostics={'Index diagnostics' in text}")
        lines.append("ANSI escape sequences present in live draw: " + str("\x1b[" in raw.decode("utf-8", "replace")))
        lines.append("--- scrollback tail (ANSI stripped) ---")
        lines.append(text[-2500:])
        lines.append("")
        assert code == 0, f"TUI dry-run exit {code}"
        assert "Pixmov completed successfully" in text
        assert "Overall" in text and "progress" in text
        assert "Live" in text and "activity" in text

        # 1b. Real TUI import of the worked scenario from start to completion.
        card_real = work / "card-real"
        events_real = work / "Events-real"
        copy_tree(ROOT / "fixtures" / "worked_import" / "card", card_real)
        copy_tree(ROOT / "fixtures" / "worked_import" / "Events", events_real)
        code_real, raw_real = run_pty(
            [str(card_real), str(events_real), "--missing-date", "skip", "--output", "tui"],
            work,
        )
        text_real = strip_ansi(raw_real.decode("utf-8", "replace"))
        lines.append("=== TUI real import completion (worked-import fixture) ===")
        lines.append(f"exit code: {code_real}")
        lines.append("dashboard rendered: "
                     f"brand={'pixmov' in text_real and '█' in text_real} activity={'Live' in text_real and 'activity' in text_real}")
        lines.append("completion summary in scrollback: "
                     f"completed={'Pixmov completed successfully' in text_real} "
                     f"Transferred={'Transferred 3' in text_real}")
        lines.append("--- scrollback tail (ANSI stripped) ---")
        lines.append(text_real[-1200:])
        lines.append("")
        assert code_real == 0, f"TUI real import exit {code_real}"
        assert "Pixmov completed successfully" in text_real and "Transferred 3" in text_real

        # 2. Cancel with q during a longer real import.
        card2 = work / "card2"
        card2.mkdir()
        fixture = ROOT / "fixtures" / "formats" / "photo_exif.jpg"
        for i in range(251):
            shutil.copyfile(fixture, card2 / f"IMG_{i:04d}.jpg")
        events2 = work / "Events2"
        code2, raw2 = run_pty(
            [str(card2), str(events2), "--missing-date", "skip", "--output", "tui"],
            work,
            send_q_after=0.4,
        )
        text2 = strip_ansi(raw2.decode("utf-8", "replace"))
        lines.append("=== TUI q cancellation during real import (251 photos) ===")
        lines.append(f"exit code: {code2}")
        lines.append("contains interrupted summary: " + str("Pixmov interrupted" in text2))
        lines.append("contains terminal-restored summary tail:")
        lines.append(text2[-1500:])
        lines.append("")
        assert code2 == 130, f"TUI cancel exit {code2} (expected 130)"
        assert "Pixmov interrupted" in text2
    finally:
        shutil.rmtree(work, ignore_errors=True)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text("\n".join(lines) + "\n")
    print("\n".join(lines[:18]))


if __name__ == "__main__":
    main()
