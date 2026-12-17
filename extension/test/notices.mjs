import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import test from "node:test";

const root = new URL("../../", import.meta.url);
const read = name => readFileSync(new URL(name, root), "utf8");

test("the extension ships Microlite's own license", () => {
  assert.equal(JSON.parse(read("extension/package.json")).license, "MIT");
  assert.equal(read("extension/LICENSE"), read("LICENSE"));
});

test("third-party notices list each locked WASM runtime crate and version", () => {
  const notices = read("extension/THIRD_PARTY_NOTICES.md");
  const workspace = JSON.parse(execFileSync("cargo", [
    "metadata", "--locked", "--offline", "--no-deps", "--format-version", "1"
  ], { cwd: root, encoding: "utf8" }));
  const local = new Set(workspace.packages.map(pkg => pkg.name));
  const tree = execFileSync("cargo", [
    "tree", "-p", "microlite-wasm", "--locked", "--offline", "--target", "wasm32-wasip1",
    "--edges", "normal", "--prefix", "none", "--format", "{p}"
  ], { cwd: root, encoding: "utf8" });
  for (const row of tree.trim().split("\n")) {
    const [name, version] = row.trim().split(" ");
    if (local.has(name)) continue;
    const label = name + " " + version.slice(1);
    assert.ok(notices.includes(label), "Missing third-party notice for " + label);
  }
});
