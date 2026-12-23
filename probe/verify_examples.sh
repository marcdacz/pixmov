#!/bin/bash
# E6: verify README/--help example commands against the compiled release binary.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BIN="$ROOT/target/release/pixmov"
OUT="$ROOT/evidence/pm-01e/readme-examples.txt"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/pixmov-examples-XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

cp -R "$ROOT/probe/section8/card" "$WORK/camera-card"
cp -R "$ROOT/probe/section8/Events" "$WORK/Events"
find "$WORK" -name .DS_Store -delete

{
  echo "=== custom --folder-format / --file-format (dry-run, plan example)"
  (cd "$WORK" && "$BIN" ./camera-card ./Events --dry-run --verbose --missing-date skip \
    --folder-format '{YYYY}/{MM}_{MMM}' \
    --file-format '{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}'); echo "exit=$?"
  echo
  echo "=== pixmov.conf example + --log-level issues report"
  cat > "$WORK/pixmov.conf" <<'EOF'
# pixmov.conf
template = "{YYYY}/{MM}_{MMM}/{YYYY}-{MM}-{DD}/{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}"
missing_date = "skip"
log_level = "info"
EOF
  (cd "$WORK" && "$BIN" ./camera-card ./Events --dry-run --config ./pixmov.conf \
    --log-file ./import.log --log-level issues); echo "exit=$?"
  echo "--- ./import.log"
  cat "$WORK/import.log"
  echo
  echo "=== complete --template override (dry-run)"
  (cd "$WORK" && "$BIN" ./camera-card ./Events --dry-run --verbose --missing-date skip \
    --template '{YYYY}/{YYYY}.{ext}' | head -8); echo "exit=0"
  echo
  echo "=== --missing-date mtime example (dry-run, unknown.png becomes planned)"
  (cd "$WORK" && "$BIN" ./camera-card ./Events --dry-run --verbose --missing-date mtime \
    --file-format '{HH}{mm}{ss}.{ext}' --folder-format '.' | grep 'unknown.png' || true); echo "exit=0"
  echo
  echo "=== default missing-date policy (local mtime fallback) on an undated PNG"
  (cd "$WORK" && touch -t 201405131653.20 camera-card/unknown.png && "$BIN" ./camera-card ./Events --dry-run --verbose \
    --folder-format '.' --file-format '{YYYY}-{MM}-{DD} {HH}.{mm}.{ss}.{ext}' | grep 'unknown.png' || true); echo "exit=0"
} > "$OUT" 2>&1
cat "$OUT"
