//! Persistent object identity, resource lifetime, and motion history invalidation.
//!
//! Pure owned types and state transitions with no guest pointers, GPU handles,
//! or Zakuro runtime dependencies. Adapters pass opaque keys and verified
//! lifetime evidence across the boundary; whenever continuity cannot be proved,
//! motion history is explicitly suppressed rather than guessed.

use std::collections::{BTreeMap, BTreeSet};

use crate::{Battle, Shot};

/// Lifetime epoch of a loaded world/scene.
///
/// Advances on checkpoint restores, battle transitions (e.g. Air to Land), and
/// scene unloads. Unlike [`Shot::generation`], a camera cut within the same
/// loaded world does *not* advance `SceneGeneration`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SceneGeneration(pub u64);

/// Opaque persistent asset identifier (e.g. a verified CMDL content or table key).
///
/// Multiple live instances may share one `AssetKey`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AssetKey(pub u64);

/// Mesh or submesh slot within an asset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MeshPart(pub u32);

/// Persistent mesh identity independent of any individual instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MeshKey {
    pub asset: AssetKey,
    pub part: MeshPart,
}

/// Opaque adapter-side object slot (e.g. a pool slot or guest object address).
///
/// Slots are reusable and **never** constitute permanent identity on their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ObjectSlot(pub u64);

/// Adapter-verified birth/generation token distinguishing occupants of a reused slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct LifetimeToken(pub u64);

/// Whether the adapter positively proved object lifetime continuity for a slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LifetimeProof {
    /// Positive lifetime proof from the game or allocator (e.g. spawn generation).
    Verified(LifetimeToken),
    /// Only a raw slot was observed; cross-tick reuse cannot be ruled out.
    Unverified,
}

/// Engine-assigned persistent instance identifier within a tracker session.
///
/// Monotonically allocated and never reused after destruction or address reuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InstanceId(pub u64);

/// Stable identity of one mesh belonging to one persistent instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct InstanceMeshKey {
    pub instance: InstanceId,
    pub mesh: MeshKey,
}

/// Top-screen Eye that observed a draw submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Eye {
    Left,
    Right,
}

/// Adapter-supplied association between a draw and an object slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MatchEvidence {
    /// Draw was uniquely mapped to an object slot and optional lifetime proof.
    Identified {
        slot: ObjectSlot,
        lifetime: LifetimeProof,
    },
    /// Adapter could not uniquely determine the owning instance (e.g. heuristic tie).
    Ambiguous { candidate_count: usize },
}

/// One observed mesh draw submission for a single Eye on the current simulation tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawSubmission {
    pub eye: Eye,
    pub asset: AssetKey,
    pub part: MeshPart,
    pub match_evidence: MatchEvidence,
    /// Row-major 3x4 model-to-world transform. All entries must be finite.
    pub transform: [f32; 12],
}

/// Why a persistent instance was permanently retired.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DestroyReason {
    ExplicitDespawn,
    AddressReused,
    BattleTransition,
    CheckpointRestore,
    SceneUnload,
    UnverifiedTickEnded,
}

/// Current lifecycle state of a tracked instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LifecycleState {
    /// Observed in the active simulation tick.
    Visible { tick: u64 },
    /// Not observed in the active tick, but not destroyed. No frame timeout applies.
    Hidden { last_seen_tick: u64 },
    /// Permanently retired; its `InstanceId` will never be reactivated.
    Destroyed { reason: DestroyReason },
}

/// Reason why cross-tick motion history is suppressed for a submission.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryInvalidation {
    /// First tick this instance/mesh has been observed.
    NoPreviousSample,
    /// Adapter did not provide a verified lifetime token for this slot.
    UnverifiedLifetime,
    /// Slot was reused by a new object; previous occupant's history was discarded.
    AddressReused { retired_instance: InstanceId },
    /// Object was temporarily invisible for one or more ticks before returning.
    VisibilityGap {
        last_seen_tick: u64,
        current_tick: u64,
    },
    /// A camera cut cleared motion history without destroying the instance.
    CameraCut,
    /// Simulation tick did not advance by exactly 1.
    TickDiscontinuity {
        previous_tick: u64,
        current_tick: u64,
    },
    /// Two submissions for the same instance mesh in one tick disagreed on transform.
    ConflictingTransformInTick,
    /// Previous or current transform contained non-finite floats.
    NonFiniteTransform,
}

/// Resolved motion history for one `(InstanceId, MeshPart)` on the current tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MotionHistory {
    /// Safe adjacent-tick history from the immediately preceding simulation tick.
    Valid {
        previous_tick: u64,
        previous_transform: [f32; 12],
    },
    /// Motion vectors must be suppressed for this submission.
    Suppressed(HistoryInvalidation),
}

/// Why a submission could not be cleanly resolved to a single unambiguous instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AmbiguityReason {
    /// Adapter reported multiple or zero plausible owners.
    AdapterAmbiguousMatch { candidate_count: usize },
    /// Verified `(slot, token)` was already explicitly despawned in this scene generation.
    StaleLifetimeToken {
        slot: ObjectSlot,
        token: LifetimeToken,
    },
    /// Same verified `(slot, token)` was resubmitted with a different `AssetKey`.
    AssetMismatch {
        instance: InstanceId,
        expected: AssetKey,
        observed: AssetKey,
    },
    /// Same `(instance, mesh)` appeared twice in the same tick with conflicting transforms.
    ConflictingDuplicateSubmission {
        instance: InstanceId,
        part: MeshPart,
        eye: Eye,
    },
}

/// Reason a submission was rejected outright.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RejectReason {
    /// `begin_tick` has not been called yet.
    NoActiveTick,
    /// Submission transform contained NaN or infinity.
    NonFiniteTransform,
}

/// Outcome of resolving one [`DrawSubmission`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SubmissionResolution {
    /// Resolved to an instance and mesh key with explicit motion-history status.
    Resolved {
        key: InstanceMeshKey,
        scene_generation: SceneGeneration,
        shot: Shot,
        motion: MotionHistory,
        /// `true` if this exact `(instance, part, eye)` was already submitted this tick
        /// with an identical transform.
        duplicate_in_eye: bool,
        /// `true` if this submission only had an unverified slot (ephemeral to this tick).
        ephemeral: bool,
    },
    /// Ownership or consistency is ambiguous; motion history must be suppressed.
    Ambiguous { reason: AmbiguityReason },
    /// Submission was invalid (e.g. non-finite transform or no active tick).
    Rejected { reason: RejectReason },
}

/// Summary returned by scene lifecycle transitions (cuts, restores, battle changes, unloads).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TransitionReport {
    pub scene_generation: SceneGeneration,
    pub shot: Shot,
    pub retired_instances: Vec<InstanceId>,
    pub released_assets: Vec<AssetKey>,
}

