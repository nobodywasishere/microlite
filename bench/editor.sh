#!/bin/sh
# Trusted exports only. Never save to the caller's checkout.
set -eu
project=$(cd "$1" && pwd -P)
cd "$(dirname "$0")/.."
mkdir -p target
dir=$(mktemp -d "$PWD/target/editor-bench.XXXXXX")
root="$dir/crystal"
mkdir -p "$root/.vscode"
runner=editor.cjs
if [ "$#" -gt 1 ]; then
  shift
  runner=editor-session.cjs
  node "bench/$runner" "$project" "$root" "$@"
  printf '%s\n' '{"microlite.checkOnSave":false,"files.autoSave":"off"}' > "$root/.vscode/settings.json"
else
  export CRYSTAL_PATH="lib:$root/src"
  printf '%s\n' '{"microlite.inlayHints.enabled":true}' > "$root/.vscode/settings.json"
  for path in src spec lib shard.yml shard.lock; do
    cp -R "$project/$path" "$root/"
  done
  cat >"$root/.microlite.json" <<'JSON'
{"entrypoints":[{"path":"main.cr","flags":["i_know_what_im_doing"]}],"stdlibPath":"src"}
JSON
  printf '%s\n' 'microlite_deliberately_missing()' > "$root/fault.cr"
  cat >"$root/main.cr" <<'CR'
require "./src/compiler/crystal"

def microlite_editor_probe(flag : Bool)
  result = flag ? 1 : ""
  result
end
CR
fi
"${CODE:-code}" --extensionDevelopmentPath="${MICROLITE_EXTENSION:-$PWD/extension}" \
  --extensionTestsPath="$PWD/bench/$runner" \
  --user-data-dir="$dir/profile" --extensions-dir="$dir/extensions" \
  --disable-extensions --disable-workspace-trust --skip-welcome --skip-release-notes \
  --disable-telemetry --wait "$root"
test -f "$dir/report.json" || { echo "Check $dir/profile/logs" >&2; exit 1; }
cat "$dir/report.json"
