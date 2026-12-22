#!/usr/bin/env python3
"""Generate the synthetic section-8 worked-scenario fixture matrix.

Uses real containers from probe/fixtures, padded with trailing bytes to the
sizes used in PIXMOV-SPIKE-PLAN.md section 8. Output: probe/section8/.
"""
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent
FIX = ROOT / "fixtures"
OUT = ROOT / "section8"


def pad_to(src: Path, dst: Path, size: int) -> None:
    data = src.read_bytes()
    assert len(data) <= size, f"{src} is {len(data)} > {size}"
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_bytes(data + b"\x00" * (size - len(data)))


def main() -> None:
    if OUT.exists():
        shutil.rmtree(OUT)
    src = OUT / "card"
    dest = OUT / "Events"

    # A: 3000-byte JPEG, EXIF DateTimeOriginal 2012-09-09 07:36:11 +08:00.
    a = src / "a" / "IMG_0001.JPG"
    pad_to(FIX / "photo_exif.jpg", a, 3000)
    # Same content A under a different name in another folder.
    pad_to(FIX / "photo_exif.jpg", src / "b" / "IMG_0001-copy.jpg", 3000)
    # B: 4000-byte distinct JPEG with the same capture second.
    pad_to(FIX / "photo_exif_nooffset.jpg", src / "b" / "IMG_0002.jpg", 4000)
    # C: 8000-byte MP4 with zero capture date (duplicate of archived copy).
    c = src / "b" / "old.mp4"
    pad_to(FIX / "video_missing.mp4", c, 8000)
    # D: 10000-byte MOV with Keys:CreationDate 2012-09-09 07:36:11 +08:00.
    pad_to(FIX / "video_keys.mov", src / "b" / "clip.MOV", 10000)
    (src / "notes.txt").write_bytes(b"unsupported notes!!\n")  # 20 bytes
    assert (src / "notes.txt").stat().st_size == 20

    # unknown.png: 1200-byte real PNG without capture metadata.
    png_base = OUT / "_base.png"
    subprocess.run(
        [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "color=c=yellow:s=32x32", "-frames:v", "1",
            str(png_base),
        ],
        check=True,
    )
    pad_to(png_base, src / "unknown.png", 1200)
    png_base.unlink()

    # Pre-existing destination duplicate of C under a different folder/name.
    pad_to(c, dest / "misc" / "archived.mp4", 8000)

    print(f"generated section8 fixtures in {OUT}")


if __name__ == "__main__":
    main()
