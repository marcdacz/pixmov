#!/bin/bash
# PM-01A real-runtime feasibility probe for Pixmov.
# Records tool versions, per-format ExifTool extraction, timezone stability,
# source immutability, and destination filesystem publication behavior.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
FIX="$ROOT/probe/fixtures"
EVID="$ROOT/evidence/pm-01a"
mkdir -p "$EVID"

source "$HOME/.cargo/env"

{
  echo "=== PM-01A runtime probe $(date -u +%Y-%m-%dT%H:%M:%SZ)"
  echo "host: $(sw_vers -productName) $(sw_vers -productVersion) $(sw_vers -buildVersion) $(uname -m)"
  echo "host TZ: $(date '+%Z %z') -> $(readlink /etc/localtime)"
  echo "rustc: $(rustc --version)"
  echo "cargo: $(cargo --version)"
  echo "cargo-llvm-cov: $(cargo llvm-cov --version)"
  echo "llvm-tools: $(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-cov"
  echo "exiftool: $(exiftool -ver)"
  echo "ffmpeg: $(ffmpeg -version | head -1)"
  echo "ffprobe: $(ffprobe -version | head -1)"
  echo "sips: $(sips --version 2>&1 | head -1 || true)"
  echo "sqlite3: $(sqlite3 --version)"
  echo "python3: $(python3 --version 2>&1)"
  echo "filesystem: $(diskutil info /System/Volumes/Data 2>/dev/null | grep -E 'File System Personality|Name \(User Visible\)' | tr -s ' ' | tr '\n' ';')"
} > "$EVID/versions.txt"

TAGS=(-FileType -MIMEType -EXIF:DateTimeOriginal -EXIF:OffsetTimeOriginal
      -EXIF:CreateDate -XMP:DateTimeOriginal -Keys:CreationDate
      -UserData:DateTimeOriginal -QuickTime:CreateDate -Warning)

# 1. Source immutability + full extraction matrix.
shasum -a 256 "$FIX"/* > "$EVID/sha256-before.txt"
{
  echo "# ExifTool -j -G1 -a -s extraction for every fixture"
  for f in "$FIX"/*; do
    echo "## $(basename "$f")"
    exiftool -j -G1 -a -s "${TAGS[@]}" "$f"
  done
  echo "# Timezone stability: explicit-offset and unzoned QuickTime fixtures"
  for tz in UTC Asia/Tokyo America/New_York Australia/Melbourne; do
    echo "## TZ=$tz"
    TZ="$tz" exiftool -j -G1 -a -s -Keys:CreationDate -QuickTime:CreateDate \
      -UserData:DateTimeOriginal -EXIF:DateTimeOriginal -EXIF:OffsetTimeOriginal \
      "$FIX/video_keys.mov" "$FIX/video_keys.mp4" "$FIX/video_userdata.m4v" \
      "$FIX/video_unzoned.mov" "$FIX/photo_exif.jpg"
  done
} > "$EVID/exif-matrix.json.txt" 2>&1

shasum -a 256 "$FIX"/* > "$EVID/sha256-after-reads.txt"
cmp "$EVID/sha256-before.txt" "$EVID/sha256-after-reads.txt" && echo "source files byte-identical after reads: OK" > "$EVID/immutability.txt"

# 2. Filesystem publication behavior on the actual target filesystem.
python3 - "$EVID" <<'PY' > "$EVID/filesystem-probe.txt" 2>&1
import errno, os, shutil, sys
evid = sys.argv[1]
base = os.path.join(evid, "fs-probe")
shutil.rmtree(base, ignore_errors=True)
os.makedirs(base)

def fsync_dir(path):
    fd = os.open(path, os.O_RDONLY)
    try:
        os.fsync(fd)
    finally:
        os.close(fd)

stage = os.path.join(base, ".pixmov-stage-test.tmp")
target = os.path.join(base, "Published.jpg")
with open(stage, "wb") as f:
    f.write(b"payload-1")
    f.flush()
    os.fsync(f.fileno())
os.link(stage, target)
os.unlink(stage)
print("hard-link publish created target, stage removed:", os.path.exists(target), not os.path.exists(stage))
print("target bytes:", open(target, "rb").read())

stage2 = os.path.join(base, ".pixmov-stage-test2.tmp")
with open(stage2, "wb") as f:
    f.write(b"payload-2")
try:
    os.link(stage2, target)
    print("UNEXPECTED: no-clobber link succeeded")
except FileExistsError as e:
    print("no-clobber hard link refused existing target: errno", e.errno, errno.errorcode[e.errno])
os.unlink(stage2)
print("existing target bytes after refused publish:", open(target, "rb").read())

# Case-insensitive lookup/publish behavior.
alt = os.path.join(base, "published.JPG")
print("case variant resolves to existing target:", os.path.exists(alt))
stage3 = os.path.join(base, ".pixmov-stage-test3.tmp")
with open(stage3, "wb") as f:
    f.write(b"payload-3")
try:
    os.link(stage3, alt)
    print("case variant link succeeded (filesystem case-sensitive)")
    os.unlink(alt)
except FileExistsError as e:
    print("case variant link refused (case-insensitive):", errno.errorcode[e.errno])
os.unlink(stage3)

# Cancelled stage cleanup.
cancelled = os.path.join(base, ".pixmov-cancelled.tmp")
with open(cancelled, "wb") as f:
    f.write(b"partial")
os.unlink(cancelled)
print("cancelled stage removed:", not os.path.exists(cancelled))

# Directory fsync support.
try:
    fsync_dir(base)
    print("directory fsync: supported")
except OSError as e:
    print("directory fsync failed:", e)

# Rename (for contrast): rename replaces existing target, so not used.
print("os.replace would overwrite; pixmov uses link() for no-clobber publication")

shutil.rmtree(base)
PY

# 3. LLVM coverage tooling check.
{
  echo "llvm-cov binary: $(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-cov"
  ls -l "$(rustc --print sysroot)/lib/rustlib/$(rustc -vV | sed -n 's/^host: //p')/bin/llvm-cov"
} > "$EVID/coverage-tooling.txt"

echo "probe written to $EVID"
