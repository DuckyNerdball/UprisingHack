use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{LazyLock, Mutex};
use zakuro_core::{
    aim_mouse::AnalogAim,
    services::hid::{InputState, PadState},
    System,
};
use zakuro_gpu::{layout, ScreenLayout, ScreenOrientation};

#[derive(Default, Copy, Clone)]
struct Pad {
    held: u32,
    pressed: u32,
    axes: [f32; 4],
    gyro: [f32; 2],
    touch: Option<[f32; 4]>,
    tap: Option<[f32; 4]>,
}
static PAD: LazyLock<Mutex<Pad>> = LazyLock::new(Default::default);
/// what the overlay shows: 2 without the port's hooks (all controls), 3 an Air Battle, 4 a Land Battle,
/// 1 a Screen tapped through the top screen (Start only), 0 anything else (A, B, Start, ◀ ▶)
static SCENE: AtomicU8 = AtomicU8::new(0);
/// A finger on a menu, played as the PC mouse: it hovers first, so the menu
/// lights the part under it, then presses. A tap shorter than the hover is
/// still pressed for a moment after it lifts.
#[derive(Clone, Copy)]
struct Gesture {
    start: u64,
    at: [f32; 4],
    lifted: Option<u64>,
    /// the frame after the press ended was sent, still over the part
    released: bool,
}
static GESTURE: Mutex<Option<Gesture>> = Mutex::new(None);
/// frames a finger hovers before it presses: a top-screen menu maps a new
/// pointer through the part it lit last, so the first frame can name another
/// Control (Options came back as AR Card Battle), and the frame after is right
const HOVER_LEAD: u64 = 3;
/// frames a short tap stays pressed after the hover
const TAP_HOLD: u64 = 3;

/// where the menu sees the finger, as the touch sample, and whether it is pressed
fn gesture(frame: u64, finger: Option<[f32; 4]>) -> (Option<[f32; 4]>, bool) {
    let mut g = GESTURE.lock().unwrap_or_else(|e| e.into_inner());
    match (finger, g.as_mut()) {
        (Some(at), Some(gesture)) if gesture.lifted.is_none() => gesture.at = at,
        (Some(at), _) => *g = Some(Gesture { start: frame, at, lifted: None, released: false }),
        (None, Some(gesture)) if gesture.lifted.is_none() => gesture.lifted = Some(frame),
        (None, _) => {}
    }
    let Some(gesture) = g.as_mut() else { return (None, false) };
    let pressed_from = gesture.start + HOVER_LEAD;
    if gesture.lifted.is_some_and(|lifted| frame >= lifted.max(pressed_from + TAP_HOLD)) {
        // a menu clicks the part under the pointer as the press lets go, as a
        // mouse button's release does, so the finger stays over it one frame more
        if !gesture.released {
            gesture.released = true;
            return (Some(gesture.at), false);
        }
        *g = None;
        return (None, false);
    }
    (Some(gesture.at), frame >= pressed_from)
}

/// where the finger dragging the aim on the top screen was last frame, in its pixels
static DRAG: Mutex<Option<(f32, f32)>> = Mutex::new(None);

/// The PC Settings window's choices the game reads while it runs, set from
/// the phone's Settings by key, as `Settings.java` numbers them. A Row the
/// player toggles on the game's own More Controls comes back through `get`.
pub(super) mod key {
    pub const HUD: usize = 0;
    pub const PORTRAIT: usize = 1;
    pub const LAND_CAMERA: usize = 2;
    pub const FIELD_OF_VIEW: usize = 3;
    pub const FLICK_TO_DASH: usize = 4;
    pub const DRAG_AIR: usize = 5;
    pub const DRAG_LAND: usize = 6;
    pub const DRAG_INVERT_X: usize = 7;
    pub const DRAG_INVERT_Y: usize = 8;
    pub const STICK_AIR: usize = 9;
    pub const STICK_LAND: usize = 10;
    pub const SHOW_FPS: usize = 11;
    pub const MOTION: usize = 12;
    /// the battle display's Rows: health, score, battery, Wi-Fi, Change
    /// View, autosave, portraits, Special Attack orb, Powers, hearts
    pub const ROWS: usize = 13;
    pub const LANGUAGE: usize = 23;
    pub const COUNT: usize = 24;
}
static SETTINGS: Mutex<[f32; key::COUNT]> = Mutex::new([
    0.7, 0.5, 1.25, 1.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0,
    1.0, 1.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
]);
/// a Row or Flick to Dash changed in the game, not yet read back
static CHANGED: AtomicBool = AtomicBool::new(false);

pub(super) fn setting(key: usize) -> f32 {
    SETTINGS.lock().unwrap_or_else(|e| e.into_inner())[key]
}

#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_Controls_set(_: *mut c_void, _: *mut c_void, key: i32, value: f32) {
    if let Some(slot) = SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).get_mut(key as usize) {
        *slot = value;
    }
}

