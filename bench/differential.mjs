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
// Most edits keep the file's structure, so later questions test stale
// state rather than error recovery. One in thirty may break it.
const simple = row => !/\b(end|do|def|class|module|struct|if|unless|while|until|case|when|else|elsif|begin|rescue|ensure|macro|lib|enum|annotation)\b|[{}]/.test(row);
const structural = () => rand() < 1 / 30;
const donor = () => {
  const source = lines(pick(files));
  const loose = structural();
  const starts = source.map((row, i) => i).filter(i => loose || simple(source[i]));
  const start = starts.length ? pick(starts) : 0;
  const out = [];
  for (let i = start; i < source.length && out.length < int(1, 5); i++) {
    if (!loose && !simple(source[i])) break;
    out.push(source[i]);
  }
  return out.length ? out : [source[start] ?? ""];
};
const simpleLine = text => {
  const rows = text.map((row, i) => i).filter(i => simple(text[i]));
  return rows.length && !structural() ? pick(rows) : int(0, Math.max(0, text.length - 1));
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
const links = [];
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
// Class methods without required arguments, with their full owner path
// from the enclosing class and module lines.
const classMethods = text => {
  const stack = [], out = [];
  for (const row of text.split("\n")) {
    const indent = row.match(/^\s*/)[0].length;
    while (stack.length && stack.at(-1).indent >= indent && /^\s*end\b/.test(row)) stack.pop();
    const type = row.match(/^\s*(?:abstract\s+)?(?:class|module|struct)\s+([A-Z][\w:]*)/);
    if (type && !/\bend\s*$/.test(row)) stack.push({ indent, name: type[1] });
    const method = row.match(/^\s*def self\.([a-z_][a-z0-9_]*[?!]?)\s*(?:\(\s*\))?\s*(?::.*)?$/);
    if (method && stack.length) out.push({ owner: stack.map(s => s.name).join("::"), name: method[1] });
  }
  return out;
};
const literals = ["true", '"text"', "1", "nil", ":symbol", "1.5", "[1, 2]"];
const edits = {
  selfprobe(text) {
    // A local in one method holding the result of another in this file.
    const defsAt = text.map((row, i) => [row, i]).filter(([row]) => /^\s*(?:private |protected )?def [a-z_]/.test(row));
    const plain = defsAt.map(([row]) => row.match(/def ([a-z_][a-z0-9_]*[?!]?)\s*(?::.*)?$/)?.[1]).filter(Boolean);
    if (defsAt.length < 2 || !plain.length) return edits.insert(text);
    const name = pick(plain);
    const [row, at] = pick(defsAt);
    text.splice(at + 1, 0, `${row.match(/^\s*/)[0]}  probe_self_${int(0, 99)} = ${name}`);
    probed.push(name);
    return `selfprobe ${name} after line ${at}`;
  },
  ivread(text) {
    const ivars = [...new Set(text.join("\n").match(/(?<![@\w])@[a-z_]\w*/g) ?? [])];
    const defsAt = text.map((row, i) => [row, i]).filter(([row]) => /^\s*(?:private |protected )?def [a-z_]/.test(row));
    if (!ivars.length || !defsAt.length) return edits.insert(text);
    const [row, at] = pick(defsAt);
    text.splice(at + 1, 0, `${row.match(/^\s*/)[0]}  probe_iv_${int(0, 99)} = ${pick(ivars)}`);
    return `ivread after line ${at}`;
  },
  ivwrite(text) {
    // Another method's assignment changes the variable's type everywhere.
    const ivars = [...new Set(text.join("\n").match(/(?<![@\w])@[a-z_]\w*/g) ?? [])];
    const defsAt = text.map((row, i) => [row, i]).filter(([row]) => /^\s*(?:private |protected )?def [a-z_]/.test(row) && !/def initialize/.test(row));
    if (!ivars.length || !defsAt.length) return edits.insert(text);
    const [row, at] = pick(defsAt);
    text.splice(at + 1, 0, `${row.match(/^\s*/)[0]}  ${pick(ivars)} = ${pick(literals)}`);
    return `ivwrite after line ${at}`;
  },
  link(text, path) {
    // A small module whose result another open file will depend on.
    const n = links.length;
    links.push({ n, path });
    if (rand() < 0.5) {
      // Generated by a macro, so a later relink changes macro output.
      text.push(`macro diff_make_${n}(name)`, `  def self.{{name.id}}`, `    ${pick(literals)}`, `  end`, `end`,
        `module DiffProbe${n}`, `  diff_make_${n} value`, `end`);
      return `link DiffProbe${n} through a macro`;
    }
    text.push(`module DiffProbe${n}`, `  def self.value`, `    ${pick(literals)}`, `  end`, `end`);
    return `link DiffProbe${n}`;
  },
  use(text, path) {
    const candidates = links.filter(l => l.path !== path && open.has(l.path));
    if (!candidates.length) return edits.link(text, path);
    const { n } = pick(candidates);
    text.push(`probe_link_${n} = DiffProbe${n}.value`);
    return `use DiffProbe${n}`;
  },
  relink(text, path) {
    const modules = text.map((row, i) => [row, i]).filter(([row]) => /^module DiffProbe\d+$/.test(row));
    if (!modules.length) return edits.link(text, path);
    const [row, at] = pick(modules);
    // The literal is in the module, or in the macro that generates it.
    const n = row.match(/\d+/)[0];
    const macro = text.findIndex(r => r === `macro diff_make_${n}(name)`);
    const line = /diff_make_/.test(text[at + 1] ?? "") && macro >= 0 ? macro + 2 : at + 2;
    if (text[line] === undefined) return edits.link(text, path);
    text[line] = `    ${pick(literals)}`;
    return `relink ${text[at]}`;
  },
  probe(text, path) {
    // Half the time, call a class method of another open file by its full
    // path, so the probe's type comes straight from that method.
    const statics = [...open].filter(([p]) => p !== path).flatMap(([, f]) => classMethods(f.text));
    if (statics.length && rand() < 0.5) {
      const { owner, name } = pick(statics);
      text.push(`probe_${int(0, 99)} = ${owner}.${name}`);
      probed.push(name);
      return `probe ${owner}.${name} at the end`;
    }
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
    // Replace the whole body with a literal, so callers see a new result.
    const rows = called(text.map((row, i) => [row, i]).filter(([row]) => /^\s*(?:private |protected )?def /.test(row)));
    if (!rows.length) return edits.insert(text);
    const [row, at] = pick(rows);
    const indent = row.match(/^\s*/)[0];
    let close = at + 1;
    while (close < text.length && !(text[close].startsWith(indent + "end") && text[close].match(/^\s*/)[0] === indent)) close++;
    // A declared result would hide the change from callers.
    text[at] = row.replace(/(\bdef [^(]*(?:\([^)]*\))?)\s*:\s*[^=#]+$/, "$1");
    if (close >= text.length || /;\s*end\s*$/.test(row)) {
      text.splice(at + 1, 0, `${indent}  return ${pick(literals)} if rand > 2`);
      return `retype method at line ${at}`;
    }
    text.splice(at + 1, close - at - 1, `${indent}  ${pick(literals)}`);
    return `retype method at line ${at} to a literal`;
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
    const at = simpleLine(text);
    let count = 1;
    while (count < int(1, 4) && at + count < text.length && simple(text[at + count])) count++;
    text.splice(at, count);
    return `delete at line ${at}`;
  },
  replace(text) {
    const at = simpleLine(text);
    text[at] = donor()[0];
    return `replace line ${at}`;
  },
  type(text) {
    // Typing a word, often a method name, inside an existing line.
    const at = simpleLine(text);
    const words = (donor().join(" ").match(/[a-z_][a-z0-9_]*[?!]?/g) ?? []).filter(w => simple(w));
    if (!words.length) words.push("x");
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
  } else if (kind === "relink") {
    const owners = [...open].filter(([, f]) => /^module DiffProbe\d+$/m.test(f.text));
    if (owners.length) target = pick(owners)[0];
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
      start: { line: 0, character: 0 }, end: { line: rows.length - 1, character: rows.at(-1).length }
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
    // References read call sites in every file, so ask at one cross-file
    // call, or anywhere if there is none.
    const crossing = out.filter(([m, p]) => m === "textDocument/hover" && p.textDocument.uri === textDocument.uri).at(0);
    const position = crossing?.[1].position ?? words[Math.floor(ask() * words.length)];
    if (position) {
      out.push(["textDocument/references", { textDocument, position, context: { includeDeclaration: true } }]);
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
