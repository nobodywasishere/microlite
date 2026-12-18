# Where Microlite 0.40.0 lost definitions

The [430-site ledger](audit-0.40.0.tsv) covers every imperfect answer from the original WASM release, including the nine regressions. It has one row per compiler-traced call, with Microlite's actual destinations, a compiler receiver sample, both hovers, completion after a real edit, reference coverage and two diagnostic checks. All positions are one-based UTF-16. Tests use the compiler as an offline oracle. The server receives only source.

| Definition outcome | Released | After the nine fixes |
| --- | ---: | ---: |
| Exact | 4,690 | 4,699 |
| Empty | 310 | 303 |
| Expected plus other targets | 93 | 93 |
| Wrong destinations only | 27 | 25 |
| Total | 5,120 | 5,120 |

The comparison checked destination sets at every site. Only nine changed. The 5,092 native probes exclude 28 compiler templates with unsupported filename extensions. Native exact matches rose from 4,663 to 4,672. The [19 changed calls](snapshot/definitions.txt) from the earlier release comparison now have a separate CI check that cannot be updated by accepting response hashes.

## Nine recovered calls

- **Seven structural projections** regressed in `561b19e`. An operation after an assignment could rule out the base implementation, then shared-parent selection brought it back. That erased the common hash type of the surviving implementations. In two places, inferring the local from scratch then selected `LLVM::PhiTable`. Following the overrides restores both hash methods, their elements and the other chained lookups. A base method returning `self` can still describe its subtypes, as the numeric pipeline test requires.
- **One forwarded yield** regressed in `d6b5590`. The saved summary treated a type path as an ordinary value constant. Keeping the class receiver lets a closed-file block yield the builder that owns `puts`.
- **One open union** changed in `838f8a1`. Following the cast revealed a nilable lookup with an unknown branch. The helper in the error branch has no proven `NoReturn` contract. Navigation can offer the single concrete destination of `bind_to` without claiming the guard definitely exits. Complete unions and rename still require strict resolution.

## What to investigate next

These are triage groups, not 421 confirmed implementation bugs. Crystal can specialize a method at the caller. A language server analyzing an uncalled body can correctly report several possibilities where this particular executable used one. The labels identify the earliest observed loss of information or the competing declarations. Only the nine regressions above have commit-level causal evidence.

**Start with the 25 wrong-only answers.** Twenty are differences between a visible contract and a more specific runtime implementation (`specialization`). Examples include `IO#write` versus the HTTP response override, `Number#abs` versus `Int32#abs`, and the lexer's implicit `next_token` versus the parser override. Check which can safely offer implementations without choosing a caller. The remaining five have more actionable evidence.

| Call | What went wrong |
| --- | --- |
| `char.cr:352` | The restriction on `*sets : String` describes the elements. The local is a tuple. Jumping to `String#size` is wrong. The next line also loses `all?`. |
| `types.cr:1891` | An implicit call takes four arguments. The three-argument instance method hides a matching file-private helper at line 3616. |
| `set.cr:531` | The chosen `Enumerable(T)` constructor is less specific than the compiler's `Indexable(T)` overload. |
| `interpreter.cr:466` | A shorthand block projects `type` to XML's node class. The compiler yielded a compiler variable. |
| `types.cr:469` | Inferring the base `parents` result as `Nil` selects `Nil#try`. The traced receiver is an array. |

**The 93 over-broad answers** split into 84 competing overload or declaration signatures and nine competing receiver implementations. The latter include tuple versus indexable iteration, path versus string conversion and named tuple versus hash operations. For overloads, inspect argument evidence before pruning. Repeated calls to `ASTNode#at` alone preserve both signatures when the argument is not sufficiently constrained.

**The 303 remaining empty answers** are grouped below. The ledger has a single primary label for each site to avoid counting downstream failures twice within a row.

