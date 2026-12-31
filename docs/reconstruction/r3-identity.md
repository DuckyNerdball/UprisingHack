# R3B — Native Object Identity and Resource Lifetime Management

**Scope:** `kiu/crates/kiu-engine/src/identity.rs` (exported as `kiu_engine::identity`) and offline log audit `kiu/scripts/r3_identity_log_audit.py`.

**Question:** Can the engine preserve a model's identity through draw reordering and temporary invisibility while rejecting stale history after reuse?

## Proposed API

`kiu_engine::identity` is dependency-free (`std` only, `#![forbid(unsafe_code)]`) and independent of guest memory, GPU handles, and Zakuro.

### Identity types

- `SceneGeneration(u64)`: lifetime epoch of the loaded world/scene. Advances on checkpoint restore, battle transition (Air to Land), and scene unload. Does **not** advance on a camera cut within the same loaded world.
- `AssetKey(u64)`: opaque persistent asset identifier (e.g. verified CMDL identity). Multiple live instances may share one `AssetKey`.
- `MeshPart(u32)` and `MeshKey { asset: AssetKey, part: MeshPart }`: persistent mesh/submesh identity independent of any individual instance.
- `ObjectSlot(u64)`: opaque adapter-side slot or handle (reusable; never permanent identity on its own).
- `LifetimeToken(u64)` and `LifetimeProof { Verified(LifetimeToken), Unverified }`: distinguishes adapter-proved object lifetimes from raw slot observations.
- `InstanceId(u64)`: monotonically allocated, never-reused engine identity for one live object instance.
- `InstanceMeshKey { instance: InstanceId, mesh: MeshKey }`: stable key for one mesh draw belonging to one persistent instance.
- `Eye { Left, Right }`: top-screen Eye submitting a draw.

### Tracker operations (`SceneTracker`)

- `SceneTracker::new(battle: Battle)`
- `begin_tick(&mut self, tick: u64)`: commits prior tick transforms, transitions previously `Visible` verified instances to `Hidden { last_seen_tick }` without destroying them, expires ephemeral `Unverified` instances from the prior tick, and detects tick discontinuities.
- `submit(&mut self, submission: DrawSubmission) -> SubmissionResolution`: resolves a draw to `Resolved { key, scene_generation, shot, motion, duplicate_in_eye, ephemeral }`, `Ambiguous { reason }`, or `Rejected { reason }`.
- `despawn(&mut self, slot: ObjectSlot, token: LifetimeToken) -> Option<InstanceId>` and `despawn_slot(&mut self, slot: ObjectSlot) -> Option<InstanceId>`: permanently retire an instance and tombstone its `(slot, token)` within the current `SceneGeneration`.
- `camera_cut(&mut self) -> TransitionReport`: advances `Shot.generation` and invalidates motion history without destroying live instances or resident assets.
- `checkpoint_restore(&mut self, battle: Battle) -> TransitionReport`: advances `SceneGeneration` and `Shot.generation`, retires all live instances, and clears motion history.
- `battle_transition(&mut self, next_battle: Battle) -> TransitionReport`: advances `SceneGeneration` and `Shot.generation`, updates `Battle`, retires all live instances, and clears motion history.
- `release_unreferenced_assets(&mut self) -> Vec<AssetKey>`: evicts tracked assets with zero live (`Visible` or `Hidden`) instances.
- `unload_scene(&mut self, next_battle: Battle) -> TransitionReport`: retires all live instances and releases all tracked assets.

## Invariants

