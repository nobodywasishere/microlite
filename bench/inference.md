# Caller-independent inference

Local native replay on Apple Silicon, December 17, 2026. The [benchmark guide](README.md) describes the Crystal 1.22.3 compiler trace. Both runs used the same source locations and expected declarations. The baseline uses the saved 0.24.0 replies. The new binary came from `7e5d6c2`.

## Go to Definition

| Sample | Revision | Exact | Other nonempty answers | Empty | Includes expected |
| --- | --- | ---: | ---: | ---: | ---: |
| 1,024 calls | 0.24.0 | 906 | 22 | 96 | 921 |
| 1,024 calls | `7e5d6c2` | 852 | 25 | 147 | 870 |
| 120 calls after removing the entrypoint invocation | 0.24.0 | 108 | 5 | 7 | 112 |
| 120 calls after removing the entrypoint invocation | `7e5d6c2` | 100 | 5 | 15 | 104 |

On the larger sample, 850 exact jumps survived and two became exact. Of the 56 lost exact jumps, 52 returned no target and four returned the expected declaration alongside other candidates. All 56 involved explicit receivers. The smaller sample overlaps the larger one.

A separate [receiver replay](README.md#diagnose-unanswered-receiver-calls) checked all 52 newly empty results. In 28 cases navigation found the receiver's method parameter but hover had no type for it. Seven more led to assignments and one to a block parameter with no type. Nine had neither a receiver definition nor hover. Seven had no adjacent receiver token to probe.

Microlite no longer imports concrete argument types into untyped method declarations. For example, in `to_json_single(json)` in `compiler/crystal/syntax/exception.cr`, the body calls `json.object` and `json.field`. The receiver remains open. Microlite cannot yet combine these operations into enough information to navigate to the builder. The [contract specs](../tests/contracts.rs) cover cases where a typed parameter restriction in the body supplies evidence.

## Stability when the entrypoint changes

The same new binary returned identical target sets for all 120 probes with and without the final `Crystal::Command.run` call. This includes the 15 empty answers. The trace supplies expected destinations from the original program. It does not establish which runtime specialization an uncalled method would use for arbitrary inputs.

Use [the two-root replay](README.md#navigation-after-removing-the-call-from-the-entrypoint) to repeat the check. Compare the complete sorted `actual` arrays at each source position as well as the exact-match totals.

| Probe list | SHA-256 |
| --- | --- |
| Shared | `023a599b38d46cc08ff2f83868f5c19ad66b02d4dd7367f0648af227f214f660` |
| Uncalled | `530784eddc0cc251326710e456f03078c4036d0b066e73b87f3860180fe02168` |
