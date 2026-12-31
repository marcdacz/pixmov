#!/usr/bin/env python3
"""Validate pixmov import behavior on FAT32 and exFAT filesystems.

Runs the transfer scenarios of the FAT32/exFAT support work against a real
mounted FAT32 or exFAT filesystem: worked-import copy and rerun, dry run,
move mode, AppleDouble sidecar sources, corrupt index recovery,
case-insensitive collisions, clean-source-duplicates, a unicode nested
template with mtime preservation at FAT32's 2-second timestamp granularity,
and in-place copy and move publication.

Without --mounted-dir on macOS, the script creates two 128m UDIF disk
images (FAT32 and exFAT) with hdiutil, attaches them at private mount
points, validates each, and always detaches them again. On other platforms
pass --mounted-dir with --filesystem fat32 or exfat pointing at an already
mounted directory (for example a loop mounted Linux image).

Prints a transcript including the filesystem label and one OK line per
scenario; pass --output PATH to save it. Exits 0 when every scenario
passes and 1 on the first failure, printing the failing command's stdout
and stderr tails.
"""
from __future__ import annotations

import argparse
import os
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
FIXTURES = ROOT / "fixtures"

FAT32 = "fat32"
EXFAT = "exfat"
# hdiutil "-fs" name and "-volname" value per filesystem label.
IMAGE_SPECS = {
    FAT32: ("MS-DOS FAT32", "PIXFAT32"),
    EXFAT: ("ExFAT", "PIXEXFAT"),
}
IMAGE_SIZE = "128m"
# Source mtime used by the mtime preservation scenario. FAT32 timestamps
# have 2-second granularity, so the check allows a 2-second tolerance.
MTIME_EPOCH = 1_400_000_000
MTIME_TOLERANCE_SECONDS = 2.0
# Default-template target directory and file name for the fixture capture
# date 2012-09-09 07:36:11 used by several scenarios.
WORKED_TARGET_DIR = "2012/09_Sep/2012-09-09"
PHOTO_TARGET_NAME = "2012-09-09 07.36.11.jpg"
# Staging files are named ".pixmov-stage-<random>"; none may remain.
STAGE_PREFIX = ".pixmov-stage-"


class ValidationFailure(Exception):
    """A scenario assertion failed; the message carries transcript detail."""


class ToolFailure(Exception):
    """A required external tool (hdiutil and friends) failed."""


def tail_text(text: str, limit: int = 40) -> str:
    lines = text.splitlines()
    return "\n".join(lines[-limit:]) if lines else "(empty)"


def run_tool(cmd, context):
    """Run an external command, raising ToolFailure with output tails on error."""
    proc = subprocess.run(cmd, capture_output=True, text=True)
    if proc.returncode != 0:
        raise ToolFailure(
            f"{context}: command exited {proc.returncode}: {' '.join(cmd)}\n"
            f"stdout tail:\n{tail_text(proc.stdout)}\n"
            f"stderr tail:\n{tail_text(proc.stderr)}"
        )
    return proc


def snapshot_tree(root: Path):
    """Map every file under root to bytes, keyed by posix relative path."""
    files = {}
    for path in sorted(root.rglob("*")):
        if path.is_file():
            files[path.relative_to(root).as_posix()] = path.read_bytes()
    return files


def media_snapshot(root: Path):
    """Snapshot root excluding .pixmov state and AppleDouble-style sidecars."""
    files = {}
    for path in sorted(root.rglob("*")):
        if not path.is_file():
            continue
        relative = path.relative_to(root)
        if ".pixmov" in relative.parts or path.name.startswith("._"):
            continue
        files[relative.as_posix()] = path.read_bytes()
    return files


def require_no_stage_files(root: Path, context: str) -> None:
    leftovers = [
        path.relative_to(root).as_posix()
        for path in sorted(root.rglob("*"))
        if path.is_file() and path.name.startswith(STAGE_PREFIX)
    ]
    if leftovers:
        raise ValidationFailure(
            f"{context}: leftover staging files under {root}: {leftovers}"
        )


def copy_tree(source: Path, destination: Path) -> None:
    shutil.copytree(source, destination, ignore=shutil.ignore_patterns(".DS_Store", "._*"))


