#!/bin/sh
# Use an isolated extension host. The VS Code CLI can exit 0 even on a failed assertion.
set -eu
cd "$(dirname "$0")/../.."
mkdir -p target
dir=$(mktemp -d "$PWD/target/editor.XXXXXX")
mkdir -p "$dir/sample/.vscode"
printf '%s\n' '{"[crystal]":{"editor.defaultFormatter":"nobodywasishere.microlite","editor.formatOnSave":true}}' >"$dir/sample/.vscode/settings.json"
printf '%s\n' 'p = title' >"$dir/sample/view.slang"
printf '\n' >"$dir/sample/format.cr"
printf 'first\n' >"$dir/sample/method.txt"
cat >"$dir/sample/inputs.cr" <<'CR'
class Settings
  {% begin %}
    def self.{{ read_file("method.txt").strip.id }}; end
  {% end %}
end
Settings.first
Settings.second
Settings.third
CR
# Exercise the bundled fallback by default or verify automatic discovery.
sdk=''
if [ -z "${MICROLITE_TEST_SDK:-}" ]; then sdk='"stdlibPath":"missing-sdk",'; fi
cat >"$dir/sample/.microlite.json" <<JSON
{
  $sdk
  "entrypoints": [
    {"name":"stable","path":"boot.cr","crystalVersion":"1.22.3","flags":["editor"]},
    {"name":"preview","path":"boot.cr","crystalVersion":"1.23.0-dev","flags":["preview","editor","unix","darwin","win32"]}
  ],
  "activeEntrypoint": "preview"
}
JSON
printf '%s\n' '<p><%= "hello".size %></p>' >"$dir/sample/saved.ecr"
cat >"$dir/sample/boot.cr" <<'CR'
require "ecr"
{% if flag?(:preview) && compare_versions(Crystal::VERSION, "1.23.0-dev") >= 0 %}
  require "./preview"
{% else %}
  require "./stable"
{% end %}
{% if flag?(:editor) %}
  require "./model"
  require "./saved"
{% end %}
{% if flag?(:editor) %}
  editor_check
  ECR.render("saved.ecr")
{% end %}
require "./main"
CR
for edition in stable preview; do
  cat >"$dir/sample/$edition.cr" <<CR
class Edition
  def label
    "$edition"
  end
end
CR
done
cat >"$dir/sample/saved.cr" <<'CR'
def editor_check
  "🌗".size
end
CR
cat >"$dir/sample/model.cr" <<'CR'
class Imported
  def selected
  end

  macro expose(*names)
    {% for name in names %}
      {{name.id.upcase}}_LABEL = "available"
      def self.{{name.id}}_score(value : Int32) : Int32
        value + 1
      end
    {% end %}
  end
  expose :book, :journal
end

macro forward(value)
  {{ value }}
end

def never_called
  forward(Imported.new).selected
  Imported::JOURNAL_LABEL
  Imported.journal_score(4)
end
CR
cat >"$dir/sample/user.cr" <<'CR'
class User
  def name : String
    "hello"
  end
  @status : String = "ready"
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
cat >"$dir/sample/show.html.ecr" <<'ECR'
<% q = "hello" %>
<p>🌗 <%= q.starts_with?("he") %></p> q.starts_with?("x")
<% module Catalog; class Book; end; end %>
<%= Catalog::Book %>
<%# q.starts_with? %>
<%% q.starts_with? %>
ECR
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
def assigned(model : Imported)
  model.selected
end
def check(q : String)
  q.starts_with?("foo")
end
def label_for(model : Edition)
  model.label
end
CR
"${CODE:-code}" --extensionDevelopmentPath="${MICROLITE_EXTENSION:-$PWD/extension}" \
  --extensionTestsPath="$PWD/extension/test/editor.cjs" \
  --user-data-dir="$dir/profile" --extensions-dir="$dir/extensions" \
  --disable-extensions --disable-workspace-trust --skip-welcome --skip-release-notes \
  --disable-telemetry --wait "$dir/sample"
if ! test -f "$dir/sample/passed"; then
  echo "Check VS Code logs in $dir/profile/logs" >&2
  exit 1
fi
cat "$dir/sample/passed"
