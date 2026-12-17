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
  const tree = execFileSync("cargo", [
    "tree", "--locked", "--offline", "--target", "wasm32-wasip1",
    "--edges", "normal", "--prefix", "none", "--format", "{p}"
  ], { cwd: root, encoding: "utf8" });
  for (const row of tree.trim().split("\n").slice(1)) {
    const [name, version] = row.trim().split(" ");
    const label = name + " " + version.slice(1);
    assert.ok(notices.includes(label), "Missing third-party notice for " + label);
  }
});
