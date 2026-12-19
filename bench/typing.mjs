// Where typing time goes. Types real lines from a file one character at a
// time and sends what the VS Code extension sends for each keystroke. Run the
// server with MICROLITE_PROFILE=1 and summarize its stderr:
//
//   MICROLITE_PROFILE=1 node bench/typing.mjs ROOT SERVER FILE [LINES] 2> profile.log
//   node bench/typing.mjs --summary profile.log
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

if (process.argv[2] === "--summary") {
  // PROFILE <method> total=<ms> <phase>=<ms> ...
  const rows = new Map();
  for (const line of readFileSync(process.argv[3], "utf8").split("\n")) {
    const match = line.match(/^PROFILE (\S+) (.*)$/);
    if (!match) continue;
    const phases = Object.fromEntries(match[2].split(" ").map(pair => pair.split("=")).map(([k, v]) => [k, +v]));
    // The first of each kind includes startup work. Skip it.
    if (!rows.has(match[1])) rows.set(match[1], []);
    else rows.get(match[1]).push(phases);
  }
  const quantile = (values, q) => {
    const sorted = [...values].sort((a, b) => a - b);
    return sorted[Math.min(sorted.length - 1, Math.floor(q * sorted.length))] ?? 0;
  };
  for (const [method, list] of rows) {
    const names = [...new Set(list.flatMap(Object.keys))];
    console.log(`${method} (${list.length} messages)`);
    for (const name of names) {
      const values = list.map(p => p[name] ?? 0);
      const sum = values.reduce((a, b) => a + b, 0);
      console.log(`  ${name.padEnd(9)} p50 ${quantile(values, 0.5).toFixed(2).padStart(8)}  p95 ${quantile(values, 0.95).toFixed(2).padStart(8)}  sum ${sum.toFixed(0).padStart(7)} ms`);
    }
  }
  process.exit(0);
}

const { connect } = await import("./lsp.mjs");
const [, , root, program, file, count = "6"] = process.argv;
if (!file) throw Error("usage: node bench/typing.mjs ROOT SERVER FILE [LINES]");
const path = join(root, file);
const uri = pathToFileURL(path).href;
let text = readFileSync(path, "utf8");
const client = await connect(root, program);
client.notify("textDocument/didOpen", { textDocument: { uri, languageId: "crystal", version: 1, text } });
let version = 1;
// Build the program once, so the summary measures typing, not startup.
await client.request("textDocument/inlayHint", { textDocument: { uri }, range: {
  start: { line: 0, character: 0 }, end: { line: 1, character: 0 } } });
await client.request("textDocument/diagnostic", { textDocument: { uri } });

// Type copies of statement lines inside method bodies, spread through the file.
const rows = text.split("\n");
const statements = rows.map((row, i) => [row, i])
  .filter(([row]) => /^ {4,}[a-z_@].*[a-z)\]]$/.test(row) && row.trim().length > 12 && row.trim().length < 60);
const step = Math.max(1, Math.floor(statements.length / Number(count)));
const visible = line => ({ start: { line: Math.max(0, line - 30), character: 0 }, end: { line: line + 30, character: 0 } });
let keystrokes = 0;
const start = performance.now();
for (let k = 0; k < Number(count) && k * step < statements.length; k++) {
  const [row, at] = statements[k * step];
  const indent = row.match(/^\s*/)[0];
  const body = row.trim();
  // Insert a new line below the original and type the statement into it.
  let lines = text.split("\n");
  lines.splice(at + 1, 0, indent);
  for (let c = 0; c <= body.length; c++) {
    lines[at + 1] = indent + body.slice(0, c);
    text = lines.join("\n");
    client.notify("textDocument/didChange", { textDocument: { uri, version: ++version }, contentChanges: [{ text }] });
    keystrokes++;
    const position = { line: at + 1, character: indent.length + c };
    await client.request("textDocument/inlayHint", { textDocument: { uri }, range: visible(at) });
    const typed = body.slice(0, c);
    if (/\.[a-z_]*$/.test(typed)) await client.request("textDocument/completion", { textDocument: { uri }, position });
    if (c === body.length || /[^a-z0-9_]$/i.test(typed)) await client.request("textDocument/diagnostic", { textDocument: { uri } });
  }
  // Remove the typed line again, as an undo would.
  lines.splice(at + 1, 1);
  text = lines.join("\n");
  client.notify("textDocument/didChange", { textDocument: { uri, version: ++version }, contentChanges: [{ text }] });
}
console.log(`${keystrokes} keystrokes in ${((performance.now() - start) / 1000).toFixed(1)} s`);
await client.close();