/// Read-only view of a tracked asset's residency.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetStatus {
    pub asset: AssetKey,
    pub loaded_in: SceneGeneration,
    pub live_instance_count: usize,
    pub known_mesh_count: usize,
}

#[derive(Clone, Debug)]
struct MeshHistoryState {
    /// Transform committed at the end of the previous observed tick.
    last_committed_tick: Option<u64>,
    last_committed_transform: Option<[f32; 12]>,
    /// Transform and resolved motion history for the currently active tick.
    current_tick: Option<u64>,
    current_transform: Option<[f32; 12]>,
    current_motion: Option<MotionHistory>,
    /// Eyes that have already submitted this mesh in the currently active tick.
    eyes_seen_this_tick: BTreeSet<Eye>,
    /// Whether history was explicitly invalidated before the current tick (e.g. camera cut).
    pending_invalidation: Option<HistoryInvalidation>,
}

impl MeshHistoryState {
    fn new(pending_invalidation: Option<HistoryInvalidation>) -> Self {
        Self {
            last_committed_tick: None,
            last_committed_transform: None,
            current_tick: None,
            current_transform: None,
            current_motion: None,
            eyes_seen_this_tick: BTreeSet::new(),
            pending_invalidation,
        }
    }

    fn advance_tick(&mut self) {
        if let (Some(t), Some(xform)) = (self.current_tick, self.current_transform) {
            self.last_committed_tick = Some(t);
            self.last_committed_transform = Some(xform);
        }
        self.current_tick = None;
        self.current_transform = None;
        self.current_motion = None;
        self.eyes_seen_this_tick.clear();
    }

    fn invalidate(&mut self, reason: HistoryInvalidation) {
        self.last_committed_tick = None;
        self.last_committed_transform = None;
        self.current_motion = Some(MotionHistory::Suppressed(reason));
        self.pending_invalidation = Some(reason);
    }
}

#[derive(Clone, Debug)]
struct InstanceRecord {
    id: InstanceId,
    scene_generation: SceneGeneration,
    asset: AssetKey,
    lifetime: LifetimeProof,
    state: LifecycleState,
    meshes: BTreeMap<MeshPart, MeshHistoryState>,
    pending_invalidation: Option<HistoryInvalidation>,
}

#[derive(Clone, Debug)]
struct AssetRecord {
    loaded_in: SceneGeneration,
    live_instances: BTreeSet<InstanceId>,
    known_meshes: BTreeSet<MeshPart>,
}

/// Tracks persistent object instances, asset residency, and safe motion history
/// across ticks, stereo Eyes, draw reordering, occlusion, and scene transitions.
pub struct SceneTracker {
    scene_generation: SceneGeneration,
    shot: Shot,
    next_instance_id: u64,
    active_tick: Option<u64>,
    previous_tick: Option<u64>,
    tick_discontinuity: Option<HistoryInvalidation>,
    instances: BTreeMap<InstanceId, InstanceRecord>,
    /// Live verified instances indexed by their currently occupied `ObjectSlot`.
    live_verified_slots: BTreeMap<ObjectSlot, InstanceId>,
    /// Ephemeral unverified instances valid for the current tick only.
    ephemeral_slots_this_tick: BTreeMap<(ObjectSlot, AssetKey), Vec<InstanceId>>,
    /// Explicitly despawned verified tokens in the current `SceneGeneration`.
    despawned_tokens: BTreeSet<(ObjectSlot, LifetimeToken)>,
    assets: BTreeMap<AssetKey, AssetRecord>,
}

impl SceneTracker {
    /// Creates a new tracker for the given initial [`Battle`] phase.
    pub fn new(battle: Battle) -> Self {
        Self {
            scene_generation: SceneGeneration(1),
            shot: Shot {
                generation: 1,
                battle,
            },
            next_instance_id: 1,
            active_tick: None,
            previous_tick: None,
            tick_discontinuity: None,
            instances: BTreeMap::new(),
            live_verified_slots: BTreeMap::new(),
            ephemeral_slots_this_tick: BTreeMap::new(),
            despawned_tokens: BTreeSet::new(),
            assets: BTreeMap::new(),
        }
    }

    pub fn scene_generation(&self) -> SceneGeneration {
        self.scene_generation
    }

    pub fn shot(&self) -> Shot {
        self.shot
    }

    pub fn active_tick(&self) -> Option<u64> {
        self.active_tick
    }

    /// Expired ephemeral records are inspectable for one tick. Verified retirements remain queryable.
    pub fn instance_state(&self, id: InstanceId) -> Option<LifecycleState> {
        self.instances.get(&id).map(|rec| rec.state)
    }

    /// Returns the [`AssetKey`] associated with an [`InstanceId`].
    pub fn instance_asset(&self, id: InstanceId) -> Option<AssetKey> {
        self.instances.get(&id).map(|rec| rec.asset)
    }

    /// Returns the [`SceneGeneration`] in which an [`InstanceId`] was allocated.
    pub fn instance_scene_generation(&self, id: InstanceId) -> Option<SceneGeneration> {
        self.instances.get(&id).map(|rec| rec.scene_generation)
    }

    /// Returns residency info for a tracked [`AssetKey`], if still loaded.
    pub fn asset_status(&self, asset: AssetKey) -> Option<AssetStatus> {
        self.assets.get(&asset).map(|rec| AssetStatus {
            asset,
            loaded_in: rec.loaded_in,
            live_instance_count: rec.live_instances.len(),
            known_mesh_count: rec.known_meshes.len(),
        })
    }

    /// Number of currently tracked (resident) assets.
    pub fn resident_asset_count(&self) -> usize {
        self.assets.len()
    }

