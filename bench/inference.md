# Caller-independent inference

Local native replay on Apple Silicon, December 17, 2026. The [benchmark guide](README.md) describes the Crystal 1.22.3 compiler trace. All runs used the same source locations and expected declarations. The baseline uses the saved 0.24.0 replies. Revision `7e5d6c2` removed incoming caller evidence. Revision `abd52a6` includes structural constraints on untyped receivers.

## Go to Definition

| Sample | Revision | Exact | Other nonempty answers | Empty | Includes expected |
| --- | --- | ---: | ---: | ---: | ---: |
| 1,024 calls | 0.24.0 | 906 | 22 | 96 | 921 |
| 1,024 calls | `7e5d6c2` | 852 | 25 | 147 | 870 |
| 1,024 calls | `abd52a6` | 909 | 23 | 92 | 924 |
| 120 calls after removing the entrypoint invocation | 0.24.0 | 108 | 5 | 7 | 112 |
| 120 calls after removing the entrypoint invocation | `7e5d6c2` | 100 | 5 | 15 | 104 |
| 120 calls after removing the entrypoint invocation | `abd52a6` | 111 | 5 | 4 | 115 |

Structural constraints preserved all 852 exact jumps in the caller-independent replay. Of the 57 additional exact results, 54 were previously empty and three previously included other targets. For example, in `to_json_single(json)` in `compiler/crystal/syntax/exception.cr`, the body calls `json.object` and `json.field`. The latter now goes directly to `json/builder.cr:280`. The [structural specs](../tests/structural.rs) exercise this kind of lookup with no callers.

The higher total conceals differences from 0.24.0. Of the 56 exact results lost when caller evidence was removed, 32 are exact again. Across the full sample, 27 jumps became exact relative to 0.24.0 and 24 stopped being exact. Of those 24, 23 returned no target and one returned additional targets. The [receiver replay](README.md#diagnose-unanswered-receiver-calls) can help distinguish an unknown binding from a failed operation.

One previously empty probe at `exception/call_stack/dwarf.cr:7` now selects `ELF#section?`. The benchmark project omits the `darwin` analysis flag, so its conditional import selects ELF. The recorded compiler trace expects Mach-O. A separate single-probe check with `darwin` added to the analysis target returned the expected `crystal/system/unix/mach_o.cr:119`. The table counts the unchanged benchmark configuration.

## Stability when the entrypoint changes

The smaller sample overlaps the larger one. Revision `abd52a6` preserved all 100 exact jumps from `7e5d6c2` and resolved 11 previously empty probes. It returned identical target sets for all 120 probes with and without the final `Crystal::Command.run` call, including the four empty answers. The trace supplies expected destinations from the original program. It does not establish which runtime specialization an uncalled method would use for arbitrary inputs.

Use [the two-root replay](README.md#navigation-after-removing-the-call-from-the-entrypoint) to repeat the check. Compare the complete sorted `actual` arrays at each source position as well as the exact-match totals.

| Probe list | SHA-256 |
| --- | --- |
| Shared | `023a599b38d46cc08ff2f83868f5c19ad66b02d4dd7367f0648af227f214f660` |
| Uncalled | `530784eddc0cc251326710e456f03078c4036d0b066e73b87f3860180fe02168` |
