//! Verified lifetime coverage gate separating observed births from pre-existing objects.
//!
//! R3A established that constructor/destructor counters only count events seen
//! after observation began: generation `0` means the model predates capture,
//! and any unobserved gap, checkpoint load, dropped command list, or unknown
//! model class breaks continuity. `LifetimeGate` refuses to issue
//! [`LifetimeProof::Verified`] unless continuous coverage is active and the
//! object's birth was observed in the current [`SceneGeneration`].

use std::collections::BTreeMap;

use crate::identity::{
    InstanceId, LifetimeProof, LifetimeToken, ObjectSlot, SceneGeneration, SceneTracker,
};

/// Model class reported by the Chapter 1 constructor/destructor probes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ModelClass {
    Skeletal,
    StaticModel,
    Particles,
    Unknown,
}

impl ModelClass {
    /// Returns `true` only for the three model classes whose constructors and
    /// destructors were verified in R3A (`docs/reconstruction/r3-ownership.md`).
    pub const fn is_verified_class(self) -> bool {
        matches!(self, Self::Skeletal | Self::StaticModel | Self::Particles)
    }
}

/// Reason continuous birth/destruction observation is currently broken.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoverageBreak {
    UnobservedGap,
    CheckpointLoaded,
    DroppedCommandList,
    UnhandledCopiedList,
    UnknownClassObserved,
}

/// Current continuity state of lifetime observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CoverageState {
    Continuous { scene_generation: SceneGeneration },
    Broken { reason: CoverageBreak },
}

/// Issues monotonic [`LifetimeToken`]s strictly while lifetime observation is
/// provably continuous within a single [`SceneGeneration`].
pub struct LifetimeGate {
    coverage: CoverageState,
    next_token: u64,
    /// Maps `(slot, probe_generation)` to the token issued at its observed birth.
    ///
    /// Entries remain after destruction within the same generation so delayed
    /// draws recorded before destruction resolve to their retired token and are
    /// rejected by [`SceneTracker`] as stale rather than displacing a replacement.
    observed_tokens: BTreeMap<(ObjectSlot, u32), LifetimeToken>,
    /// Currently live `(slot, probe_generation)` pairs awaiting destruction.
    live_slots: BTreeMap<(ObjectSlot, u32), LifetimeToken>,
}

impl Default for LifetimeGate {
    fn default() -> Self {
        Self::new()
    }
}

impl LifetimeGate {
    /// Creates a gate in the safe `Broken(UnobservedGap)` state.
    pub fn new() -> Self {
        Self {
            coverage: CoverageState::Broken {
                reason: CoverageBreak::UnobservedGap,
            },
            next_token: 1,
            observed_tokens: BTreeMap::new(),
            live_slots: BTreeMap::new(),
        }
    }

    /// Starts continuous lifetime tracking for `scene_generation`.
    ///
    /// Clears any tokens from prior generations or broken intervals. Objects
    /// born before this call (`probe_generation == 0`) remain unverified.
    pub fn begin_continuous(&mut self, scene_generation: SceneGeneration) {
        self.observed_tokens.clear();
        self.live_slots.clear();
        self.coverage = CoverageState::Continuous { scene_generation };
    }

    pub fn coverage(&self) -> CoverageState {
        self.coverage
    }

    pub fn is_continuous(&self) -> bool {
        matches!(self.coverage, CoverageState::Continuous { .. })
    }

    pub fn live_count(&self) -> usize {
        self.live_slots.len()
    }

    /// Records a model constructor event and returns its [`LifetimeProof`].
    ///
    /// Always returns [`LifetimeProof::Unverified`] when `probe_generation == 0`
    /// or when observation coverage is broken. Observing an unknown class
    /// breaks coverage immediately and returns [`LifetimeProof::Unverified`].
    pub fn on_created(
        &mut self,
        slot: ObjectSlot,
        probe_generation: u32,
        class: ModelClass,
    ) -> LifetimeProof {
        if probe_generation == 0 {
            return LifetimeProof::Unverified;
        }
        if !class.is_verified_class() {
            self.on_coverage_break(CoverageBreak::UnknownClassObserved);
            return LifetimeProof::Unverified;
        }
        if !self.is_continuous() {
            return LifetimeProof::Unverified;
        }

        let token = LifetimeToken(self.next_token);
        self.next_token = self.next_token.saturating_add(1);
        self.observed_tokens
            .insert((slot, probe_generation), token);
        self.live_slots.insert((slot, probe_generation), token);
        LifetimeProof::Verified(token)
    }

