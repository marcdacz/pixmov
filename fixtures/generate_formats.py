#!/usr/bin/env python3
"""Generate the deterministic synthetic media fixture matrix for Pixmov.

Every file is a real, verified container (ffmpeg, macOS sips, or ExifTool),
never a renamed extension. Requires: ffmpeg, sips, exiftool, python3.
"""
import os
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent
FIX = ROOT / "formats"


def run(*args, cwd=None):
    proc = subprocess.run(
        [str(a) for a in args],
        cwd=cwd,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
    )
    if proc.returncode != 0:
        print("command failed:", " ".join(str(a) for a in args), file=sys.stderr)
        print(proc.stdout, proc.stderr, file=sys.stderr)
        raise SystemExit(1)
    return proc


def exif(path, *tags):
    run("exiftool", "-overwrite_original", "-q", *tags, path)


def base_image(name, color="navy"):
    jpg = FIX / f"_{name}.jpg"
    png = FIX / f"_{name}.png"
    run("ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi",
        "-i", f"color=c={color}:s=64x48", "-frames:v", "1", jpg)
    run("ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi",
        "-i", f"color=c={color}:s=64x48", "-frames:v", "1", png)
    tif = FIX / f"_{name}.tif"
    run("sips", "-s", "format", "tiff", jpg, "--out", tif)
    heic = FIX / f"_{name}.heic"
    run("sips", "-s", "format", "heic", jpg, "--out", heic)
    heif = FIX / f"_{name}.heif"
    data = bytearray(heic.read_bytes())
    assert data[4:8] == b"ftyp" and data[8:12] == b"heic"
    data[8:12] = b"mif1"
    data = bytes(data).replace(b"heic", b"mif1")
    heif.write_bytes(data)
    dng = FIX / f"_{name}.dng"
    shutil.copyfile(tif, dng)
    exif(dng, "-DNGVersion=1.4.0.0", "-UniqueCameraModel=Pixmov Probe Camera",
         "-ColorMatrix1=1 0 0 0 1 0 0 0 1")
    return {"jpg": jpg, "jpeg": jpg, "png": png, "heic": heic, "heif": heif,
            "tif": tif, "tiff": tif, "dng": dng}


def photo_set(prefix, color):
    """A distinct base image set per fixture so payloads differ."""
    bases = base_image(prefix, color)
    out = []
    for ext, src in bases.items():
        dst = FIX / f"{prefix}.{ext}"
        shutil.copyfile(src, dst)
        out.append(dst)
    return out


def video(name, container, creation_time):
    out = FIX / name
    args = ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi",
            "-i", "testsrc=size=64x48:rate=10", "-t", "0.5", "-c:v", "libx264",
            "-pix_fmt", "yuv420p"]
    if container == "m4v":
        args += ["-f", "ipod"]
    if creation_time is None:
        args += ["-metadata", "creation_time=0"]
    else:
        args += ["-metadata", f"creation_time={creation_time}"]
    args.append(out)
    run(*args)
    return out


def avi_video(name, date):
    out = FIX / name
    run("ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi",
        "-i", "testsrc=size=64x48:rate=10", "-t", "0.5", "-c:v", "mpeg4",
        "-q:v", "5", "-metadata", f"date={date}", out)
    return out


def legacy_video(name, args):
    out = FIX / name
    run("ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi",
        "-i", "testsrc=size=160x120:rate=10", "-t", "0.5", *args, out)
    return out