def fixture(relative: str) -> Path:
    return FIXTURES / relative


class Validator:
    """Runs pixmov against one mounted filesystem and records the transcript."""

    def __init__(self, binary: Path):
        self.binary = str(binary)
        self.lines = []
        self.host_root = Path(tempfile.mkdtemp(prefix="pixmov-fs-host-"))

    def log(self, text: str = "") -> None:
        self.lines.append(text)
        print(text)

    def section(self, title: str) -> None:
        self.log("")
        self.log(f"=== {title} ===")

    def host_dir(self, name: str) -> Path:
        path = self.host_root / name
        path.mkdir(parents=True, exist_ok=True)
        return path

    def host_new_dir(self, name: str) -> Path:
        """A fresh host path for shutil.copytree, which creates the target."""
        return self.host_root / name

    def reset_host_root(self) -> None:
        """Start a clean host scratch tree (one per mounted filesystem)."""
        shutil.rmtree(self.host_root, ignore_errors=True)
        self.host_root = Path(tempfile.mkdtemp(prefix="pixmov-fs-host-"))

    def run_pixmov(self, args, expect_rc: int, context: str):
        cmd = [self.binary] + [str(arg) for arg in args]
        proc = subprocess.run(cmd, capture_output=True, text=True)
        if proc.returncode != expect_rc:
            raise ValidationFailure(
                f"{context}: exit code {proc.returncode}, expected {expect_rc}\n"
                f"command: {' '.join(cmd)}\n"
                f"stdout tail:\n{tail_text(proc.stdout)}\n"
                f"stderr tail:\n{tail_text(proc.stderr)}"
            )
        return proc

    def require(self, condition: bool, message: str) -> None:
        if not condition:
            raise ValidationFailure(message)

    def require_contains(self, proc, needles, context: str) -> None:
        missing = [needle for needle in needles if needle not in proc.stdout]
        if missing:
            raise ValidationFailure(
                f"{context}: stdout missing {missing}\n"
                f"stdout tail:\n{tail_text(proc.stdout)}\n"
                f"stderr tail:\n{tail_text(proc.stderr)}"
            )


def scenario_copy_worked_import(v: Validator, mount: Path, ctx: dict) -> None:
    v.section("scenario a: copy worked import onto the mounted destination")
    src = v.host_new_dir("card-copy")
    copy_tree(fixture("worked_import/card"), src)
    dest = mount / "Events-copy"
    copy_tree(fixture("worked_import/Events"), dest)
    source_before = snapshot_tree(src)
    archived = (fixture("worked_import/Events") / "misc" / "archived.mp4").read_bytes()

    proc = v.run_pixmov(
        [src, dest, "--verbose", "--missing-date", "skip"],
        expect_rc=0,
        context="worked import copy run",
    )
    v.require_contains(
        proc,
        ["Status: completed", "Transferred: 3", "Bytes transferred: 17000"],
        "worked import copy run",
    )
    media = media_snapshot(dest)
    v.require(
        len(media) == 4,
        f"expected 4 media files in destination, found {len(media)}: {sorted(media)}",
    )
    v.require(
        media.get("misc/archived.mp4") == archived,
        "preexisting misc/archived.mp4 must stay byte-equal",
    )
    v.require(
        snapshot_tree(src) == source_before,
        "source tree must stay untouched after the copy run",
    )
    require_no_stage_files(dest, "worked import copy run")
    ctx["copy_src"] = src
    ctx["copy_dest"] = dest
    v.log("scenario a OK")


def scenario_rerun(v: Validator, mount: Path, ctx: dict) -> None:
    v.section("scenario b: rerun detects every file as duplicate")
    src = ctx["copy_src"]
    dest = ctx["copy_dest"]
    before = snapshot_tree(dest)
    proc = v.run_pixmov(
        [src, dest, "--verbose", "--missing-date", "skip"],
        expect_rc=0,
        context="worked import rerun",
    )
    v.require_contains(
        proc,
        ["Status: completed", "Transferred: 0", "Duplicates: 5"],
        "worked import rerun",
    )
    after = snapshot_tree(dest)
    v.require(
        after == before,
        "rerun must not change destination contents (including .pixmov state): "
        f"{len(before)} files before, {len(after)} after",
    )
    require_no_stage_files(dest, "worked import rerun")
    v.log("scenario b OK")


