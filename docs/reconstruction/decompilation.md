# Recover a subsystem contract

Begin with one question that a replay can settle. For R2, which submission drives a known landmark in the world during both battle types?

1. Locate the candidate in `kiu/analysis/functions.txt`. Keep the disassembly mode separate from the address. Inspect Ghidra callers, control flow and existing hook sites. Treat synthetic names and decompiler types as hypotheses.
2. Trace arguments before and after execution. Record register and stack inputs, return convention, object owner, aliasing, writes, callbacks, allocation, thread and lifetime. For a structure, track offsets, widths, optionality and the observation that distinguishes competing interpretations.
3. Compare the same event across Air Battle, Land Battle and transition. A static object can conceal a wrong transform. Change the camera and the object independently.
4. Put address-specific evidence in `kiu/analysis/FINDINGS.md`. Record contradictions, build scope and a replay recipe. Add a [database annotation](tooling.md) only for a supported claim.
5. Recover a small typed Rust operation, isolate guest conversion at its edges, then compare behavior before replacing any caller. Keep transitional C overrides in `kiu/overrides/`.

## Promotion review

An identified role needs a named observation. Analysis needs a supported interpretation. Typed requires a documented contract. Reconstructed needs a source location. Behavior verified requires repeatable comparison evidence and stated limits. Active requires a registered, tested rollout and fallback. Confidence describes strength of evidence at the current stage. It never authorizes activation.

When a counterexample appears, demote the record, preserve the contradiction and disable affected routes before widening coverage.
