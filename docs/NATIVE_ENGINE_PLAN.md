# Native engine plan

The first deliverable is a repeatable comparison of Chapter 1 in two renderers. Keep the existing game in charge of gameplay and animation. Recover a camera, a moving object and static geometry in each battle before expanding to more content. An independent unlit view is enough to test those boundaries.

**Long-term goal.** Replace the runtime one verified subsystem at a time until the game can run from a player's own data without Zakuro. Keep compatibility available during the transition. Matching original compiler output is outside scope.

## Where we start

| Existing component | What we can reuse | Open question |
| --- | --- | --- |
| `kiu/tools/funclist` and `kiu/ghidra/ImportFunctions.java` | USA entry inventory and disassembly modes | Which candidates are real functions with understood contracts? |
| `kiu/analysis/FINDINGS.md`, Projection path and Game camera fields | View and projection submission, lens and pivot evidence | Which submit belongs to the active world in each battle? |
| `crates/zakuro-gpu/src/raster/hardware.rs` | Draw geometry, textures, lighting and depth references | Some vertices are already clipped. Can we identify instances before culling? |
| `crates/zakuro-gpu/src/backend/mod.rs` | Screen image and optional GPU view | No world motion or object identity crosses this boundary today. |
| `crates/zakuro-core/src/aim_mouse/variable_step.rs` | Playable timing baseline | Can independent presentation match its latency and sound? |

## Decisions and working references

- [Replacement boundary](adr/0022-native-reconstruction.md) and [architecture](reconstruction/architecture.md)
- [Vulkan decision](adr/0023-native-vulkan.md), [scene extraction](reconstruction/scene-extraction.md) and [renderer](reconstruction/native-renderer.md)
- [Timing decision](adr/0024-simulation-presentation.md), [simulation](reconstruction/simulation.md) and [multiplayer](reconstruction/multiplayer.md)
- [Recovery method](reconstruction/decompilation.md), [workbench](reconstruction/tooling.md) and [verification](reconstruction/verification.md)
- [Assets](reconstruction/asset-pipeline.md) and [modding SDK](reconstruction/modding-sdk.md)
- [Roadmap](RECONSTRUCTION_ROADMAP.md) and [current evidence](reconstruction/progress.md)

Land small reviewed changes behind default-off experiments. The initial tools are standalone workspace packages. There is no player setting or runtime dependency yet. Keep compatibility, input, UI and multiplayer development moving independently.