    /// Begins a new simulation tick.
    ///
    /// - Commits transforms from the prior tick.
    /// - Transitions previously `Visible` verified instances to `Hidden` without
    ///   destroying them (temporary invisibility is never a timeout).
    /// - Retires ephemeral unverified instances from the prior tick so raw
    ///   addresses never become permanent cross-tick identity.
    /// - Records a [`HistoryInvalidation::TickDiscontinuity`] if `tick` does not
    ///   follow the previous tick by exactly 1.
    pub fn begin_tick(&mut self, tick: u64) {
        let prev_tick = self.active_tick;

        self.instances.retain(|_, rec| {
            !matches!(
                rec.state,
                LifecycleState::Destroyed {
                    reason: DestroyReason::UnverifiedTickEnded
                }
            )
        });

        // Retire ephemeral unverified instances from the previous tick.
        let ephemeral_ids: Vec<InstanceId> =
            self.ephemeral_slots_this_tick.values().flatten().copied().collect();
        self.ephemeral_slots_this_tick.clear();
        for id in ephemeral_ids {
            self.retire_instance(id, DestroyReason::UnverifiedTickEnded);
        }

        // Advance verified instances: commit last tick's transforms and mark visible ones hidden
        // until observed again in the new tick.
        for rec in self.instances.values_mut() {
            if matches!(rec.state, LifecycleState::Destroyed { .. }) {
                continue;
            }
            for mesh in rec.meshes.values_mut() {
                mesh.advance_tick();
            }
            if matches!(
                rec.pending_invalidation,
                Some(HistoryInvalidation::AddressReused { .. })
            ) {
                rec.pending_invalidation = None;
            }
            if let LifecycleState::Visible { tick: seen } = rec.state {
                rec.state = LifecycleState::Hidden {
                    last_seen_tick: seen,
                };
            }
        }

        self.previous_tick = prev_tick;
        self.active_tick = Some(tick);
        self.tick_discontinuity = match prev_tick {
            Some(prev) if prev.checked_add(1) != Some(tick) => {
                Some(HistoryInvalidation::TickDiscontinuity {
                    previous_tick: prev,
                    current_tick: tick,
                })
            }
            _ => None,
        };
    }

    /// Submits one observed mesh draw for the active simulation tick.
    pub fn submit(&mut self, submission: DrawSubmission) -> SubmissionResolution {
        let Some(tick) = self.active_tick else {
            return SubmissionResolution::Rejected {
                reason: RejectReason::NoActiveTick,
            };
        };

        if !submission.transform.iter().all(|v| v.is_finite()) {
            // If this matches a live verified instance, invalidate its mesh history so
            // subsequent ticks cannot interpolate across corrupted data.
            if let MatchEvidence::Identified {
                slot,
                lifetime: LifetimeProof::Verified(token),
            } = submission.match_evidence
            {
                if let Some(&id) = self.live_verified_slots.get(&slot) {
                    if let Some(rec) = self.instances.get_mut(&id) {
                        if rec.lifetime == LifetimeProof::Verified(token) {
                            if let Some(mesh) = rec.meshes.get_mut(&submission.part) {
                                mesh.invalidate(HistoryInvalidation::NonFiniteTransform);
                            }
                        }
                    }
                }
            }
            return SubmissionResolution::Rejected {
                reason: RejectReason::NonFiniteTransform,
            };
        }

        match submission.match_evidence {
            MatchEvidence::Ambiguous { candidate_count } => SubmissionResolution::Ambiguous {
                reason: AmbiguityReason::AdapterAmbiguousMatch { candidate_count },
            },
            MatchEvidence::Identified {
                slot,
                lifetime: LifetimeProof::Unverified,
            } => self.submit_unverified(tick, slot, submission),
            MatchEvidence::Identified {
                slot,
                lifetime: LifetimeProof::Verified(token),
            } => self.submit_verified(tick, slot, token, submission),
        }
    }

    /// Explicitly marks a verified `(slot, token)` as destroyed.
    ///
    /// Its [`InstanceId`] transitions to [`LifecycleState::Destroyed`] and the
    /// `(slot, token)` pair cannot be resurrected within the same `SceneGeneration`.
    pub fn despawn(&mut self, slot: ObjectSlot, token: LifetimeToken) -> Option<InstanceId> {
        self.despawned_tokens.insert((slot, token));
        let &id = self.live_verified_slots.get(&slot)?;
        let matches = self
            .instances
            .get(&id)
            .is_some_and(|rec| rec.lifetime == LifetimeProof::Verified(token));
        if !matches {
            return None;
        }
        self.live_verified_slots.remove(&slot);
        self.retire_instance(id, DestroyReason::ExplicitDespawn);
        Some(id)
    }

    /// Explicitly marks whatever live verified instance currently occupies `slot` as destroyed.
    pub fn despawn_slot(&mut self, slot: ObjectSlot) -> Option<InstanceId> {
        let id = self.live_verified_slots.remove(&slot)?;
        if let Some(rec) = self.instances.get(&id) {
            if let LifetimeProof::Verified(token) = rec.lifetime {
                self.despawned_tokens.insert((slot, token));
            }
        }
        self.retire_instance(id, DestroyReason::ExplicitDespawn);
        Some(id)
    }

    /// Records a camera cut within the same loaded world.
    ///
    /// Advances [`Shot::generation`] and clears motion history for all live
    /// instances, **without** destroying instances or releasing loaded assets.
    pub fn camera_cut(&mut self) -> TransitionReport {
        self.shot.generation = self.shot.generation.saturating_add(1);
        for rec in self.instances.values_mut() {
            if matches!(rec.state, LifecycleState::Destroyed { .. }) {
                continue;
            }
            rec.pending_invalidation = Some(HistoryInvalidation::CameraCut);
            for mesh in rec.meshes.values_mut() {
                mesh.invalidate(HistoryInvalidation::CameraCut);
            }
        }
        TransitionReport {
            scene_generation: self.scene_generation,
            shot: self.shot,
            retired_instances: Vec::new(),
            released_assets: Vec::new(),
        }
    }

    /// Handles a checkpoint restore / save-state load.
    ///
    /// Advances both [`SceneGeneration`] and [`Shot::generation`], retires all
    /// live instances, and clears all motion history. Assets remain resident
    /// until [`Self::release_unreferenced_assets`] or [`Self::unload_scene`] is called.
    pub fn checkpoint_restore(&mut self, battle: Battle) -> TransitionReport {
        self.reset_scene(battle, DestroyReason::CheckpointRestore, false)
    }

    /// Handles a battle phase transition (e.g. Air Battle to Land Battle).
    ///
    /// Advances both [`SceneGeneration`] and [`Shot::generation`], updates
    /// [`Shot::battle`], retires all live instances, and clears all motion history.
    /// Unreferenced assets from the previous phase are not force-released until
    /// [`Self::release_unreferenced_assets`] or [`Self::unload_scene`] is called.
    pub fn battle_transition(&mut self, next_battle: Battle) -> TransitionReport {
        self.reset_scene(next_battle, DestroyReason::BattleTransition, false)
    }

    /// Unloads the current scene completely, retiring all live instances and
    /// releasing all tracked assets.
    pub fn unload_scene(&mut self, next_battle: Battle) -> TransitionReport {
        self.reset_scene(next_battle, DestroyReason::SceneUnload, true)
    }

    /// Releases all tracked assets that currently have zero live (`Visible` or `Hidden`)
    /// instances referencing them, returning the released keys.
    pub fn release_unreferenced_assets(&mut self) -> Vec<AssetKey> {
        let unused: Vec<AssetKey> = self
            .assets
            .iter()
            .filter_map(|(&key, rec)| rec.live_instances.is_empty().then_some(key))
            .collect();
        for key in &unused {
            self.assets.remove(key);
        }
        unused
    }

