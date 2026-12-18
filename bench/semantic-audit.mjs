// Offline cross-feature replay. Keep the edit session independent of saved-file queries.
import { realpathSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { probes } from "./probes.mjs";
import { receiver, heading, origin } from "./receiver.mjs";
import { scorer } from "./score.mjs";
import { connectWasm } from "./wasm-client.mjs";

const [, , directory, sample, binary, mode] = process.argv;
if (!["saved", "edits"].includes(mode))
  throw Error("usage: node bench/semantic-audit.mjs ROOT PROBES WASM saved|edits");
const root = realpathSync(directory);
const { queries, open, read } = probes(root, sample);
const score = scorer(root);
const client = await connectWasm(root, binary);

let last, diagnostics;
for (const { source, name, kind, file, position, expected } of queries) {
  const { line, character } = position;
  const lines = read(file), code = lines[line];
  const textDocument = { uri: pathToFileURL(join(root, file)).href };
  const query = (method, pos = position, params = {}) =>
    client.request("textDocument/" + method, { textDocument, position: pos, ...params });
  function completion() {
    const reply = query("completion", { line, character: character + 1 });
    return (reply?.items ?? reply ?? []).some(item => item.label === name);
  }

  if (mode === "edits") {
    client.notify("textDocument/didOpen", { textDocument: {
      ...textDocument, version: 1, text: lines.join("\n"), languageId: "crystal"
    } });
    function change(word, version) {
      const copy = lines.slice();
      copy[line] = code.slice(0, character) + word + code.slice(character + name.length);
      client.notify("textDocument/didChange", {
        textDocument: { ...textDocument, version }, contentChanges: [{ text: copy.join("\n") }]
      });
    }
    change(name[0], 2);
    const match = completion();
    change("microlite_nonexistent_probe", 3);
    const errors = query("diagnostic").items.filter(d =>
      d.range.start.line === line && d.range.start.character === character);
    client.notify("textDocument/didClose", { textDocument });
    console.log(JSON.stringify({ source, match, errors }));
    continue;
  }

  open(client, file);
  const recv = kind === "implicit" ? { shape: kind } : receiver(code, position);
  const current = score(expected, query("definition"));
  const hover = heading(query("hover"));
  if (recv.position) {
    recv.hover = heading(query("hover", recv.position));
    const defs = query("definition", recv.position);
    recv.definitions = score("", defs).actual;
    recv.origin = origin(defs, textDocument.uri, lines, recv.token);
  }
  const match = completion();
  if (last !== file) {
    diagnostics = query("diagnostic").items;
    last = file;
  }
  const errors = diagnostics.filter(d => d.range.start.line <= line && d.range.end.line >= line);
  const locations = query("references", position, { context: { includeDeclaration: false } });
  console.log(JSON.stringify({
    source, name, expected, kind, ...current, receiver: recv, hover, match, errors,
    includeDeclaration: false, locations
  }));
}