    /// Records a model destructor event and retires its verified instance in
    /// `tracker`, if one was issued under continuous coverage.
    ///
    /// The `(slot, probe_generation) -> LifetimeToken` entry is intentionally
    /// retained in `observed_tokens` until the next scene reset or coverage
    /// break so delayed draws from an earlier recording resolve to the retired
    /// token and trigger [`crate::identity::AmbiguityReason::StaleLifetimeToken`].
    pub fn on_destroyed(
        &mut self,
        tracker: &mut SceneTracker,
        slot: ObjectSlot,
        probe_generation: u32,
    ) -> Option<InstanceId> {
        let token = self.live_slots.remove(&(slot, probe_generation))?;
        tracker.despawn(slot, token)
    }

    /// Resolves the [`LifetimeProof`] to attach to a draw recorded for
    /// `(slot, probe_generation)`.
    pub fn resolve_draw_proof(&self, slot: ObjectSlot, probe_generation: u32) -> LifetimeProof {
        if probe_generation == 0 || !self.is_continuous() {
            return LifetimeProof::Unverified;
        }
        self.observed_tokens
            .get(&(slot, probe_generation))
            .copied()
            .map_or(LifetimeProof::Unverified, LifetimeProof::Verified)
    }

    /// Breaks continuity and drops all issued tokens so future draws downgrade
    /// to [`LifetimeProof::Unverified`] until [`Self::begin_continuous`] is called.
    pub fn on_coverage_break(&mut self, reason: CoverageBreak) {
        self.coverage = CoverageState::Broken { reason };
        self.observed_tokens.clear();
        self.live_slots.clear();
    }

