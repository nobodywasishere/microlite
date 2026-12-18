# Editor response snapshots

Run from the repository root with Python 3.10+, Git and the [native build prerequisites](../../docs/development.md#build).

```sh
python3 bench/snapshot.py --trace-types --diagnose-all
```

The first run fetches four pinned commits into `target/snapshot/git`. For offline use, pass `--repos ..` to read those commits from sibling clones named `crystal`, `kemal`, `ameba` and `lucky`. Neither path reads working tree changes. The corpus uses tracked Crystal sources under `src` without installed shards or external macro generators.

[Positions](positions.jsonl) are zero-based LSP UTF-16 positions with an anchor checked against the source. A `replace` entry edits that anchor in memory before the requests and closes the document afterwards. An optional `codes` array pins the ordered diagnostic codes even during `--update`. An empty array checks a valid edit. The expanded baseline has 122 positions, including 13 nonempty diagnostic results and 86 nonempty inlay ranges. In Crystal’s `src/uri.cr`, the hover on `segment_end_idx` checks that the first lookup of `String#index` retries the limited return analysis and preserves `~Int32?`. The Ameba `Reportable` probe checks that hover qualifies the argument of a nilable proc and retains its parentheses. The edits cover missing and extra arguments, type mismatches, missing methods, duplicate names, incomplete blocks and overflowing integers.

Each project gets a fresh server, a Linux x86-64 target, the same virtual paths and the complete Crystal 1.22.3 SDK. The [driver](../../examples/snapshot.rs) calls `Server::request` directly.

### Compiler definition checks

The same command opens the pinned Crystal sources as a compiler workspace and checks [19 call sites](definitions.txt) against their compiler targets. Each call must resolve to exactly one location at the expected file and line. This check runs even with `--update`. The fixture uses the [definition benchmark](../README.md) format with one-based UTF-16 positions.

### Diagnostic sweep

The command above matches Linux CI. With `--diagnose-all`, a separate release process tests a standalone typed local in every workspace, including the folderless SDK session. For each application it opens every unmodified Crystal source under `src/` and fails on any diagnostic. It then inserts a missing String method at the start of each buffer. The scan reports how many errors it can detect, saves the silent paths in `target/snapshot/<project>-silent.json` and fails if coverage falls below the pinned counts.

The current controls fire in all 187 Ameba files, two of 125 Lucky files and zero of 29 Kemal files. The pinned Lucky and Kemal revisions have no `shard.lock`. Unresolved imports prevent a proof of absence in their main programs. Lucky’s two independent generator scripts still exercise the standalone path. The SDK contains mutually exclusive platform implementations, so its own files are covered by targeted probes.

### Reviewing changes

For each change that can affect editor responses, run the snapshot check before committing. Include the regression test and reviewed hashes in the commit that changes the replies. If you discover a mismatch after committing, address it in the very next commit before starting another change. A check at push time can miss a broken intermediate commit.

Each position has five [SHA-256 digests](hashes.jsonl), one per JSON-RPC reply. Only object keys are sorted. Array order, text including whitespace, ranges, nulls and diagnostics all participate. A mismatch fails the run. The full responses and candidate hashes are under `target/snapshot/`. Save that directory's `responses.jsonl` from a clean run before changing the code. For an intentional change, review the exact responses before accepting new hashes.

```sh
cp target/snapshot/responses.jsonl target/before.jsonl
# Make the change and rerun the check, then inspect both diffs.
python3 bench/snapshot.py --trace-types --diagnose-all
diff -u bench/snapshot/hashes.jsonl target/snapshot/hashes.jsonl
diff -u target/before.jsonl target/snapshot/responses.jsonl
# Only after reviewing every difference, accept the changed replies.
python3 bench/snapshot.py --trace-types --diagnose-all --update
git diff -- bench/snapshot/hashes.jsonl
```

The optional trace feature collects distinct type strings on the request thread. The original 6,109 spellings and 11 additional spellings from diagnostic probes make up the [type corpus](types.jsonl). Only instrumented producers contribute. Treat other inputs as potentially incomplete or unfamiliar. The original spellings form the round-trip corpus. Compare new traces in `target/snapshot/types.jsonl` and retain the original cases even after an internal producer stops emitting them. Normal builds omit tracing.

The [Cargo workspace](../../docs/development.md#rust-workspace) now enforces dependency boundaries. Run `cargo tree --workspace --depth 1` to inspect the layers.
