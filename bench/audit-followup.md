# Definition and reference audit after 0.40.0

We replayed the same Crystal 1.22.3 probes before this round (`32228c1`) and after it (`1be1851`). The [original audit](audit-0.40.0.md) covers the released build. The [follow-up ledger](audit-followup.tsv) keeps the same 430 sites, including the nine fixed before this round. The compiler trace supplied the expected destinations and callers for scoring. Microlite inferred types from source alone.

## Go to Definition

| WASM outcome | 0.40.0 | Before this round | After |
| --- | ---: | ---: | ---: |
| Exact | 4,690 | 4,699 | 4,784 |
| Expected plus other targets | 93 | 93 | 71 |
| Wrong targets only | 27 | 25 | 20 |
| Empty | 310 | 303 | 245 |
| Total | 5,120 | 5,120 | 5,120 |

Across the full sample, 87 answers became exact and two became empty after previously matching the trace. Of the original 430, 96 now match exactly, 71 include extra destinations, 20 still disagree and 243 are empty.

The native server returned identical target sets at all 5,092 shared sites. Its exact count rose from 4,672 to 4,757. The native host still excludes 28 HTML template sites. All 19 [pinned regressions](snapshot/definitions.txt) passed, including the nine recovered earlier.

Of the **303 empty answers**, 60 became exact and one gained the expected method alongside another target. The remaining 242 still lack a destination. The biggest improvements came from field initialization, shorthand block inputs, and chained calls through getters. We now follow chained assignments, field copies, factory results, non-returning fallback branches and generic inputs that are known even if the block result is open.

Five of these exact answers came from [class and module guards](../tests/union_guards.rs). A subclass can include a module absent from its parent. Discarding the branch lost the module's methods. Keeping only the module lost methods on the parent. Using the indexed inclusions to retain both constraints also recovered `type_vars.size` at `main_visitor.cr:300` and `:307`.

The original labels on those remaining misses include 62 untyped inputs, 39 earlier calls in a chain, 17 yielded values, 16 shorthand receivers and 13 assignments. These labels locate the first observed gap. They do not establish that every case is impossible to infer. The next place to look for independent evidence is a lost return type or block constraint earlier in a chain.

Of the **93 extra answers**, 25 became exact. An applicable narrower restriction can break a tie on a concrete argument. An unknown branch, incomparable restrictions or a missing argument type can still leave multiple choices. Nineteen calls named `at` still have more than one target. A block's presence affects dispatch. Its annotation can provide information about yielded values without making an overridden method a second target.

Of the five actionable wrong jumps, two became exact, two gained the expected destination alongside another viable target, and one became unknown.

| Source | Result |
| --- | --- |
| `char.cr:352` | The local splat is a tuple. Only `Tuple#size` remains. |
| `types.cr:1891` | The three-argument method cannot hide the four-argument helper in the defining file. Only line 3616 remains. |
| `set.cr:531` | Both the compiler's `Indexable` overload and the `Enumerable` fallback remain viable in a module body. |
| `types.cr:469` | Overrides can return a collection. Both `Object#try` and `Nil#try` are viable. |
| `interpreter/interpreter.cr:466` | An unbound element type can also satisfy the chain. The unrelated XML jump is gone. The result is unknown. |

The remaining 20 wrong-only results are all sites originally classified as specialization differences. The source can identify a declared method even when the traced executable reaches an override. We kept these disagreements in the score.

Two formerly exact results outside the 430 became empty. In `http/headers.cr:120:21` and `:122:29`, the untyped helper uses `index` and `size`. Crystal accepted the unchanged body with both `String` and `Array(Char)` as the value, keeping the word a `String`. The trace happened to use strings. A unique destination would require stronger evidence.

## Editing and diagnostics

