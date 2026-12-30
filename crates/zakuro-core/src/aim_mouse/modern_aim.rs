//! Modern aiming mode and RDR2-style controller aim assist for Land Battles.
//!
//! When `enabled` is true in a Land Battle:
//! - The reticle is hidden while neutral (`aim_held == false`) and smoothly
//!   appears when the `Aim (hold)` binding (default LT) is held.
//! - The neutral camera sits further behind Pit and eases in while zooming the
//!   field of view when aiming, all driven by elapsed game time (`dt`) so it
//!   behaves identically at 60 Hz and under High Refresh Mode.
//! - When aiming with a controller (`controller_aiming && aim_assist`), pressing
//!   Aim smoothly snaps toward a nearby enemy inside the snap cone, and holding
//!   Aim applies gentle target tracking and stick friction while letting the
//!   player freely adjust or break away with the right stick.
//!
//! Live enemy targets are read directly from the game's own enemy and boss
//! actor lists (`ENEMY_MANAGER = 0x00D6370C`, `BOSS_MANAGER = 0x00D63714`,
//! USA addresses translated through `region::game`), using each actor's cached
//! hurtbox component (`actor + 0x1F0`) and bounding sphere (`+0x6C`, fallback
//! `actor + 0x200 -> +0x64` or `actor + 0x54`). No additional hooks are needed.

use super::{read_word, region, System};

/// USA static pointer to the active regular-enemy actor list singleton
/// (iterated by the game's aim raycast `0x006CFED0` under mask bit 3).
pub(super) const ENEMY_MANAGER: u32 = 0x00D6_370C;
/// USA static pointer to the active boss / large-enemy actor list singleton
/// (iterated by `0x006CFED0` under mask bit 4).
pub(super) const BOSS_MANAGER: u32 = 0x00D6_3714;

const ACTOR_POS: u32 = 0x54;
/// Cached hurtbox wrapper slot populated by `0x005FE508`; the hurtbox component
/// itself sits at `[wrapper + 0x20]`.
const ACTOR_HURTBOX_WRAPPER: u32 = 0x1F0;
const HURTBOX_WRAPPER_COMP: u32 = 0x20;
const ACTOR_SPHERE_COMP: u32 = 0x200;
const HURTBOX_SHAPE_FLAGS: u32 = 0x34;
const HURTBOX_ACTIVE_FLAGS: u32 = 0x38;
const HURTBOX_SPHERE: u32 = 0x6C;
const SPHERE_COMP_BOUNDS: u32 = 0x64;

const AIM_RETICLE_POS: u32 = 0xA4;
const AIM_RETICLE_HALF_W: u32 = 0xE4;
const AIM_RETICLE_HALF_H: u32 = 0xEC;
const AIM_RETICLE_OFFSET: u32 = 0x2C0;
const AIM_CAMERA_HOLDER: u32 = 0x8C;
const HOLDER_CAMERA: u32 = 0x2C;
const CAMERA_MATRIX: u32 = 0x278;
const MATRIX_EYE: u32 = 0x00;
const MATRIX_FORWARD: u32 = 0x0C;

/// Downward center-mass adjustment inside an enemy's bounding sphere so aim
/// lands cleanly on the enemy body instead of the upper rim under its triangle.
const TARGET_BODY_Y_BIAS: f32 = 0.25;

/// Exponential blend rates (1/s): snappy zoom-in (~150 ms), smooth ease-out (~220 ms).
const BLEND_IN_RATE: f32 = 14.0;
const BLEND_OUT_RATE: f32 = 10.0;
const BLEND_SNAP_EPS: f32 = 1e-3;

/// Land Battle camera distance multipliers relative to the player's
/// `land_camera_distance` preference.
pub(super) const NEUTRAL_CAMERA_MULT: f32 = 1.18;
pub(super) const ADS_CAMERA_MULT: f32 = 0.90;

/// Land Battle field-of-view multipliers relative to the player's
/// `field_of_view` preference (lower = zoomed in while aiming).
pub(super) const NEUTRAL_FOV_MULT: f32 = 1.00;
pub(super) const ADS_FOV_MULT: f32 = 0.85;

/// Enemy projection range limits (game world units).
const MIN_TARGET_DEPTH: f32 = 4.0;
const MAX_TARGET_DEPTH: f32 = 450.0;
const MAX_LIST_NODES: usize = 128;

