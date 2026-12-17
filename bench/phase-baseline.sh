#!/usr/bin/env bash
# Run from the repository root after bench/prepare.sh. Retain raw results
# outside the checkout so bench/compare.mjs can check individual targets.
set -euo pipefail
stage=${1:?usage: bash bench/phase-baseline.sh PREPARED_STAGE NEW_RESULT_DIR [BINARY]}
out=${2:?missing new results directory}
binary=${3:-target/release/microlite}
project=$(cd "$stage/crystal" && pwd -P)
export CRYSTAL_PATH="lib:$project/src"
unset MICROLITE_EXPANSIONS SDK_COPY WAIT_MS
mkdir "$out"
cp "$stage/probes.txt" "$out/probes.txt"
node bench/sample.mjs "$project" "$stage/calls.jsonl" 5120 > "$out/combined.txt"
LC_ALL=C comm -13 "$out/probes.txt" "$out/combined.txt" > "$out/additional.txt"

# A different compiler host can yield different instantiations. Only compare
# like-for-like samples with the published Apple Silicon baseline.
(cd "$out" && shasum -a 256 -c - <<'HASHES'
023a599b38d46cc08ff2f83868f5c19ad66b02d4dd7367f0648af227f214f660  probes.txt
28e291fe893198c0bdd290b07a4927d46e8e5d82626150bae32c130ed079c621  additional.txt
HASHES
)

{
  wc -c extension/microlite.wasm
  shasum -a 256 "$binary" extension/microlite.wasm
  for sample in probes additional; do
    node bench/wasm-definitions.mjs "$project" "$out/$sample.txt" > "$out/$sample-wasm.jsonl"
    # Native stdio consumes .html as a macro data input.
    # Opening one and requesting its definition fails with Invalid params.
    grep -E '^[^:]+\.(cr|ecr):' "$out/$sample.txt" > "$out/$sample-native.txt"
    wc -l "$out/$sample.txt" "$out/$sample-native.txt"
    node bench/definitions.mjs "$project" "$out/$sample-native.txt" "$binary" --stdio > "$out/$sample.jsonl"
  done
  node bench/stress.mjs "$project" "$binary" 2000 > "$out/stress.jsonl"
} 2>&1 | tee "$out/summary.log"
grep -q '"cycle":2000,"elapsedMs":[^,]*,"rssMiB":[0-9]' "$out/stress.jsonl" || {
  echo "Missing final RSS sample. Verify ps access for the language server." >&2
  exit 1
}
