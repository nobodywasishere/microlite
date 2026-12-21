// Run the packaged engine so the cache matches its parser and index schema.
import { readFile, writeFile } from "node:fs/promises";
import { createEngine } from "../extension/engine.js";

const sdk = new URL("../extension/stdlib/", import.meta.url);
const run = await createEngine(await readFile(new URL("../microlite.wasm", sdk)));
run({ id: 1, method: "initialize", params: { capabilities: {} } });
run({ id: 2, method: "microlite/loadSdkCache", params: new Uint8Array() });
const files = await readFile(new URL("index.txt", sdk), "utf8");
for (const name of files.split("\n").filter(Boolean)) {
  const text = await readFile(new URL(name, sdk), "utf8");
  run({ method: "microlite/stdlib", params: {
    rootUri: "file:///sdk", uri: "file:///sdk/" + name, text
  } });
}
const { result } = run({ id: 3, method: "microlite/finishSdkCache" });
if (!result?.length) throw new Error("No SDK declarations cached");
await writeFile(new URL("index.bin", sdk), result);
console.log("Prebuilt SDK index:", result.length, "bytes");
