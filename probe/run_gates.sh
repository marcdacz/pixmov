#!/bin/bash
# PM-01E E4 validation gates and release smoke test.
set -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
source "$HOME/.cargo/env"
mkdir -p evidence/pm-01e

GATES=evidence/pm-01e/gates.txt
: > "$GATES"

run_gate() {
  local label="$1"; shift
  {
    echo "=== $label"
    "$@" 2>&1
    echo "exit=$?"
    echo
  } >> "$GATES"
}

run_gate "cargo fmt --all -- --check" cargo fmt --all -- --check
run_gate "cargo clippy --workspace --all-targets -- -D warnings" cargo clippy --workspace --all-targets -- -D warnings
run_gate "cargo test --workspace" cargo test --workspace
run_gate "cargo build --workspace --release" cargo build --workspace --release
run_gate "cargo run -p pixmov-cli -- --help" cargo run -p pixmov-cli -- --help

# Release binary smoke test through the section-8 worked scenario.
SMOKE=evidence/pm-01e/smoke-transcript.txt
: > "$SMOKE"
BIN="$ROOT/target/release/pixmov"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/pixmov-smoke-XXXXXX")"
cleanup() { rm -rf "$WORK"; }
trap cleanup EXIT

if [ -x "$BIN" ]; then
  cp -R "$ROOT/probe/section8/card" "$WORK/card"
  cp -R "$ROOT/probe/section8/Events" "$WORK/Events"
  # Avoid Finder .DS_Store contamination in copies.
  find "$WORK" -name .DS_Store -delete
  {
    echo "=== release binary: $BIN --version"
    "$BIN" --version; echo "exit=$?"
    echo
    echo "=== before tree"
    (cd "$WORK" && find card Events -print | sort)
    echo
    echo "=== real run: pixmov card Events --verbose --log-file run1.log"
    (cd "$WORK" && "$BIN" ./card ./Events --verbose --missing-date skip --log-file ./run1.log); echo "exit=$?"
    echo
    echo "=== generated log ./run1.log"
    cat "$WORK/run1.log"
    echo
    echo "=== after real run tree"
    (cd "$WORK" && find card Events -print | sort)
    echo
    echo "=== rerun: pixmov card Events --verbose --log-file run2.log"
    (cd "$WORK" && "$BIN" ./card ./Events --verbose --missing-date skip --log-file ./run2.log); echo "exit=$?"
    echo
    echo "=== dry run against a fresh destination copy"
    cp -R "$ROOT/probe/section8/Events" "$WORK/Events-dry"
    find "$WORK/Events-dry" -name .DS_Store -delete
    (cd "$WORK/Events-dry" && find . -type f -print | sort | xargs shasum -a 256) > "$WORK/dry-before.sha"
    (cd "$WORK" && "$BIN" ./card ./Events-dry --dry-run --verbose --missing-date skip --log-file ./dry.log); echo "exit=$?"
    echo
    echo "=== proof fresh destination unchanged by dry run"
    (cd "$WORK/Events-dry" && find . -type f -print | sort | xargs shasum -a 256) > "$WORK/dry-after.sha"
    if cmp -s "$WORK/dry-before.sha" "$WORK/dry-after.sha"; then
      echo "Events-dry file contents byte-identical before/after dry run"
    else
      echo "ERROR: Events-dry changed during dry run"
      diff "$WORK/dry-before.sha" "$WORK/dry-after.sha"
    fi
    echo "Events-dry/.pixmov exists: $(test -e "$WORK/Events-dry/.pixmov" && echo yes || echo no)"
    echo
    echo "=== help flags check"
    "$BIN" --help | head -60
  } > "$SMOKE" 2>&1
fi

echo "gates written to $GATES and $SMOKE"
