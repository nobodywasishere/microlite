# Microlite TODO

## Native host and responsiveness

- [ ] Resolve the native and WASM handling of HTML macro data. Opening `_macros_inherited.html` over stdio returns `-32602`. Verify all 28 excluded definition sites before comparing the two hosts on the full corpus.
- [ ] Reuse independent macro expansions when editing a block. The [two compiler probes](bench/limits.md#two-compiler-edits) show that an edit inside `record CompilerConfig` rebuilds the SDK even when the source parses cleanly.

- [ ] Preserve structural evidence when a trailing dot ends an incomplete `if` condition. In [probes 22 and 23](bench/phase-baseline.md#completion-correctness-on-the-24-compiler-edit-sites), untyped `host.` loses all members. Typing a letter, adding parentheses or supplying a type restores the expected methods.

## Live ECR in the caller’s scope

The [native suite](tests/ecr.rs) and [WASM worker](extension/test/worker.mjs) cover unsaved ECR edits, including UTF-16 line shifts with a fixed generated file. The [tracer](crates/semantics/src/analysis/templates/trace.rs) follows bounded macro expansions to ECR calls or indexed source markers. It keeps caller scope separate from template text. A marker grants no permission to read a file.

[Layout regressions](tests/layout_yields.rs) cover active callers across files, inheritance, overloads, unsaved changes and entrypoint switches.

### Remaining work

Keep this list frozen until structured types, enforced layers, the analysis and server split, and shared cache invalidation are complete (phases 2–5). Preserve current behavior and regression coverage during the moves.

- [ ] Resolve more computed filenames, including wrappers that synthesize the entire path from a non-path argument. Retire the fallback for unresolved render names and suffixes once the real callers have equivalent coverage.
- [ ] Keep distinct insertion contexts when several original templates contribute to one generated file. The current marker reader identifies contributors and marks custom results partial. It cannot recover a transformation that changed the original program.
- [ ] Recheck worst-case latency for shared views with many parents. Keep the bounds on recursion and candidate expansion, and refuse unsafe edits when the context is incomplete.

Keep project names, path conventions and custom rewrites out of the server. Revisit an opt-in external preprocessor only if real cases require exact regeneration. Project file permissions and execution are separate decisions.
