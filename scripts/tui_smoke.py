#!/usr/bin/env python3
"""PTY smoke test/demo for Pixmov's interactive TUI.

Runs the release binary attached to a real pseudo-terminal, verifying:
1. TUI dry run on the worked-import fixture completes, restores the terminal, and
   leaves the readable summary in scrollback.
2. Sending 'q' during a real import requests cancellation and exits 130 with
   an interrupted summary.
Each scenario also verifies terminal restoration: termios attributes are
captured before the child starts and after it exits, and the raw output must
contain the crossterm cursor-show (\\x1b[?25h) and leave-alternate-screen
(\\x1b[?1049l) escapes. Prints a readable ANSI-stripped transcript; pass
--output PATH to save it.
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
# crossterm Show / LeaveAlternateScreen byte sequences (csi! macro output).
CURSOR_SHOW = b"\x1b[?25h"
LEAVE_ALT_SCREEN = b"\x1b[?1049l"


def strip_ansi(text: str) -> str:
    import re
    return re.sub(r"\x1b\[[0-9;?]*[ -/]*[@-~]", "", text)


def set_winsize(fd, rows=40, cols=120):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def run_pty(args, cwd, send_q_after=None, timeout=60):
    """Run BIN attached to a PTY; return (code, raw, restored, before, after).

    Termios attributes are captured on the slave fd before spawning and again
    after the child exits and its output is drained. `restored` is True when
    the full attribute tuple is unchanged (the child may still have mutated
    only the four control-flag fields if the comparison below is relaxed).
    The child is killed and reaped, and both PTY fds closed, on every path.
    """
    master, slave = pty.openpty()
    proc = None
    try:
        set_winsize(slave)
        before = termios.tcgetattr(slave)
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
                raise TimeoutError(f"pixmov PTY run timed out: {args}")
        code = proc.wait()
        # The child has exited and its output is drained; the slave fd is
        # still open, so the final termios state is readable here.
        after = termios.tcgetattr(slave)
        restored = list(before) == list(after)
        return code, bytes(buf), restored, before, after
    finally:
        if proc is not None:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
            try:
                os.close(master)
            except OSError:
                pass
            try:
                os.close(slave)
            except OSError:
                pass


def append_terminal_checks(lines, raw, restored, before, after):
    """Record terminal-restoration booleans for one scenario; return (cursor, alt)."""
    cursor_show = CURSOR_SHOW in raw
    leave_alt = LEAVE_ALT_SCREEN in raw
    flags_equal = tuple(before[:4]) == tuple(after[:4])
    lines.append(f"termios restored: {restored} "
                 f"(lflag before=0x{before[3]:x} after=0x{after[3]:x}, "
                 f"iflag/oflag/cflag/lflag equal: {flags_equal}, full attributes equal: {restored})")
    lines.append(f"cursor show sequence: {cursor_show}")
    lines.append(f"leave alternate screen sequence: {leave_alt}")
    return cursor_show, leave_alt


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
        code, raw, restored, before, after = run_pty(
            [str(card), str(events), "--dry-run", "--missing-date", "skip", "--output", "tui"],
            work,
        )
        text = strip_ansi(raw.decode("utf-8", "replace"))
        lines.append("=== TUI dry-run (worked-import fixture) ===")
        lines.append(f"exit code: {code}")
        cursor_show, leave_alt = append_terminal_checks(lines, raw, restored, before, after)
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
        assert restored is True, "TUI dry-run did not restore terminal attributes"
        assert cursor_show and leave_alt, (
            f"TUI dry-run missing terminal escapes (cursor show={cursor_show}, "
            f"leave alternate screen={leave_alt})")
        assert "Pixmov completed successfully" in text
        assert "Overall" in text and "progress" in text
        assert "Live" in text and "activity" in text

        # 1b. Real TUI import of the worked scenario from start to completion.
        card_real = work / "card-real"
        events_real = work / "Events-real"
        copy_tree(ROOT / "fixtures" / "worked_import" / "card", card_real)
        copy_tree(ROOT / "fixtures" / "worked_import" / "Events", events_real)
        code_real, raw_real, restored_real, before_real, after_real = run_pty(
            [str(card_real), str(events_real), "--missing-date", "skip", "--output", "tui"],
            work,
        )
        text_real = strip_ansi(raw_real.decode("utf-8", "replace"))
        lines.append("=== TUI real import completion (worked-import fixture) ===")
        lines.append(f"exit code: {code_real}")
        cursor_real, alt_real = append_terminal_checks(lines, raw_real, restored_real, before_real, after_real)
        lines.append("dashboard rendered: "
                     f"brand={'pixmov' in text_real and '█' in text_real} activity={'Live' in text_real and 'activity' in text_real}")
        lines.append("completion summary in scrollback: "
                     f"completed={'Pixmov completed successfully' in text_real} "
                     f"Transferred={'Transferred 3' in text_real}")
        lines.append("--- scrollback tail (ANSI stripped) ---")
        lines.append(text_real[-1200:])
        lines.append("")
        assert code_real == 0, f"TUI real import exit {code_real}"
        assert restored_real is True, "TUI real import did not restore terminal attributes"
        assert cursor_real and alt_real, (
            f"TUI real import missing terminal escapes (cursor show={cursor_real}, "
            f"leave alternate screen={alt_real})")
        assert "Pixmov completed successfully" in text_real and "Transferred 3" in text_real

        # 2. Cancel with q during a longer real import.
        card2 = work / "card2"
        card2.mkdir()
        fixture = ROOT / "fixtures" / "formats" / "photo_exif.jpg"
        for i in range(251):
            shutil.copyfile(fixture, card2 / f"IMG_{i:04d}.jpg")
        events2 = work / "Events2"
        code2, raw2, restored2, before2, after2 = run_pty(
            [str(card2), str(events2), "--missing-date", "skip", "--output", "tui"],
            work,
            send_q_after=0.4,
        )
        text2 = strip_ansi(raw2.decode("utf-8", "replace"))
        lines.append("=== TUI q cancellation during real import (251 photos) ===")
        lines.append(f"exit code: {code2}")
        cursor2, alt2 = append_terminal_checks(lines, raw2, restored2, before2, after2)
        lines.append("contains interrupted summary: " + str("Pixmov interrupted" in text2))
        lines.append("contains terminal-restored summary tail:")
        lines.append(text2[-1500:])
        lines.append("")
        assert code2 == 130, f"TUI cancel exit {code2} (expected 130)"
        assert restored2 is True, "TUI q cancellation did not restore terminal attributes"
        assert cursor2 and alt2, (
            f"TUI q cancellation missing terminal escapes (cursor show={cursor2}, "
            f"leave alternate screen={alt2})")
        assert "Pixmov interrupted" in text2
    finally:
        shutil.rmtree(work, ignore_errors=True)
    if args.output:
        args.output.parent.mkdir(parents=True, exist_ok=True)
        args.output.write_text("\n".join(lines) + "\n")
    print("\n".join(lines[:18]))


if __name__ == "__main__":
    main()
