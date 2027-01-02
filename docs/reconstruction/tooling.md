# Reconstruction workbench

Run from `kiu/`. The CLI reads files from its Cargo checkout on each invocation. It never needs the player's dump. No installation or database server is required.

```sh
cargo run --locked -p kiu-recon -- check
cargo run --locked -p kiu-recon -- report
cargo run --locked -p kiu-recon -- show submit_camera
mkdir -p trace/reconstruction
cargo run --locked -p kiu-recon -- dot > trace/reconstruction/calls.dot
cargo run --locked -p kiu-recon -- symbols > trace/reconstruction/symbols.tsv
```

`show` accepts a symbolic name or eight hex digits with an optional `0x` prefix. DOT contains annotated calls only. The symbol table is sorted by entry and has columns entry, mode and name. It does not modify a Ghidra project. Commands validate first and exit nonzero on malformed evidence.

## Schema 1

`kiu/analysis/functions.txt` supplies the base inventory. Unannotated is the implicit unknown state. `kiu/reconstruction/usa.json` supplies a title-specific list of reviewed annotations. Copy an existing record and edit it. Keep entries in ascending order.

| Field | Contract |
| --- | --- |
| entry, mode | Exact inventory key in uppercase hex and its arm or thumb mode |
| name, subsystem | Lowercase ASCII identifier starting with a letter. Function names are unique. |
| stage | `identified`, `analyzed`, `typed`, `reconstructed`, `behavior_verified` or `active` |
| confidence | `low`, `medium` or `high` independent of stage |
| finding | Exact level-two FINDINGS heading containing the prefixed address |
| calls | Optional array of distinct known function names. Omission means no documented edges. |
| implementation | Source location required from reconstructed onward |
| verification | Evidence reference required from behavior_verified onward |

The checker validates structure and presence. Reviewers verify claims, cited sources and replay results. The database never directly controls runtime dispatch.

## Next automation

1. Export Ghidra names, address modes, signatures and call edges to a local staging file. Diff against symbols.tsv by build and entry. Preserve user-defined symbols and require review before merging changes.
2. Add versioned type, field, global and ownership records when the first camera layout has supporting traces. Reference function keys. Keep uncertain alternatives explicit.
3. Index runtime observations by generation, tick, Eye and stable instance. Link comparison failures to replay recipes. Generate subsystem coverage and dependency views from the same records.
4. Feed reviewed replacement declarations to the adapter and expose resolved route, fallback reason and verification state in the Debug Window. Keep raw traces and game content local.