    fn submit_unverified(
        &mut self,
        tick: u64,
        slot: ObjectSlot,
        submission: DrawSubmission,
    ) -> SubmissionResolution {
        // The same object drawn at two places in one tick, as menus do, is two for the picture. Nothing links either to
        // another tick, so neither can have a wrong history.
        let known = self
            .ephemeral_slots_this_tick
            .get(&(slot, submission.asset))
            .into_iter()
            .flatten();
        let existing = known.copied().find(|id| {
            self.instances[id].meshes.get(&submission.part).is_none_or(|mesh| {
                mesh.current_tick != Some(tick)
                    || mesh.current_transform == Some(submission.transform)
            })
        });
        let id = match existing {
            Some(existing) => existing,
            None => {
                let id = self.allocate_instance(
                    submission.asset,
                    LifetimeProof::Unverified,
                    tick,
                    Some(HistoryInvalidation::UnverifiedLifetime),
                );
                self.ephemeral_slots_this_tick
                    .entry((slot, submission.asset))
                    .or_default()
                    .push(id);
                id
            }
        };

        self.record_mesh_submission(
            id,
            tick,
            submission,
            true,
            Some(HistoryInvalidation::UnverifiedLifetime),
        )
    }

    fn submit_verified(
        &mut self,
        tick: u64,
        slot: ObjectSlot,
        token: LifetimeToken,
        submission: DrawSubmission,
    ) -> SubmissionResolution {
        if self.despawned_tokens.contains(&(slot, token)) {
            return SubmissionResolution::Ambiguous {
                reason: AmbiguityReason::StaleLifetimeToken { slot, token },
            };
        }

        let mut reuse_invalidation = None;
        let id = if let Some(&existing_id) = self.live_verified_slots.get(&slot) {
            let existing = &self.instances[&existing_id];
            if existing.lifetime == LifetimeProof::Verified(token) {
                if existing.asset != submission.asset {
                    let expected = existing.asset;
                    // Suppress motion history on the existing instance because the
                    // adapter reported inconsistent asset ownership for the same token.
                    if let Some(rec) = self.instances.get_mut(&existing_id) {
                        for mesh in rec.meshes.values_mut() {
                            mesh.invalidate(HistoryInvalidation::ConflictingTransformInTick);
                        }
                    }
                    return SubmissionResolution::Ambiguous {
                        reason: AmbiguityReason::AssetMismatch {
                            instance: existing_id,
                            expected,
                            observed: submission.asset,
                        },
                    };
                }
                existing_id
            } else {
                // Address/slot reuse: retire the previous occupant immediately.
                if let LifetimeProof::Verified(old) = existing.lifetime {
                    self.despawned_tokens.insert((slot, old));
                }
                self.live_verified_slots.remove(&slot);
                self.retire_instance(existing_id, DestroyReason::AddressReused);
                let inv = HistoryInvalidation::AddressReused {
                    retired_instance: existing_id,
                };
                reuse_invalidation = Some(inv);
                let fresh = self.allocate_instance(
                    submission.asset,
                    LifetimeProof::Verified(token),
                    tick,
                    Some(inv),
                );
                self.live_verified_slots.insert(slot, fresh);
                fresh
            }
        } else {
            let fresh = self.allocate_instance(
                submission.asset,
                LifetimeProof::Verified(token),
                tick,
                None,
            );
            self.live_verified_slots.insert(slot, fresh);
            fresh
        };

        self.record_mesh_submission(id, tick, submission, false, reuse_invalidation)
    }

    fn record_mesh_submission(
        &mut self,
        id: InstanceId,
        tick: u64,
        submission: DrawSubmission,
        ephemeral: bool,
        forced_invalidation: Option<HistoryInvalidation>,
    ) -> SubmissionResolution {
        // Register mesh part on the asset.
        if let Some(asset_rec) = self.assets.get_mut(&submission.asset) {
            asset_rec.known_meshes.insert(submission.part);
        }

        let tick_discontinuity = self.tick_discontinuity;
        let scene_generation = self.scene_generation;
        let shot = self.shot;

        let rec = self
            .instances
            .get_mut(&id)
            .expect("instance must exist after lookup/allocation");
        rec.state = LifecycleState::Visible { tick };
        let instance_pending = rec.pending_invalidation;

        let mesh = rec
            .meshes
            .entry(submission.part)
            .or_insert_with(|| MeshHistoryState::new(instance_pending));

        let duplicate_in_eye = !mesh.eyes_seen_this_tick.insert(submission.eye);

        if mesh.current_tick == Some(tick) {
            // Already observed in this tick (second Eye or duplicate submission in same Eye).
            if mesh.current_transform != Some(submission.transform) {
                mesh.invalidate(HistoryInvalidation::ConflictingTransformInTick);
                return SubmissionResolution::Ambiguous {
                    reason: AmbiguityReason::ConflictingDuplicateSubmission {
                        instance: id,
                        part: submission.part,
                        eye: submission.eye,
                    },
                };
            }
            let motion = mesh.current_motion.unwrap_or(MotionHistory::Suppressed(
                HistoryInvalidation::NoPreviousSample,
            ));
            return SubmissionResolution::Resolved {
                key: InstanceMeshKey {
                    instance: id,
                    mesh: MeshKey {
                        asset: submission.asset,
                        part: submission.part,
                    },
                },
                scene_generation,
                shot,
                motion,
                duplicate_in_eye,
                ephemeral,
            };
        }

        // First observation of this (instance, mesh_part) in the active tick.
        let pending = mesh.pending_invalidation.take();
        let motion = if let Some(reason) = forced_invalidation.or(pending) {
            MotionHistory::Suppressed(reason)
        } else if let Some(reason) = tick_discontinuity {
            MotionHistory::Suppressed(reason)
        } else {
            match (mesh.last_committed_tick, mesh.last_committed_transform) {
                (Some(prev_tick), Some(prev_xform)) if prev_tick.checked_add(1) == Some(tick) => {
                    MotionHistory::Valid {
                        previous_tick: prev_tick,
                        previous_transform: prev_xform,
                    }
                }
                (Some(last_seen_tick), Some(_)) => {
                    MotionHistory::Suppressed(HistoryInvalidation::VisibilityGap {
                        last_seen_tick,
                        current_tick: tick,
                    })
                }
                _ => MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
            }
        };

        // Clear instance-level pending invalidation once all meshes have picked it up;
        // keeping it cleared here only if this was a camera cut on an existing mesh is safe
        // because every existing mesh already received `mesh.invalidate(...)` on camera_cut().
        // For newly seen meshes after a cut, `NoPreviousSample` or `CameraCut` both suppress.
        if rec.pending_invalidation == Some(HistoryInvalidation::CameraCut) {
            rec.pending_invalidation = None;
        }

        mesh.current_tick = Some(tick);
        mesh.current_transform = Some(submission.transform);
        mesh.current_motion = Some(motion);

        SubmissionResolution::Resolved {
            key: InstanceMeshKey {
                instance: id,
                mesh: MeshKey {
                    asset: submission.asset,
                    part: submission.part,
                },
            },
            scene_generation,
            shot,
            motion,
            duplicate_in_eye,
            ephemeral,
        }
    }

