// Run only on a trusted export. As with the compiler visitor this executes macros.
import { realpathSync } from "node:fs";
import { resolve } from "node:path";
import { pathToFileURL } from "node:url";
import { runBuild } from "../extension/build-process.cjs";
import { declarations, reflection } from "../extension/expansions.cjs";

const [, , directory, entry, ...flags] = process.argv;
if (!entry) throw Error("usage: node bench/reflect.mjs ROOT ENTRY [FLAGS...]");
const root = realpathSync(directory);
const filename = resolve(root, entry);
const { input, marker } = await reflection(filename, root);
const command = { file: "crystal", options: { env: process.env }, input };
const args = ["build", "--no-codegen", "--no-debug", "--no-color", "--format", "json",
  ...flags.flatMap(flag => ["-D", flag]), "--stdin-filename", filename];
const result = await runBuild(command, args, root);
if (result.code !== 0) throw Error(result.stderr || "Crystal check failed");
const rows = declarations(result.stdout, marker, root, { file: pathToFileURL });
if (!rows.length) throw Error("no project expansions");
console.error(rows.length, "records across", new Set(rows.map(row => row[0])).size, "files");
console.log(JSON.stringify(rows));