/// RDR2-style aim assist tuning constants (gentle assist: light snap + subtle tracking).
const SNAP_CONE_DEG: f32 = 12.0;
const SNAP_DROP_DEG: f32 = 18.0;
const SNAP_DURATION: f32 = 0.18;
const SNAP_STOP_DEG: f32 = 1.2;
const SNAP_GAIN: f32 = 7.5;
const SNAP_MAX_YAW_SPEED: f32 = 135.0;
const SNAP_MAX_PITCH_SPEED: f32 = 100.0;
const SNAP_STICK_CANCEL: f32 = 0.25;

const TRACK_ACQUIRE_DEG: f32 = 6.5;
const TRACK_DROP_DEG: f32 = 9.5;
const TRACK_DEADZONE_DEG: f32 = 0.8;
const TRACK_GAIN: f32 = 2.2;
const TRACK_MAX_SPEED: f32 = 28.0;
const TRACK_STICK_YIELD: f32 = 0.35;
const TRACK_STICK_BREAK: f32 = 0.45;

const FRICTION_CONE_DEG: f32 = 4.5;
const FRICTION_SCALE: f32 = 0.78;

/// One active targetable enemy in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct EnemyTarget {
    pub actor: u32,
    pub pos: [f32; 3],
    pub radius: f32,
}

/// Active battle camera pose in world space.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CameraPose {
    pub eye: [f32; 3],
    pub forward: [f32; 3],
    pub right: [f32; 3],
    pub up: [f32; 3],
}

/// An enemy projected into camera-relative angular coordinates (degrees,
/// right and down positive, matching `AimMouse`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ProjectedTarget {
    pub actor: u32,
    pub yaw_deg: f32,
    pub pitch_deg: f32,
    pub angle_deg: f32,
    pub angular_radius_deg: f32,
    pub depth: f32,
}

/// Output of one aim-assist step for `add_delta`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct AssistOutput {
    /// Multiplier applied to Stick Aim speed (1.0 normally, <1.0 over a target).
    pub stick_scale: f32,
    /// Additional camera turn speed in degrees/sec (right, down positive).
    pub turn_deg: [f32; 2],
}