    fn allocate_instance(
        &mut self,
        asset: AssetKey,
        lifetime: LifetimeProof,
        tick: u64,
        pending_invalidation: Option<HistoryInvalidation>,
    ) -> InstanceId {
        let id = InstanceId(self.next_instance_id);
        self.next_instance_id = self.next_instance_id.saturating_add(1);

        let asset_rec = self.assets.entry(asset).or_insert_with(|| AssetRecord {
            loaded_in: self.scene_generation,
            live_instances: BTreeSet::new(),
            known_meshes: BTreeSet::new(),
        });
        asset_rec.live_instances.insert(id);

        self.instances.insert(
            id,
            InstanceRecord {
                id,
                scene_generation: self.scene_generation,
                asset,
                lifetime,
                state: LifecycleState::Visible { tick },
                meshes: BTreeMap::new(),
                pending_invalidation,
            },
        );
        id
    }

    fn retire_instance(&mut self, id: InstanceId, reason: DestroyReason) {
        if let Some(rec) = self.instances.get_mut(&id) {
            if matches!(rec.state, LifecycleState::Destroyed { .. }) {
                return;
            }
            rec.state = LifecycleState::Destroyed { reason };
            rec.meshes.clear();
            if let Some(asset_rec) = self.assets.get_mut(&rec.asset) {
                asset_rec.live_instances.remove(&id);
            }
        }
    }

