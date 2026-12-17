# Work limits in Microlite 0.36.0

Run `python3 bench/snapshot.py --trace-types` from the repository root. Alongside response hashes and type spellings, the driver writes per-project hit counts to `target/snapshot/limits.json`. It starts a fresh server for each project. The 121 positions produce 605 editor responses.

A hit is a guard firing, including repeated work. The same SDK files are indexed in several projects. These totals include indexing and live expansion, so dividing by the number of editor responses would give a misleading error rate. The trace covers the thread replaying the editor requests. Normal builds omit the counters.

## December 17 measurements

| Limit | Crystal | Kemal | Ameba | Lucky | Total |
| --- | ---: | ---: | ---: | ---: | ---: |
| `INDEX_FLOW_STEPS` | 203 | 191 | 194 | 190 | 778 |
| `INDEX_ALTERNATIVES` | 44 | 47 | 57 | 47 | 195 |
| `INDEX_VALUE_DEPTH` | 20 | 20 | 20 | 20 | 80 |
| `INDEX_GUARD_LOOKBACK` | 15 | 15 | 15 | 15 | 60 |
| `INDEX_INPUT_STEPS` | 15 | 15 | 15 | 15 | 60 |
| `INDEX_BODY_BYTES` | 15 | 15 | 14 | 15 | 59 |
| `INDEX_WRITE_STEPS` | 17 | 9 | 10 | 9 | 45 |
| `INDEX_FORWARD_ARGS` | 6 | 6 | 7 | 6 | 25 |
| `INDEX_INPUT_DEPTH` | 6 | 6 | 6 | 6 | 24 |
| `INDEX_EXPRESSION_STEPS` | 5 | 5 | 5 | 5 | 20 |
| `LITERAL_ITEMS` | 4 | 4 | 4 | 5 | 17 |
| `INDEX_YIELD_SITES` | 4 | 4 | 4 | 4 | 16 |
| `STRUCTURAL_MATCHES` | 0 | 0 | 2 | 0 | 2 |

The other named guards recorded zero hits. Flow traversal and return alternatives account for 973 of 1,381 hits. Start by investigating complex method bodies in the index. Neither SAT decisions nor conflicts ran out in this sample. Keep the compiler input, recursion and solver safeguards for pathological inputs. No threshold has been raised to improve these counts.

[Limits](../crates/types/src/limits.rs) defines the budgets for [indexing](../crates/types/src/limits/index.rs) and [queries](../crates/types/src/limits/semantic.rs). A summary and its block inputs can be truncated independently. When a query consumes incomplete evidence it keeps the useful result and its [reason](../crates/semantics/src/analysis/outcome.rs). A partial diagnostic report cannot populate the cache. Separate limits on host input sizes, generated output, cache capacity and published results have their own policies.

## Two compiler edits

A separate instrumented native replay alternated [probes 1 and 5](crystal-1.22.3.txt) ten times each using the edits in [the stress harness](stress.mjs). Every completion contained the expected method. Concurrent builds affected wall time, so these figures describe how the server spent its time. See the [release comparison](phase-baseline.md) for latency measurements.

* `Crystal::Command.` reused the SDK and project expansions. No limit fired. Median server completion took 0.73 ms.
* While recovering `compiler.`, the index lost the enclosing `record CompilerConfig` invocation. Rebuilding 704 SDK files took a median 95.2% of the time observed by the client. Indexing hit the alternatives limit once, the body size limit once and the flow limit twice. SDK expansion hit the alternatives limit five times, the flow limit once and the write limit once. No limit fired in the completion query itself.

In three control edits `compiler.compil` parsed cleanly and retained the invocation. Both graphs still rebuilt because [macro input comparison](../crates/index/src/sites.rs) includes the whole block. The next opportunity is to reuse independent expansions after an edit within a block.
