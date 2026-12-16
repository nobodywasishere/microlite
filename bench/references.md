# First-pass references

Prepare a [trusted compiler export](README.md#prepare-one-shared-corpus). Use the same absolute project path and probe file in both runs. Preserve the original executable before rebuilding the candidate.

```sh
probes=bench/crystal-1.22.3.txt
node bench/references.mjs "$project" "$probes" target/uvite-before-refs --stdio > "$stage/refs-before.jsonl"
node bench/references.mjs "$project" "$probes" target/release/uvite --stdio > "$stage/refs-after.jsonl"
node bench/references.mjs --compare "$probes" "$stage/refs-before.jsonl" "$stage/refs-after.jsonl"
```

Each run starts a native process, waits for indexing, and sends one references request at each probe in file order. It then repeats in a fresh process with `includeDeclaration` disabled. Requests can share work within a pass. There is no warm-up or concurrent build. Set `WAIT_MS` only for servers without progress support and verify their readiness.

The JSONL stream records complete LSP locations. The comparison requires the same probe sequence, declaration modes, URI strings, zero-based UTF-16 start and end positions, and duplicate counts. A null reply differs from an empty array. Only location order can vary. A mismatch exits nonzero and lists the first five changes per affected probe. Identical replies establish parity with the baseline. They can still share omissions.

Stderr reports startup separately and nearest-rank p50 and p95 across **all** requests per mode. Timings include native stdio and queued document processing. Repeat on an idle machine with server order reversed before attributing small changes to the implementation.
