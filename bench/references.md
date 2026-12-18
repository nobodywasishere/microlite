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

## Generated methods and unrestricted parameters

Microlite `5732895` ran against the pinned Crystal 1.22.3 export and its 261,316 compiler dispatch records. The table counts distinct caller sites recovered from one references query per target. Each query starts at the first eligible call in source order. A conflict is an exact span whose compiler target differs. Conflicts cover the entire returned list, including sites outside the restricted caller set.

| Query group | Queries | Traced calls found | Groups with every traced call | Conflicts | Unscored results |
| --- | ---: | ---: | ---: | ---: | ---: |
| Generated methods | 1,214 | 10,560 / 12,548 (84.2%) | 920 | 13 | 5,943 |
| Direct calls on unrestricted parameters, physical target | 303 | 550 / 1,003 (54.8%) | 196 | 30 | 3,989 |
| Direct calls on unrestricted parameters, generated target | 305 | 725 / 1,204 (60.2%) | 180 | 1 | 1,862 |

The last row overlaps the first. The unrestricted sample uses Crystal's parser independently of Microlite. It matches a bare parameter receiver with no restriction, default or splat, excluding bindings reused by assignments or block arguments. Some bodies narrow a parameter before the call. This measures a setting where structural inference can help. The trace does not establish which inference path Microlite used.

Generated targets are grouped by method name and exact invocation file, line and UTF-16 column. Different overloads created at one invocation may share this identity. Of 1,250 generated groups in the trace, 36 with 121 calls had only template anchors outside `.cr` and `.ecr`. Opening the first `.html` anchor through native stdio returned invalid parameters on lookup. The table excludes those groups. Template callers of the other 1,214 groups remain eligible. The original generated run resumed in a fresh process after the first 837 groups.

A second run at `8e87c42` used one uninterrupted process per query group. All 1,822 reference replies had identical locations and ordering to the original run. The same 13 generated and 31 unrestricted conflicts remained. The editable rename replay below again refused the same 1,820 queries. The two accepted plans covered all 15 traced callers and included two unscored uses.

To reproduce, prepare the export above and set `server` to the native binary. The two counts in the sampling commands are the full eligible counts on this trace. Use the counts printed by the sampler for a different export.

```sh
trace="$stage/calls.jsonl"
node bench/sample.mjs "$project" "$trace" 25441 > "$stage/physical.txt"
node bench/sample.mjs "$project" "$trace" 12669 --generated > "$stage/generated.txt"
awk '$1 ~ /\.(cr|ecr):/ && !seen[$2 " " $3 " " $5]++' "$stage/generated.txt" > "$stage/gen.txt"
cat "$stage/physical.txt" "$stage/generated.txt" > "$stage/all.txt"
crystal run bench/untyped-receivers.cr -- "$project" "$stage/all.txt" | LC_ALL=C sort > "$stage/callers.txt"
awk '!seen[$2 " " $3 " " $5]++' "$stage/callers.txt" > "$stage/params.txt"
for group in gen params; do
  CALLERS_ONLY=1 node bench/references.mjs "$project" "$stage/$group.txt" "$server" --stdio > "$stage/$group.jsonl"
done
node bench/reference-coverage.mjs "$project" "$stage/gen.txt" "$trace" "$stage/gen.jsonl" > "$stage/gen.json"
CALLER_PROBES="$stage/callers.txt" node bench/reference-coverage.mjs "$project" "$stage/params.txt" "$trace" "$stage/params.jsonl" > "$stage/params.json"
```

`CALLER_PROBES` restricts eligible and covered callers to the supplied list and checks that each has a matching query. In the second report, generated targets have an `origin` column. Physical targets omit it.

## Rename safety

The export mounts `src` as the SDK, so the normal read-only configuration rejected every rename. A second run set `initializationOptions.stdlibPath` to `false` to make the same sources editable. This changes the available SDK context. No edits were applied. All 1,214 generated probes and 606 of 608 unrestricted probes were refused. The two accepted plans (`single_name?` and `has_back_references?`) included both declarations, all 15 traced calls, two unscored uses and zero conflicting calls. This says little about safety on arbitrary editable applications.

```sh
for group in gen params; do
  EDITABLE_SOURCE=1 node bench/rename.mjs "$project" "$stage/$group.txt" "$server" --stdio > "$stage/$group-edits.jsonl"
  node bench/reference-coverage.mjs "$project" "$stage/$group.txt" "$trace" "$stage/$group-edits.jsonl" > "$stage/$group-edits.json"
done
```

Omit `EDITABLE_SOURCE` for the SDK control. The recorder requires one physical declaration edit, checks the old spelling and replacement, and aborts on a generated rename, malformed response or unexpected error. The scorer separates refusals and checks accepted edits against **all** traced callers.

The integration test uses two unrelated classes with identically named getters. All eleven calls to `play`, `label` and `title` come from the compiler trace. It checks searches from declarations and calls, rejects incomplete edits, and verifies the exact plan after adding a receiver restriction. To regenerate the evidence using the visitor built during export preparation, run

```sh
"$stage/targets" tests/fixtures/references/src/main.cr | grep -E '"(play|label|title)"' | grep '/fixtures/references/src/'
cargo test --test references compiler_traced_structural_calls
```