#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_Controls_get(_: *mut c_void, _: *mut c_void, key: i32) -> f32 {
    SETTINGS.lock().unwrap_or_else(|e| e.into_inner()).get(key as usize).copied().unwrap_or(0.)
}

#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_Controls_changed(_: *mut c_void, _: *mut c_void) -> u8 {
    CHANGED.swap(false, Ordering::Relaxed) as u8
}

/// the settings into the hooks each frame, and the game's own toggles back out
fn sync_settings(m: &mut zakuro_core::aim_mouse::AimMouse) -> [f32; key::COUNT] {
    let mut s = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    let on = |value: f32| value > 0.5;
    let flag = |value: bool| value as u8 as f32;
    if let Some(enabled) = m.take_changed_flick_to_dash() {
        s[key::FLICK_TO_DASH] = flag(enabled);
        CHANGED.store(true, Ordering::Relaxed);
    }
    match m.take_changed_row_settings() {
        Some(changed) => {
            s[key::SHOW_FPS] = flag(changed.show_fps);
            s[key::MOTION] = flag(changed.motion_control);
            let values = [
                changed.health, changed.score, changed.battery, changed.wifi, changed.view,
                changed.autosave, changed.portraits, changed.special_orb, changed.powers, changed.hearts,
            ];
            for (at, value) in values.into_iter().enumerate() {
                s[key::ROWS + at] = flag(value);
            }
            CHANGED.store(true, Ordering::Relaxed);
        }
        None => {
            let rows = &mut m.row_settings;
            let fields = [
                &mut rows.health, &mut rows.score, &mut rows.battery, &mut rows.wifi, &mut rows.view,
                &mut rows.autosave, &mut rows.portraits, &mut rows.special_orb, &mut rows.powers, &mut rows.hearts,
            ];
            for (at, field) in fields.into_iter().enumerate() {
                *field = on(s[key::ROWS + at]);
            }
            m.row_settings.show_fps = on(s[key::SHOW_FPS]);
            m.row_settings.motion_control = on(s[key::MOTION]);
        }
    }
    m.flick_to_dash = on(s[key::FLICK_TO_DASH]);
    m.hud_scale = s[key::HUD].clamp(0.5, 1.0);
    m.portrait_scale = s[key::PORTRAIT].clamp(0.0, 1.0);
    m.land_camera_distance = s[key::LAND_CAMERA].clamp(1.0, 1.6);
    m.field_of_view = s[key::FIELD_OF_VIEW].clamp(0.8, 1.5);
    m.sensitivity = [s[key::DRAG_AIR], s[key::DRAG_LAND]];
    *s
}

#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_Controls_scene(_: *mut c_void, _: *mut c_void) -> i32 {
    SCENE.load(Ordering::Relaxed) as i32
}

#[no_mangle]
pub extern "system" fn Java_io_github_patricksmill_uprising_Controls_update(
    _: *mut c_void,
    _: *mut c_void,
    mask: i32,
    x: f32,
    y: f32,
    rx: f32,
    ry: f32,
    yaw: f32,
    pitch: f32,
    tx: f32,
    ty: f32,
    w: f32,
    h: f32,
) {
    let mut pad = PAD.lock().unwrap_or_else(|e| e.into_inner());
    if mask < 0 {
        *pad = Pad::default();
        return;
    }
    let buttons = mask as u32;
    pad.pressed |= buttons & !pad.held;
    pad.held = buttons;
    pad.axes = [x, y, rx, ry];
    pad.gyro = [yaw, pitch];
    let touch = (w > 0. && h > 0.).then_some([tx, ty, w, h]);
    if pad.touch.is_none() {
        pad.tap = touch;
    }
    pad.touch = touch;
}

