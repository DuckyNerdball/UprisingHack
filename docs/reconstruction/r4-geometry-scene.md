# Native Geometry and Scene Resource Structures (R4 Foundation)

Owned CPU-side geometry, material, texture, resource store, and per-tick snapshot structures live in `kiu/crates/kiu-engine` (`#![forbid(unsafe_code)]`, `std` only, zero guest pointers, zero Vulkan handles, zero Zakuro dependencies).

## Module map

- [`kiu/crates/kiu-engine/src/geometry.rs`](../../kiu/crates/kiu-engine/src/geometry.rs)
  - Provenance and keys: `ResourceVersion`, `ResourceFingerprint` (source digest, converter version, schema version), `MaterialKey`, `TextureKey`, optional `debug_name`.
  - Spatial metadata: `CoordinateSpace` (`Local` vs `World`), `Aabb` (finite validation, `center`, `extents`, `union`, `transform_3x4`, `bounding_sphere`), `BoundingSphere`.
  - PICA200/CMDL raw stream decoders (ready for R4A integration):
    - `AttributeComponent` (`I8`, `U8`, `I16`, `U16`, `F32`) and `AttributeStreamLayout` (`offset`, `stride`, `component`, `scale`).
    - `IndexFormat` (`U8`, `U16`, `U32`).
    - `decode_vec2_stream`, `decode_vec3_stream`, `decode_vec4_stream`, `decode_index_stream` — bounds-checked, overflow-safe, little-endian, rejecting non-finite scales/values and undersized buffers.
  - Validated CPU resources: `MeshGeometry` / `MeshGeometryDesc` (with `ResourceLimits` caps, index bounds checks, strip/fan triangulation), `MaterialResource` (`AlphaMode`, `CullMode`, `unlit`), `TextureResource` (`TextureFormat`, mip-chain byte-length validation).
  - Vulkan-ready interleaved packing:
    - `UNLIT_VERTEX_LAYOUT` (stride 12: `location 0` position `vec3` @ 0) and `pack_unlit_vertices_le()`.
    - `STANDARD_VERTEX_LAYOUT` (stride 48: position `vec3` @ 0, normal `vec3` @ 12, uv0 `vec2` @ 24, color `vec4` @ 32) and `pack_standard_vertices_le()`.
    - `pack_triangle_indices_le()` (triangulates strips/fans into little-endian `u32` bytes for `VK_INDEX_TYPE_UINT32`).
- [`kiu/crates/kiu-engine/src/scene.rs`](../../kiu/crates/kiu-engine/src/scene.rs)
  - `ResourceStore`: stores resident `MeshGeometry`, `MaterialResource`, and `TextureResource` tagged by `SceneGeneration`, assigns monotonic `ResourceVersion`s on replacement, and defers GPU retirement via `GpuFenceToken` until `reclaim_completed()` reports fence completion.
  - `ResourceVersions` and `ResourceStore::snapshot_versions(&SceneSnapshot)`: returns resident versions for all meshes, materials, and material-referenced textures required by a snapshot so a Vulkan renderer can diff against its upload cache.
  - `BonePaletteRange` (`MAX_BONE_PALETTE_SIZE = 128`): flat per-snapshot skeletal bone palette buffer (`SceneSnapshot::bone_palettes`) validated for non-empty, finite, in-bounds ranges.
  - `SceneSnapshot` and `SceneSnapshotBuilder`: immutable per-tick payload containing `EyeView`s (`Eye::Left` / `Eye::Right`), `SceneInstanceDraw`s (with `RenderPassKind`, `pass_index`, `MotionHistory`, `world_bounds`, optional `skin_palette` / `previous_skin_palette`), camera shot/tick validation, and `missing_resources(&ResourceStore)` for safe fallback.
  - `InspectionCamera` and projection helpers: presentation-private free camera (`view_matrix_3x4`, Vulkan `[0, 1]` `projection_matrix_4x4`, `as_camera_sample`) plus `transform_point_3x4`, `project_world_to_clip`, and `clip_to_top_screen_px` (matching the pivoted 400×240 top-screen formula in `kiu/scripts/check_camera_projection.py`).

## Verification

### Automated unit tests
All tests run without a game dump via `cargo test --locked --profile iter -p kiu-engine -p kiu-recon -p kiutrace`.

### Trace replay (`replay_scene`)
[`kiu/tools/kiu-recon/examples/replay_scene.rs`](../../kiu/tools/kiu-recon/examples/replay_scene.rs) replays logs and exported files of the [`resources` probe](r4-resources.md) through `SceneTracker` (with `LifetimeProof::Unverified`), `ResourceStore`, and `SceneSnapshotBuilder`, verifying:
- zero missing resources (`snapshot.missing_resources(&store).is_empty()`),
- identical Left and Right Eye mesh draw counts per tick,
- complete `snapshot_versions` coverage,
- zero early reclamations before fence completion, and complete retirement/reclamation on `retire_generation`.

It registers the recovered meshes, materials and textures, and replaces a material when its animation changes it. With a fourth argument it writes where each draw's vertices end up, for `check_draw_resources.py --scene`. Results are in [R4 input](r4-resources.md#scene-resources).
