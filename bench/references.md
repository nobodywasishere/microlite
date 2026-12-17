# First-pass references

Prepare a [trusted compiler export](README.md#prepare-one-shared-corpus). Use the same absolute project path and probe file in both runs. Preserve the original executable before rebuilding the candidate.

```sh
probes=bench/crystal-1.22.3.txt
node bench/references.mjs "$project" "$probes" target/microlite-before-refs --stdio > "$stage/refs-before.jsonl"
node bench/references.mjs "$project" "$probes" target/release/microlite --stdio > "$stage/refs-after.jsonl"
node bench/references.mjs --compare "$probes" "$stage/refs-before.jsonl" "$stage/refs-after.jsonl"
```

Each run starts a native process, waits for indexing, and sends one references request at each probe in file order. It then repeats in a fresh process with `includeDeclaration` disabled. Set `CALLERS_ONLY=1` for both recording and comparison to run only the declaration-excluded pass on larger samples. Requests can share work within a pass. There is no warm-up or concurrent build. Set `WAIT_MS` only for servers without progress support and verify their readiness.

The JSONL stream records complete LSP locations. The comparison requires the same probe sequence, declaration modes, URI strings, zero-based UTF-16 start and end positions, and duplicate counts. A null reply differs from an empty array. Only location order can vary. A mismatch exits nonzero and lists the first five changes per affected probe. Identical replies establish parity with the baseline. They can still share omissions.

Stderr reports startup separately and nearest-rank p50 and p95 across **all** requests per mode. Timings include native stdio and queued document processing. Repeat on an idle machine with server order reversed before attributing small changes to the implementation.

## Compiler-traced caller coverage

Use the [compiler trace](README.md) from the same export as the saved replies. Scoring is offline.

```sh
node bench/reference-coverage.mjs "$project" "$probes" "$stage/calls.jsonl" "$stage/refs-after.jsonl" > "$stage/coverage.json"
node --test bench/reference-coverage.test.mjs
```

Only the `includeDeclaration: false` pass counts. The scorer checks the probe names and source anchors, requires one reply per probe in order, and treats a null reply as zero hits. It applies the eligibility rules from `sample.mjs` **before sampling**. Each physical caller in `src/` needs one unambiguous traced target with the same method name and declaration file and line. Crystal columns count code points. The scorer converts them to UTF-16 and checks the full returned method name range. Set `SDK_COPY` to match byte-identical installed SDK files as in the definition benchmark.

- `totals` counts caller sites per query. Repeated targets contribute once per query.
- `distinct` counts each eligible site once and credits it if any query for its target found it. Targets with no eligible callers contribute no sites.
- `results` lists missing callers and known conflicts (`wrongTargets`) for each probe. A conflict means the exact returned span calls a different traced target. Duplicate locations within a reply count separately under `duplicates`.
- `unscored` counts other results, including partial spans, ambiguous calls and code outside the trace. These could be valid references. The ratio `covered / eligible` measures coverage of traced callers only. Precision remains unknown.