| Measure on the 430 original sites | 0.40.0 | After |
| --- | ---: | ---: |
| Nonempty method hover | 142 | 208 |
| Name offered on saved source | 124 | 190 |
| Name offered after an unsaved edit | 120 | 186 |
| Any traced reference found | 120 | 187 |
| All eligible callers found without a traced conflict | 38 | 70 |
| Queries with at least one traced conflict | 64 | 58 |
| Distinct eligible callers found out of 7,120 | 1,275 | 3,883 |
| Deliberate method typos flagged | 18 | 25 |
| Diagnostics on the original lines | 0 | 0 |

Hover and both completion checks gained 67 sites each. Their only loss was the erroneous XML answer at `interpreter.cr:466`. Reference queries with conflicts fell from 64 to 58. Thirteen stopped conflicting and seven acquired a conflict.

A nonempty hover or matching label measures availability. A hover can still describe the wrong method. The typo control replaces one name at a time with `microlite_nonexistent_probe`. Missing-method checks now cover unchanged parameters restricted to concrete structs and enums, as well as variadic tuples. The other 405 edits stayed silent. An open receiver, a changed binding, a missing dependency or a possible macro provider can still prevent a diagnosis.

Crystal can parse the next statement after `if q.` as a multiline call or setter. When an edit leaves the dot just before an existing body, Microlite reports “Expected a method name after '.'” on the dot. Completion and hover can use a temporary identifier and separator collapsed to zero width. The document and its diagnostic stay intact. Opening a valid multiline call stays quiet. The [native and WASM edit test](../extension/test/parity.mjs) checks the error before and after completion, filling in the name and deleting it again.

Three native edit cycles at each of ten sites across Kagi Search, Ameba and Crystal had no misses, including both conditions in `uri.cr:208`. The [snapshot sweep](snapshot/README.md) verified 610 responses. All 44 changed lists lost only file-private completions from other files. No unexpected diagnostics appeared across 341 application sources. Missing-method controls stayed at 187/187 for Ameba, 0/29 for Kemal and 2/125 for Lucky with dependencies absent.

## Independent references and rename

We repeated the [independent reference replay](references.md#generated-methods-and-unrestricted-parameters) from `8e87c42`. The two groups overlap. Each conflict is an exact span that the compiler trace assigns to a different method.

| Corpus | Eligible | Covered before | Covered after | Conflicts before | Conflicts after |
| --- | ---: | ---: | ---: | ---: | ---: |
| Generated methods | 12,548 | 10,560 | 10,915 | 13 | 12 |
| Unrestricted parameters | 2,207 | 1,275 | 1,281 | 31 | 18 |

Generated methods gained 355 traced hits without losing any. Three conflicts disappeared and two new ones appeared. Both new disagreements involve an explicit union.

- The `InstanceVar#name` search includes `types.cr:661`. The parameter accepts three node types, including both `InstanceVar` and the traced `MetaVar`. Go to Definition on the call offers all three getters.
- The `metaclass` search at `types.cr:1725` starts on a union of `GenericClassInstanceType` and `NonGenericClassType`. It finds both the override at line 2199 and the base getter at line 123. The trace used the override here, so a base getter use at line 2929 scores as a conflict.

The unrestricted-parameter pass gained 11 and lost five. All five lost parameter hits were in the ambiguous HTTP helper above. The recursive lookup regression at `types.cr:965` is covered by [a test with two candidate getters](../tests/references.rs).

The editable-source rename replay made the same decisions and proposed the same edits as before. All 1,214 generated anchors and 606 of 608 unrestricted-parameter anchors were refused. The two accepted plans included all 15 eligible callers and two unscored sites. These are dry runs. An untraced location does not establish correctness.

## Replay

Use the [same pinned export and two samples](README.md#accuracy). Follow the [430-site replay](audit-0.40.0.md#replay) and [reference scoring instructions](references.md#generated-methods-and-unrestricted-parameters). For this run we split the independent edit probes into three consecutive batches of 144, 144 and 142. We kept the saved-source pass in its original order. The ledger retains the original cause label for grouping. `before` refers to the released 0.40.0 result and `after` to this run. The source keys use one-based UTF-16 columns.
