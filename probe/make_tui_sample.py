#!/usr/bin/env python3
"""Render a static HTML sample of the Pixmov TUI (simulated data) for screenshots."""
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "evidence" / "pm-01e" / "tui-sample.html"
W = 112  # inner width between side borders

C = {
    "reset": "</span>", "dim": '<span class="d">', "cyan": '<span class="c">',
    "green": '<span class="g">', "yellow": '<span class="y">', "mag": '<span class="m">',
    "red": '<span class="r">', "bold": '<span class="b">', "gray": '<span class="gr">',
}


def plain(s):
    return re.sub(r"<[^>]+>", "", s)


def row(content):
    vis = len(plain(content))
    return "│" + content + " " * max(0, W - vis) + "│"


def colored(text, color):
    return C[color] + text + C["reset"]


def line_with(left, right):
    pad = W - len(plain(left)) - len(plain(right))
    return "│" + left + " " * max(1, pad) + right + "│"


import re
lines = []
top_plain = "┌─ pixmov "
top_dashes = W + 2 - len(top_plain) - len(" RUNNING ─┐")
lines.append(top_plain + "─" * top_dashes + " " + colored("RUNNING", "yellow") + " ─┐")
logo = [
    "█▀█ ███ █ █ █▄█ █▀█ █ █",
    "█▀▀  █   █  █ █ █ █ █ █",
    "█   ███ █ █ █ █ █▄█  █ ",
]
info = [
    colored("v0.1.0", "cyan") + "  " + colored("COPY", "cyan") + "  REAL  " + colored("Phase:", "dim") + " Processing",
    colored("Source:", "dim") + " /Volumes/2TB LaCie/Pictures/Camera Roll",
    colored("Dest:  ", "dim") + " /Volumes/2TB Dock/Photos",
]
for i in range(3):
    logo_c = colored(logo[i], "cyan") if i != 2 else colored(logo[i], "cyan")
    lines.append(row(logo_c + "   " + info[i]))