def scenario_dry_run(v: Validator, mount: Path) -> None:
    v.section("scenario c: dry run plans without creating the destination")
    src = v.host_new_dir("card-dry")
    copy_tree(fixture("worked_import/card"), src)
    dest = mount / "Events-dry"
    v.require(not dest.exists(), "fresh dry-run destination must not exist beforehand")
    proc = v.run_pixmov(
        [src, dest, "--dry-run", "--verbose", "--missing-date", "skip"],
        expect_rc=0,
        context="dry run",
    )
    v.require_contains(proc, ["Status: completed", "Would transfer: 3"], "dry run")
    v.require(
        not dest.exists(),
        "dry run must not create the destination directory on the mounted filesystem",
    )
    v.log("scenario c OK")


def scenario_move(v: Validator, mount: Path) -> None:
    v.section("scenario d: move mode relocates a single photo")
    src = v.host_dir("move-src")
    photo = src / "photo_exif.jpg"
    shutil.copyfile(fixture("formats/photo_exif.jpg"), photo)
    photo_bytes = photo.read_bytes()
    dest = mount / "Events-move"
    proc = v.run_pixmov(
        [src, dest, "--mode", "move", "--verbose", "--missing-date", "skip"],
        expect_rc=0,
        context="move run",
    )
    v.require_contains(proc, ["Status: completed", "Moved: 1"], "move run")
    v.require(not photo.exists(), "moved source file must be removed")
    target = dest / WORKED_TARGET_DIR / PHOTO_TARGET_NAME
    v.require(target.is_file(), f"expected moved target {target} to exist")
    v.require(
        target.read_bytes() == photo_bytes,
        "moved target bytes must match the fixture",
    )
    require_no_stage_files(dest, "move run")
    v.log("scenario d OK")


def scenario_source_sidecars(v: Validator, mount: Path) -> None:
    v.section("scenario e: source on the mounted filesystem with AppleDouble sidecar")
    src = mount / "card-sidecar"
    src.mkdir()
    shutil.copyfile(fixture("formats/photo_exif.jpg"), src / "photo_exif.jpg")
    shutil.copyfile(fixture("formats/video_keys.mov"), src / "video_keys.mov")
    sidecar = src / "._photo_exif.jpg"
    if not sidecar.exists():
        # The OS may auto-create AppleDouble sidecars when files land on the
        # mounted volume; create a dummy one when it did not.
        sidecar.write_bytes(b"dummy AppleDouble sidecar")
    v.require(sidecar.is_file(), "AppleDouble sidecar must exist on the mounted source")
    dest = v.host_dir("dest-sidecar")
    proc = v.run_pixmov(
        [src, dest, "--verbose", "--missing-date", "skip"],
        expect_rc=0,
        context="sidecar source run",
    )
    v.require_contains(
        proc,
        ["Status: completed", "Scanned: 2  Transferred: 2", "Unsupported: 0"],
        "sidecar source run",
    )
    v.log("scenario e OK")


def scenario_corrupt_index(v: Validator, mount: Path, ctx: dict) -> None:
    v.section("scenario f: corrupt index recovery with --rebuild-index")
    src = ctx["copy_src"]
    dest = ctx["copy_dest"]
    index = dest / ".pixmov" / "index.sqlite3"
    v.require(index.is_file(), f"expected destination index at {index}")
    index.write_bytes(b"garbage")
    proc = v.run_pixmov(
        [src, dest, "--verbose", "--missing-date", "skip"],
        expect_rc=1,
        context="corrupt index run",
    )
    v.require(
        "INDEX_CORRUPT" in proc.stderr,
        "corrupt index run stderr must mention INDEX_CORRUPT; "
        f"stderr tail:\n{tail_text(proc.stderr)}",
    )
    proc = v.run_pixmov(
        [src, dest, "--rebuild-index", "--verbose", "--missing-date", "skip"],
        expect_rc=0,
        context="rebuild index run",
    )
    v.require_contains(proc, ["Status: completed"], "rebuild index run")
    backups = [
        path
        for path in sorted((dest / ".pixmov").iterdir())
        if path.name.startswith("index.sqlite3.corrupt.")
    ]
    v.require(
        len(backups) >= 1,
        "expected an index.sqlite3.corrupt.* backup after --rebuild-index",
    )
    require_no_stage_files(dest, "corrupt index recovery")
    v.log("scenario f OK")