    /// Resets lifetime state across a scene transition or checkpoint restore.
    ///
    /// If `continuous` is `false` (for example after loading a mid-battle
    /// save state), the gate transitions to `Broken(CheckpointLoaded)`.
    pub fn on_scene_reset(&mut self, new_generation: SceneGeneration, continuous: bool) {
        self.observed_tokens.clear();
        self.live_slots.clear();
        self.coverage = if continuous {
            CoverageState::Continuous {
                scene_generation: new_generation,
            }
        } else {
            CoverageState::Broken {
                reason: CoverageBreak::CheckpointLoaded,
            }
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        identity::{
            AmbiguityReason, AssetKey, DrawSubmission, Eye, HistoryInvalidation, MatchEvidence,
            MeshPart, MotionHistory, SubmissionResolution,
        },
        Battle,
    };

    fn translation(x: f32) -> [f32; 12] {
        [1.0, 0.0, 0.0, x, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]
    }

    #[test]
    fn generation_zero_always_stays_unverified_even_under_continuous_coverage() {
        let mut gate = LifetimeGate::new();
        assert!(!gate.is_continuous());
        gate.begin_continuous(SceneGeneration(1));
        assert!(gate.is_continuous());

        assert_eq!(
            gate.on_created(ObjectSlot(0x1428_FAF8), 0, ModelClass::Skeletal),
            LifetimeProof::Unverified
        );
        assert_eq!(
            gate.resolve_draw_proof(ObjectSlot(0x1428_FAF8), 0),
            LifetimeProof::Unverified
        );
    }

    #[test]
    fn observed_birth_under_continuous_coverage_promotes_and_produces_valid_motion() {
        let mut tracker = SceneTracker::new(Battle::Air);
        let mut gate = LifetimeGate::new();
        gate.begin_continuous(tracker.scene_generation());

        let slot = ObjectSlot(0x1428_FAF8);
        let proof = gate.on_created(slot, 1, ModelClass::Skeletal);
        assert!(matches!(proof, LifetimeProof::Verified(_)));

        tracker.begin_tick(10);
        let res10 = tracker.submit(DrawSubmission {
            eye: Eye::Left,
            asset: AssetKey(0x1716_8490),
            part: MeshPart(0),
            match_evidence: MatchEvidence::Identified {
                slot,
                lifetime: gate.resolve_draw_proof(slot, 1),
            },
            transform: translation(1.0),
        });
        let id10 = match res10 {
            SubmissionResolution::Resolved {
                key,
                ephemeral: false,
                motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                ..
            } => key.instance,
            other => panic!("unexpected tick 10 resolution: {other:?}"),
        };

        tracker.begin_tick(11);
        let res11 = tracker.submit(DrawSubmission {
            eye: Eye::Left,
            asset: AssetKey(0x1716_8490),
            part: MeshPart(0),
            match_evidence: MatchEvidence::Identified {
                slot,
                lifetime: gate.resolve_draw_proof(slot, 1),
            },
            transform: translation(2.5),
        });
        assert_eq!(
            match res11 {
                SubmissionResolution::Resolved { key, motion, .. } => (key.instance, motion),
                other => panic!("unexpected tick 11 resolution: {other:?}"),
            },
            (
                id10,
                MotionHistory::Valid {
                    previous_tick: 10,
                    previous_transform: translation(1.0),
                }
            )
        );
    }

    #[test]
    fn same_tick_destroy_and_recreate_at_same_address_prevents_stale_history() {
        // Mirrors Land Battle frame 36 where a particle set was destroyed and
        // rebuilt at the same guest address inside a single tick.
        let mut tracker = SceneTracker::new(Battle::Land);
        let mut gate = LifetimeGate::new();
        gate.begin_continuous(tracker.scene_generation());

        let slot = ObjectSlot(0x1425_86F4);
        assert!(matches!(
            gate.on_created(slot, 1, ModelClass::Particles),
            LifetimeProof::Verified(_)
        ));

        tracker.begin_tick(35);
        let first_id = match tracker.submit(DrawSubmission {
            eye: Eye::Left,
            asset: AssetKey(0x5555),
            part: MeshPart(0),
            match_evidence: MatchEvidence::Identified {
                slot,
                lifetime: gate.resolve_draw_proof(slot, 1),
            },
            transform: translation(10.0),
        }) {
            SubmissionResolution::Resolved { key, .. } => key.instance,
            other => panic!("unexpected resolution: {other:?}"),
        };

        // Tick 36: destroy gen 1 and recreate gen 2 at the same slot.
        tracker.begin_tick(36);
        assert_eq!(gate.on_destroyed(&mut tracker, slot, 1), Some(first_id));
        assert_eq!(gate.live_count(), 0);
        assert!(matches!(
            gate.on_created(slot, 2, ModelClass::Particles),
            LifetimeProof::Verified(_)
        ));
        assert_eq!(gate.live_count(), 1);

        let second_id = match tracker.submit(DrawSubmission {
            eye: Eye::Left,
            asset: AssetKey(0x5555),
            part: MeshPart(0),
            match_evidence: MatchEvidence::Identified {
                slot,
                lifetime: gate.resolve_draw_proof(slot, 2),
            },
            transform: translation(-40.0),
        }) {
            SubmissionResolution::Resolved {
                key,
                motion: MotionHistory::Suppressed(HistoryInvalidation::NoPreviousSample),
                ..
            } => key.instance,
            other => panic!("unexpected resolution on tick 36: {other:?}"),
        };
        assert_ne!(second_id, first_id);

        tracker.begin_tick(37);
        assert!(matches!(
            tracker.submit(DrawSubmission {
                eye: Eye::Left,
                asset: AssetKey(0x5555),
                part: MeshPart(0),
                match_evidence: MatchEvidence::Identified {
                    slot,
                    lifetime: gate.resolve_draw_proof(slot, 2),
                },
                transform: translation(-38.0),
            }),
            SubmissionResolution::Resolved {
                key,
                motion: MotionHistory::Valid { previous_tick: 36, .. },
                ..
            } if key.instance == second_id
        ));
    }

    #[test]
    fn delayed_draw_with_retired_token_is_rejected_without_displacing_replacement() {
        let mut tracker = SceneTracker::new(Battle::Air);
        let mut gate = LifetimeGate::new();
        gate.begin_continuous(tracker.scene_generation());

        let slot = ObjectSlot(0x1428_FAF8);
        let old_token = match gate.on_created(slot, 1, ModelClass::Skeletal) {
            LifetimeProof::Verified(tok) => tok,
            other => panic!("expected verified token, got {other:?}"),
        };

        tracker.begin_tick(1);
        let old_id = match tracker.submit(DrawSubmission {
            eye: Eye::Left,
            asset: AssetKey(0x1716_8490),
            part: MeshPart(0),
            match_evidence: MatchEvidence::Identified {
                slot,
                lifetime: gate.resolve_draw_proof(slot, 1),
            },
            transform: translation(5.0),
        }) {
            SubmissionResolution::Resolved { key, .. } => key.instance,
            other => panic!("unexpected resolution: {other:?}"),
        };

        // Destroy gen 1, construct gen 2 at the same slot, and draw gen 2.
        tracker.begin_tick(2);
        assert_eq!(gate.on_destroyed(&mut tracker, slot, 1), Some(old_id));
        assert!(matches!(
            gate.on_created(slot, 2, ModelClass::Skeletal),
            LifetimeProof::Verified(_)
        ));
        let new_id = match tracker.submit(DrawSubmission {
            eye: Eye::Left,
            asset: AssetKey(0x1716_8490),
            part: MeshPart(0),
            match_evidence: MatchEvidence::Identified {
                slot,
                lifetime: gate.resolve_draw_proof(slot, 2),
            },
            transform: translation(100.0),
        }) {
            SubmissionResolution::Resolved { key, .. } => key.instance,
            other => panic!("unexpected resolution: {other:?}"),
        };

        // A delayed draw from gen 1 must resolve to old_token and be rejected
        // as stale, leaving gen 2 untouched and Visible.
        let delayed = tracker.submit(DrawSubmission {
            eye: Eye::Right,
            asset: AssetKey(0x1716_8490),
            part: MeshPart(0),
            match_evidence: MatchEvidence::Identified {
                slot,
                lifetime: gate.resolve_draw_proof(slot, 1),
            },
            transform: translation(5.0),
        });
        assert_eq!(
            delayed,
            SubmissionResolution::Ambiguous {
                reason: AmbiguityReason::StaleLifetimeToken {
                    slot,
                    token: old_token,
                },
            }
        );
        assert_eq!(
            tracker.instance_state(new_id),
            Some(crate::identity::LifecycleState::Visible { tick: 2 })
        );
    }

    #[test]
    fn coverage_break_and_unknown_class_downgrade_to_unverified() {
        let mut gate = LifetimeGate::new();
        gate.begin_continuous(SceneGeneration(1));
        let slot = ObjectSlot(0x1000);
        assert!(matches!(
            gate.on_created(slot, 1, ModelClass::StaticModel),
            LifetimeProof::Verified(_)
        ));

        gate.on_coverage_break(CoverageBreak::DroppedCommandList);
        assert_eq!(
            gate.coverage(),
            CoverageState::Broken {
                reason: CoverageBreak::DroppedCommandList,
            }
        );
        assert_eq!(gate.resolve_draw_proof(slot, 1), LifetimeProof::Unverified);
        assert_eq!(
            gate.on_created(slot, 2, ModelClass::StaticModel),
            LifetimeProof::Unverified
        );

        gate.begin_continuous(SceneGeneration(2));
        assert_eq!(
            gate.on_created(slot, 3, ModelClass::Unknown),
            LifetimeProof::Unverified
        );
        assert_eq!(
            gate.coverage(),
            CoverageState::Broken {
                reason: CoverageBreak::UnknownClassObserved,
            }
        );
    }

    #[test]
    fn scene_reset_clears_previous_generation_tokens() {
        let mut gate = LifetimeGate::new();
        gate.begin_continuous(SceneGeneration(1));
        let slot = ObjectSlot(0x2000);
        assert!(matches!(
            gate.on_created(slot, 1, ModelClass::Skeletal),
            LifetimeProof::Verified(_)
        ));

        gate.on_scene_reset(SceneGeneration(2), true);
        assert_eq!(
            gate.coverage(),
            CoverageState::Continuous {
                scene_generation: SceneGeneration(2),
            }
        );
        assert_eq!(gate.live_count(), 0);
        assert_eq!(gate.resolve_draw_proof(slot, 1), LifetimeProof::Unverified);

        gate.on_scene_reset(SceneGeneration(3), false);
        assert_eq!(
            gate.coverage(),
            CoverageState::Broken {
                reason: CoverageBreak::CheckpointLoaded,
            }
        );
    }
}
