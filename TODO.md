# Microlite TODO

## Live ECR in the caller’s scope

An edit to a template should immediately change inference, even when a build step previously compiled the template into a different file. Keep this working in WASM without invoking Crystal, saving the buffer or writing generated files.

- [ ] Track source origins through nested macro expansions. Use Crystal’s `#<loc:push>`, `#<loc:...>` and `#<loc:pop>` markers to associate generated fragments with their original templates, including code inserted by `read_file(...).id`. A marker is a location hint and cannot grant file access.
- [ ] Record the expansion context at each insertion point, including the receiver, lexical bindings, enclosing blocks and active target. Handle multiple callers of one template. Resolve helpers by identity so a project can shadow an SDK helper.
- [ ] Parse the current ECR buffer in Rust and analyze its Crystal expressions in each discovered context. Recompute positions from the edited text. Preserve assignments, narrowing, block parameters and `yield` across tags. Invalidate affected results on edits, close, dependency changes and target switches.
- [ ] Keep standalone ECR support for incomplete buffers and missing or ambiguous origin information. Mark results uncertain when a custom generator changes semantics. Never infer a generator’s transformation from stale output.
- [ ] Cover unsaved line shifts, UTF-16 positions, a layout yielding a nested view, a wrapper that injects locals, and an independently precompiled template whose generated file stays unchanged. Verify definitions, completion, hover and hints. Retire render-name and suffix heuristics once coverage is equivalent.

Keep project names, path conventions and custom rewrites out of the server. Revisit an opt-in external preprocessor only if real cases require exact regeneration. Project file permissions and execution are separate decisions.
