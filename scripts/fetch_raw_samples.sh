#!/usr/bin/env bash
# Download and verify the CC0 camera RAW sample set for local testing.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# Large optional samples are git-ignored under fixtures/raw/.
# Override with PIXMOV_RAW_SAMPLES.
OUT="${PIXMOV_RAW_SAMPLES:-$ROOT/fixtures/raw}"
BASE="https://github.com/tellodaniel/revelraw-sample-raw-files/releases/download/v1"
mkdir -p "$OUT"
cd "$OUT"
curl -fL --retry 3 -o SHA256SUMS.txt "$BASE/SHA256SUMS.txt"
curl -fL --retry 3 -o raw-samples.zip "$BASE/revelraw-sample-raw-files-all.zip"
unzip -q -o raw-samples.zip
shasum -a 256 -c SHA256SUMS.txt
rm -f raw-samples.zip
printf 'RAW samples ready in %s (git-ignored)\n' "$OUT"