    fn reset_scene(
        &mut self,
        next_battle: Battle,
        reason: DestroyReason,
        release_all_assets: bool,
    ) -> TransitionReport {
        self.scene_generation = SceneGeneration(self.scene_generation.0.saturating_add(1));
        self.shot = Shot {
            generation: self.shot.generation.saturating_add(1),
            battle: next_battle,
        };
        self.active_tick = None;
        self.previous_tick = None;
        self.tick_discontinuity = None;
        self.despawned_tokens.clear();

        let mut retired = Vec::new();
        let live_ids: Vec<InstanceId> = self
            .instances
            .values()
            .filter(|rec| !matches!(rec.state, LifecycleState::Destroyed { .. }))
            .map(|rec| rec.id)
            .collect();
        self.live_verified_slots.clear();
        self.ephemeral_slots_this_tick.clear();
        for id in live_ids {
            self.retire_instance(id, reason);
            retired.push(id);
        }

        let released_assets = if release_all_assets {
            let all: Vec<AssetKey> = self.assets.keys().copied().collect();
            self.assets.clear();
            all
        } else {
            Vec::new()
        };

        TransitionReport {
            scene_generation: self.scene_generation,
            shot: self.shot,
            retired_instances: retired,
            released_assets,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn translation(x: f32, y: f32, z: f32) -> [f32; 12] {
        [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, y, 0.0, 0.0, 1.0, z]
    }

    fn verified_sub(
        eye: Eye,
        slot: u64,
        token: u64,
        asset: u64,
        part: u32,
        x: f32,
    ) -> DrawSubmission {
        DrawSubmission {
            eye,
            asset: AssetKey(asset),
            part: MeshPart(part),
            match_evidence: MatchEvidence::Identified {
                slot: ObjectSlot(slot),
                lifetime: LifetimeProof::Verified(LifetimeToken(token)),
            },
            transform: translation(x, 0.0, 0.0),
        }
    }

    fn unwrap_resolved(res: SubmissionResolution) -> (InstanceMeshKey, MotionHistory, bool, bool) {
        match res {
            SubmissionResolution::Resolved {
                key,
                motion,
                duplicate_in_eye,
                ephemeral,
                ..
            } => (key, motion, duplicate_in_eye, ephemeral),
            other => panic!("expected Resolved, got {other:?}"),
        }
    }

    #[test]
    fn reversed_draw_order_preserves_instance_identity_and_motion() {
        let mut tracker = SceneTracker::new(Battle::Air);

        tracker.begin_tick(0);
        let (a0, m_a0, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x1000, 1, 0xA, 0, 10.0)));
        let (b0, m_b0, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x2000, 2, 0xB, 0, 20.0)));
        assert_ne!(a0.instance, b0.instance);
        assert_eq!(
            m_a0,
            MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample)
        );
        assert_eq!(
            m_b0,
            MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample)
        );

        // Reverse submission order on tick 1.
        tracker.begin_tick(1);
        let (b1, m_b1, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x2000, 2, 0xB, 0, 25.0)));
        let (a1, m_a1, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x1000, 1, 0xA, 0, 15.0)));
        assert_eq!(a1, a0);
        assert_eq!(b1, b0);
        assert_eq!(
            m_a1,
            MotionHistory::Valid {
                previous_tick: 0,
                previous_transform: translation(10.0, 0.0, 0.0),
            }
        );
        assert_eq!(
            m_b1,
            MotionHistory::Valid {
                previous_tick: 0,
                previous_transform: translation(20.0, 0.0, 0.0),
            }
        );
    }

    #[test]
    fn two_objects_sharing_one_asset_have_distinct_instances_and_histories() {
        let mut tracker = SceneTracker::new(Battle::Air);
        let shared_asset = 0x1716_8490;

        tracker.begin_tick(0);
        let (k1_t0, _, _, _) = unwrap_resolved(tracker.submit(verified_sub(
            Eye::Left,
            0x1428_FAF8,
            101,
            shared_asset,
            0,
            1.0,
        )));
        let (k2_t0, _, _, _) = unwrap_resolved(tracker.submit(verified_sub(
            Eye::Left,
            0x1429_9A20,
            102,
            shared_asset,
            0,
            50.0,
        )));
        assert_ne!(k1_t0.instance, k2_t0.instance);
        assert_eq!(k1_t0.mesh, k2_t0.mesh);
        assert_eq!(
            tracker
                .asset_status(AssetKey(shared_asset))
                .unwrap()
                .live_instance_count,
            2
        );

        tracker.begin_tick(1);
        let (k2_t1, m2, _, _) = unwrap_resolved(tracker.submit(verified_sub(
            Eye::Left,
            0x1429_9A20,
            102,
            shared_asset,
            0,
            55.0,
        )));
        let (k1_t1, m1, _, _) = unwrap_resolved(tracker.submit(verified_sub(
            Eye::Left,
            0x1428_FAF8,
            101,
            shared_asset,
            0,
            2.0,
        )));
        assert_eq!(k1_t1, k1_t0);
        assert_eq!(k2_t1, k2_t0);
        assert_eq!(
            m1,
            MotionHistory::Valid {
                previous_tick: 0,
                previous_transform: translation(1.0, 0.0, 0.0),
            }
        );
        assert_eq!(
            m2,
            MotionHistory::Valid {
                previous_tick: 0,
                previous_transform: translation(50.0, 0.0, 0.0),
            }
        );
    }

    #[test]
    fn multiple_meshes_per_object_share_instance_id_with_independent_mesh_keys() {
        let mut tracker = SceneTracker::new(Battle::Land);

        tracker.begin_tick(0);
        let (body0, _, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x3000, 7, 0xCAFE, 0, 10.0)));
        let (weapon0, _, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x3000, 7, 0xCAFE, 1, 12.0)));
        assert_eq!(body0.instance, weapon0.instance);
        assert_ne!(body0.mesh, weapon0.mesh);
        assert_eq!(
            tracker
                .asset_status(AssetKey(0xCAFE))
                .unwrap()
                .known_mesh_count,
            2
        );

        tracker.begin_tick(1);
        let (weapon1, m_weapon, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x3000, 7, 0xCAFE, 1, 16.0)));
        let (body1, m_body, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x3000, 7, 0xCAFE, 0, 11.0)));
        assert_eq!(body1, body0);
        assert_eq!(weapon1, weapon0);
        assert_eq!(
            m_body,
            MotionHistory::Valid {
                previous_tick: 0,
                previous_transform: translation(10.0, 0.0, 0.0),
            }
        );
        assert_eq!(
            m_weapon,
            MotionHistory::Valid {
                previous_tick: 0,
                previous_transform: translation(12.0, 0.0, 0.0),
            }
        );
    }

    #[test]
    fn both_eyes_tie_to_same_instance_and_duplicate_eye_submissions_are_safe() {
        let mut tracker = SceneTracker::new(Battle::Air);

        tracker.begin_tick(0);
        let (l0, _, dup_l0, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x4000, 11, 0xD00D, 0, 5.0)));
        let (r0, _, dup_r0, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Right, 0x4000, 11, 0xD00D, 0, 5.0)));
        assert_eq!(l0, r0);
        assert!(!dup_l0);
        assert!(!dup_r0);

        tracker.begin_tick(1);
        let (l1, m_l1, dup_l1, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x4000, 11, 0xD00D, 0, 9.0)));
        // Exact duplicate in Left Eye does not advance or corrupt history.
        let (l1_dup, m_l1_dup, dup_l1_again, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x4000, 11, 0xD00D, 0, 9.0)));
        // Right Eye sees the exact same previous transform from tick 0, not tick 1.
        let (r1, m_r1, dup_r1, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Right, 0x4000, 11, 0xD00D, 0, 9.0)));

        assert_eq!(l1, l0);
        assert_eq!(l1_dup, l0);
        assert_eq!(r1, l0);
        assert!(!dup_l1);
        assert!(dup_l1_again);
        assert!(!dup_r1);

        let expected_motion = MotionHistory::Valid {
            previous_tick: 0,
            previous_transform: translation(5.0, 0.0, 0.0),
        };
        assert_eq!(m_l1, expected_motion);
        assert_eq!(m_l1_dup, expected_motion);
        assert_eq!(m_r1, expected_motion);

        // Conflicting transform in the same tick is flagged as ambiguous and suppresses history.
        let conflict = tracker.submit(verified_sub(Eye::Right, 0x4000, 11, 0xD00D, 0, 999.0));
        assert_eq!(
            conflict,
            SubmissionResolution::Ambiguous {
                reason: AmbiguityReason::ConflictingDuplicateSubmission {
                    instance: l0.instance,
                    part: MeshPart(0),
                    eye: Eye::Right,
                },
            }
        );
    }

    #[test]
    fn temporary_invisibility_preserves_identity_without_timeout_and_suppresses_gap_motion() {
        let mut tracker = SceneTracker::new(Battle::Land);

        tracker.begin_tick(0);
        let (k0, _, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x5000, 21, 0xBEEF, 0, 1.0)));

        // Object is off-screen / occluded for 120 ticks (2 full seconds). No frame timeout!
        for t in 1..=120 {
            tracker.begin_tick(t);
            assert_eq!(
                tracker.instance_state(k0.instance),
                Some(LifecycleState::Hidden { last_seen_tick: 0 })
            );
        }

        // Returns on tick 121: same InstanceId, but motion is suppressed due to gap.
        tracker.begin_tick(121);
        let (k121, m121, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x5000, 21, 0xBEEF, 0, 30.0)));
        assert_eq!(k121, k0);
        assert_eq!(
            tracker.instance_state(k0.instance),
            Some(LifecycleState::Visible { tick: 121 })
        );
        assert_eq!(
            m121,
            MotionHistory::Suppressed(HistoryInvalidation::VisibilityGap {
                last_seen_tick: 0,
                current_tick: 121,
            })
        );

        // Next adjacent tick resumes valid motion history.
        tracker.begin_tick(122);
        let (k122, m122, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x5000, 21, 0xBEEF, 0, 32.0)));
        assert_eq!(k122, k0);
        assert_eq!(
            m122,
            MotionHistory::Valid {
                previous_tick: 121,
                previous_transform: translation(30.0, 0.0, 0.0),
            }
        );
    }

    #[test]
    fn explicit_despawn_retires_instance_and_rejects_stale_token() {
        let mut tracker = SceneTracker::new(Battle::Air);

        tracker.begin_tick(0);
        let (k0, _, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x6000, 31, 0xFACE, 0, 4.0)));

        assert_eq!(
            tracker.despawn(ObjectSlot(0x6000), LifetimeToken(31)),
            Some(k0.instance)
        );
        assert_eq!(
            tracker.instance_state(k0.instance),
            Some(LifecycleState::Destroyed {
                reason: DestroyReason::ExplicitDespawn,
            })
        );
        assert_eq!(
            tracker
                .asset_status(AssetKey(0xFACE))
                .unwrap()
                .live_instance_count,
            0
        );

        // Replaying the despawned (slot, token) is flagged as stale and cannot resurrect.
        tracker.begin_tick(1);
        let stale = tracker.submit(verified_sub(Eye::Left, 0x6000, 31, 0xFACE, 0, 5.0));
        assert_eq!(
            stale,
            SubmissionResolution::Ambiguous {
                reason: AmbiguityReason::StaleLifetimeToken {
                    slot: ObjectSlot(0x6000),
                    token: LifetimeToken(31),
                },
            }
        );
        assert_eq!(
            tracker.instance_state(k0.instance),
            Some(LifecycleState::Destroyed {
                reason: DestroyReason::ExplicitDespawn,
            })
        );
    }

    #[test]
    fn address_reuse_allocates_new_instance_and_rejects_stale_history() {
        let mut tracker = SceneTracker::new(Battle::Land);

        tracker.begin_tick(0);
        let (old_k, _, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x7000, 41, 0x1111, 0, 100.0)));

        // Same slot 0x7000 is reused on tick 1 by a new object (token 42), even without
        // an explicit despawn event in between.
        tracker.begin_tick(1);
        let (new_k, new_motion, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x7000, 42, 0x1111, 0, -50.0)));
        assert_ne!(new_k.instance, old_k.instance);
        assert_eq!(
            tracker.instance_state(old_k.instance),
            Some(LifecycleState::Destroyed {
                reason: DestroyReason::AddressReused,
            })
        );
        assert_eq!(
            new_motion,
            MotionHistory::Suppressed(HistoryInvalidation::AddressReused {
                retired_instance: old_k.instance,
            })
        );

        // A delayed draw from the old occupant must not evict the new one.
        assert!(matches!(
            tracker.submit(verified_sub(Eye::Right, 0x7000, 41, 0x1111, 0, 100.0)),
            SubmissionResolution::Ambiguous {
                reason: AmbiguityReason::StaleLifetimeToken { .. }
            }
        ));

        // Tick 2 establishes clean history for the new occupant only.
        tracker.begin_tick(2);
        let (new_k2, new_motion2, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x7000, 42, 0x1111, 0, -48.0)));
        assert_eq!(new_k2, new_k);
        assert_eq!(
            new_motion2,
            MotionHistory::Valid {
                previous_tick: 1,
                previous_transform: translation(-50.0, 0.0, 0.0),
            }
        );
    }

    #[test]
    fn camera_cut_clears_motion_history_without_destroying_instances_or_assets() {
        let mut tracker = SceneTracker::new(Battle::Air);

        tracker.begin_tick(0);
        let (k0, _, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x8000, 51, 0x2222, 0, 10.0)));

        let report = tracker.camera_cut();
        assert_eq!(report.scene_generation, SceneGeneration(1));
        assert_eq!(report.shot.generation, 2);
        assert!(report.retired_instances.is_empty());
        assert!(report.released_assets.is_empty());
        assert_eq!(tracker.resident_asset_count(), 1);
        assert_eq!(
            tracker.instance_state(k0.instance),
            Some(LifecycleState::Visible { tick: 0 })
        );

        // Next tick keeps the exact same InstanceId and AssetKey, but suppresses motion once.
        tracker.begin_tick(1);
        let (k1, m1, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x8000, 51, 0x2222, 0, 12.0)));
        assert_eq!(k1, k0);
        assert_eq!(
            m1,
            MotionHistory::Suppressed(HistoryInvalidation::CameraCut)
        );

        // Tick 2 resumes valid motion history.
        tracker.begin_tick(2);
        let (k2, m2, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x8000, 51, 0x2222, 0, 14.0)));
        assert_eq!(k2, k0);
        assert_eq!(
            m2,
            MotionHistory::Valid {
                previous_tick: 1,
                previous_transform: translation(12.0, 0.0, 0.0),
            }
        );
    }

    #[test]
    fn checkpoint_restore_invalidates_instances_and_scene_generation() {
        let mut tracker = SceneTracker::new(Battle::Air);

        tracker.begin_tick(10);
        let (k0, _, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x9000, 61, 0x3333, 0, 10.0)));

        let report = tracker.checkpoint_restore(Battle::Air);
        assert_eq!(report.scene_generation, SceneGeneration(2));
        assert_eq!(report.shot.generation, 2);
        assert_eq!(report.retired_instances, vec![k0.instance]);
        assert!(report.released_assets.is_empty());
        assert_eq!(
            tracker.instance_state(k0.instance),
            Some(LifecycleState::Destroyed {
                reason: DestroyReason::CheckpointRestore,
            })
        );

        // Re-submitting the same (slot, token) after restore starts a fresh InstanceId
        // with no stale history from before the restore.
        tracker.begin_tick(10);
        let (k1, m1, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0x9000, 61, 0x3333, 0, 10.0)));
        assert_ne!(k1.instance, k0.instance);
        assert_eq!(
            m1,
            MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample)
        );
    }

    #[test]
    fn air_to_land_transition_retires_instances_and_allows_asset_eviction() {
        let mut tracker = SceneTracker::new(Battle::Air);

        tracker.begin_tick(100);
        let (air_k, _, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0xA000, 71, 0x4444, 0, 1.0)));

        let report = tracker.battle_transition(Battle::Land);
        assert_eq!(report.scene_generation, SceneGeneration(2));
        assert_eq!(report.shot.battle, Battle::Land);
        assert_eq!(report.retired_instances, vec![air_k.instance]);
        assert_eq!(
            tracker.instance_state(air_k.instance),
            Some(LifecycleState::Destroyed {
                reason: DestroyReason::BattleTransition,
            })
        );

        // Unreferenced Air Battle assets can be evicted explicitly.
        let evicted = tracker.release_unreferenced_assets();
        assert_eq!(evicted, vec![AssetKey(0x4444)]);
        assert_eq!(tracker.resident_asset_count(), 0);

        // Land Battle objects start in the new generation.
        tracker.begin_tick(0);
        let (land_k, land_m, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0xA000, 71, 0x5555, 0, 2.0)));
        assert_ne!(land_k.instance, air_k.instance);
        assert_eq!(
            land_m,
            MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample)
        );

        // Full scene unload releases all remaining assets.
        let unload = tracker.unload_scene(Battle::Air);
        assert_eq!(unload.retired_instances, vec![land_k.instance]);
        assert_eq!(unload.released_assets, vec![AssetKey(0x5555)]);
        assert_eq!(tracker.resident_asset_count(), 0);
    }

    #[test]
    fn unverified_raw_address_never_becomes_permanent_identity_or_motion_history() {
        let mut tracker = SceneTracker::new(Battle::Air);
        let make_unverified = |eye: Eye, x: f32| DrawSubmission {
            eye,
            asset: AssetKey(0x1716_8490),
            part: MeshPart(0),
            match_evidence: MatchEvidence::Identified {
                slot: ObjectSlot(0x1428_FAF8),
                lifetime: LifetimeProof::Unverified,
            },
            transform: translation(x, 0.0, 0.0),
        };

        // Within a single tick, both Eyes still tie to the same ephemeral InstanceId,
        // but motion history is explicitly suppressed.
        tracker.begin_tick(0);
        let (l0, m_l0, _, eph_l0) =
            unwrap_resolved(tracker.submit(make_unverified(Eye::Left, 1.0)));
        let (r0, m_r0, _, eph_r0) =
            unwrap_resolved(tracker.submit(make_unverified(Eye::Right, 1.0)));
        assert_eq!(l0, r0);
        assert!(eph_l0 && eph_r0);
        assert_eq!(
            m_l0,
            MotionHistory::Suppressed(HistoryInvalidation::UnverifiedLifetime)
        );
        assert_eq!(
            m_r0,
            MotionHistory::Suppressed(HistoryInvalidation::UnverifiedLifetime)
        );

        // On the next tick, the raw address is NOT treated as permanent identity.
        tracker.begin_tick(1);
        assert_eq!(
            tracker.instance_state(l0.instance),
            Some(LifecycleState::Destroyed {
                reason: DestroyReason::UnverifiedTickEnded,
            })
        );
        let (l1, m_l1, _, eph_l1) =
            unwrap_resolved(tracker.submit(make_unverified(Eye::Left, 2.0)));
        assert_ne!(l1.instance, l0.instance);
        assert!(eph_l1);
        assert_eq!(
            m_l1,
            MotionHistory::Suppressed(HistoryInvalidation::UnverifiedLifetime)
        );
    }

    #[test]
    fn an_unverified_object_drawn_at_two_places_in_one_tick_is_two() {
        let mut tracker = SceneTracker::new(Battle::Air);
        let draw = |eye: Eye, part: u32, x: f32| DrawSubmission {
            eye,
            asset: AssetKey(0xA),
            part: MeshPart(part),
            match_evidence: MatchEvidence::Identified {
                slot: ObjectSlot(0x1),
                lifetime: LifetimeProof::Unverified,
            },
            transform: translation(x, 0.0, 0.0),
        };
        tracker.begin_tick(0);
        let mut instance = |eye, part, x| {
            let (key, motion, ..) = unwrap_resolved(tracker.submit(draw(eye, part, x)));
            assert_eq!(
                motion,
                MotionHistory::Suppressed(HistoryInvalidation::UnverifiedLifetime)
            );
            key.instance
        };
        let (first, second) = (instance(Eye::Left, 0, 1.0), instance(Eye::Left, 0, 2.0));
        assert_ne!(first, second);
        // its other parts go with the place they are drawn at, and so does the other Eye
        assert_eq!(instance(Eye::Left, 1, 1.0), first);
        assert_eq!(instance(Eye::Left, 1, 2.0), second);
        assert_eq!(instance(Eye::Right, 0, 1.0), first);
        assert_eq!(instance(Eye::Right, 0, 2.0), second);

        // and both are gone with the tick
        tracker.begin_tick(1);
        for id in [first, second] {
            assert_eq!(
                tracker.instance_state(id),
                Some(LifecycleState::Destroyed {
                    reason: DestroyReason::UnverifiedTickEnded,
                })
            );
        }
    }

    #[test]
    fn ambiguous_matches_asset_mismatches_and_non_finite_transforms_are_rejected_or_suppressed() {
        let mut tracker = SceneTracker::new(Battle::Land);

        // Submitting before begin_tick is rejected.
        assert_eq!(
            tracker.submit(verified_sub(Eye::Left, 0x1, 1, 0xA, 0, 0.0)),
            SubmissionResolution::Rejected {
                reason: RejectReason::NoActiveTick,
            }
        );

        tracker.begin_tick(0);
        // Adapter-reported ambiguity is surfaced explicitly.
        let amb = tracker.submit(DrawSubmission {
            eye: Eye::Left,
            asset: AssetKey(0xA),
            part: MeshPart(0),
            match_evidence: MatchEvidence::Ambiguous { candidate_count: 2 },
            transform: translation(0.0, 0.0, 0.0),
        });
        assert_eq!(
            amb,
            SubmissionResolution::Ambiguous {
                reason: AmbiguityReason::AdapterAmbiguousMatch { candidate_count: 2 },
            }
        );

        // Valid submission followed by asset mismatch on the same (slot, token).
        let (k0, _, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0xB000, 81, 0xAAA, 0, 1.0)));
        let mismatch = tracker.submit(verified_sub(Eye::Left, 0xB000, 81, 0xBBB, 0, 1.0));
        assert_eq!(
            mismatch,
            SubmissionResolution::Ambiguous {
                reason: AmbiguityReason::AssetMismatch {
                    instance: k0.instance,
                    expected: AssetKey(0xAAA),
                    observed: AssetKey(0xBBB),
                },
            }
        );

        // Non-finite transform is rejected and invalidates subsequent motion.
        tracker.begin_tick(1);
        let (k1, _, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0xC000, 91, 0xCCC, 0, 2.0)));
        tracker.begin_tick(2);
        let mut bad = verified_sub(Eye::Left, 0xC000, 91, 0xCCC, 0, f32::NAN);
        bad.transform[3] = f32::NAN;
        assert_eq!(
            tracker.submit(bad),
            SubmissionResolution::Rejected {
                reason: RejectReason::NonFiniteTransform,
            }
        );
        tracker.begin_tick(3);
        let (k3, m3, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0xC000, 91, 0xCCC, 0, 4.0)));
        assert_eq!(k3, k1);
        assert_eq!(
            m3,
            MotionHistory::Suppressed(HistoryInvalidation::NonFiniteTransform)
        );
    }

    #[test]
    fn tick_discontinuity_suppresses_motion_without_destroying_identity() {
        let mut tracker = SceneTracker::new(Battle::Air);

        tracker.begin_tick(5);
        let (k5, _, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0xD000, 1, 0x777, 0, 1.0)));

        // Skip tick 6 -> discontinuity.
        tracker.begin_tick(7);
        let (k7, m7, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0xD000, 1, 0x777, 0, 3.0)));
        assert_eq!(k7, k5);
        assert_eq!(
            m7,
            MotionHistory::Suppressed(HistoryInvalidation::TickDiscontinuity {
                previous_tick: 5,
                current_tick: 7,
            })
        );

        // Tick 8 is adjacent to 7 -> motion history recovers.
        tracker.begin_tick(8);
        let (k8, m8, _, _) =
            unwrap_resolved(tracker.submit(verified_sub(Eye::Left, 0xD000, 1, 0x777, 0, 4.0)));
        assert_eq!(k8, k5);
        assert_eq!(
            m8,
            MotionHistory::Valid {
                previous_tick: 7,
                previous_transform: translation(3.0, 0.0, 0.0),
            }
        );
    }
}
