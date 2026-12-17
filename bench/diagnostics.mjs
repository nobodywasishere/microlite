// Read Crystal's parser_spec.cr on stdin. Restrict the sample to independent
// double-quoted literals that do not need a Crystal evaluator.
import { readFileSync } from "node:fs";
import { createEngine } from "../extension/engine.js";

const wasm = process.argv[2] ?? new URL("../extension/microlite.wasm", import.meta.url);
const run = await createEngine(readFileSync(wasm));
const uri = "file:///example.cr";
const seen = new Set();
let valid = 0, invalid = 0, flagged = 0, missed = 0;

for (const [index, line] of readFileSync(0, "utf8").split(/\r?\n/).entries()) {
  const match = line.match(/^\s+(it_parses|assert_syntax_error)\s*\(?\s*("(?:[^"\\]|\\.)*")\s*(?:,|$|\))/);
  if (!match || match[2].includes("#{")) continue;
  let text;
  try { text = JSON.parse(match[2]); } catch { continue; }
  if (seen.has(text)) continue;
  seen.add(text);

  const params = { textDocument: { uri } };
  run({ method: "textDocument/didOpen", params: {
    textDocument: { uri, text, languageId: "crystal", version: 1 }
  } });
  const reply = run({ id: 1, method: "textDocument/diagnostic", params });
  run({ method: "textDocument/didClose", params });
  if (reply.error) throw new Error(reply.error.message);
  const { items } = reply.result;

  if (match[1] === "it_parses") {
    valid++;
    if (!items.length) continue;
    flagged++;
    console.log("Flagged", index + 1, match[2], items.map(item => item.message));
  } else {
    invalid++;
    if (items.length) continue;
    missed++;
    console.log("Missed", index + 1, match[2]);
  }
}
if (!valid || !invalid) throw new Error("Expected parser_spec.cr on stdin");
console.log(JSON.stringify({ valid, flagged, invalid, missed }));
