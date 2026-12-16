#!/bin/sh
# Use an isolated extension host. The VS Code CLI can exit 0 even on a failed assertion.
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target
dir=$(mktemp -d "$PWD/target/editor.XXXXXX")
mkdir "$dir/sample"
cat >"$dir/sample/user.cr" <<'CR'
class User
  def name : String
    "hello"
  end
  @status : String
  def ready?
    true
  end
  def complete
    @sta
  end
  # Search records in **order**.
  def search(q : String, limit : Int32)
  end
end
CR
cat >"$dir/sample/main.cr" <<'CR'
require "./user"
def greet(user : User)
  user.name
end
def next_method
  User.new
end
def query(user : User)
  user.search("🔍", 7)
end
CR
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