def scenario_case_collision(v: Validator, mount: Path) -> None:
    v.section("scenario g: case-insensitive collision keeps the preexisting file")
    src = v.host_dir("case-src")
    photo_bytes = fixture("formats/photo_exif.jpg").read_bytes()
    shutil.copyfile(fixture("formats/photo_exif.jpg"), src / "photo_exif.jpg")
    dest = mount / "Events-case"
    preexisting = dest / WORKED_TARGET_DIR / "2012-09-09 07.36.11.JPG"
    preexisting.parent.mkdir(parents=True)
    preexisting.write_bytes(b"preexisting uppercase bytes")
    proc = v.run_pixmov(
        [src, dest, "--verbose", "--missing-date", "skip"],
        expect_rc=0,
        context="case collision run",
    )
    v.require_contains(
        proc, ["Status: completed", "Transferred: 1"], "case collision run"
    )
    v.require(
        preexisting.read_bytes() == b"preexisting uppercase bytes",
        "preexisting uppercase file must stay unchanged",
    )
    suffixed = dest / WORKED_TARGET_DIR / "2012-09-09 07.36.11__2.jpg"
    v.require(suffixed.is_file(), f"expected collision-suffixed target {suffixed}")
    v.require(
        suffixed.read_bytes() == photo_bytes,
        "collision-suffixed target bytes must match the fixture",
    )
    require_no_stage_files(dest, "case collision run")
    v.log("scenario g OK")


def scenario_clean_source_duplicates(v: Validator, mount: Path) -> None:
    v.section("scenario h: clean-source-duplicates removes the verified duplicate source")
    src = v.host_dir("clean-src")
    photo_bytes = fixture("formats/photo_exif.jpg").read_bytes()
    (src / "dup1.jpg").write_bytes(photo_bytes)
    (src / "dup2.jpg").write_bytes(photo_bytes)
    dest = mount / "Events-clean"
    proc = v.run_pixmov(
        [src, dest, "--clean-source-duplicates", "--verbose", "--missing-date", "skip"],
        expect_rc=0,
        context="clean source duplicates run",
    )
    v.require_contains(
        proc,
        ["Status: completed", "Transferred: 1", "Duplicates removed: 1"],
        "clean source duplicates run",
    )
    v.require((src / "dup1.jpg").is_file(), "kept source dup1.jpg must remain")
    v.require(not (src / "dup2.jpg").exists(), "duplicate source dup2.jpg must be removed")
    media = media_snapshot(dest)
    v.require(
        len(media) == 1,
        f"expected exactly one media file in destination, found {len(media)}: {sorted(media)}",
    )
    v.require(
        next(iter(media.values())) == photo_bytes,
        "destination media bytes must match the fixture",
    )
    require_no_stage_files(dest, "clean source duplicates run")
    v.log("scenario h OK")


def scenario_unicode_template_mtime(v: Validator, mount: Path) -> None:
    v.section("scenario i: unicode nested template and mtime preservation")
    src = v.host_dir("unicode-src")
    photo = src / "photo_exif.jpg"
    shutil.copyfile(fixture("formats/photo_exif.jpg"), photo)
    os.utime(photo, (MTIME_EPOCH, MTIME_EPOCH))
    photo_bytes = photo.read_bytes()
    dest = mount / "Events-unicode"
    proc = v.run_pixmov(
        [src, dest, "--folder-format", "café/{YYYY}", "--verbose", "--missing-date", "skip"],
        expect_rc=0,
        context="unicode template run",
    )
    v.require_contains(proc, ["Status: completed"], "unicode template run")
    target = dest / "café/2012" / PHOTO_TARGET_NAME
    v.require(target.is_file(), f"expected unicode template target {target}")
    v.require(
        target.read_bytes() == photo_bytes,
        "unicode template target bytes must match the fixture",
    )
    mtime = target.stat().st_mtime
    v.require(
        abs(mtime - MTIME_EPOCH) <= MTIME_TOLERANCE_SECONDS,
        f"target mtime {mtime} deviates more than {MTIME_TOLERANCE_SECONDS}s "
        f"from source mtime {MTIME_EPOCH}",
    )
    require_no_stage_files(dest, "unicode template run")
    v.log("scenario i OK")


