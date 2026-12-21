import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { createEngine } from "../extension/engine.js";

export async function connectWasm(root, binary) {
  const uri = file => pathToFileURL(file).href;
  const run = await createEngine(readFileSync(binary));
  const notify = (method, params) => run({ jsonrpc: "2.0", method, params });
  const host = (op, params) => run({ op, params });
  let id = 0;
  function request(method, params) {
    const reply = run({ jsonrpc: "2.0", id: ++id, method, params });
    assert.equal(reply.id, id);
    if (!("result" in reply)) throw Error(JSON.stringify(reply.error));
    return reply.result;
  }

  const microlite = JSON.parse(readFileSync(join(root, ".microlite.json"), "utf8"));
  const sdk = join(root, microlite.stdlibPath);
  request("initialize", {
    workspaceFolders: [{ uri: uri(root), microlite }],
    microliteHost: { platform: process.platform, arch: process.arch }
  });
  notify("initialized", {});
  host("indexing", { active: true });
  function index(dir, stdlib) {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const file = join(dir, entry.name);
      if (entry.isDirectory()) index(file, stdlib);
      if (!entry.isFile() || !(file.endsWith(".cr") || (!stdlib && file.endsWith(".ecr")))) continue;
      const params = { uri: uri(file), text: readFileSync(file, "utf8") };
      if (stdlib) host("stdlib", { rootUri: uri(sdk), ...params });
      else host("file", params);
    }
  }
  index(sdk, true);
  index(root, false);
  host("indexing", { active: false });
  return { notify, request, close() {} };
}
