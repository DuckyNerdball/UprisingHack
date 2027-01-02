# R5 repeated reload and GPU cleanup

Synthetic dual-surface verification of initial load and two full reload cycles (`gen 1` -> `gen 2` -> `gen 3`) with reused resource identifiers, resize, independent and simultaneous surface failure, preview-off touch restoration, and fence-completed GPU resource reclamation. All checks are isolated from the shipping frontend (`zakuro`).

## Scope & fixtures

- **CPU policy test:** `present::tests::repeated_reload_dual_surface_policy_reused_ids_markers_and_touch_restoration` in `kiu/crates/kiu-renderer/src/present.rs`
- **Strict Vulkan test:** `present::tests::vulkan_repeated_reload_dual_surface_reused_ids_and_gpu_cleanup` in `kiu/crates/kiu-renderer/src/present.rs`
- **Standalone Vulkan CLI harness:** `kiu/crates/kiu-renderer/examples/verify_lifecycle.rs` (`--synthetic` mode; existing 4-argument capture replay mode unchanged)

Each cycle intentionally reuses the same `AssetKey`, `MeshKey`, `TextureKey`, `MaterialKey`, and `InstanceId` across all three generations (`9801` primary / `9802` secondary in `verify_lifecycle --synthetic`; `9001`/`9002` in CPU tests; `9501`/`9502` in Vulkan unit tests) with distinct `ResourceVersion`, distinct mesh depth (`z`), neutral white material tint (`[1, 1, 1, 1]`), distinct per-generation `TextureResource` texels, and distinct existing-surface frame markers so any stale GPU texture upload, descriptor set, mesh buffer, or held-frame bleed fails immediately.

## Per-cycle checks & results

Measured on **AMD Radeon RX 6600 (RADV NAVI23)** via:

```sh
cd kiu
KIU_RENDERER_REQUIRE_GPU=1 cargo run --locked --profile iter -p kiu-renderer --example verify_lifecycle -- --synthetic
```

| Cycle | Gen / Battle | Layout | Primary (size, checksum) | Secondary (size, checksum) | Reclaimed (pri/sec) | Scene live after fence (`m/t/d`) | Persistent caches (`pipe,samp`) | Pending retirements |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| `initial` | `1` / `Air` | `Stacked` | `400x240` `#e02b8c63384e1b25` | `320x240` `#ac4b812a62844325` | `2 / 2` | `0/0/0` , `0/0/0` | `(1, 1)` / `(1, 1)` | `0 / 0` |
| `reload-1` | `2` / `Land` | `Corner` | `480x288` `#44287a7721c6bb25` | `384x288` `#9d79407097ed8325` | `2 / 2` | `0/0/0` , `0/0/0` | `(1, 1)` / `(1, 1)` | `0 / 0` |
| `reload-2` | `3` / `Air` | `SideBySide` | `400x240` `#c2351a9c393ccb25` | `320x240` `#191e0cc08f8d4325` | `2 / 2` | `0/0/0` , `0/0/0` | `(1, 1)` / `(1, 1)` | `0 / 0` |

Within every cycle, both the CPU policy test and the strict Vulkan harness assert:

1. **No previous-generation bleed:** On `reload-1` and `reload-2`, forcing a fault on frame 0 of both surfaces under `FallbackPolicy::HoldLastComplete` routes both surfaces to `ActiveRoute::Existing` with the new cycle's existing markers (never holding the prior generation). On the first valid render, center pixels and checksums strictly match the new generation and differ from all prior generations.
2. **Resize:** Window and render-target dimensions change across cycles (`400x240 / 320x240` -> `480x288 / 384x288` -> `400x240 / 320x240` in `verify_lifecycle --synthetic`; `64x64 / 64x48` -> `96x64 / 80x60` -> `64x64 / 64x48` in unit tests).
3. **Independent & simultaneous failure + recovery:** Missing-mesh failure on primary leaves secondary in `NativePreview` with identical checksum; missing-mesh failure on secondary leaves primary in `NativePreview` with identical checksum; simultaneous forced errors fall back both to `Existing`, and the next valid frame restores both to `NativePreview`.
4. **Preview-off output & touch mapping:** Disabling preview on both surfaces returns `ActiveRoute::Existing` with the cycle's existing markers and preserves secondary touch mapping (`(160, 120)` at secondary center) in Dual Screen Mode and Single-Screen Screen Transform touch mapping (`(80, 60)`) when Dual Screen Mode is turned off.
5. **Scene resources vs persistent caches:** After `retire_generation(gen, last_fence)` and `reclaim_retired` on both stores/renderers, scene resources (`meshes`, `textures`, `descriptors`) drop to `0/0/0` and `pending_retirement_count()` drops to `0/0`, while persistent caches (`pipelines=1, samplers=1` per renderer) remain constant across all three generations.

## Verification commands & results

Run from `kiu/`, on top of `ab0e9a56`:

| Command | Result |
| --- | --- |
| `python3 -m unittest scripts/tests/test_pace_live.py` | 3 passed, 0 failed |
| `cargo test --locked --profile iter -p kiu-adapter -p kiu-engine -p kiu-recon -p kiutrace` | 151 passed, 0 failed (`kiu-adapter`: 15, `kiu-engine`: 80, `kiu-recon`: 5, `kiutrace`: 51) |
| `KIU_RENDERER_REQUIRE_GPU=1 cargo test --locked --profile iter -p kiu-renderer` | 60 passed, 0 failed (RX 6600 / RADV NAVI23) |
| `KIU_RENDERER_REQUIRE_GPU=1 cargo run --locked --profile iter -p kiu-renderer --example verify_lifecycle -- --synthetic` | Passed (3 generations, 0 leaked scene resources, `pending=0/0`) |
| `cargo clippy --locked -p kiu-renderer --all-targets -- -D warnings` | 0 warnings, 0 errors |

## Remaining gaps between harness and live preview (`kiutrace/src/play.rs`)

1. **Primary render-time substitution:** `play.rs` catches substitutable errors from `draw_beside` (bottom screen) via `can_substitute(self.view, &error)` and falls back to `show_beside`, but `present_eye` (top screen) still propagates `Err` unconditionally (`shown.map_err(...)?`) instead of substituting `live.feed.still(...)` in `View::Auto`.
2. **Explicit generation retirement vs unused timeout:** The standalone harness explicitly retires each `SceneGeneration` on reload and checks `meshes == 0 && textures == 0 && descriptors == 0 && pending == 0` right after fence completion. The live preview shares one `ResourceStore` and `UnlitRenderer` for both screens and relies on `Feed`'s 240-picture unused-resource eviction; repeated live state reloads have not yet been verified to drop live GPU scene handles to zero without waiting 240 frames.
3. **Preview-off presenter boundary & single-screen transforms:** In `play.rs`, `View::Game` still draws the emulator's framebuffer through `UnlitRenderer::present_eye` (`live.feed.still`) and `show_beside`, and does not model Single-Screen Screen Transform touch mapping. Switching preview off in a future frontend integration must return control to the shipping presenter and its Screen Transform contract.
4. **Unverified live cases:** Uninterrupted Chapter 1 playthrough across Air -> Land -> Chapter Results, live manual touch/input, audio continuity under load, and live reload cycles remain outside this synthetic harness.