def scenario_inplace_copy_and_move(v: Validator, mount: Path) -> None:
    v.section("scenario j: in-place copy and move")
    photo_bytes = fixture("formats/photo_exif.jpg").read_bytes()

    copy_src = v.host_dir("inplace-copy-src")
    shutil.copyfile(fixture("formats/photo_exif.jpg"), copy_src / "a.jpg")
    copy_dest = mount / "Events-inplace-copy"
    proc = v.run_pixmov(
        [copy_src, copy_dest, "--inplace", "--verbose", "--missing-date", "skip"],
        expect_rc=0,
        context="in-place copy run",
    )
    v.require_contains(
        proc, ["Status: completed", "Transferred: 1"], "in-place copy run"
    )
    target = copy_dest / WORKED_TARGET_DIR / PHOTO_TARGET_NAME
    v.require(target.is_file(), f"expected in-place copy target {target} to exist")
    v.require(
        target.read_bytes() == photo_bytes,
        "in-place copy target bytes must match the fixture",
    )
    v.require((copy_src / "a.jpg").is_file(), "in-place copy source must remain")
    media = media_snapshot(copy_dest)
    v.require(
        media == {f"{WORKED_TARGET_DIR}/{PHOTO_TARGET_NAME}": photo_bytes},
        "in-place copy destination must hold only the final target, "
        f"found {sorted(media)}",
    )
    require_no_stage_files(copy_dest, "in-place copy run")

    move_src = v.host_dir("inplace-move-src")
    shutil.copyfile(fixture("formats/photo_exif.jpg"), move_src / "m.jpg")
    move_dest = mount / "Events-inplace-move"
    proc = v.run_pixmov(
        [
            move_src,
            move_dest,
            "--inplace",
            "--mode",
            "move",
            "--verbose",
            "--missing-date",
            "skip",
        ],
        expect_rc=0,
        context="in-place move run",
    )
    v.require_contains(proc, ["Status: completed", "Moved: 1"], "in-place move run")
    v.require(
        not (move_src / "m.jpg").exists(), "in-place move source must be removed"
    )
    moved_target = move_dest / WORKED_TARGET_DIR / PHOTO_TARGET_NAME
    v.require(moved_target.is_file(), f"expected in-place move target {moved_target}")
    v.require(
        moved_target.read_bytes() == photo_bytes,
        "in-place move target bytes must match the fixture",
    )
    require_no_stage_files(move_dest, "in-place move run")
    v.log("scenario j OK")


def run_scenarios(v: Validator, mount: Path) -> None:
    ctx: dict = {}
    scenario_copy_worked_import(v, mount, ctx)
    scenario_rerun(v, mount, ctx)
    scenario_dry_run(v, mount)
    scenario_move(v, mount)
    scenario_source_sidecars(v, mount)
    scenario_corrupt_index(v, mount, ctx)
    scenario_case_collision(v, mount)
    scenario_clean_source_duplicates(v, mount)
    scenario_unicode_template_mtime(v, mount)
    scenario_inplace_copy_and_move(v, mount)


def create_and_attach_image(temp_root: Path, label: str) -> Path:
    fs_name, volume_name = IMAGE_SPECS[label]
    image = temp_root / f"pixmov-{label}.dmg"
    run_tool(
        [
            "hdiutil", "create",
            "-size", IMAGE_SIZE,
            "-fs", fs_name,
            "-volname", volume_name,
            "-type", "UDIF",
            str(image),
        ],
        f"create {label} image",
    )
    mountpoint = temp_root / f"mnt-{label}"
    mountpoint.mkdir(parents=True, exist_ok=True)
    run_tool(
        ["hdiutil", "attach", str(image), "-nobrowse", "-mountpoint", str(mountpoint)],
        f"attach {label} image",
    )
    return mountpoint


