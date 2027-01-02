# R5 dual-surface routing, layout, and touch comparison

Comparison of the live developer preview (`kiu/tools/kiutrace/src/play.rs`) against the standalone host presentation harness (`kiu/crates/kiu-renderer/src/present.rs`, `examples/present_preview.rs`) for the R5 lifecycle gate. All tests remain separate from the shipping frontend (`zakuro`).

## What the standalone harness verifies

- **Independent dual-surface failure and recovery** (`PresentationRouter::present_dual_frame`):
  - Primary (`TOP_SCREEN_SUBSYSTEM`) and secondary (`BOTTOM_SCREEN_SUBSYSTEM`) route independently through `kiu_engine::replacement::Registry`.
  - Missing resources, resize failures, unavailable Vulkan, or forced errors on either surface fall back only that surface while the other continues presenting `NativePreview`.
  - Simultaneous failure falls back both surfaces with separate observable `FallbackReason` values, and each recovers on its next valid frame.
- **Held-image boundary across scene changes and reload** (`FallbackPolicy::HoldLastComplete`):
  - Both `last_complete_native` and `last_complete_secondary` are keyed by `(SceneGeneration, Shot, Eye, ProjectionMode)`.
  - Within the same scene/view, a transient error holds the last complete frame on the failing surface.
  - Across a `SceneGeneration` increment (reload), `Battle`/`Shot` change (`Air` -> `Land`), `Eye` change, or `ProjectionMode` change, the cached frame is discarded before fallback so a held image never crosses a scene change on either surface.
  - Full generation retirement and reclamation on both Vulkan renderers leaves `meshes=0, textures=0, descriptors=0, pending=0/0`.
- **Corner and Hidden layouts, resize during drag, focus loss, and hidden-surface touch release**:
  - `PresentationLayout::Corner` matches `kiutrace::play::Layout::Corner` (primary fits the full window; secondary fits `window / 3` anchored at the lower-right corner) and prioritizes secondary over primary in the overlapping corner.
  - `PresentationLayout::Hidden` and minimized `(0, 0)` windows omit the secondary placement and immediately release any active touch drag (`active_touch() == None`, `is_touch_dragging() == false`).
  - Window resize during an active drag immediately recomputes the touch point against the updated placement (clamping to `[0..319] x [0..239]`), or releases touch if the window becomes zero-sized.
  - Focus loss (`set_focused(false)`) immediately releases active touch and rejects pointer input until focus returns and a fresh press occurs.

## Before integration — comparison with `kiu/tools/kiutrace/src/play.rs`

| Behavior | Standalone harness (`present.rs`) | Live preview (`kiutrace/src/play.rs`) | Gap to close before frontend exposure |
| --- | --- | --- | --- |
| Independent surface failure | Primary and secondary fail/recover independently on adapter, resize, missing-resource, or render errors. | Adapter refusals (`advance` / `advance_below`) fall back each screen independently via `shows()`. However, a Vulkan error from `renderer.draw_beside()` in `present()` returns `Err` and exits the window via `settle()` instead of falling back to `show_beside()`. | Catch `draw_beside` errors and fall back the bottom screen alone to `show_beside`. |
| Held image across scene change / reload | `last_complete_native` and `last_complete_secondary` invalidate on `(SceneGeneration, Shot, Eye, ProjectionMode)` change. | `self.last` and `self.below` have no `SceneGeneration` or `Shot` invalidation. In `View::Native` on `Some(false)`, or in `View::Auto` during the 6-refresh `PATIENCE` window, `RedrawRequested` / `BOTTOM_ALONE` can re-present the previous scene's snapshot. | Key cached snapshots by `(SceneGeneration, Shot)` and drop them on scene change or state reload. |
| `Corner` and `Hidden` layouts | Both supported in `ScreenPlacements::compute`; `Corner` hits secondary before primary; `Hidden` omits secondary and drops secondary output. | `Layout::Corner` and `Layout::Hidden` match geometry and hit-test priority (`self.touch()` runs before `self.capture(true)`). | Parity in geometry; align integer vs float rounding if shared. |
| Resize during a drag | `set_window_size()` immediately recomputes `active_touch` against the new rect (clamped), or releases on `(0, 0)`. | `WindowEvent::Resized` is not handled for touch; `self.controls.touch` stays at pre-resize coordinates until the next `CursorMoved`, and minimizing to `[0, 0]` does not clear `self.touching`. | Recompute or release active touch on `WindowEvent::Resized` and clear `self.touching` when `touched()` returns `None`. |
| Hidden surfaces release touch | Switching to `Hidden` / `TopOnly` or `(0, 0)` immediately clears `dragging_surface` and `active_touch`. | Pressing `B` calls `self.lift()` before cycling `self.layout`, which releases touch on manual toggle; programmatic/zero-size disappearance leaves `self.touching = true` until mouse release. | Always clear `self.touching` whenever `bottom` is `None` or empty. |
| Focus loss | `set_focused(false)` immediately clears drag state and ignores moves/presses until refocused + fresh press. | `WindowEvent::Focused(false)` calls `self.capture(false)` (which calls `self.lift()` when `self.shown.is_some()`) and `self.controls.release()` (which clears keyboard/touch state). | Call `self.lift()` directly on `Focused(false)` unconditionally so `self.touching` cannot linger if `self.shown` is `None`. |

## Verification

On top of `ab0e9a56`:

- `KIU_RENDERER_REQUIRE_GPU=1 cargo test --locked --profile iter -p kiu-renderer`: **58 passed, 0 failed** on AMD Radeon RX 6600 (RADV NAVI23).
- `KIU_RENDERER_REQUIRE_GPU=1 cargo run --locked --profile iter -p kiu-renderer --example present_preview`: passed on AMD Radeon RX 6600 (`[dual-corner] pri=NativePreview sec=Some(NativePreview) drag_start=Some((160, 120)) after_resize=Some((319, 239)) after_hidden=None after_blur=None`; `[teardown] reclaimed=2 sec_reclaimed=2 ... pending=0/0`).
- `cargo clippy --locked -p kiu-renderer --all-targets -- -D warnings`: **0 warnings / 0 errors**.
- `cargo test --locked --profile iter -p kiu-engine -p kiu-recon -p kiu-adapter -p kiutrace`: **all passed** (`kiu-engine`: 80, `kiu-recon`: 5, `kiutrace`: 45, `kiu-adapter`: passed).
