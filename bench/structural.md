# Structural inference follow-up

On December 17, 2026, revision `fd222c3` gained **77 exact definitions across 5,120 distinct calls** over `f48fc50`. Every previously exact definition stayed exact. The two samples come from the same Crystal 1.22.3 compiler checkout. They measure navigation to a single traced declaration. They cannot establish the correct type for every possible use of an uncalled method.

## Definition accuracy

| Sample | Native server | Exact | Extra or wrong | Empty | Expected anywhere |
| --- | --- | ---: | ---: | ---: | ---: |
| 1,024 | Microlite 0.24.0, incoming calls used | 906 | 22 | 96 | 921 |
| 1,024 | Microlite `f48fc50` | 909 | 23 | 92 | 924 |
| 1,024 | Microlite `fd222c3` | **922** | 24 | 78 | 938 |
| 1,024 | Crystalline 0.20.0 | 730 | 260 | 34 | **969** |
| 1,024 | Lattice 0.8.3 | 360 | 658 | 6 | 360 |
| Additional 4,096 | Microlite `f48fc50` | 3,640 | 108 | 348 | 3,726 |
| Additional 4,096 | Microlite `fd222c3` | **3,704** | 97 | 295 | 3,781 |
| 120 with entrypoint invocation removed | Microlite `f48fc50` | 111 | 5 | 4 | 115 |
| 120 with entrypoint invocation removed | Microlite `fd222c3` | **112** | 5 | 3 | 116 |

The [original sample](inference.md) was the starting point. A first run on the additional 4,096 calls exposed 12 lost exact jumps. We used those to refine the implementation, so the final score on that set is a regression check. The two 1,024-call competitor rows use [saved replies](RESULTS.md) checked against all 1,024 source positions and expected file and line pairs. Crystalline included the traced destination in more replies. Microlite returned it alone more often. All latency runs below are fresh.

Across both samples, 68 empty answers and nine other nonexact replies became exact. Two empty answers gained a list containing the traced method. Three replies became empty, including two that had contained the expected target among others. Those are `String.new` in `crystal/system/unix/file.cr:155` and `swapcontext` in `fiber/execution_context/thread_pool.cr:210`. The fixed benchmark flags omit CPU and OS flags. The SDK guards its context implementations by architecture. All 120 target sets in the smaller overlapping sample were identical before and after removing the final entrypoint invocation.

## The 24 original misses

Of the 24 earlier losses relative to 0.24.0, **13 are exact again**. The following paths are relative to `src/`, with `compiler/crystal/` omitted for compiler files.

| Evidence | Recovered sites |
| --- | --- |
| A local helper, typed expression or compatible argument restriction | `codegen/primitives.cr:240`, `macros/methods.cr:2394`, `http/headers.cr:120` |
| Block inputs, self yields and shared readers | `interpreter/compiler.cr:2654`, `macros/methods.cr:193`, `semantic/main_visitor.cr:2286`, `syntax/to_s.cr:565,600`, `tools/print_hierarchy.cr:408` |
| Open generic arguments, operators and chained calls | `http/content.cr:337`, `io/prefix_suffix_buffer.cr:73`, `sync/mu.cr:163` |
| C argument conversion and pointer aliases | `regex/pcre2.cr:243` |

The remaining eleven fall into three groups. These are limits of the available evidence and the current solver. The trace records one execution context.

| Result | Sites | Why a single destination is unsafe or still missing |
| --- | --- | --- |
| Both overloads, including the traced one | `semantic/main_visitor.cr:1152`, `crystal/hasher.cr:252` | The local evidence leaves both `bind_to` restrictions or both source pointer overloads viable. |
| Unknown collection or element | `compiler.cr:292`, `semantic/main_visitor.cr:1717,2323`, `slice/sort.cr:557` | Different collections support the same block. A tuple and an array can both supply a first element with a filename. Both `Range` and `Regex::MatchData` support zero-argument `begin` and `size`. |
| Other unresolved receivers and overrides | `codegen/call.cr:507`, `semantic/call.cr:534`, `semantic/main_visitor.cr:2300`, `semantic/type_declaration_visitor.cr:226`, `crystal/dwarf/backtraces.cr:286` | `type`, `size` and `value` have competing providers. The indexed value compared by `same?` lacks an established element type. The base and overriding `add_def` methods can both accept the constructed argument. |

The [structural tests](../tests/structural.rs) swap or remove callers and distinguish shared definitions from competing implementations. [Input restrictions](../tests/input_constraints.rs), [helper forwarding](../tests/structural_forward.rs), [blocks](../tests/structural_blocks.rs), [operators](../tests/structural_operators.rs) and [project guards](../tests/project.rs) have dedicated cases. A partial match cannot authorize rename.

## Native timing

Two serial runs per binary on the same Apple Silicon Mac. Times in milliseconds are pooled nearest-rank median / p95. A first jump includes queued document processing. These are native stdio timings, excluding editor UI and WASM.

