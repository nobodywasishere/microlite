// Dry-run only. Never apply the returned edits. Emit compiler-scorable callers
// separately from explicit refusals and validate the declaration itself here.
import assert from "node:assert/strict";
import { realpathSync } from "node:fs";
import { relative } from "node:path";
import { fileURLToPath } from "node:url";
import { connect } from "./lsp.mjs";
import { probes } from "./probes.mjs";

const [directory, path, program, ...args] = process.argv.slice(2);
if (!program) throw Error("usage: node bench/rename.mjs ROOT PROBES SERVER [ARGS...]");
const root = realpathSync(directory);
const { queries, open, read } = probes(root, path);
const newName = "microlite_replacement";
const client = await connect(root, program, args, {
  initializationOptions: process.env.EDITABLE_SOURCE === "1" ? { stdlibPath: false } : undefined
});
try {
  for (const { source, name, expected, origin, file, position } of queries) {
    const row = { source, name, expected, includeDeclaration: false };
    let result;
    try {
      result = await client.request("textDocument/rename", { textDocument: open(client, file), position, newName });
    } catch (error) {
      const { code, message } = JSON.parse(error.message);
      if (code !== -32803 || !message) throw error;
      console.log(JSON.stringify({ ...row, locations: null, renameRefused: message }));
      continue;
    }
    assert.ok(!origin, "accepted a rename of generated code at " + source);
    let declarations = 0;
    const locations = [];
    for (const { textDocument: { uri }, edits } of result.documentChanges) {
      const local = relative(root, fileURLToPath(uri)).replaceAll("\\", "/");
      assert.ok(local.startsWith("src/"), "edit outside the traced source tree");
      for (const { range, newText } of edits) {
        const { start, end } = range;
        const line = read(local)[start.line];
        assert.equal(start.line, end.line);
        assert.equal(line.slice(start.character, end.character), name);
        assert.equal(newText, newName);
        if (local + ":" + (start.line + 1) === expected &&
            /\bdef\s+(?:[\w:.]+\.)?$/.test(line.slice(0, start.character))) declarations++;
        else locations.push({ uri, range });
      }
    }
    assert.equal(declarations, 1, "wrong or missing declaration at " + source);
    console.log(JSON.stringify({ ...row, locations }));
  }
} finally {
  await client.close();
}