pub(super) fn apply(system: &mut System, mode: u8, top_width: f32) {
    let state = {
        let mut p = PAD.lock().unwrap_or_else(|e| e.into_inner());
        let state = *p;
        p.pressed = 0;
        p.tap = None;
        state
    };
    let [x, y, rx, ry] = state.axes;
    let mut input = InputState {
        buttons: PadState::from_bits_truncate((state.held | state.pressed) & 0xfff),
        circle_x: x,
        circle_y: -y,
        ..Default::default()
    };
    let frame = system.frames;
    let battle = system.aim_mouse.as_ref().is_some_and(|m| m.in_battle(frame));
    let aim = system.aim_mouse.as_ref().and_then(|m| m.local_aim());
    let ground = aim.is_some_and(|aim| {
        let mut on = [0u8];
        system.memory.read_bytes(aim + 0x81, &mut on);
        on[0] != 0
    });
    let scene = match system.aim_mouse.as_ref() {
        None => 2,
        Some(_) if battle && !ground => 3,
        Some(_) if battle => 4,
        Some(m) if m.menus_on_top_shown(frame) || m.pause_menu_shown(frame) || m.cauldron_on_top_shown(frame) => 1,
        Some(_) => 0,
    };
    SCENE.store(scene, Ordering::Relaxed);
    // as the PC port captures the mouse for a battle: the reticle stays in the
    // middle on the ground and the aiming stick turns the camera
    let settings = system.aim_mouse.as_mut().map(sync_settings);
    let flip = |key: usize| if settings.is_some_and(|s| s[key] > 0.5) { -1.0 } else { 1.0 };
    if let Some(m) = system.aim_mouse.as_mut().filter(|m| m.captured != battle) {
        m.cancel_menu_touch();
        m.menu_touch(0, false);
        m.pending = [0.0; 2];
        m.captured = battle;
    }
    let mut pointer = None;
    let mut dragged = None;
    let mut top_point = None;
    let raw = state.touch.or(state.tap);
    let (finger, pressed) = if battle || system.aim_mouse.is_none() {
        *GESTURE.lock().unwrap_or_else(|e| e.into_inner()) = None;
        (raw, raw.is_some())
    } else {
        gesture(frame, raw)
    };
    if let Some([px, py, w, h]) = finger {
        let arrangement = match mode {
            super::SINGLE => ScreenLayout::TopOnly,
            super::EXTERNAL => ScreenLayout::BottomOnly,
            super::LARGE_TOP => ScreenLayout::LargeTop,
            super::SIDE_BY_SIDE => ScreenLayout::SideBySide,
            _ => ScreenLayout::Stacked,
        };
        let (upper, lower) = layout(
            w as u32,
            h as u32,
            arrangement,
            ScreenOrientation::North,
            top_width,
            false,
        );
        let point = |v: zakuro_gpu::Viewport| {
            let x = (px - v.x) / v.width;
            let y = (py - v.y) / v.height;
            ((0.0..1.0).contains(&x) && (0.0..1.0).contains(&y)).then_some((x, y))
        };
        pointer = lower.and_then(point).map(|(x, y)| (320. * x, 240. * y));
        top_point = upper.and_then(point).map(|(x, y)| ((400. * x) as i32, (240. * y) as i32));
        if let Some((x, y)) = upper.and_then(point) {
            if let Some(m) = system.aim_mouse.as_mut() {
                pointer = m.top_screen_touch(frame, 400. * x, 240. * y, pressed);
                // in a battle a drag off the HUD aims, as the PC port's captured mouse does
                if battle && pointer.is_none() {
                    let at = (400. * x, 240. * y);
                    if let Some((last_x, last_y)) = *DRAG.lock().unwrap_or_else(|e| e.into_inner()) {
                        m.add((at.0 - last_x) * flip(key::DRAG_INVERT_X), (at.1 - last_y) * flip(key::DRAG_INVERT_Y));
                    }
                    dragged = Some(at);
                }
            }
        }
    }
    *DRAG.lock().unwrap_or_else(|e| e.into_inner()) = dragged.filter(|_| state.touch.is_some());
    if let Some(m) = system.aim_mouse.as_mut() {
        if state.pressed & 4096 != 0 {
            m.use_power(frame);
        }
        if state.pressed & 8192 != 0 {
            m.dodge(frame);
        }
        // the PC port's response curve, squared lean, for fine aim near the middle
        let length = rx.hypot(ry);
        let curved = if length > 0. { length.min(1.).powi(2) / length } else { 0. };
        m.analog = AnalogAim {
            stick: [rx * curved, ry * curved],
            stick_sensitivity: settings.map_or([1., 1.], |s| [s[key::STICK_AIR], s[key::STICK_LAND]]),
            gyro: state.gyro,
        };
        if finger.is_none() {
            m.clear_menus_top_pointer();
        }
        let hovered = pointer;
        m.hover(pointer);
        pointer = m.menu_touch(frame, pressed && pointer.is_some());
        if finger.is_some() && std::env::var_os("UPRISING_TOUCH_LOG").is_some() {
            super::report(format!("Touch frame {frame} finger={:?} pressed={pressed} top={top_point:?} hovered={hovered:?} sent={pointer:?} menus_top={}",
                finger.map(|[x, y, _, _]| (x as i32, y as i32)), m.menus_on_top_shown(frame)));
        }
        m.birthday_input(frame, &mut input);
    } else {
        input.c_stick_x = rx;
        input.c_stick_y = -ry;
    }
    input.touch = pointer.map(|(x, y)| (x.clamp(0., 319.) as u16, y.clamp(0., 239.) as u16));
    // held still, the touch moves nothing, but the game keeps the reticle
    // where the aim put it instead of easing it back, as on PC
    if battle && input.touch.is_none() {
        input.touch = Some((160, 120));
    }
    // a tap that lands on nothing the game can touch, as on the intro, the
    // title and between Screens, presses A, which skips and advances them
    if scene == 0 && state.tap.is_some() && input.touch.is_none() {
        input.buttons |= PadState::A;
    }
    if state.pressed != 0 || state.tap.is_some() {
        super::report(format!(
            "Input frame {frame} buttons={:x} touch={:?}",
            state.pressed, input.touch
        ));
    }
    system.set_input(input);
}
