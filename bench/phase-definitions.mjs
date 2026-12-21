// Replay the pinned compiler probes against both builds, alternating who
// gets each site first. The caller reverses build order on the next round.
import assert from "node:assert/strict";
import { probes } from "./probes.mjs";
import { scorer } from "./score.mjs";

export async function definitions(root, path, builds, size, openClient) {
  const clients = [], score = scorer(root);
  const rows = [];
  try {
    for (const build of builds) {
      const { queries, open } = probes(root, path);
      assert.equal(queries.length, size, "wrong compiler sample size");
      const client = await openClient(build);
      clients.push({ client, queries, open, name: build.name });
    }
    for (let i = 0; i < size; i++) {
      const { file, position, source, name, expected, kind, origin } = clients[0].queries[i];
      const ms = {};
      let first;
      for (const { client, open, name: build } of clients) {
        const textDocument = open(client, file);
        const start = performance.now();
        const reply = await client.request("textDocument/definition", { textDocument, position });
        ms[build] = performance.now() - start;
        if (first === undefined) first = reply;
        else assert.deepEqual(reply, first, "definition disagreement at " + source);
      }
      rows.push({ source, name, expected, kind, origin, ...score(expected, first), ms });
      clients.reverse();
    }
  } finally {
    for (const { client } of clients) await client.close();
  }
  return rows;
}

// Group by observable differences, without attributing a cause to a miss.
// Keep each call site so a group can be replayed against the compiler trace.
export function definitionMisses(rows) {
  const groups = new Map();
  for (const { source, name, expected, kind, origin, actual, status } of rows) {
    if (status === "correct") continue;
    const difference = !actual.length ? "unanswered"
      : actual.includes(expected) ? "extra targets"
      : actual.length > 1 ? "multiple wrong targets" : "wrong target";
    const invocation = origin ? "macro" : "declaration";
    const key = [difference, kind ?? "unclassified", invocation].join(" / ");
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push({ source, name, expected, actual, origin });
  }
  return Object.fromEntries([...groups].sort(([a], [b]) => a.localeCompare(b)));
}
