// Differential check for incremental state. One long-lived server receives
// seeded random edits made from the project's own source, and after each
// step a freshly started server opens the same buffers. Every answer must
// match. Nothing is written to disk.
//
//   node bench/differential.mjs PROJECT SERVER [STEPS] [SEED] [EVERY]
//
// EVERY compares after every Nth step (default 1). The incremental server
// still answers every step, so its caches see the whole edit history.
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { pathToFileURL } from "node:url";
import { connect } from "./lsp.mjs";

const [, , folder, program, steps = "50", seedText = "1", everyText = "1"] = process.argv;
if (!folder || !program) {
  throw Error("usage: node bench/differential.mjs PROJECT SERVER [STEPS] [SEED] [EVERY]");
}
const seed = Number(seedText), every = Number(everyText);

function random(state) {
  // mulberry32: small, fast and reproducible across Node versions.
  return () => {
    state = (state + 0x6d2b79f5) | 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const rand = random(seed);
const pick = items => items[Math.floor(rand() * items.length)];
const int = (lo, hi) => lo + Math.floor(rand() * (hi - lo + 1));

function sources(dir, out = []) {
  for (const name of readdirSync(dir)) {
    if (name.startsWith(".") || name === "lib" || name === "node_modules") continue;
    const path = join(dir, name);
    if (statSync(path).isDirectory()) sources(path, out);
    else if (name.endsWith(".cr")) out.push(path);
  }
  return out;
}
const files = sources(join(folder, "src")).sort();
if (!files.length) throw Error("no Crystal sources under " + join(folder, "src"));
const uriOf = path => pathToFileURL(path).href;
const disk = new Map(files.map(path => [path, readFileSync(path, "utf8")]));
const open = new Map(); // path -> { text, version }

// Edits borrow real lines from the project, so they look like code people
// write: copied statements, renamed calls, deleted branches, new methods.
const lines = path => (open.get(path)?.text ?? disk.get(path)).split("\n");
const donor = () => {
  const source = lines(pick(files));
  const start = int(0, source.length - 1);
  return source.slice(start, start + int(1, 5));
};
// Method definitions, so edits and questions can follow cross-file uses.
const defs = text => [...text.matchAll(/^[ \t]*(?:private |protected )?def (?:self\.)?([a-z_][a-z0-9_]*[?!]?)/gm)]
  .map(m => ({ name: m[1], index: m.index }));
const uses = (text, name) => {
  const escaped = name.replace(/[?!]/g, c => "\\" + c);
  // Calls with or without a receiver, but not the definition itself.
  return [...text.matchAll(new RegExp(`(?<![A-Za-z0-9_@:$])${escaped}(?![A-Za-z0-9_?!:])`, "g"))]
    .filter(m => !/def (?:self\.)?$/.test(text.slice(Math.max(0, m.index - 9), m.index)))
    .filter(m => {
      // Skip comments and strings: nothing before it on the line may be a
      // comment marker, and it may not follow an odd number of quotes.
      const before = text.slice(text.lastIndexOf("\n", m.index) + 1, m.index);
      return !before.includes("#") && (before.split('"').length - 1) % 2 === 0;
    })
    .map(m => m.index);
};
// Prefer methods that some open buffer calls, so their callers notice.
let focus;
const probed = [];
const called = rows => {
  if (focus) {
    const named = rows.filter(([row]) => row.match(/def (?:self\.)?([a-z_][a-z0-9_]*[?!]?)/)?.[1] === focus);
    if (named.length) return named;
  }
  const texts = [...open.values()].map(f => f.text);
  const used = rows.filter(([row]) => {
    const name = row.match(/def (?:self\.)?([a-z_][a-z0-9_]*[?!]?)/)?.[1];
    return name && texts.some(t => uses(t, name).length);
  });
  return used.length && rand() < 0.8 ? used : rows;
};
const literals = ["true", '"text"', "1", "nil", ":symbol", "1.5", "[1, 2]"];
const edits = {
  probe(text, path) {
    // Copy a call to a method from another open file into a new local, so
    // this file's hints depend on that method's result.
    const joined = text.join("\n");
    const names = [...open].filter(([p]) => p !== path).flatMap(([, f]) => defs(f.text).map(d => d.name));
    const sites = names.flatMap(name => uses(joined, name).map(offset => [offset, name]));
    if (!sites.length) return edits.insert(text);
    const [offset, name] = pick(sites);
    let start = offset;
    while (start > 0 && /[A-Za-z0-9_.@:?!]/.test(joined[start - 1])) start--;
    const call = joined.slice(start, offset + name.length);
    const line = joined.slice(0, offset).split("\n").length - 1;
    const indent = text[line].match(/^\s*/)[0];
    text.splice(line + 1, 0, `${indent}probe = ${call}`);
    probed.push(name);
    return `probe ${call} after line ${line}`;
  },
  field(text) {
    // A new instance variable, which changes the type's declared fields.
    const rows = text.map((row, i) => [row, i]).filter(([row]) => /\bdef initialize\b/.test(row));
    if (!rows.length) return edits.insert(text);
    const [row, at] = pick(rows);
    const indent = row.match(/^\s*/)[0] + "  ";
    text.splice(at + 1, 0, `${indent}@field_${int(0, 99)} = ${pick(literals)}`);
    return `field after line ${at}`;
  },
  retype(text) {
    // An early return changes the method's inferred result for its callers.
    const rows = called(text.map((row, i) => [row, i]).filter(([row]) => /^\s*(?:private |protected )?def /.test(row)));
    if (!rows.length) return edits.insert(text);
    const [row, at] = pick(rows);
    // A declared result would hide the change from callers.
    text[at] = row.replace(/(\bdef [^(]*(?:\([^)]*\))?)\s*:\s*[^=#]+$/, "$1");
    const indent = row.match(/^\s*/)[0] + "  ";
    text.splice(at + 1, 0, `${indent}return ${pick(literals)} if rand > 2`);
    return `retype method at line ${at}`;
  },
  rename(text) {
    const rows = called(text.map((row, i) => [row, i]).filter(([row]) => /\bdef (?:self\.)?[a-z_]/.test(row)));
    if (!rows.length) return edits.insert(text);
    const [, at] = pick(rows);
    text[at] = text[at].replace(/(\bdef (?:self\.)?[a-z_][a-z0-9_]*)/, "$1_renamed");
    return `rename method at line ${at}`;
  },
  insert(text) {
    const at = int(0, text.length);
    text.splice(at, 0, ...donor());
    return `insert at line ${at}`;
  },
  delete(text) {
    const at = int(0, Math.max(0, text.length - 1));
    text.splice(at, int(1, 4));
    return `delete at line ${at}`;
  },
  replace(text) {
    const at = int(0, Math.max(0, text.length - 1));
    text[at] = donor()[0];
    return `replace line ${at}`;
  },
  type(text) {
    // Typing a word, often a method name, inside an existing line.
    const at = int(0, Math.max(0, text.length - 1));
    const words = donor().join(" ").match(/[a-z_][a-z0-9_]*[?!]?/g) ?? ["x"];
    const column = int(0, text[at].length);
    text[at] = text[at].slice(0, column) + pick(["", "."]) + pick(words) + text[at].slice(column);
    return `type at ${at}:${column}`;
  },
};
const change = (path, text) => {
  const file = open.get(path);
  file.text = text.join("\n");
  file.version++;
  return { method: "textDocument/didChange", params: {
    textDocument: { uri: uriOf(path), version: file.version },
    contentChanges: [{ text: file.text }]
  } };
};

function step() {
  const roll = rand();
  if (open.size < 3 || (roll < 0.15 && open.size < 5)) {
    // Usually open a caller of a method defined in an open file.
    const names = [...new Set([...open.values()].flatMap(f => defs(f.text).map(d => d.name)))]
      .filter(n => n.length > 3);
    const callers = names.length && rand() < 0.8
      ? files.filter(p => !open.has(p) && names.some(n => uses(disk.get(p), n).length))
      : [];
    const path = pick(callers.length ? callers : files.filter(p => !open.has(p)));
    open.set(path, { text: disk.get(path), version: 1 });
    return { label: `open ${relative(folder, path)}`, message: { method: "textDocument/didOpen", params: {
      textDocument: { uri: uriOf(path), languageId: "crystal", version: 1, text: disk.get(path) }
    } } };
  }
  const path = pick([...open.keys()]);
  const name = relative(folder, path);
  if (roll < 0.13 && open.size > 2) {
    open.delete(path);
    return { label: `close ${name}`, message: { method: "textDocument/didClose", params: { textDocument: { uri: uriOf(path) } } } };
  }
  if (roll < 0.17) {
    return { label: `revert ${name}`, message: change(path, disk.get(path).split("\n")) };
  }
  const kind = pick(Object.keys(edits));
  let target = path;
  if (kind === "probe") {
    // A file that calls a method defined in another open buffer.
    const callers = [...open].filter(([p, f]) => [...open].some(([q, g]) =>
      q !== p && defs(g.text).some(d => uses(f.text, d.name).length)));
    if (callers.length) target = pick(callers)[0];
  } else if ((kind === "retype" || kind === "rename") && probed.length && rand() < 0.7) {
    // Change a method that an earlier probe made another file depend on.
    const name = pick(probed);
    const owners = [...open].filter(([, f]) => defs(f.text).some(d => d.name === name));
    if (owners.length) {
      target = pick(owners)[0];
      focus = name;
    }
  }
  const text = lines(target);
  const label = edits[kind](text, target);
  focus = undefined;
  return { label: `${kind} ${relative(folder, target)}: ${label}`, message: change(target, text) };
}

// Sample the same positions for both servers: identifiers, and the spot
// right after a dot for completion.
function questions(stepIndex) {
  const ask = random(seed * 7919 + stepIndex);
  const out = [];
  for (const [path, { text }] of [...open].sort(([a], [b]) => a.localeCompare(b))) {
    const textDocument = { uri: uriOf(path) };
    const rows = text.split("\n");
    out.push(["textDocument/inlayHint", { textDocument, range: {
      start: { line: 0, character: 0 }, end: { line: rows.length - 1, character: 0 }
    } }]);
    out.push(["textDocument/documentSymbol", { textDocument }]);
    out.push(["textDocument/diagnostic", { textDocument }]);
    const words = [], dots = [];
    rows.forEach((row, line) => {
      for (const m of row.matchAll(/[A-Za-z_@][A-Za-z0-9_]*[?!]?/g)) words.push({ line, character: m.index + 1 });
      for (const m of row.matchAll(/\.(?=[a-z_])/g)) dots.push({ line, character: m.index + 1 });
    });
    // Every call site of a method defined in another open file.
    const others = [...open].filter(([p]) => p !== path).flatMap(([, f]) => defs(f.text).map(d => d.name));
    for (const name of new Set(others)) {
      for (const offset of uses(text, name).slice(0, 3)) {
        const before = text.slice(0, offset);
        const position = { line: before.split("\n").length - 1, character: offset - before.lastIndexOf("\n") - 1 };
        out.push(["textDocument/hover", { textDocument, position }]);
        out.push(["textDocument/definition", { textDocument, position }]);
      }
    }
    for (let i = 0; i < 6 && words.length; i++) {
      const position = words[Math.floor(ask() * words.length)];
      out.push(["textDocument/hover", { textDocument, position }]);
      out.push(["textDocument/definition", { textDocument, position }]);
    }
    for (let i = 0; i < 2 && dots.length; i++) {
      out.push(["textDocument/completion", { textDocument, position: dots[Math.floor(ask() * dots.length)] }]);
    }
  }
  return out;
}

async function answers(client, list) {
  const out = [];
  for (const [method, params] of list) {
    try {
      out.push(JSON.stringify(await client.request(method, params)));
    } catch (error) {
      out.push("error: " + error.message);
    }
  }
  return out;
}

const started = performance.now();
const live = await connect(folder, program);
const log = [];
let compared = 0, mismatches = 0;
try {
  for (let i = 1; i <= Number(steps); i++) {
    const { label, message } = step();
    log.push(label);
    live.notify(message.method, message.params);
    const list = questions(i);
    if (process.env.VERBOSE) {
      const targeted = list.filter(([m]) => m === "textDocument/hover").length;
      console.log(`${i}: ${label} | open ${[...open.keys()].map(p => relative(folder, p)).join(", ")} | ${list.length} questions, ${targeted} hovers`);
    }
    const incremental = await answers(live, list);
    if (i % every) continue;
    const fresh = await connect(folder, program);
    try {
      for (const [path, { text }] of open) {
        fresh.notify("textDocument/didOpen", { textDocument: { uri: uriOf(path), languageId: "crystal", version: 1, text } });
      }
      const expected = await answers(fresh, list);
      compared++;
      const differing = list.map((q, k) => [q, incremental[k], expected[k]]).filter(([, a, b]) => a !== b);
      if (differing.length) {
        mismatches++;
        console.log(`step ${i} (seed ${seed}): ${differing.length} of ${list.length} answers differ`);
        console.log("  edits: " + log.slice(-5).join(" | "));
        for (const [[method, params], a, b] of differing.slice(0, 3)) {
          const at = params.position ? `:${params.position.line}:${params.position.character}` : "";
          console.log(`  ${method} ${relative(folder, new URL(params.textDocument.uri).pathname)}${at}`);
          console.log(`    incremental ${a.slice(0, 300)}`);
          console.log(`    fresh       ${b.slice(0, 300)}`);
        }
      }
    } finally {
      await fresh.close();
    }
  }
} finally {
  await live.close();
}
const seconds = ((performance.now() - started) / 1000).toFixed(0);
console.log(`seed ${seed}: ${steps} steps, ${compared} comparisons, ${mismatches} with differences, ${seconds} s`);
process.exit(mismatches ? 1 : 0);
