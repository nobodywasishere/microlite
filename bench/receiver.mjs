// Only point at a complete adjacent name. Hover on a closing delimiter or
// the '&' of shorthand is not evidence about the type of the expression.
export function receiver(code, { line, character }) {
  const prefix = code.slice(0, character).trimEnd();
  if (!prefix.endsWith(".")) return { shape: "no dot" };
  const left = prefix.slice(0, -1).trimEnd();
  const last = left.at(-1);
  if (last === "&") return { shape: "shorthand" };
  if (last === ")") return { shape: "parenthesized" };
  if (last === "]") return { shape: "indexed" };
  const token = left.match(/@{0,2}[\w\u00a0-\uffff]+[?!]?$/)?.[0];
  if (!token || /^\d/.test(token)) return { shape: "other" };
  const start = left.length - token.length;
  const shape = left.slice(0, start).trimEnd().endsWith(".") ? "chain"
    : token.startsWith("@") ? "field" : /^[A-Z]/.test(token) ? "constant" : "bare";
  return { shape, token, position: { line, character: start } };
}

export function heading(hover) {
  if (!hover) return null;
  const item = Array.isArray(hover.contents) ? hover.contents[0] : hover.contents;
  const text = typeof item === "string" ? item : item?.value;
  if (!text) return null;
  return text.replace(/^```[^\n]*\n/, "").split(/\r?\n/)[0];
}

// A binding can resolve even when no type is available. Classify only
// single, same-document declarations whose exact span spells this token.
export function origin(reply, uri, lines, token) {
  const hits = Array.isArray(reply) ? reply : [reply];
  const hit = hits[0];
  if (hits.length !== 1 || (hit?.targetUri ?? hit?.uri) !== uri) return;
  const { start, end } = hit.targetSelectionRange ?? hit.range;
  const line = lines[start.line];
  if (start.line !== end.line || line?.slice(start.character, end.character) !== token) return;
  const before = line.slice(0, start.character);
  const after = line.slice(end.character);
  const kind = /(?:\bdo|\{)\s*\|[^|]*$/.test(before) ? "block parameter"
    : /\bdef\s+.*\(/.test(before) ? "method parameter"
    : /^\s*(?:\|\||&&)?=(?!=|>|~)/.test(after) ? "assignment" : "other";
  return { kind, code: line.trim() };
}