| Definition replay, 1,024 calls twice | Previous | Current |
| --- | ---: | ---: |
| All 2,048 requests | 0.47 / 6.94 | 0.45 / 9.63 |
| First request in a file, 496 | 2.19 / 127.38 | 2.20 / 126.59 |
| Subsequent request, 1,552 | 0.40 / 2.00 | 0.39 / 2.95 |
| Maximum | 333.93 | 331.80 |

The median barely changed. The p95 got worse. All 38 requests over 100 ms in the current build and all 36 in the previous one followed a file switch. The largest repeatable slowdown was `compiler/crystal/loader.cr:24`, from about 1.2 to 127 ms. The two runs also reproduced a slowdown from about 7 to 34 ms at `codegen/call.cr:190`, which still has no answer.

### While a compiler was running

Fresh server processes ran the [latency workload](README.md) with `REBUILD_FIRST=1 ROUNDS=1`. Each pass made 24 definition, 24 hover, 24 reference and 19 completion requests where supported. Every Microlite request overlapped an external `crystal build --no-codegen`. We repeated the same positions on each warm server after the build.

| Server | Definition | Hover | References | Completion |
| --- | ---: | ---: | ---: | ---: |
| Microlite 0.24.0 | 0.58 / 53.42 | 0.51 / 3.13 | 19.51 / 65.28 | 1.07 / 3.29 |
| Previous `f48fc50` | 0.58 / 42.78 | 0.51 / 6.21 | 24.46 / 64.97 | 1.19 / 3.66 |
| Current `fd222c3` | 0.54 / 37.22 | 0.46 / 4.62 | 26.09 / 62.28 | 1.03 / 3.02 |
| Current, warm repeat | 0.43 / 9.02 | 0.41 / 1.97 | 0.20 / 0.57 | 0.94 / 2.61 |

All three versions hit every requested position in this small workload. The pre-structural revision `ca0d91c` had 44/48 hits each for definitions, hover and references and 34/38 for completion. Its medians on those hits were 0.61, 0.53, 20.74 and 1.00 ms respectively.

For each competitor the comparison includes only requests that both servers answered and that overlapped the build on both servers in the same trial. A definition must match the traced destination exactly. Completion must contain the requested name. A hover or reference list only needs to be nonempty. Reference timings say nothing about completeness. Crystalline did not advertise references.

| Competitor and operation | Paired / attempted | Microlite | Competitor |
| --- | ---: | ---: | ---: |
| Crystalline definition | 30 / 48 | 0.47 / 333.28 | 25.73 / 139.30 |
| Crystalline hover | 48 / 48 | 0.46 / 4.62 | 15.74 / 80.45 |
| Crystalline completion | 36 / 38 | 1.03 / 3.02 | 18.04 / 1,473.46 |
| Lattice definition | 17 / 48 | 0.49 / 37.22 | 4.49 / 858.65 |
| Lattice hover | 47 / 48 | 0.47 / 4.62 | 14.73 / 154.75 |
| Lattice references | 32 / 48 | 11.21 / 41.48 | 1.94 / 10.11 |
| Lattice completion | 28 / 38 | 1.09 / 3.02 | 234.02 / 304.05 |

One Lattice definition hit and one hover hit finished outside the build. Lattice was faster on the initial shared references. On the warm repeat, Microlite took 0.18 / 0.29 ms on those 32 shared hits versus 1.84 / 4.98 ms. The p95 for shared definitions against Crystalline includes the slow first file open. With only 30 paired samples, two slow requests determine that tail.

| Server | Startup to ready | Peak sampled server RSS |
| --- | ---: | ---: |
| Previous Microlite | 3.95–4.63 s | 175.5–175.7 MiB |
| Current Microlite | 3.89–4.38 s | 175.5–176.2 MiB |
| Crystalline | 7.75–8.68 s | 3,963–3,998 MiB |
| Lattice | Fixed 12 s wait | 197–219 MiB |

Microlite reported 4,034 files. The servers use different readiness signals. RSS samples cover only the language server process at intervals during requests. They exclude child compilers and may miss short peaks.

### Reproduction

Use the [shared corpus instructions](README.md) and the [recorded probe hashes](inference.md). The additional 4,096-position list has SHA-256 `28e291fe893198c0bdd290b07a4927d46e8e5d82626150bae32c130ed079c621`. Use the same `CRYSTAL_PATH` of `lib:$project/src` and the same compiler entrypoint and flags for every server. Run each latency comparison twice with fresh processes. Run the independent definition timing in both server orders, with no concurrent build. Keep source positions fixed and compare the sorted replies as well as aggregate hit counts.

To reproduce the second sample from the benchmark export, select the lowest 5,120 hashes and remove the first sample while preserving source order.

```sh
node bench/sample.mjs "$project" "$stage/calls.jsonl" 5120 |
  grep -Fvx -f "$stage/probes.txt" > "$stage/additional.txt"
shasum -a 256 "$stage/additional.txt"
```
