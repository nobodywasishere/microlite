import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

// Validate anchors before timing anything. Use one-based UTF-16 columns in files.
export function probes(root, path) {
  const files = new Map();
  function read(file) {
    if (!files.has(file)) files.set(file, readFileSync(join(root, file), "utf8").split("\n"));
    return files.get(file);
  }
  const seen = new Set();
  const rows = [path].flat().flatMap(file => readFileSync(file, "utf8").trim().split(/\r?\n/));
  const queries = rows.map(row => {
    const [source, name, expected, kind, extra] = row.split(" ");
    const [file, line, col] = source.split(":");
    const [target, at] = expected.split(":");
    const code = read(file)[line - 1];
    const word = code?.slice(col - 1).match(/^\w+[?!]?/)?.[0];
    const declaration = read(target)[at - 1]?.match(/\bdef\s+(?:[\w:.]+\.)?(\w+[?!]?)/)?.[1];
    const macro = extra?.match(/^macro:([1-9]\d*)$/);
    const valid = macro ? /\S/.test(read(target)[at - 1]?.[+macro[1] - 1] ?? "") : declaration === name;
    if (word !== name || !valid || seen.has(source)) throw Error("stale or duplicate probe: " + row);
    seen.add(source);
    const position = { line: line - 1, character: col - 1 };
    return { source, name, expected, kind, file, position, dotted: code[col - 2] === ".", origin: macro?.[1] };
  });
  let active;
  function open(client, file) {
    const uri = pathToFileURL(join(root, file)).href;
    if (active !== uri) {
      if (active) client.notify("textDocument/didClose", { textDocument: { uri: active } });
      const textDocument = { uri, languageId: "crystal", version: 1, text: read(file).join("\n") };
      client.notify("textDocument/didOpen", { textDocument });
      active = uri;
    }
    return { uri };
  }
  return { queries, open, read };
}
