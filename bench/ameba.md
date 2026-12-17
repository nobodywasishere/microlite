# Ameba CLI definition coverage

On 2026-12-16 the Microlite 0.11.0 preview (`94c1add`) returned **948 exact definitions out of 1,095 calls** (86.6%) on a second public project. The 17 incorrect replies included 16 with both the expected target and extra targets. Another 130 replies were empty.

| Calls | Exact | Incorrect | Empty |
| --- | ---: | ---: | ---: |
| Implicit receiver | 793 | 16 | 6 |
| Explicit receiver | 155 | 1 | 124 |
| Same file | 661 | 16 | 16 |
| Cross-file | 287 | 1 | 114 |

Receiver and file categories describe the same calls from two angles. Of the 130 empty replies, 39 targeted methods in `src/ameba/source/corrector.cr`.

The pinned [Ameba tree](https://github.com/crystal-ameba/ameba/tree/7df23dba2fa90663ad22be7b5c66dc7ec52bc5b1) contains 187 Crystal files in `src/` and 173 in `spec/`. This is smaller than the [compiler benchmark](README.md). We traced the CLI entrypoint and used all 1,095 eligible named call sites across 140 caller files. This excludes calls into the SDK, ambiguous or generated targets, and code the CLI never instantiated. The probe SHA-256 was `5d9fde06678119d78f1139f4ce3f24673f482ba42b4a6f4710131ecfc40302d2`.

## Reproduce

Use trusted local sources, Crystal 1.22.3 and the toolchain described in the [benchmark guide](README.md). This Ameba revision has no shard dependencies. Compilation runs Ameba's helper for extracting documentation and queries Git for the version. Use an isolated export to keep it separate from the surrounding repository. Run from Microlite's root with the desired server binary.

```bash
set -euo pipefail
stage=$(mktemp -d "$PWD/target/ameba-trace.XXXXXX")
project="$stage/ameba"
mkdir "$project"
git -C ../ameba archive 7df23dba2fa90663ad22be7b5c66dc7ec52bc5b1 src spec shard.yml | tar -x -C "$project"
(cd "$project" && shards check)
echo '{"entrypoints":[{"path":"src/cli.cr"}]}' > "$project/.microlite.json"
export CRYSTAL_CACHE_DIR="$stage/cache" GIT_CEILING_DIRECTORIES="$stage" AMEBA_BUILD_VERSION=1.7.1-dev
crystal build bench/targets.cr -o "$stage/targets" --no-debug
# Use the installed Crystal 1.22.3 SDK on this machine.
export CRYSTAL_PATH="lib:$(cd /opt/homebrew/share/crystal/src && pwd -P)"
(cd "$project" && "$stage/targets" src/cli.cr > "$stage/calls.jsonl")
node bench/sample.mjs "$project" "$stage/calls.jsonl" 1095 > "$stage/all.txt"
shasum -a 256 "$stage/all.txt"
node bench/definitions.mjs "$project" "$stage/all.txt" target/release/microlite --stdio > "$stage/definitions.jsonl"
```

Verify the reported eligible count and hash before comparing results. Different SDKs or platforms may change dispatch. Reuse the same probe file when [comparing two server versions](README.md#accuracy).