def detach_mountpoint(mountpoint: Path) -> None:
    """Detach a mount point, falling back to a forced diskutil unmount."""
    proc = subprocess.run(
        ["hdiutil", "detach", str(mountpoint)], capture_output=True, text=True
    )
    if proc.returncode != 0:
        subprocess.run(
            ["diskutil", "unmount", "force", str(mountpoint)],
            capture_output=True,
            text=True,
        )


def resolve_binary(raw: str) -> Path:
    candidate = Path(raw)
    if not candidate.is_absolute() and not candidate.exists():
        fallback = ROOT / candidate
        if fallback.exists():
            return fallback
    if os.name == "nt" and not candidate.exists():
        # Windows executables carry an .exe suffix that the default
        # target/release/pixmov path does not.
        with_exe = candidate.with_suffix(".exe")
        if with_exe.exists():
            return with_exe
        root_with_exe = (ROOT / candidate).with_suffix(".exe")
        if root_with_exe.exists():
            return root_with_exe
    return candidate


def parse_args(argv):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument(
        "--binary",
        default="target/release/pixmov",
        help="path to the pixmov binary (default: target/release/pixmov)",
    )
    parser.add_argument(
        "--mounted-dir",
        default=None,
        help=(
            "validate this already mounted FAT32/exFAT directory instead of "
            "creating local disk images"
        ),
    )
    parser.add_argument(
        "--filesystem",
        choices=[FAT32, EXFAT],
        default=None,
        help="filesystem label; required with --mounted-dir",
    )
    parser.add_argument(
        "--output",
        default=None,
        help="optional transcript file path",
    )
    return parser.parse_args(argv)


def main(argv=None) -> int:
    args = parse_args(argv)
    binary = resolve_binary(args.binary)
    if not binary.exists():
        print(f"missing pixmov binary: {binary}", file=sys.stderr)
        return 2
    if args.mounted_dir is not None and args.filesystem is None:
        print("--filesystem (fat32 or exfat) is required with --mounted-dir", file=sys.stderr)
        return 2

    v = Validator(binary)
    cleanup = [lambda: shutil.rmtree(v.host_root, ignore_errors=True)]
    exit_code = 0
    try:
        v.log("Pixmov FAT32/exFAT filesystem validation transcript")
        v.log(f"binary: {binary}")
        if args.mounted_dir is not None:
            mount = Path(args.mounted_dir)
            if not mount.is_dir():
                raise ValidationFailure(
                    f"--mounted-dir is not an existing directory: {mount}"
                )
            v.log(f"filesystem label: {args.filesystem}")
            v.log(f"mounted directory: {mount}")
            run_scenarios(v, mount)
        else:
            if sys.platform != "darwin":
                print(
                    "no --mounted-dir given: automatic FAT32/exFAT image "
                    "creation requires macOS hdiutil. On this platform, pass "
                    "--mounted-dir together with --filesystem fat32 or exfat.",
                    file=sys.stderr,
                )
                return 2
            temp_root = Path(tempfile.mkdtemp(prefix="pixmov-filesystems-"))
            cleanup.append(lambda: shutil.rmtree(temp_root, ignore_errors=True))
            labels = [args.filesystem] if args.filesystem else [FAT32, EXFAT]
            for label in labels:
                mountpoint = create_and_attach_image(temp_root, label)
                cleanup.append(lambda mp=mountpoint: detach_mountpoint(mp))
                v.reset_host_root()
                v.log("")
                v.log(f"filesystem label: {label}")
                v.log(f"mounted directory: {mountpoint}")
                run_scenarios(v, mountpoint)
        v.log("")
        v.log("filesystem validation passed")
    except (ValidationFailure, ToolFailure) as exc:
        exit_code = 1
        v.log("")
        v.log(f"FAILURE: {exc}")
        v.log("filesystem validation failed")
    finally:
        for action in reversed(cleanup):
            action()
        if args.output:
            output = Path(args.output)
            output.parent.mkdir(parents=True, exist_ok=True)
            output.write_text("\n".join(v.lines) + "\n", encoding="utf-8")
    return exit_code


if __name__ == "__main__":
    sys.exit(main())