def main():
    if FIX.exists():
        shutil.rmtree(FIX)
    FIX.mkdir(parents=True)

    # --- Photos: every allowlisted extension with EXIF DateTimeOriginal+offset.
    # Distinct colors make each format's payload unique.
    colors = {
        "jpg": "navy", "jpeg": "teal", "png": "maroon", "heic": "olive",
        "heif": "purple", "tif": "orange", "tiff": "gray", "dng": "green",
    }
    for ext, color in colors.items():
        src = base_image(f"photo_{ext}", color)[ext if ext != "jpeg" else "jpg"]
        dst = FIX / f"photo_exif.{ext}"
        shutil.copyfile(src, dst)
        exif(dst, "-EXIF:DateTimeOriginal=2012:09:09 07:36:11",
             "-EXIF:OffsetTimeOriginal=+08:00",
             "-EXIF:CreateDate=2011:01:02 03:04:05")

    # --- Photo date-priority and edge cases (JPEG unless stated).
    b = base_image("photo_edge", "red")
    shutil.copyfile(b["jpg"], FIX / "photo_exif_nooffset.jpg")
    exif(FIX / "photo_exif_nooffset.jpg",
         "-EXIF:DateTimeOriginal=2012:09:09 07:36:11",
         "-EXIF:CreateDate=2011:01:02 03:04:05")
    # Remove CreateDate so no-offset DTO is the only valid field.
    exif(FIX / "photo_exif_nooffset.jpg", "-EXIF:CreateDate=",
         "-EXIF:OffsetTimeOriginal=")

    shutil.copyfile(b["jpg"], FIX / "photo_exif_negative_offset.jpg")
    exif(FIX / "photo_exif_negative_offset.jpg",
         "-EXIF:DateTimeOriginal=2012:09:09 07:36:11",
         "-EXIF:OffsetTimeOriginal=-05:00")

    shutil.copyfile(b["jpg"], FIX / "photo_xmp.jpg")
    exif(FIX / "photo_xmp.jpg", "-XMP:DateTimeOriginal=2013:04:05 06:07:08+09:00")

    shutil.copyfile(b["jpg"], FIX / "photo_createdate.jpg")
    exif(FIX / "photo_createdate.jpg", "-EXIF:CreateDate=2011:01:02 03:04:05")

    shutil.copyfile(b["jpg"], FIX / "photo_missing.jpg")

    shutil.copyfile(b["jpg"], FIX / "photo_leap.jpg")
    exif(FIX / "photo_leap.jpg", "-EXIF:DateTimeOriginal=2016:02:29 23:59:59")

    shutil.copyfile(b["png"], FIX / "photo_png_xmp.png")
    exif(FIX / "photo_png_xmp.png", "-XMP:DateTimeOriginal=2014:12:31 23:59:59Z")

    # Malformed / placeholder dates are written raw by byte-patching a valid
    # EXIF block (ExifTool refuses to write invalid dates).
    shutil.copyfile(FIX / "photo_exif.jpg", FIX / "photo_malformed.jpg")
    raw = (FIX / "photo_malformed.jpg").read_bytes()
    assert b"2012:09:09 07:36:11" in raw
    raw = raw.replace(b"2012:09:09 07:36:11", b"2012:99:99 99:99:99", 1)
    (FIX / "photo_malformed.jpg").write_bytes(raw)

    shutil.copyfile(FIX / "photo_exif.jpg", FIX / "photo_zero.jpg")
    raw = (FIX / "photo_zero.jpg").read_bytes()
    raw = raw.replace(b"2012:09:09 07:36:11", b"0000:00:00 00:00:00", 1)
    (FIX / "photo_zero.jpg").write_bytes(raw)

    # --- Videos: real H.264 MOV/MP4/M4V containers.
    # Movie-header creation time is set first (1 day earlier), then Keys or
    # UserData capture date is written so priority is observable.
    mvhd = "2011-01-02T03:04:05Z"
    v = video("video_keys.mov", "mov", mvhd)
    exif(v, "-Keys:CreationDate=2012:09:09 07:36:11+08:00")

    v = video("video_keys.mp4", "mp4", mvhd)
    exif(v, "-Keys:CreationDate=2012:09:09 07:36:11+08:00")

    v = video("video_userdata.m4v", "m4v", mvhd)
    exif(v, "-UserData:DateTimeOriginal=2012:09:09 07:36:11+08:00")

    # Unzoned QuickTime movie-header date: stored as 2012-09-09 07:36:11 UTC.
    video("video_unzoned.mov", "mov", "2012-09-09T07:36:11Z")

    # Zero movie-header date -> ExifTool reports 0000:00:00 00:00:00.
    video("video_missing.mp4", "mp4", None)

    # AVI with RIFF INFO DateCreated (ExifTool reports 2012:09:09T07:36:11).
    avi_video("video_riff.avi", "2012-09-09T07:36:11")

    # Legacy phone / older video containers.
    legacy_video("video_3gp.3gp", ["-c:v", "mpeg4", "-q:v", "5",
        "-metadata", "creation_time=2012-09-09T07:36:11Z"])
    legacy_video("video_3g2.3g2", ["-c:v", "mpeg4", "-q:v", "5",
        "-metadata", "creation_time=2012-09-09T07:36:11Z"])
    legacy_video("video_wmv.wmv", ["-c:v", "wmv2", "-b:v", "500k", "-f", "asf",
        "-metadata", "creation_time=2012-09-09T07:36:11Z"])
    legacy_video("video_mkv.mkv", ["-c:v", "libx264", "-pix_fmt", "yuv420p",
        "-metadata", "creation_time=2012-09-09T07:36:11Z"])
    legacy_video("video_mpeg.mpg", ["-c:v", "mpeg2video", "-b:v", "500k",
        "-metadata", "date=2012-09-09T07:36:11"])
    legacy_video("video_mpeg.mpeg", ["-c:v", "mpeg2video", "-b:v", "500k",
        "-metadata", "date=2012-09-09T07:36:11"])
    legacy_video("video_flv.flv", ["-c:v", "flv", "-f", "flv",
        "-metadata", "date=2012-09-09T07:36:11"])

    # GIF photo (no embedded date; mtime fallback applies).
    gif_base = base_image("photo_gif", "silver")
    run("sips", "-s", "format", "gif", gif_base["png"],
        "--out", FIX / "photo_gif.gif")

    # BMP photo (no embedded date; mtime fallback applies).
    bmp_base = base_image("photo_bmp", "silver")
    run("sips", "-s", "format", "bmp", bmp_base["png"],
        "--out", FIX / "photo_bmp.bmp")

    # Remove temporary base files; only named fixtures remain.
    for p in list(FIX.iterdir()):
        if p.name.startswith("_"):
            p.unlink()

    print(f"generated {len(list(FIX.iterdir()))} fixtures in {FIX}")


if __name__ == "__main__":
    main()
