#!/usr/bin/env bash
# Self-contained best-shot evaluation run with persistent logs.
#
# Usage:
#   scripts/bestshot/run_eval.sh [options] SOURCE DESTINATION [LOG_DIR]
#
# Options:
#   --real              perform a real import (default: --dry-run)
#   --smart|--basic|--off  best-shot mode (default: smart)
#   --profile NAME      auto (default), portrait, or group
#   --tui|--plain|--json   output mode (default: tui when stdout is a TTY,
#                          otherwise json written to a .jsonl file)
#   -h, --help          show this help
#
# Environment:
#   PIXMOV_BIN   path to the pixmov executable (default: target/release/pixmov,
#                then pixmov on PATH)
#   PIXMOV_OUTPUT / PIXMOV_BEST_SHOT / PIXMOV_BEST_SHOT_PROFILE / PIXMOV_DRY_RUN
#
# Logs are written to LOG_DIR (default: DESTINATION/pixmov-logs):
#   bestshot-eval-<timestamp>.log/.err/.jsonl or .txt
set -euo pipefail

MODE="${PIXMOV_BEST_SHOT:-smart}"
PROFILE="${PIXMOV_BEST_SHOT_PROFILE:-auto}"
OUTPUT="${PIXMOV_OUTPUT:-tui}"
DRY_RUN="${PIXMOV_DRY_RUN:-1}"

usage() { sed -n '2,20p' "$0" | sed 's/^# \{0,1\}//'; }

while [[ $# -gt 0 ]]; do
  case "$1" in
    --real) DRY_RUN=0; shift ;;
    --smart) MODE=smart; shift ;;
    --basic) MODE=basic; shift ;;
    --off) MODE=off; shift ;;
    --profile) PROFILE="${2:?missing profile}"; shift 2 ;;
    --tui) OUTPUT=tui; shift ;;
    --plain) OUTPUT=plain; shift ;;
    --json) OUTPUT=json; shift ;;
    -h|--help) usage; exit 0 ;;
    --) shift; break ;;
    -*) echo "unknown option: $1" >&2; usage >&2; exit 2 ;;
    *) break ;;
  esac
done

if [[ $# -lt 2 || $# -gt 3 ]]; then
  usage >&2
  exit 2
fi

SOURCE="$1"
DESTINATION="$2"
LOG_DIR="${3:-$DESTINATION/pixmov-logs}"

if [[ -z "${PIXMOV_BIN:-}" ]]; then
  if [[ -x "target/release/pixmov" ]]; then
    BIN="$(pwd)/target/release/pixmov"
  else
    BIN="$(command -v pixmov || true)"
  fi
else
  BIN="$PIXMOV_BIN"
fi
if [[ -z "$BIN" || ! -x "$BIN" ]]; then
  echo "error: pixmov binary not found (set PIXMOV_BIN or run cargo build --release)" >&2
  exit 2
fi
if [[ ! -d "$SOURCE" ]]; then
  echo "error: source directory does not exist: $SOURCE" >&2
  exit 2
fi

mkdir -p "$DESTINATION" "$LOG_DIR"
STAMP="$(date +%Y%m%d-%H%M%S)"
BASE="$LOG_DIR/bestshot-eval-$STAMP"
n=1
while [[ -e "$BASE.log" || -e "$BASE.err" || -e "$BASE.jsonl" || -e "$BASE.txt" ]]; do
  BASE="$LOG_DIR/bestshot-eval-$STAMP-$n"
  n=$((n + 1))
done

args=("$SOURCE" "$DESTINATION" "--best-shot" "$MODE" "--best-shot-profile" "$PROFILE"
      "--log-file" "$BASE.log")
if [[ "$DRY_RUN" == "1" ]]; then
  args+=("--dry-run")
fi

if [[ "$OUTPUT" == "tui" && ! -t 1 ]]; then
  echo "note: stdout is not a TTY; using JSON output -> $BASE.jsonl" >&2
  OUTPUT=json
fi

print_paths() {
  local rc=$?
  echo "Exit code: $rc"
  echo "Report:    $BASE.log"
  echo "Stderr:    $BASE.err"
  case "$OUTPUT" in
    json) echo "Events:    $BASE.jsonl" ;;
    plain) echo "Output:    $BASE.txt" ;;
  esac
}
trap print_paths EXIT

case "$OUTPUT" in
  tui)
    "$BIN" "${args[@]}" --output tui 2> "$BASE.err"
    ;;
  plain)
    "$BIN" "${args[@]}" --output plain > "$BASE.txt" 2> "$BASE.err"
    ;;
  json)
    "$BIN" "${args[@]}" --output json > "$BASE.jsonl" 2> "$BASE.err"
    ;;
  *)
    echo "error: invalid output mode: $OUTPUT" >&2
    exit 2
    ;;
esac