1. **Separated identities:** `AssetKey`, `InstanceId`, and `MeshKey` are distinct types. Two objects sharing one `AssetKey` receive distinct `InstanceId`s and independent motion histories. Multiple `MeshPart`s on one object share one `InstanceId` with independent `MeshKey`s and per-mesh motion histories.
2. **Order independence:** Identity resolution depends only on `(SceneGeneration, ObjectSlot, LifetimeProof, AssetKey, MeshPart)` — never on draw index or submission order.
3. **Stereo Eye unification:** `Eye::Left` and `Eye::Right` submissions for the same object in the same tick resolve to the same `InstanceId` and observe the same tick-level `MotionHistory`. Submitting the second Eye (or an identical duplicate in the same Eye) never overwrites `previous_transform`. Conflicting transforms in the same tick return `Ambiguous { reason: ConflictingDuplicateSubmission }` and suppress history, for a verified lifetime. An unverified slot drawn at another place in the same tick is another instance, as menus draw one model at several places.
4. **Temporary invisibility vs destruction:** Unobserved verified instances transition to `LifecycleState::Hidden { last_seen_tick }` with **no frame timeout**. Returning after any gap preserves `InstanceId` while suppressing motion for the return tick (`HistoryInvalidation::VisibilityGap`), then resumes valid motion on the next adjacent tick. Destruction occurs only on explicit despawn, slot reuse with a new `LifetimeToken`, or scene generation change.
5. **No stale history after reuse or despawn:** A new `LifetimeToken` on an occupied `ObjectSlot` immediately retires the prior `InstanceId` (`DestroyReason::AddressReused`), allocates a new `InstanceId`, and suppresses motion (`HistoryInvalidation::AddressReused`). Replaying an explicitly despawned `(slot, token)` returns `Ambiguous { reason: StaleLifetimeToken }` and never resurrects the destroyed instance.
6. **Camera cut vs scene reset:** `camera_cut()` clears motion history (`HistoryInvalidation::CameraCut`) while preserving `InstanceId`s and resident `AssetKey`s. `checkpoint_restore()` and `battle_transition()` advance `SceneGeneration` and retire all live instances.
7. **Finite transforms only:** Any NaN or infinite float in a 3x4 transform is rejected (`RejectReason::NonFiniteTransform`) and invalidates subsequent motion history for that mesh.

## What happens when the adapter cannot prove continuity

- **Unverified raw slot (`LifetimeProof::Unverified`):** The tracker refuses to treat a raw guest address as permanent identity. Within a single tick, `Eye::Left` and `Eye::Right` still share an ephemeral `InstanceId` (tagged `ephemeral: true`) so both Eyes stay coherent for that tick, while `motion` is always `MotionHistory::Suppressed(HistoryInvalidation::UnverifiedLifetime)`. On the next `begin_tick`, the ephemeral `InstanceId` is retired (`DestroyReason::UnverifiedTickEnded`) and never linked to future ticks.
- **Ambiguous draw ownership (`MatchEvidence::Ambiguous`):** When the adapter cannot uniquely associate a draw with an owning instance (for example, a proximity or index-count tie), `submit` returns `SubmissionResolution::Ambiguous { reason: AdapterAmbiguousMatch }` so the caller must suppress motion vectors and avoid attributing that draw to any persistent instance.
- **Asset or transform contradictions:** Same `(slot, token)` with a changed `AssetKey`, or conflicting transforms within the same tick, return `SubmissionResolution::Ambiguous` and invalidate motion history.

## Automated tests

All tests live in `kiu/crates/kiu-engine/src/identity.rs` and run without a game dump:

| Scenario | Test |
| --- | --- |
| Reversed draw order | `reversed_draw_order_preserves_instance_identity_and_motion` |
| Two objects sharing an asset | `two_objects_sharing_one_asset_have_distinct_instances_and_histories` |
| Multiple meshes per object | `multiple_meshes_per_object_share_instance_id_with_independent_mesh_keys` |
| Stereo Eyes & duplicate Eye submissions | `both_eyes_tie_to_same_instance_and_duplicate_eye_submissions_are_safe` |
| Disappearance & return (120-tick gap, no timeout) | `temporary_invisibility_preserves_identity_without_timeout_and_suppresses_gap_motion` |
| Explicit despawn & stale token rejection | `explicit_despawn_retires_instance_and_rejects_stale_token` |
| Address reuse without prior despawn | `address_reuse_allocates_new_instance_and_rejects_stale_history` |
| Camera cut (history cleared, assets & IDs kept) | `camera_cut_clears_motion_history_without_destroying_instances_or_assets` |
| Checkpoint restore | `checkpoint_restore_invalidates_instances_and_scene_generation` |
| Air-to-Land transition & asset eviction/unload | `air_to_land_transition_retires_instances_and_allows_asset_eviction` |
| Unverified slot at two places in a tick | `an_unverified_object_drawn_at_two_places_in_one_tick_is_two` |
| Unverified raw address rejection | `unverified_raw_address_never_becomes_permanent_identity_or_motion_history` |
| Ambiguous matches, asset mismatch, non-finite transform | `ambiguous_matches_asset_mismatches_and_non_finite_transforms_are_rejected_or_suppressed` |
| Tick discontinuity | `tick_discontinuity_suppresses_motion_without_destroying_identity` |

