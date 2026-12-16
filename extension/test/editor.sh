#!/bin/sh
# Use an isolated extension host. The VS Code CLI can exit 0 even on a failed assertion.
set -eu
cd "$(dirname "$0")/../.."
dir=$(mktemp -d "$PWD/target/editor.XXXXXX")
mkdir "$dir/sample"
printf 'class User\n  def name : String\n    "hello"\n  end\nend\n' >"$dir/sample/user.cr"
printf 'require "./user"\ndef greet(user : User)\n  user.name\nend\ndef next_method\n  User.new\nend\n' >"$dir/sample/main.cr"
"${CODE:-code}" --extensionDevelopmentPath="${UVITE_EXTENSION:-$PWD/extension}" \
  --extensionTestsPath="$PWD/extension/test/editor.cjs" \
  --user-data-dir="$dir/profile" --extensions-dir="$dir/extensions" \
  --disable-extensions --disable-workspace-trust --skip-welcome --skip-release-notes \
  --disable-telemetry --wait "$dir/sample"
if ! test -f "$dir/sample/passed"; then
  echo "Check VS Code logs in $dir/profile/logs" >&2
  exit 1
fi
cat "$dir/sample/passed"
