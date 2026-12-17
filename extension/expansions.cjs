// Local, trusted save checks only. Crystal sees the same filename and flags.
// The appended hook reads the definitions Crystal already expanded, including
// those the program never calls. Never write probes into the workspace.
const { randomUUID } = require("node:crypto");
const { readFile } = require("node:fs/promises");
const path = require("node:path");

async function reflection(entry, root) {
  const [original, hook] = await Promise.all([
    readFile(entry, "utf8"), readFile(path.join(__dirname, "expansions.cr"), "utf8")
  ]);
  const marker = "MICROLITE_" + randomUUID();
  const directory = root.split(path.sep).join("/").replace(/\/?$/, "/");
  // JSON strings share Crystal's escapes, except interpolation.
  const suffix = hook.replace(/"MICROLITE_(PROJECT_ROOT|MACRO_RECORD)"/g, (_, key) =>
    JSON.stringify(key === "PROJECT_ROOT" ? directory : marker).replaceAll("#{", "\\#{"));
  return { input: original + "\n\n" + suffix, marker, lines: original.split("\n").length };
}

function declarations(output, marker, root, Uri) {
  const records = [];
  for (const line of output.split(/\r?\n/)) {
    if (!line.startsWith(marker)) continue;
    let record;
    try { record = JSON.parse(line.slice(marker.length)); } catch { continue; }
    if (!Array.isArray(record) || record.length !== 5) continue;
    const [file, row, col, owner, text] = record;
    if (typeof file !== "string" || !path.isAbsolute(file) || !file.endsWith(".cr") ||
        typeof owner !== "string" || typeof text !== "string" ||
        ![row, col].every(n => Number.isSafeInteger(n) && n > 0)) continue;
    const relative = path.relative(root, file);
    if (path.isAbsolute(relative) || relative.startsWith(".." + path.sep)) continue;
    records.push([Uri.file(file).toString(), row, col, owner, text]);
    if (records.length > 32768) return [];
  }
  return records;
}

module.exports = { reflection, declarations };
