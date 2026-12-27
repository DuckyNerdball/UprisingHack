# First scene extraction

Start at the submission described by `submit_camera_view` and `submit_camera` in the [workbench](tooling.md). Read `kiu/analysis/FINDINGS.md` under Projection path, Game camera fields and the relevant stereo evidence. Determine when each pass consumes its camera. The last matrix seen in a frame may belong to an overlay or another Eye.

## Capture contract

1. Observe before projection information is lost. Tag candidates with simulation tick, Eye, pass order, target, chapter generation and battle type. Preserve original floats. Reject unreadable or non-finite samples.
2. Verify row order, handedness, LCD pivot, widescreen adjustment, clipping and depth convention by projecting known landmarks against the same submission. Apply each conversion once. Choose one validated world sample per simulation tick per Eye.
3. Feed `CameraHistory` only the selected samples. Clear on cuts, checkpoint restore, fallback or unload. A generation change, skipped tick or battle change breaks continuity. A finite matrix alone is insufficient evidence of a valid world camera.
4. Trace backward from a draw to the owning model before culling. Record local vertex format, index order, transform hierarchy, material, skeleton palette and resource lifetime. Compare two copies of the same mesh. Separate a persistent asset key from an instance key with a spawn generation.
5. Test reordered draws, occlusion, despawn and address reuse. Never match by draw order. Expose missing geometry explicitly when the free camera reveals a culled region. Expand to pre-cull traversal before claiming off-screen coverage.

The proposed inspection view freezes a snapshot and moves a private camera. The player's aim rays, simulation camera and culling must stay unchanged. Inspect the same static landmark and moving object in each battle, then repeat through the transition.
