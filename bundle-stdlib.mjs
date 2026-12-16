// Copy one SDK, including nested libraries and platform bindings. Never follow
// SDK symlinks into another directory or ship files left by an older version.
import { copyFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = process.argv[2];
if (!root) throw new Error("Usage: node bundle-stdlib.mjs /path/to/crystal-install");
const src = [join(root, "share/crystal/src"), join(root, "src")]
  .find(dir => existsSync(join(dir, "string.cr")) && existsSync(join(dir, "prelude.cr")));
if (!src) throw new Error("No Crystal standard library at " + root);

const here = dirname(fileURLToPath(import.meta.url));
const dest = join(here, "extension/stdlib");
const names = new Set();
function scan(dir) {
  for (const entry of readdirSync(join(src, dir), { withFileTypes: true })) {
    const name = dir + entry.name;
    if (entry.isDirectory()) scan(name + "/");
    else if (entry.isFile() && name.endsWith(".cr")) names.add(name);
  }
}
scan("");
// The blank line separates startup files from background indexing.
const first = readFileSync(join(here, "stdlib.txt"), "utf8").split(/\r?\n/).filter(name => names.has(name));
const rest = [...names].filter(name => !first.includes(name)).sort();
const last = name => /^(compiler|lib_c)\//.test(name);
rest.sort((a, b) => last(a) - last(b));

rmSync(dest, { recursive: true, force: true });
mkdirSync(dest, { recursive: true });
for (const file of ["LICENSE", "NOTICE.md"]) copyFileSync(join(root, file), join(dest, file));
for (const name of names) {
  const target = join(dest, name);
  mkdirSync(dirname(target), { recursive: true });
  copyFileSync(join(src, name), target);
}
writeFileSync(join(dest, "index.txt"), [...first, "", ...rest, ""].join("\n"));
console.log("Bundled", names.size, "Crystal sources from", src);