## Characterization of existing R2 logs (`gpu3.log`, `gpu6.log`)

From `kiu/`, run `python3 scripts/r3_identity_log_audit.py trace/reconstruction/ch1-playthrough/gpu{3,6}.log`:

| Metric | Slot 3 Air Battle (`gpu3.log`) | Slot 6 Land Battle (`gpu6.log`) |
| --- | ---: | ---: |
| Logged ticks (ticks with top-screen draws) | 5 (4) | 5 (4) |
| Model submissions per tick | 8 | 18 |
| Unique CMDL assets (tick 0) | 4 | 17 |
| Shared CMDL assets | `17168490` (5 instances) | `17136990` (2 instances) |
| Moving vs static model origins (ticks 0–4) | 8 moving, 0 static | 10 moving, 8 static |
| Top-screen draws per Eye (tick 0) | 43 | 48 |
| Unique `(count, indexed)` draw signatures | 27 (8 duplicated) | 34 (7 duplicated) |
| Left/Right Eye draw sequences identical | Yes | Yes |
| Model & draw order constant across ticks | Yes | Yes |

### What can be inferred from these logs
- **Asset sharing occurs in both battles** (5 Air Battle instances share `17168490`; 2 Land Battle instances share `17136990`), proving `AssetKey` cannot double as `InstanceId`.
- **One model fans out to multiple draws and index counts collide** (43 draws from 8 models in Air; 48 draws from 18 models in Land; `(6, indexed)` repeats 7–9 times and `(540, indexed)` repeats 2–5 times per Eye), proving neither draw order nor `(count, indexed)` is a mesh or instance key.
- **Both Eyes receive matching draw sets per tick**, confirming stereo Eye submissions must resolve to the same instance without double-advancing motion history.

### Limits of the R2 logs (see [R3A](r3-ownership.md) for the additional evidence)
- **No draw-to-instance ownership link:** `vertex_sample` lines do not carry an owning model pointer, queue record, submesh index, or material reference.
- **No lifetime or generation token:** `model` lines record raw guest instance addresses only. A synthetic counter in tests is **not** recovered game evidence.
- **No lifecycle churn in the 5-tick window:** All 8 (Air) and 18 (Land) instances are present in identical order on all 5 ticks; disappearance/return, despawn, address reuse, draw reordering, camera cuts, checkpoint restores, and Air-to-Land transitions are not exercised in `gpu3.log` or `gpu6.log`.

## Integration example

```rust
use kiu_engine::Battle;
use kiu_engine::identity::{
    AssetKey, DrawSubmission, Eye, LifetimeProof, LifetimeToken, MatchEvidence,
    MeshPart, MotionHistory, ObjectSlot, SceneTracker, SubmissionResolution,
};

let mut tracker = SceneTracker::new(Battle::Air);
tracker.begin_tick(tick);

// When R3A supplies a verified owner + spawn generation + submesh index:
let res = tracker.submit(DrawSubmission {
    eye: Eye::Left,
    asset: AssetKey(cmdl_key),
    part: MeshPart(submesh_index),
    match_evidence: MatchEvidence::Identified {
        slot: ObjectSlot(instance_slot),
        lifetime: LifetimeProof::Verified(LifetimeToken(verified_spawn_gen)),
    },
    transform: model_to_world_3x4,
});

match res {
    SubmissionResolution::Resolved { key, motion, .. } => match motion {
        MotionHistory::Valid { previous_transform, .. } => {
            // Safe to emit motion vectors using (previous_transform -> current).
        }
        MotionHistory::Suppressed(_reason) => {
            // Draw natively, but suppress temporal motion history for this tick.
        }
    },
    SubmissionResolution::Ambiguous { .. } | SubmissionResolution::Rejected { .. } => {
        // Do not attribute to a persistent instance or emit motion vectors.
    }
}
```
