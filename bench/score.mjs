import { readFileSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";

// A server can answer with its installed SDK instead of the workspace copy.
// Only collapse copies with the same relative path and identical bytes.
export function scorer(root, sdk) {
  const files = new Map();
  function filename(path) {
    if (files.has(path)) return files.get(path);
    let file = relative(root, path);
    if (sdk) {
      const name = relative(sdk, path);
      if (!name.startsWith("..") && !name.includes(":")) {
        const source = join(root, "src", name);
        try {
          if (readFileSync(path).equals(readFileSync(source))) file = relative(root, source);
        } catch {
          // Keep the original path if either file is missing.
        }
      }
    }
    file = file.replaceAll("\\", "/");
    files.set(path, file);
    return file;
  }
  return (expected, reply) => {
    const locations = Array.isArray(reply) ? reply : reply == null ? [] : [reply];
    const actual = [...new Set(locations.map(item => {
      const file = filename(fileURLToPath(item.uri || item.targetUri));
      const range = item.targetSelectionRange || item.range;
      return file + ":" + (range.start.line + 1);
    }))];
    const status = !actual.length ? "unanswered" : actual.length === 1 && actual[0] === expected ? "correct" : "incorrect";
    return { actual, status };
  };
}