sep = lambda title: "├─ " + title + " " + "─" * (W - len(title) - 3) + "┤"
lines.append(sep("Overall progress"))
bar = "█" * 62 + "░" * 26
lines.append(row(colored(bar, "cyan") + "  68.4%"))
lines.append(row("8,550 / 12,500 entries" + " " * 24 + "ETA ~02m 38s   Elapsed 05m 42s"))
lines.append(sep("Statistics"))
lines.append(row(colored("Copied", "dim") + " " + colored("6,842", "green") + "      " + colored("Duplicates", "dim") + " " + colored("1,205", "yellow") + "      " + colored("Bursts", "dim") + " " + colored("124", "mag") + "      " + colored("Similars", "dim") + " " + colored("12", "cyan")))
lines.append(row(colored("Unsupported", "dim") + " 48      " + colored("Missing date", "dim") + " 20      " + colored("Special", "dim") + " 3      " + colored("Errors", "dim") + " " + colored("5", "red")))
lines.append(row(colored("Bytes copied", "dim") + " " + colored("42.8 GB", "cyan") + "      " + colored("Bytes skipped", "dim") + " 9.7 GB"))
th_plain = "├─ Processing throughput "
th_d = W + 1 - len(th_plain) - len("25.4 files/s ─┤")
lines.append(th_plain + "─" * th_d + " " + colored("25.4 files/s", "cyan") + " ─┤")
spark = [14, 18, 22, 25, 29, 27, 31, 35, 39, 36, 33, 37, 43, 47, 44, 40, 38, 33, 31, 35, 42, 48, 52, 49, 45, 41, 37, 35, 39, 45, 50, 54, 51, 47, 43, 39, 36, 40, 46, 52, 56, 53, 49, 44, 40, 37, 42, 48, 54, 51, 47, 43, 39, 42, 48, 53, 50, 46, 42, 38]
blocks = "▁▂▃▄▅▆▇█"
sp = "".join(blocks[min(7, max(0, (v - 10) // 6))] for v in spark)
lines.append(row(colored(sp, "cyan")))
lines.append(row(colored("files/s", "dim") + " " + colored("25.4", "cyan") + "   " + colored("MB/s", "dim") + " " + colored("128.0", "cyan") + "   " + colored("avg", "dim") + " " + colored("24.8 files/s", "cyan") + "   " + colored("elapsed", "dim") + " " + colored("05m 42s", "cyan") + "   " + colored("ETA", "dim") + " " + colored("~02m 38s", "cyan")))
lines.append(line_with(colored("60s ago", "gray"), colored("Now", "gray")))
la_title = "├─ Live activity  Filter: ALL  Follow: ON "
la_dashes = W + 3 - len(la_title) - 2
lines.append(la_title + "─" * la_dashes + "┤")
entries = [
    ("22:14:00", "BEST-SHOT", "green", "IMG_4821.HEIC  -> 2024/06_Jun/2024-06-15/2024-06-15 22.14.01.heic [basic auto score 82.4 confidence 0.91]"),
    ("22:14:01", "COPY", "green", "IMG_4821.HEIC → 2024/06_Jun/2024-06-15/2024-06-15 22.14.01.heic"),
    ("22:14:01", "DUPLICATE", "yellow", "IMG_4822.JPG → 2024/06_Jun/2024-06-15/2024-06-15 22.14.01.jpg"),
    ("22:14:02", "COPY", "green", "DSC_1024.NEF → 2024/06_Jun/2024-06-15/2024-06-15 22.14.02.dng"),
    ("22:14:02", "BURST", "mag", "IMG_4823.JPG → 2024/06_Jun/2024-06-15/2024-06-15 22.14.02.jpg"),
    ("22:14:03", "SIMILAR", "cyan", "IMG_4828.JPG → 2024/06_Jun/2024-06-15/2024-06-15 22.14.02.jpg"),
    ("22:14:03", "SKIPPED", "gray", "notes.txt [unsupported]"),
    ("22:14:03", "ERROR", "red", "DSC_1025.JPG [METADATA_FAILED] ExifTool could not read file"),
    ("22:14:04", "COPY", "green", "IMG_4830.HEIC → 2024/06_Jun/2024-06-15/2024-06-15 22.14.04.heic"),
]
for t, s, c, rest in entries:
    content = colored(t, "gray") + " " + colored(f"{s:<12}", c) + " " + rest
    lines.append(row(content))
lines.append("├" + "─" * W + "┤")
lines.append(row(colored("↑↓/PgUp/PgDn/Home/End Scroll · F Filter · E Errors · Space Freeze · D Details · ? Help · Q Cancel/Quit", "dim")))
lines.append("└" + "─" * W + "┘")

html = """<!doctype html>
<html><head><meta charset="utf-8"><title>Pixmov TUI sample</title>
<style>
html,body{margin:0;padding:0;background:#05070d;}
body{padding:12px;font-family:"SF Mono","Menlo","Monaco","Courier New",monospace;}
.term{width:max-content;margin:0 auto;background:#0b0f18;border:1px solid #1d2636;border-radius:10px;box-shadow:0 12px 34px rgba(0,0,0,.55);overflow:hidden;}
.bar{height:26px;background:#121826;border-bottom:1px solid #1d2636;display:flex;align-items:center;padding:0 10px;gap:6px;color:#7f8ca6;font-size:10px;}
.dot{width:9px;height:9px;border-radius:50%;display:inline-block;}
pre{margin:0;padding:10px 12px 9px;color:#d5deee;font-size:10px;line-height:1.38;letter-spacing:0;white-space:pre;}
.c{color:#35d0e0}.g{color:#45d483}.y{color:#f6c343}.m{color:#d682ff}.r{color:#ff6b6b}.d{color:#7b8aa6}.gr{color:#8a97ad}.b{font-weight:700}
.note{text-align:center;color:#53607a;font-size:9px;margin-top:6px;}
</style></head><body>
<div class="term"><div class="bar"><span class="dot" style="background:#ff5f57"></span><span class="dot" style="background:#febc2e"></span><span class="dot" style="background:#28c840"></span><span style="margin-left:8px">pixmov — /Volumes/2TB Dock/Photos</span></div>
<pre>""" + "\n".join(lines) + """</pre></div>
<div class="note">Sample dashboard render with simulated data — actual values come from the live engine</div>
</body></html>"""
OUT.write_text(html)
print(OUT)
