#!/usr/bin/env python3
"""Generate the synthetic worked-import fixture matrix.

Uses real containers from fixtures/formats, padded with trailing bytes to the
sizes used by the worked-import integration tests. Output: fixtures/worked_import/.
"""
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent
FIX = ROOT / "formats"
OUT = ROOT / "worked_import"


def pad_to(src: Path, dst: Path, size: int) -> None:
    data = src.read_bytes()
    assert len(data) <= size, f"{src} is {len(data)} > {size}"
    dst.parent.mkdir(parents=True, exist_ok=True)
    dst.write_bytes(data + b"\x00" * (size - len(data)))


def main() -> None:
    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir(parents=True, exist_ok=True)
    src = OUT / "card"
    dest = OUT / "Events"

    # A: 3000-byte textured JPEG, EXIF DateTimeOriginal 2012-09-09 07:36:11 +08:00.
    base_a = OUT / "_base_a.jpg"
    subprocess.run(
        [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "gradients=s=64x48:c0=black:c1=white",
            "-frames:v", "1", str(base_a),
        ],
        check=True,
    )
    subprocess.run(
        [
            "exiftool", "-overwrite_original", "-q",
            "-EXIF:DateTimeOriginal=2012:09:09 07:36:11",
            "-EXIF:OffsetTimeOriginal=+08:00", str(base_a),
        ],
        check=True,
    )
    a = src / "a" / "IMG_0001.JPG"
    pad_to(base_a, a, 3000)
    # Same content A under a different name in another folder.
    pad_to(base_a, src / "b" / "IMG_0001-copy.jpg", 3000)
    base_a.unlink()

    # B: 4000-byte visually distinct textured JPEG with the same capture second.
    base_b = OUT / "_base_b.jpg"
    subprocess.run(
        [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "testsrc2=s=64x48", "-frames:v", "1",
            str(base_b),
        ],
        check=True,
    )
    subprocess.run(
        [
            "exiftool", "-overwrite_original", "-q",
            "-EXIF:DateTimeOriginal=2012:09:09 07:36:11", str(base_b),
        ],
        check=True,
    )
    pad_to(base_b, src / "b" / "IMG_0002.jpg", 4000)
    base_b.unlink()

    # C: 8000-byte MP4 with zero capture date (duplicate of archived copy).
    c = src / "b" / "old.mp4"
    pad_to(FIX / "video_missing.mp4", c, 8000)
    # D: 10000-byte MOV with Keys:CreationDate 2012-09-09 07:36:11 +08:00.
    pad_to(FIX / "video_keys.mov", src / "b" / "clip.MOV", 10000)
    (src / "notes.txt").write_bytes(b"unsupported notes!!\n")  # 20 bytes
    assert (src / "notes.txt").stat().st_size == 20

    # unknown.png: 1200-byte textured PNG without capture metadata.
    png_base = OUT / "_base.png"
    subprocess.run(
        [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-f", "lavfi", "-i", "smptebars=s=64x48", "-frames:v", "1",
            str(png_base),
        ],
        check=True,
    )
    pad_to(png_base, src / "unknown.png", 1200)
    png_base.unlink()

    # Pre-existing destination duplicate of C under a different folder/name.
    pad_to(c, dest / "misc" / "archived.mp4", 8000)

    print(f"generated worked_import fixtures in {OUT}")


if __name__ == "__main__":
    main()