impl Default for AssistOutput {
    fn default() -> Self {
        Self { stick_scale: 1.0, turn_deg: [0.0; 2] }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModernAim {
    /// Whether Modern aiming is turned on in PC Preferences.
    pub enabled: bool,
    /// Whether controller aim assist is enabled (active when `enabled` is on).
    pub aim_assist: bool,
    /// Whether the `Aim (hold)` binding is currently held during a battle.
    pub aim_held: bool,
    /// Whether the player is currently aiming with a controller rather than a mouse.
    pub controller_aiming: bool,
    /// Smoothly blended aim state: 0.0 neutral, 1.0 aiming.
    blend: f32,
    prev_aim_held: bool,
    snap_target: Option<u32>,
    snap_timer: f32,
    tracked_target: Option<u32>,
}

impl Default for ModernAim {
    fn default() -> Self {
        Self {
            enabled: false,
            aim_assist: true,
            aim_held: false,
            controller_aiming: false,
            blend: 0.0,
            prev_aim_held: false,
            snap_target: None,
            snap_timer: 0.0,
            tracked_target: None,
        }
    }
}

impl ModernAim {
    /// Clears transient blend and lock state (on battle exit, pause, or state load).
    pub fn reset(&mut self) {
        self.aim_held = false;
        self.blend = 0.0;
        self.prev_aim_held = false;
        self.clear_lock();
    }

    pub fn clear_lock(&mut self) {
        self.snap_target = None;
        self.snap_timer = 0.0;
        self.tracked_target = None;
    }

    /// Current aim blend in `0.0..=1.0` (0 neutral, 1 aiming).
    pub fn blend(&self) -> f32 {
        self.blend
    }

    /// Smoothstep of `blend` for visual/camera easing.
    fn eased(&self) -> f32 {
        let t = self.blend.clamp(0.0, 1.0);
        t * t * (3.0 - 2.0 * t)
    }

    /// Scale applied to reticle draw size in `shrink_reticle`.
    /// Returns 1.0 when disabled or not in a Land Battle.
    pub fn reticle_scale(&self, on_land: bool) -> f32 {
        if !self.enabled || !on_land {
            return 1.0;
        }
        let t = self.eased();
        if t <= 0.01 { 0.0 } else { t }
    }

    /// Whether the reticle is completely hidden right now.
    pub fn reticle_hidden(&self, on_land: bool) -> bool {
        self.reticle_scale(on_land) == 0.0
    }

    /// Extra multiplier applied to Land Battle camera distance.
    pub fn camera_distance_multiplier(&self, on_land: bool) -> f32 {
        if !self.enabled || !on_land {
            return 1.0;
        }
        lerp(NEUTRAL_CAMERA_MULT, ADS_CAMERA_MULT, self.eased())
    }

    /// Extra multiplier applied to battle field of view.
    pub fn fov_multiplier(&self, on_land: bool) -> f32 {
        if !self.enabled || !on_land {
            return 1.0;
        }
        lerp(NEUTRAL_FOV_MULT, ADS_FOV_MULT, self.eased())
    }

    /// Advances the dt-based aim blend toward `aim_held` (only on land when enabled).
    pub fn step_blend(&mut self, dt: f32, on_land: bool) {
        if !self.enabled || !on_land {
            self.blend = 0.0;
            self.prev_aim_held = false;
            self.clear_lock();
            return;
        }
        let target = if self.aim_held { 1.0 } else { 0.0 };
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        if dt > 0.0 {
            let rate = if target > self.blend { BLEND_IN_RATE } else { BLEND_OUT_RATE };
            let alpha = 1.0 - (-rate * dt).exp();
            self.blend += (target - self.blend) * alpha;
            if (target - self.blend).abs() < BLEND_SNAP_EPS {
                self.blend = target;
            }
        }
    }

    /// Computes controller aim assist from projected enemy targets.
    /// Separated from guest memory reading so it can be exhaustively unit tested.
    pub(crate) fn step_assist(
        &mut self,
        targets: &[ProjectedTarget],
        stick: [f32; 2],
        dt: f32,
        on_land: bool,
    ) -> AssistOutput {
        let active = self.enabled && self.aim_assist && self.controller_aiming && on_land && self.aim_held;
        let just_pressed = self.aim_held && !self.prev_aim_held;
        self.prev_aim_held = self.aim_held;
        if !active {
            self.clear_lock();
            return AssistOutput::default();
        }
        let dt = if dt.is_finite() { dt.clamp(0.0, 0.1) } else { 0.0 };
        let stick_mag = stick[0].hypot(stick[1]);

        // 1. Rising edge of Aim (LT): RDR2-style initial snap-on to best target in cone.
        if just_pressed {
            let picked = pick_snap_target(targets);
            log::debug!(
                "modern aim LT press: {} projected enemies, picked {:?}",
                targets.len(),
                picked.map(|t| (t.actor, t.yaw_deg, t.pitch_deg, t.depth))
            );
            self.snap_target = picked.map(|t| t.actor);
            self.snap_timer = if self.snap_target.is_some() { SNAP_DURATION } else { 0.0 };
            self.tracked_target = self.snap_target;
        }

        // 2. Active snap-on phase.
        if self.snap_timer > 0.0 {
            self.snap_timer = (self.snap_timer - dt).max(0.0);
            let target = self.snap_target.and_then(|id| targets.iter().find(|t| t.actor == id).copied());
            if stick_mag > SNAP_STICK_CANCEL || target.is_none_or(|t| t.angle_deg > SNAP_DROP_DEG) {
                self.snap_target = None;
                self.snap_timer = 0.0;
            } else if let Some(target) = target {
                if target.angle_deg <= SNAP_STOP_DEG {
                    self.snap_target = None;
                    self.snap_timer = 0.0;
                } else {
                    let vx = (target.yaw_deg * SNAP_GAIN).clamp(-SNAP_MAX_YAW_SPEED, SNAP_MAX_YAW_SPEED);
                    let vy = (target.pitch_deg * SNAP_GAIN).clamp(-SNAP_MAX_PITCH_SPEED, SNAP_MAX_PITCH_SPEED);
                    return AssistOutput { stick_scale: 1.0, turn_deg: [vx, vy] };
                }
            }
        }

        // 3. Soft tracking + stick friction while LT is held.
        let mut tracked = self.tracked_target.and_then(|id| targets.iter().find(|t| t.actor == id).copied());
        if let Some(t) = tracked {
            let pushing_away = stick_mag > TRACK_STICK_BREAK
                && (stick[0] * t.yaw_deg + stick[1] * t.pitch_deg) < 0.0;
            if t.angle_deg > TRACK_DROP_DEG || pushing_away {
                tracked = None;
                self.tracked_target = None;
            }
        }
        if tracked.is_none() {
            tracked = pick_track_target(targets);
            self.tracked_target = tracked.map(|t| t.actor);
        }

        let mut output = AssistOutput::default();
        if let Some(t) = tracked {
            let edge_dist = (t.angle_deg - t.angular_radius_deg).max(0.0);
            if edge_dist <= FRICTION_CONE_DEG {
                let closeness = 1.0 - (edge_dist / FRICTION_CONE_DEG);
                output.stick_scale = lerp(1.0, FRICTION_SCALE, closeness);
            }
            if t.angle_deg > TRACK_DEADZONE_DEG && stick_mag < TRACK_STICK_YIELD {
                // Smoothly yield tracking as the player nudges the right stick
                // (e.g. aiming up for headshots or shifting onto another target).
                let yield_factor = 1.0 - (stick_mag / TRACK_STICK_YIELD);
                let gain = TRACK_GAIN * yield_factor;
                output.turn_deg = [
                    (t.yaw_deg * gain).clamp(-TRACK_MAX_SPEED, TRACK_MAX_SPEED),
                    (t.pitch_deg * gain).clamp(-TRACK_MAX_SPEED, TRACK_MAX_SPEED),
                ];
            }
        }
        output
    }
}

/// Runs one Land Battle Modern Aiming step inside `AFTER_AIM_DELTA`: updates
/// the camera/reticle blend and returns controller aim-assist velocity and
/// stick friction scale.
pub(super) fn step_battle_aim(system: &mut System, aim: u32, camera: u32, ground: bool, dt: f32) -> AssistOutput {
    let (needs_assist, stick, tan_half_fov) = {
        let Some(mouse) = system.aim_mouse.as_mut() else { return AssistOutput::default() };
        mouse.modern_aim.step_blend(dt, ground);
        let assist = mouse.modern_aim.enabled
            && mouse.modern_aim.aim_assist
            && mouse.modern_aim.controller_aiming
            && ground;
        let stretch = mouse.top_size().stretch();
        let fov_scale = mouse.field_of_view * mouse.modern_aim.fov_multiplier(ground) * stretch;
        let tan_y = (mouse.half_width / super::TOP_ASPECT) * fov_scale;
        let tan_x = mouse.half_width * fov_scale * (mouse.widen / stretch);
        (assist, mouse.analog.stick, [tan_x, tan_y])
    };
    if !needs_assist {
        if let Some(mouse) = system.aim_mouse.as_mut() {
            mouse.modern_aim.step_assist(&[], stick, dt, ground);
        }
        return AssistOutput::default();
    }

    let reticle_offset_deg = read_reticle_angle_offset(system, aim, tan_half_fov);
    let projected = match read_camera_pose(system, aim, camera) {
        Some(pose) => {
            let enemies = collect_enemies(system);
            enemies
                .iter()
                .filter_map(|enemy| project_target(&pose, *enemy, reticle_offset_deg))
                .collect::<Vec<_>>()
        }
        None => Vec::new(),
    };
    let Some(mouse) = system.aim_mouse.as_mut() else { return AssistOutput::default() };
    mouse.modern_aim.step_assist(&projected, stick, dt, ground)
}

/// Computes the reticle's angular offset `(yaw_deg, pitch_deg)` relative to the
/// camera forward axis (right and down positive). On land, the reticle sits
/// slightly above screen center (`y < half_h`), so subtracting this offset
/// aligns the reticle itself onto the enemy rather than screen center.
pub(crate) fn read_reticle_angle_offset(system: &mut System, aim: u32, tan_half_fov: [f32; 2]) -> [f32; 2] {
    if aim == 0
        || !system.memory.is_readable(aim + AIM_RETICLE_POS, 8)
        || !system.memory.is_readable(aim + AIM_RETICLE_HALF_W, 12)
        || !system.memory.is_readable(aim + AIM_RETICLE_OFFSET, 8)
    {
        return [0.0; 2];
    }
    let rx = f32::from_bits(read_word(system, aim + AIM_RETICLE_POS))
        + f32::from_bits(read_word(system, aim + AIM_RETICLE_OFFSET));
    let ry = f32::from_bits(read_word(system, aim + AIM_RETICLE_POS + 4))
        + f32::from_bits(read_word(system, aim + AIM_RETICLE_OFFSET + 4));
    let half_w = f32::from_bits(read_word(system, aim + AIM_RETICLE_HALF_W));
    let half_h = f32::from_bits(read_word(system, aim + AIM_RETICLE_HALF_H));
    if !(rx.is_finite() && ry.is_finite() && half_w.is_finite() && half_h.is_finite() && half_w > 1.0 && half_h > 1.0) {
        return [0.0; 2];
    }
    let ndc_x = ((rx - half_w) / half_w).clamp(-1.0, 1.0);
    let ndc_y = ((ry - half_h) / half_h).clamp(-1.0, 1.0);
    let yaw_deg = (ndc_x * tan_half_fov[0]).atan().to_degrees();
    let pitch_deg = (ndc_y * tan_half_fov[1]).atan().to_degrees();
    if yaw_deg.is_finite() && pitch_deg.is_finite() {
        [yaw_deg, pitch_deg]
    } else {
        [0.0; 2]
    }
}

/// Reads the active battle camera's eye and orthonormal right-handed basis
/// from `camera` (`r6` in `0x006D269C`, falling back to `aim -> +0x8C -> +0x2C`),
/// whose matrix sits at `camera + 0x278`.
pub(crate) fn read_camera_pose(system: &mut System, aim: u32, camera_reg: u32) -> Option<CameraPose> {
    let camera = if camera_reg != 0 {
        camera_reg
    } else {
        if aim == 0 || !system.memory.is_readable(aim + AIM_CAMERA_HOLDER, 4) {
            return None;
        }
        let holder = read_word(system, aim + AIM_CAMERA_HOLDER);
        if holder == 0 || !system.memory.is_readable(holder + HOLDER_CAMERA, 4) {
            return None;
        }
        read_word(system, holder + HOLDER_CAMERA)
    };
    if camera == 0 {
        return None;
    }
    let matrix = camera.wrapping_add(CAMERA_MATRIX);
    if !system.memory.is_readable(matrix, 0x18) {
        return None;
    }
    let eye = read_vec3(system, matrix + MATRIX_EYE)?;
    let raw_forward = read_vec3(system, matrix + MATRIX_FORWARD)?;
    camera_pose_from_eye_forward(eye, raw_forward)
}

pub(crate) fn camera_pose_from_eye_forward(eye: [f32; 3], raw_forward: [f32; 3]) -> Option<CameraPose> {
    let forward = normalize(raw_forward)?;
    // Right-handed basis (+Y up): right = normalize(forward x world_up) = normalize([-fz, 0, fx]).
    let right = normalize([-forward[2], 0.0, forward[0]]).or_else(|| normalize([1.0, 0.0, 0.0]))?;
    let up = cross(right, forward);
    Some(CameraPose { eye, forward, right, up })
}

/// Walks the game's enemy and boss actor lists and returns every active
/// targetable enemy's world position and radius.
pub(crate) fn collect_enemies(system: &mut System) -> Vec<EnemyTarget> {
    let mut out = Vec::new();
    for &singleton_usa in &[ENEMY_MANAGER, BOSS_MANAGER] {
        let addr = region::game(system, singleton_usa);
        if addr == u32::MAX || !system.memory.is_readable(addr, 4) {
            continue;
        }
        let manager = read_word(system, addr);
        if manager == 0 || !system.memory.is_readable(manager, 8) {
            continue;
        }
        let sentinel = read_word(system, manager);
        let mut node = read_word(system, manager + 4);
        for _ in 0..MAX_LIST_NODES {
            if node == 0 || !system.memory.is_readable(node, 8) {
                break;
            }
            let actor = read_word(system, node);
            node = read_word(system, node + 4);
            if actor == 0 || actor == sentinel {
                break;
            }
            if let Some(target) = read_enemy_target(system, actor) {
                out.push(target);
            }
        }
    }
    out
}

fn read_enemy_target(system: &mut System, actor: u32) -> Option<EnemyTarget> {
    if !system.memory.is_readable(actor + ACTOR_HURTBOX_WRAPPER, 4) {
        return None;
    }
    let wrapper = read_word(system, actor + ACTOR_HURTBOX_WRAPPER);
    if wrapper == 0 || !system.memory.is_readable(wrapper + HURTBOX_WRAPPER_COMP, 4) {
        return None;
    }
    // `0x005FE508` caches the wrapper at actor+0x1F0 and returns `[wrapper + 0x20]`.
    let comp = read_word(system, wrapper + HURTBOX_WRAPPER_COMP);
    if comp == 0 || !system.memory.is_readable(comp + HURTBOX_SHAPE_FLAGS, 0x48) {
        return None;
    }
    // Hurtbox active/targetable bit (`0x006D06D0`).
    if read_word(system, comp + HURTBOX_ACTIVE_FLAGS) & 1 == 0 {
        return None;
    }
    let (pos, radius) = if read_word(system, comp + HURTBOX_SHAPE_FLAGS) & 4 != 0 {
        let pos = read_vec3(system, comp + HURTBOX_SPHERE)?;
        let radius = f32::from_bits(read_word(system, comp + HURTBOX_SPHERE + 12));
        (pos, if radius.is_finite() && radius >= 0.0 { radius } else { 0.0 })
    } else if system.memory.is_readable(actor + ACTOR_SPHERE_COMP, 4) {
        let sphere_comp = read_word(system, actor + ACTOR_SPHERE_COMP);
        if sphere_comp != 0 && system.memory.is_readable(sphere_comp + SPHERE_COMP_BOUNDS, 16) {
            let pos = read_vec3(system, sphere_comp + SPHERE_COMP_BOUNDS)?;
            let radius = f32::from_bits(read_word(system, sphere_comp + SPHERE_COMP_BOUNDS + 12));
            (pos, if radius.is_finite() && radius >= 0.0 { radius } else { 0.0 })
        } else {
            (read_vec3(system, actor + ACTOR_POS)?, 5.0)
        }
    } else {
        (read_vec3(system, actor + ACTOR_POS)?, 5.0)
    };
    Some(EnemyTarget { actor, pos, radius })
}

pub(crate) fn project_target(pose: &CameraPose, target: EnemyTarget, reticle_offset_deg: [f32; 2]) -> Option<ProjectedTarget> {
    let aim_y = target.pos[1] - target.radius * TARGET_BODY_Y_BIAS;
    let v = [
        target.pos[0] - pose.eye[0],
        aim_y - pose.eye[1],
        target.pos[2] - pose.eye[2],
    ];
    let depth = dot(v, pose.forward);
    if !depth.is_finite() || !(MIN_TARGET_DEPTH..=MAX_TARGET_DEPTH).contains(&depth) {
        return None;
    }
    let rx = dot(v, pose.right);
    let ry = -dot(v, pose.up);
    let yaw_deg = rx.atan2(depth).to_degrees() - reticle_offset_deg[0];
    let pitch_deg = ry.atan2(depth).to_degrees() - reticle_offset_deg[1];
    if !(yaw_deg.is_finite() && pitch_deg.is_finite()) {
        return None;
    }
    let angle_deg = yaw_deg.hypot(pitch_deg);
    let angular_radius_deg = (target.radius / depth).atan().to_degrees().clamp(1.0, 12.0);
    Some(ProjectedTarget {
        actor: target.actor,
        yaw_deg,
        pitch_deg,
        angle_deg,
        angular_radius_deg,
        depth,
    })
}

fn pick_snap_target(targets: &[ProjectedTarget]) -> Option<ProjectedTarget> {
    targets
        .iter()
        .copied()
        .filter(|t| (t.angle_deg - t.angular_radius_deg).max(0.0) <= SNAP_CONE_DEG)
        .min_by(|a, b| {
            let score_a = a.angle_deg + a.depth * 0.015;
            let score_b = b.angle_deg + b.depth * 0.015;
            score_a.total_cmp(&score_b)
        })
}

fn pick_track_target(targets: &[ProjectedTarget]) -> Option<ProjectedTarget> {
    targets
        .iter()
        .copied()
        .filter(|t| (t.angle_deg - t.angular_radius_deg).max(0.0) <= TRACK_ACQUIRE_DEG)
        .min_by(|a, b| a.angle_deg.total_cmp(&b.angle_deg))
}

fn read_vec3(system: &mut System, addr: u32) -> Option<[f32; 3]> {
    if !system.memory.is_readable(addr, 12) {
        return None;
    }
    let v = [
        f32::from_bits(read_word(system, addr)),
        f32::from_bits(read_word(system, addr + 4)),
        f32::from_bits(read_word(system, addr + 8)),
    ];
    v.iter().all(|c| c.is_finite()).then_some(v)
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f32; 3]) -> Option<[f32; 3]> {
    let len = dot(v, v).sqrt();
    (len.is_finite() && len > 1e-5).then_some([v[0] / len, v[1] / len, v[2] / len])
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::{MemoryState, Permission};

    #[test]
    fn disabled_or_air_battle_leaves_reticle_camera_and_fov_untouched() {
        let mut modern = ModernAim::default();
        assert_eq!(modern.reticle_scale(true), 1.0);
        assert_eq!(modern.camera_distance_multiplier(true), 1.0);
        assert_eq!(modern.fov_multiplier(true), 1.0);

        modern.enabled = true;
        // Neutral on land: reticle hidden, camera pulled out, base FOV.
        assert_eq!(modern.reticle_scale(true), 0.0);
        assert!(modern.reticle_hidden(true));
        assert!((modern.camera_distance_multiplier(true) - NEUTRAL_CAMERA_MULT).abs() < 1e-5);
        assert!((modern.fov_multiplier(true) - NEUTRAL_FOV_MULT).abs() < 1e-5);

        // Air Battle: untouched.
        assert_eq!(modern.reticle_scale(false), 1.0);
        assert!(!modern.reticle_hidden(false));
        assert_eq!(modern.camera_distance_multiplier(false), 1.0);
        assert_eq!(modern.fov_multiplier(false), 1.0);
    }

    #[test]
    fn blend_is_dt_independent_across_refresh_rates() {
        let mut at_60 = ModernAim { enabled: true, aim_held: true, ..ModernAim::default() };
        let mut at_144 = ModernAim { enabled: true, aim_held: true, ..ModernAim::default() };
        for _ in 0..6 {
            at_60.step_blend(1.0 / 60.0, true);
        }
        // 0.1 seconds at 144 Hz -> ~14.4 steps; compare exact 0.1 s elapsed.
        for _ in 0..15 {
            at_144.step_blend(0.1 / 15.0, true);
        }
        assert!((at_60.blend() - at_144.blend()).abs() < 1e-4, "60Hz={} vs 144Hz={}", at_60.blend(), at_144.blend());

        // Holding long enough reaches full ADS (reticle 1.0, camera pulled in, FOV zoomed).
        for _ in 0..60 {
            at_60.step_blend(1.0 / 60.0, true);
        }
        assert_eq!(at_60.blend(), 1.0);
        assert_eq!(at_60.reticle_scale(true), 1.0);
        assert!((at_60.camera_distance_multiplier(true) - ADS_CAMERA_MULT).abs() < 1e-5);
        assert!((at_60.fov_multiplier(true) - ADS_FOV_MULT).abs() < 1e-5);
    }

    #[test]
    fn controller_lt_snaps_onto_nearby_enemy_and_respects_stick_override() {
        let mut modern = ModernAim {
            enabled: true,
            aim_assist: true,
            aim_held: true,
            controller_aiming: true,
            ..ModernAim::default()
        };
        let enemy = ProjectedTarget {
            actor: 0x1400_1234,
            yaw_deg: 8.0,
            pitch_deg: -3.0,
            angle_deg: 8.0f32.hypot(-3.0),
            angular_radius_deg: 2.0,
            depth: 50.0,
        };
        // Rising edge of LT triggers a gentle snap toward the enemy (+yaw, -pitch).
        let snap = modern.step_assist(&[enemy], [0.0, 0.0], 1.0 / 60.0, true);
        assert!(snap.turn_deg[0] > 30.0 && snap.turn_deg[0] <= SNAP_MAX_YAW_SPEED, "expected gentle rightward snap, got {:?}", snap.turn_deg);
        assert!(snap.turn_deg[1] < -10.0, "expected upward pitch snap, got {:?}", snap.turn_deg);

        // Pushing the right stick cancels the snap immediately.
        let cancelled = modern.step_assist(&[enemy], [0.4, 0.0], 1.0 / 60.0, true);
        assert_eq!(cancelled.turn_deg, [0.0, 0.0]);
    }

    #[test]
    fn soft_tracking_and_friction_are_gentle_and_suppressed_for_mouse() {
        let mut modern = ModernAim {
            enabled: true,
            aim_assist: true,
            aim_held: true,
            controller_aiming: true,
            prev_aim_held: true, // already past snap edge
            ..ModernAim::default()
        };
        let close = ProjectedTarget {
            actor: 0x1400_5678,
            yaw_deg: 3.0,
            pitch_deg: 1.0,
            angle_deg: 3.0f32.hypot(1.0),
            angular_radius_deg: 2.0,
            depth: 40.0,
        };
        let out = modern.step_assist(&[close], [0.0, 0.0], 1.0 / 60.0, true);
        assert!(out.stick_scale < 1.0 && out.stick_scale >= FRICTION_SCALE, "expected friction, got {}", out.stick_scale);
        assert!(out.turn_deg[0] > 0.0 && out.turn_deg[0] <= TRACK_MAX_SPEED);

        // Mouse aiming disables aim assist completely.
        modern.controller_aiming = false;
        let mouse_out = modern.step_assist(&[close], [0.0, 0.0], 1.0 / 60.0, true);
        assert_eq!(mouse_out, AssistOutput::default());
    }

    #[test]
    fn projection_and_memory_enemy_list_collection() {
        let pose = camera_pose_from_eye_forward([0.0, 10.0, 0.0], [0.0, 0.0, -1.0]).unwrap();
        // Target 10 units to the right (+X) and 100 units ahead (-Z), 5 units above (+Y), radius 4 (body bias -1).
        let target = EnemyTarget { actor: 1, pos: [10.0, 15.0, -100.0], radius: 4.0 };
        let projected = project_target(&pose, target, [0.0, 0.0]).unwrap();
        assert!((projected.yaw_deg - (10.0f32 / 100.0).atan().to_degrees()).abs() < 1e-3);
        assert!((projected.pitch_deg - (-4.0f32 / 100.0).atan().to_degrees()).abs() < 1e-3);
        // When the reticle sits above screen center (negative pitch offset), pitch error shifts positive (pitches down).
        let raised_reticle = project_target(&pose, target, [0.0, -5.0]).unwrap();
        assert!((raised_reticle.pitch_deg - (projected.pitch_deg + 5.0)).abs() < 1e-3);
        // Behind camera is rejected.
        assert!(project_target(&pose, EnemyTarget { actor: 2, pos: [0.0, 10.0, 20.0], radius: 4.0 }, [0.0, 0.0]).is_none());

        // Synthetic guest RAM enemy list matching 0x006D05D8..0x006D08EC.
        let mut system = System::new(crate::Config::default());
        system.memory.map(0x00D6_3000, 0x2000_0000, 0x1000, Permission::RW, MemoryState::Private);
        system.memory.map(0x1400_0000, 0x2001_0000, 0x2000, Permission::RW, MemoryState::Private);

        let manager = 0x1400_0000u32;
        let sentinel = 0x1400_0010u32;
        let node1 = 0x1400_0020u32;
        let node2 = 0x1400_0030u32;
        let actor1 = 0x1400_0100u32;
        let wrapper1 = 0x1400_0380u32;
        let comp1 = 0x1400_0400u32;
        system.memory.write_bytes(ENEMY_MANAGER, &manager.to_le_bytes());
        system.memory.write_bytes(manager, &sentinel.to_le_bytes());
        system.memory.write_bytes(manager + 4, &node1.to_le_bytes());
        system.memory.write_bytes(node1, &actor1.to_le_bytes());
        system.memory.write_bytes(node1 + 4, &node2.to_le_bytes());
        system.memory.write_bytes(node2, &sentinel.to_le_bytes());
        system.memory.write_bytes(actor1 + ACTOR_HURTBOX_WRAPPER, &wrapper1.to_le_bytes());
        system.memory.write_bytes(wrapper1 + HURTBOX_WRAPPER_COMP, &comp1.to_le_bytes());
        system.memory.write_bytes(comp1 + HURTBOX_ACTIVE_FLAGS, &1u32.to_le_bytes());
        system.memory.write_bytes(comp1 + HURTBOX_SHAPE_FLAGS, &4u32.to_le_bytes());
        system.memory.write_bytes(comp1 + HURTBOX_SPHERE, &12.0f32.to_le_bytes());
        system.memory.write_bytes(comp1 + HURTBOX_SPHERE + 4, &5.0f32.to_le_bytes());
        system.memory.write_bytes(comp1 + HURTBOX_SPHERE + 8, &(-80.0f32).to_le_bytes());
        system.memory.write_bytes(comp1 + HURTBOX_SPHERE + 12, &6.0f32.to_le_bytes());

        let found = collect_enemies(&mut system);
        assert_eq!(found, vec![EnemyTarget { actor: actor1, pos: [12.0, 5.0, -80.0], radius: 6.0 }]);
    }
}
