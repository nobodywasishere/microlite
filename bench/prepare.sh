#!/usr/bin/env bash
# Use a pinned, disposable export. Never open a live checkout in the servers.
set -euo pipefail
repo=${1:?usage: bash bench/prepare.sh CRYSTAL_REPO FRESH_DIRECTORY}
stage=${2:?missing output directory}
bench=$(cd "$(dirname "$0")" && pwd -P)
sha=3462c0774d5353a76c5f95cf51cea597ba7b8f29
mkdir "$stage/crystal"
git -C "$repo" archive "$sha" src spec shard.yml shard.lock | tar -x -C "$stage/crystal"
cmp "$stage/crystal/shard.lock" "$repo/shard.lock"
cp -R "$repo/lib" "$stage/crystal/"
cd "$stage/crystal"
shards check
cat >>shard.yml <<'YAML'

crystalline:
  main: src/compiler/crystal.cr
  flags: [i_know_what_im_doing]
YAML
cat >.microlite.json <<'JSON'
{"entrypoints":[{"path":"src/compiler/crystal.cr","flags":["i_know_what_im_doing"]}],"stdlibPath":"src"}
JSON

crystal build "$bench/targets.cr" -o ../targets --no-debug
export CRYSTAL_PATH="lib:$(pwd -P)/src"
../targets src/compiler/crystal.cr i_know_what_im_doing > ../calls.jsonl
node "$bench/sample.mjs" . ../calls.jsonl > ../probes.txt