| Lost evidence | Calls | Ledger labels |
| --- | ---: | --- |
| Untyped parameters, misleading structural bounds and an overly broad collection interface | 69 | input 62, structural 6, collection-bound 1 |
| Return type of an earlier member, omitted property type or chained collection transformation | 67 | chain 53, property 7, transform 7 |
| Shorthand receiver, yielded element or generic substitution | 57 | shorthand 30, yield 18, generic-slot 9 |
| Assignment, destructuring, indexed read or guard | 30 | assignment 13, multi-write 5, indexed 10, guard 2 |
| Instance or class field and value constant initialization | 23 | field 19, constant 4 |
| Bare name, inherited or implicit self lookup, lexical block context or implicit case subject | 30 | bare 13, inherited 9, lexical 6, case 2 |
| Computed expression, pointer operations, foreign callback or constructor | 21 | expression 12, pointer 7, foreign 1, constructor 1 |
| Variadic tuple shape and template context | 6 | splat 5, template 1 |

For example, several apparent collection failures in `semantic/call_error.cr` descend from one unknown `call_errors` parameter through `select`, `map` and `flat_map`. The `bytesize` misses in `llvm/di_builder.cr` show the opposite failure. Microlite has picked a pointer from a foreign call even though the compiler sees a string. Start by checking the restrictions and conversions that create that bound.

## The same 430 calls in other editor features

| Original outcome | Calls | Nonempty hover | Name offered, saved | Name offered, edited | Any traced reference recovered | Typo flagged |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Empty | 310 | 22 | 4 | 4 | 0 | 1 |
| Extra | 93 | 93 | 93 | 91 | 93 | 16 |
| Wrong only | 27 | 27 | 27 | 25 | 27 | 1 |
| Total | 430 | 142 | 124 | 120 | 120 | 18 |

- A nonempty hover or matching completion label measures availability. All 27 wrong jumps had hovers. Read the signatures before treating those as correct. Completion used the first character of the name, once in intact source and once with the rest of the name removed from an unsaved buffer.
- No original probe line received a diagnostic. Replacing only its method name with `microlite_nonexistent_probe` at the same position triggered 18 undefined-method errors. The other 412 edits were silent at that position. This is a sensitivity check on a deliberately difficult sample. Unknown receivers, dynamic methods and incomplete program evidence can all make silence appropriate.
- Searching from these imperfect calls covered 1,275 of 7,120 distinct eligible caller sites for 216 target methods. Only 38 of 430 queries covered every eligible caller without a traced conflict. 64 queries included at least one known conflict. An untraced result is unscored. See the [independent structural and generated reference checks](references.md) for a different sample and the rename safeguards.

## Replay

Use the [pinned export](README.md) on arm64 macOS with Crystal 1.22.3 and the released WASM from `c3c15af` (SHA-256 `220bbf0bcf4d23c30217f56488c539e52f2ba6eaf04860bfaec29e4f4518c91b`). The two input sample hashes are checked by [phase-gate.mjs](phase-gate.mjs). To reconstruct the imperfect subset, take the 1,024 primary and 4,096 additional WASM replies in that order and keep every non-exact verdict. The ledger records this order.

```sh
awk -F '\t' 'NR > 1 {print $1, $2, $3, $4}' bench/audit-0.40.0.tsv > "$stage/imperfect.txt"
node bench/semantic-audit.mjs "$project" "$stage/imperfect.txt" "$wasm" saved > "$stage/saved.jsonl"
node bench/semantic-audit.mjs "$project" "$stage/imperfect.txt" "$wasm" edits > "$stage/edits.jsonl"
node bench/reference-coverage.mjs "$project" "$stage/imperfect.txt" "$stage/calls.jsonl" "$stage/saved.jsonl" > "$stage/coverage.json"
```

The ledger's compiler column shows up to two distinct receiver spellings and a count of any others. For implicit calls it uses the selected definition's owner. To collect these extra fields, append `node.obj.try(&.type?).try(&.to_s), d.owner.to_s` to the tuple printed by [targets.cr](targets.cr) in a separate export. Match filenames, method names and converted UTF-16 source positions. All 430 targeted declarations were checked against the new trace. Blank receiver hovers include expressions without an adjacent identifier. The coverage columns use declaration-excluded reference requests. A dash in either diagnostic column means no diagnostic at the tested location.
