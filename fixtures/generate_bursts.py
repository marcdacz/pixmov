#!/usr/bin/env python3
"""Generate real synthetic fixtures for enhanced burst detection tests.

Output: fixtures/bursts/. Requires ffmpeg (lavfi sources) and exiftool.
"""
import shutil
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent
OUT = ROOT / "bursts"


def ffmpeg(src: str, dst: Path, size: str):
    subprocess.run(
        ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi",
         "-i", src, "-frames:v", "1", "-vf", f"scale={size}", str(dst)],
        check=True,
    )


def tag(path: Path, *args: str):
    subprocess.run(
        ["exiftool", "-overwrite_original", "-q", *args, str(path)],
        check=True,
    )


def main():
    if OUT.exists():
        shutil.rmtree(OUT)
    OUT.mkdir(parents=True)

    # Inferred burst: same camera + same second + same-direction gradient
    # (identical dHash bits, different JPEG bytes because of colour shift).
    a = OUT / "similar_a.jpg"
    b = OUT / "similar_b.jpg"
    ffmpeg("gradients=s=64x48:c0=black:c1=white", a, "64x48")
    ffmpeg("gradients=s=64x48:c0=gray:c1=white", b, "64x48")
    for p in (a, b):
        tag(p, "-Make=BurstCam", "-Model=Model1",
            "-EXIF:DateTimeOriginal=2014:03:04 05:06:07")

    # Same camera + same second but a very different visual pattern.
    d = OUT / "dissimilar.jpg"
    ffmpeg("testsrc2=s=64x48", d, "64x48")
    tag(d, "-Make=BurstCam", "-Model=Model1",
        "-EXIF:DateTimeOriginal=2014:03:04 05:06:07")

    # Same camera and visual pattern as similar_a but outside the 2 s window.
    far = OUT / "far_time.jpg"
    ffmpeg("gradients=s=64x48:c0=black:c1=white", far, "64x48")
    tag(far, "-Make=BurstCam", "-Model=Model1",
        "-EXIF:DateTimeOriginal=2014:03:04 05:06:30")

    # Explicit burst ID: different times and visuals, same Google BurstID.
    ea = OUT / "explicit_a.jpg"
    eb = OUT / "explicit_b.jpg"
    ffmpeg("gradients=s=64x48:c0=blue:c1=white", ea, "32x24")
    ffmpeg("testsrc2=s=128x96", eb, "128x96")
    tag(ea, "-Make=ExplicitCam", "-Model=Ex1",
        "-EXIF:DateTimeOriginal=2010:01:01 01:01:01",
        "-XMP-GCamera:BurstID=BURST-INTEGRATION-1")
    tag(eb, "-Make=ExplicitCam", "-Model=Ex1",
        "-EXIF:DateTimeOriginal=2010:02:02 02:02:02",
        "-XMP-GCamera:BurstID=BURST-INTEGRATION-1")

    # Visual matches without capture dates (mtime fallback -> similar).
    ma = OUT / "missing_a.jpg"
    mb = OUT / "missing_b.jpg"
    ffmpeg("gradients=s=64x48:c0=black:c1=white", ma, "64x48")
    ffmpeg("gradients=s=64x48:c0=gray:c1=white", mb, "64x48")
    for p in (ma, mb):
        tag(p, "-Make=BurstCam", "-Model=Model1")

    print(f"generated burst fixtures in {OUT}")


if __name__ == "__main__":
    main()
