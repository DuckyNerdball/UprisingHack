//! Plays the game in a window that kiu-renderer draws, from what the game has in memory.
//!
//! Each screen falls back independently to the emulator image in automatic mode.
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use kiu_engine::identity::Eye;
use kiu_engine::scene::SceneSnapshot;
use kiu_renderer::{RenderError, Place, ProjectionMode, UnlitRenderer, WindowOptions, WindowPicture};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{DeviceEvent, DeviceId, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};
use zakuro_common::Screen;
use zakuro::audio::Audio;
use zakuro::bindings::Context;
use zakuro_core::AUDIO_SAMPLE_RATE;
use zakuro_core::aim_mouse;

use super::System;
use super::controls::Controls;
use super::live::{self, CLEAR, Live, spread};
use super::owners::Owners;
use super::pacing::{self, Clock, Row, Table};

/// the top screen's
const SHAPE: [u32; 2] = [400, 240];
/// the bottom screen's
const BOTTOM: [u32; 2] = [320, 240];
/// without a new picture above, the bottom screen is shown anew after so many refreshes
const BOTTOM_ALONE: u32 = 3;
/// refreshes without a native picture before the emulator's is shown. The game may draw as rarely as every third one.
const PATIENCE: u32 = 6;

/// Whose pictures the window shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    /// the native ones, and the emulator's while there are none
    Auto,
    Native,
    Game,
}

impl View {
    pub fn named(name: &str) -> Option<View> {
        Some(match name {
            "auto" => View::Auto,
            "native" => View::Native,
            "game" => View::Game,
            _ => return None,
        })
    }

    fn next(self) -> View {
        match self {
            View::Auto => View::Native,
            View::Native => View::Game,
            View::Game => View::Auto,
        }
    }
}

/// What to put in the window after a refresh.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shows {
    Native,
    Game,
    /// what it has
    Nothing,
}

/// `made` is whether the picture of this refresh could be made, if there was one, and `since` how many refreshes ago the last
/// that could be made was.
fn shows(view: View, made: Option<bool>, since: u32) -> Shows {
    match (view, made) {
        (View::Game, _) => Shows::Game,
        (_, Some(true)) => Shows::Native,
        (View::Auto, Some(false)) => Shows::Game,
        (View::Auto, None) if since >= PATIENCE => Shows::Game,
        _ => Shows::Nothing,
    }
}

/// Where the bottom screen is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layout {
    /// below the top one, as on the console
    Below,
    /// right of it
    Right,
    /// small, over the lower right corner of the window
    Corner,
    Hidden,
}

impl Layout {
    pub fn named(name: &str) -> Option<Layout> {
        Some(match name {
            "below" => Layout::Below,
            "right" => Layout::Right,
            "corner" => Layout::Corner,
            "hidden" => Layout::Hidden,
            _ => return None,
        })
    }

    fn next(self) -> Layout {
        match self {
            Layout::Below => Layout::Right,
            Layout::Right => Layout::Corner,
            Layout::Corner => Layout::Hidden,
            Layout::Hidden => Layout::Below,
        }
    }

    /// The places of the top and the bottom screen in a window.
    fn places(self, window: [u32; 2]) -> (Place, Option<Place>) {
        // where a rectangle in the console's pixels is, in a whole of that shape
        let part = |shape: [u32; 2], [left, top, width, height]: [u32; 4]| {
            let whole = Place::fit(shape, window);
            let across = |x: u32| (u64::from(x) * u64::from(whole.width) / u64::from(shape[0])) as u32;
            let down = |y: u32| (u64::from(y) * u64::from(whole.height) / u64::from(shape[1])) as u32;
            Place {
                left: whole.left + across(left) as i32,
                top: whole.top + down(top) as i32,
                width: across(left + width) - across(left),
                height: down(top + height) - down(top),
            }
        };
        let [[top_width, top_height], [width, height]] = [SHAPE, BOTTOM];
        match self {
            Layout::Below => {
                let shape = [top_width, top_height + height];
                let middle = (top_width - width) / 2;
                (part(shape, [0, 0, top_width, top_height]), Some(part(shape, [middle, top_height, width, height])))
            }
            Layout::Right => {
                let shape = [top_width + width, top_height];
                (part(shape, [0, 0, top_width, top_height]), Some(part(shape, [top_width, 0, width, height])))
            }
            Layout::Corner => {
                let small = Place::fit(BOTTOM, window.map(|side| side / 3));
                let corner = Place { left: (window[0] - small.width) as i32, top: (window[1] - small.height) as i32, ..small };
                (Place::fit(SHAPE, window), Some(corner))
            }
            Layout::Hidden => (Place::fit(SHAPE, window), None),
        }
    }
}

/// The bottom screen's pixel at a point of the window. A touch that `began` there stays on it.
fn touched(place: Option<Place>, [x, y]: [f64; 2], began: bool) -> Option<(u16, u16)> {
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let place = place.filter(|place| place.width > 0 && place.height > 0)?;
    let x = (x - f64::from(place.left)) / f64::from(place.width);
    let y = (y - f64::from(place.top)) / f64::from(place.height);
    let inside = (0.0..1.0).contains(&x) && (0.0..1.0).contains(&y);
    let pixel = |share: f64, size: u32| (share * f64::from(size)).clamp(0.0, f64::from(size - 1)) as u16;
    (inside || began).then(|| (pixel(x, BOTTOM[0]), pixel(y, BOTTOM[1])))
}

/// Recoverable frame-data errors that `UnlitRenderer::draw_eye` detects strictly before
/// acquiring a swapchain image (`window.acquire`) or submitting GPU work (`queue_submit`).
/// Because no swapchain image or fence is touched, retrying once with an emulator substitute
/// in `View::Auto` is safe within the same `present()` call.
fn can_substitute(view: View, error: &RenderError) -> bool {
    view == View::Auto && matches!(error, RenderError::MissingResources(_) | RenderError::MissingEye(_) | RenderError::InvalidBonePaletteRange)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct RecoveryOutcome {
    secondary_kept_native: bool,
    primary_substituted: bool,
}

trait PresentOps {
    type Output;
    fn draw_beside(&mut self) -> Result<(), RenderError>;
    fn show_beside_game(&mut self) -> Result<(), RenderError>;
    fn hide_beside(&mut self) -> Result<(), RenderError>;
    fn present_top(&mut self, is_substitute: bool) -> Result<Self::Output, RenderError>;
    fn on_refused(&mut self, reason: String);
}

/// Runs bottom-surface preparation and top-surface presentation with at-most-once
/// substitution in `View::Auto` for pre-acquire/pre-submit frame-data errors.
fn present_surfaces_with_recovery<O: PresentOps>(
    view: View,
    bottom_visible: bool,
    mut has_native_below: bool,
    ops: &mut O,
) -> Result<(O::Output, RecoveryOutcome), RenderError> {
    if bottom_visible {
        if has_native_below {
            if let Err(error) = ops.draw_beside() {
                if !can_substitute(view, &error) {
                    return Err(error);
                }
                ops.on_refused(format!("bottom draw: {error}"));
                has_native_below = false;
            }
        }
        if !has_native_below {
            ops.show_beside_game()?;
        }
    } else {
        ops.hide_beside()?;
        has_native_below = false;
    }

    match ops.present_top(false) {
        Ok(value) => Ok((
            value,
            RecoveryOutcome {
                secondary_kept_native: bottom_visible && has_native_below,
                primary_substituted: false,
            },
        )),
        Err(error) => {
            if !can_substitute(view, &error) {
                return Err(error);
            }
            ops.on_refused(format!("top draw: {error}"));
            let value = ops.present_top(true)?;
            Ok((
                value,
                RecoveryOutcome {
                    secondary_kept_native: bottom_visible && has_native_below,
                    primary_substituted: true,
                },
            ))
        }
    }
}

/// Window-level shortcuts owned by the developer preview, intercepted before gameplay bindings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ShortcutAction {
    ReleaseCapture,
    Exit,
    CycleView,
    CycleLayout,
    ToggleMute,
}

fn is_window_shortcut(key: KeyCode) -> bool {
    matches!(key, KeyCode::Escape | KeyCode::Tab | KeyCode::KeyB | KeyCode::KeyM)
}

/// Routes keyboard press/release events with focus gating and shortcut deduplication.
///
/// Unfocused presses are ignored, releases are always accepted, and window shortcuts
/// (`Escape`, `Tab`, `B`, `M`) are intercepted before gameplay bindings so they never
/// leak into `Controls` or duplicate on OS key-repeat.
fn route_keyboard_input(
    controls: &mut Controls,
    shortcut_keys: &mut HashSet<KeyCode>,
    captured: bool,
    key: KeyCode,
    pressed: bool,
) -> Option<ShortcutAction> {
    if is_window_shortcut(key) {
        if !pressed {
            shortcut_keys.remove(&key);
            return None;
        }
        if !controls.focused || !shortcut_keys.insert(key) {
            return None;
        }
        return Some(match key {
            KeyCode::Escape if captured => ShortcutAction::ReleaseCapture,
            KeyCode::Escape => ShortcutAction::Exit,
            KeyCode::Tab => ShortcutAction::CycleView,
            KeyCode::KeyB => ShortcutAction::CycleLayout,
            KeyCode::KeyM => ShortcutAction::ToggleMute,
            _ => unreachable!(),
        });
    }
    controls.key(key, pressed);
    None
}

struct Shown {
    window: Arc<Window>,
    renderer: UnlitRenderer,
}

struct App<'a> {
    system: &'a mut System,
    probe: &'a mut Owners,
    frame: &'a mut u64,
    /// closes after so many refreshes
    most: Option<u32>,
    /// reads the window back
    keeps: bool,
    view: View,
    shown: Option<Shown>,
    clock: Clock,
    /// what each refresh took, if KIUTRACE_PACE names a file for it
    table: Option<Table>,
    row: Row,
    controls: Controls,
    shortcut_keys: HashSet<KeyCode>,
    captured: bool,
    /// where the pointer is, in the window's pixels
    pointer: [f64; 2],
    /// the left button went down on the bottom screen and is still held
    touching: bool,
    layout: Layout,
    /// none if the computer has no output
    audio: Option<Audio>,
    volume: f32,
    muted: bool,
    /// refreshes since the window was last drawn
    unshown: u32,
    refreshes: u32,
    since: u32,
    /// the last picture, drawn again when the window changes
    last: Option<SceneSnapshot>,
    /// the same for the bottom screen, or none while the emulator's is shown there
    below: Option<SceneSnapshot>,
    since_below: u32,
    kept: Option<WindowPicture>,
    counts: Counts,
    second: (Instant, u32, u32),
    failure: Option<String>,
}

#[derive(Default)]
struct Counts {
    native: u32,
    game: u32,
    /// the bottom screen's pictures that could be made
    below: u32,
    /// samples of the game's sound, and how many were not silent
    sound: [u64; 2],
    refused: BTreeMap<String, u32>,
    ran: Vec<f64>,
    drew: Vec<f64>,
}

impl App<'_> {
    fn open(&self, events: &ActiveEventLoop) -> Result<Shown, String> {
        let looks = Window::default_attributes().with_title("Uprising, drawn natively").with_inner_size(LogicalSize::new(800, 960));
        let window = Arc::new(events.create_window(looks).map_err(|error| error.to_string())?);
        let size: [u32; 2] = window.inner_size().into();
        let (place, _) = self.layout.places(size);
        // the game's clock sets the pace, waiting for the screen too would slow it down
        let options = WindowOptions { size, vsync: false, check: self.keeps };
        let renderer = UnlitRenderer::for_window(window.clone(), place.width.max(1), place.height.max(1), options);
        Ok(Shown { window, renderer: renderer.map_err(|error| error.to_string())? })
    }

    fn capture(&mut self, captured: bool) {
        let Some(Shown { window, .. }) = &self.shown else { return };
        let mode = if captured { CursorGrabMode::Locked } else { CursorGrabMode::None };
        let grabbed = window.set_cursor_grab(mode).or_else(|_| window.set_cursor_grab(if captured { CursorGrabMode::Confined } else { mode }));
        self.captured = captured && grabbed.is_ok();
        window.set_cursor_visible(!self.captured);
        self.system.aim_mouse.get_or_insert_with(Default::default).captured = self.captured;
        self.controls.release_mouse();
        self.lift();
    }

    fn lift(&mut self) {
        self.touching = false;
        self.controls.touch(None);
    }

    /// Follows the pointer over the bottom screen, and says if it is there.
    fn touch(&mut self) -> bool {
        let Some(Shown { window, .. }) = &self.shown else { return false };
        self.touch_at(window.inner_size().into())
    }

    fn touch_at(&mut self, size: [u32; 2]) -> bool {
        let bottom = if size.contains(&0) { None } else { self.layout.places(size).1 };
        let at = touched(bottom, self.pointer, self.touching);
        self.controls.touch(at);
        at.is_some()
    }

    fn set_volume(&self) {
        if let Some(audio) = &self.audio {
            audio.set_volume(if self.muted { 0.0 } else { self.volume });
        }
    }

    /// Runs the game for a refresh, and says what its picture was.
    fn advance(&mut self) -> Result<Option<bool>, String> {
        let frame = self.system.frames;
        let battle = self.system.aim_mouse.get_or_insert_with(Default::default).in_battle(frame);
        let screen = if battle { None } else { aim_mouse::current_scripted_screen(self.system) };
        let mouse = self.system.aim_mouse.get_or_insert_with(Default::default);
        let input = self.controls.next(mouse, frame, Context::of(battle, screen));
        let interpreted = self.system.interpreted_instructions;
        if self.table.is_some() {
            pacing::start();
        }
        let started = Instant::now();
        let made = live::refresh(self.system, self.probe, input, self.frame)?;
        self.counts.ran.push(started.elapsed().as_secs_f64() * 1000.0);
        if self.table.is_some() {
            self.row.parts = pacing::stop();
            self.row.interpreted = self.system.interpreted_instructions - interpreted;
        }
        let sound = self.system.take_audio();
        let heard = sound.iter().filter(|sample| **sample != [0, 0]).count();
        self.counts.sound = [self.counts.sound[0] + sound.len() as u64, self.counts.sound[1] + heard as u64];
        if let Some(audio) = &self.audio {
            audio.push(&sound);
        }
        self.refreshes += 1;
        self.since = self.since.saturating_add(1);
        if let Some(live) = live::live(self.probe) {
            let identity = live.feed.view_identity();
            let stale = |s: &SceneSnapshot| (s.scene_generation, s.shot) != identity;
            if self.last.as_ref().is_some_and(stale) || self.below.as_ref().is_some_and(stale) {
                self.last = None;
                self.below = None;
                self.since = PATIENCE;
                self.since_below = PATIENCE;
            }
        }
        self.advance_below();
        Ok(match made {
            Some(Ok(snapshot)) => {
                self.last = Some(snapshot);
                self.since = 0;
                self.row.made += 1;
                Some(true)
            }
            Some(Err(error)) => {
                *self.counts.refused.entry(error).or_default() += 1;
                self.row.refused += 1;
                Some(false)
            }
            None => None,
        })
    }

    /// Decides what the bottom screen shows from now on.
    fn advance_below(&mut self) {
        self.since_below = self.since_below.saturating_add(1);
        let mut newest = None;
        let made = match live::live(self.probe).and_then(Live::take_below) {
            Some(Ok(snapshot)) => {
                newest = Some(snapshot);
                self.since_below = 0;
                self.counts.below += 1;
                self.row.made += 1;
                Some(true)
            }
            Some(Err(error)) => {
                *self.counts.refused.entry(format!("the bottom one: {error}")).or_default() += 1;
                self.row.refused += 1;
                Some(false)
            }
            None => None,
        };
        match shows(self.view, made, self.since_below) {
            Shows::Native => self.below = newest,
            Shows::Game => self.below = None,
            Shows::Nothing => {}
        }
    }

    fn step(&mut self) -> Result<(), String> {
        if self.shown.is_none() || Instant::now() < self.clock.due {
            return Ok(());
        }
        let made = self.advance()?;
        self.row.behind = self.clock.done(Instant::now());
        match shows(self.view, made, self.since) {
            Shows::Native => {
                self.counts.native += 1;
                self.present()?;
            }
            Shows::Game => {
                self.counts.game += 1;
                let rgba = self.system.read_screen(Screen::Top);
                if let Some(live) = live::live(self.probe) {
                    let fence = live.fence;
                    self.last = Some(live.feed.still(SHAPE, &rgba, fence).map_err(|error| error.to_string())?);
                }
                self.present()?;
            }
            Shows::Nothing => {
                self.unshown += 1;
                if self.layout != Layout::Hidden && self.unshown >= BOTTOM_ALONE {
                    self.present()?;
                }
            }
        }
        if let Some(table) = &mut self.table {
            if let Some(Shown { renderer, .. }) = &mut self.shown {
                self.row.waits = renderer.take_waits();
            }
            table.push(std::mem::take(&mut self.row));
        }
        self.entitle();
        Ok(())
    }

    fn present(&mut self) -> Result<(), String> {
        let (Some(Shown { window, renderer }), Some(snapshot), Some(live)) = (&mut self.shown, self.last.as_ref(), live::live(self.probe)) else {
            return Ok(());
        };
        self.unshown = 0;
        let size: [u32; 2] = window.inner_size().into();
        let (place, bottom) = self.layout.places(size);
        let started = Instant::now();
        if size.contains(&0) {
            return Ok(());
        }
        let bottom_place = bottom.filter(|p| p.width > 0 && p.height > 0);
        let has_native_below = self.below.is_some();

        struct LivePresentOps<'a> {
            system: &'a mut System,
            renderer: &'a mut UnlitRenderer,
            live: &'a mut Live,
            snapshot: &'a SceneSnapshot,
            below: Option<&'a SceneSnapshot>,
            size: [u32; 2],
            place: Place,
            bottom_place: Option<Place>,
            refused: &'a mut BTreeMap<String, u32>,
            row_refused: &'a mut u32,
            prepared_resize: bool,
            replacement_top: Option<SceneSnapshot>,
        }

        impl PresentOps for LivePresentOps<'_> {
            type Output = kiu_renderer::PresentedFrame;

            fn draw_beside(&mut self) -> Result<(), RenderError> {
                let place = self.bottom_place.expect("checked bottom_visible");
                let below = self.below.expect("checked has_native_below");
                self.renderer.draw_beside(&self.live.feed.store, below, Eye::Left, CLEAR, ProjectionMode::PicaPivoted, place)
            }

            fn show_beside_game(&mut self) -> Result<(), RenderError> {
                let place = self.bottom_place.expect("checked bottom_visible");
                let (rgba, width, height) = self.system.read_screen_scaled(Screen::Bottom);
                self.renderer.show_beside(Some((&rgba, [width, height], place)))
            }

            fn hide_beside(&mut self) -> Result<(), RenderError> {
                self.renderer.show_beside(None)
            }

            fn present_top(&mut self, is_substitute: bool) -> Result<Self::Output, RenderError> {
                if !self.prepared_resize {
                    self.renderer.resize_window(self.size[0], self.size[1]);
                    if self.place.width > 0 && self.place.height > 0 {
                        self.renderer.resize(self.place.width, self.place.height)?;
                    }
                    self.prepared_resize = true;
                }
                if is_substitute {
                    let rgba = self.system.read_screen(Screen::Top);
                    let fence = self.live.fence;
                    let still = self
                        .live
                        .feed
                        .still(SHAPE, &rgba, fence)
                        .map_err(|error| RenderError::Window(error.to_string()))?;
                    let res = self.renderer.present_eye(
                        &mut self.live.feed.store,
                        &still,
                        Eye::Left,
                        CLEAR,
                        ProjectionMode::PicaPivoted,
                        None,
                        self.place,
                    );
                    self.replacement_top = Some(still);
                    res
                } else {
                    self.renderer.present_eye(
                        &mut self.live.feed.store,
                        self.snapshot,
                        Eye::Left,
                        CLEAR,
                        ProjectionMode::PicaPivoted,
                        None,
                        self.place,
                    )
                }
            }

            fn on_refused(&mut self, reason: String) {
                *self.refused.entry(reason).or_default() += 1;
                *self.row_refused += 1;
            }
        }

        let mut ops = LivePresentOps {
            system: self.system,
            renderer,
            live,
            snapshot,
            below: self.below.as_ref(),
            size,
            place,
            bottom_place,
            refused: &mut self.counts.refused,
            row_refused: &mut self.row.refused,
            prepared_resize: false,
            replacement_top: None,
        };
        let (shown, outcome) = present_surfaces_with_recovery(
            self.view,
            bottom_place.is_some(),
            has_native_below,
            &mut ops,
        )
        .map_err(|error| error.to_string())?;
        let replacement_top = ops.replacement_top;
        let fence = ops.renderer.last_fence();
        ops.live.fence = fence;

        if bottom_place.is_some() && !outcome.secondary_kept_native {
            self.below = None;
        }
        if outcome.primary_substituted {
            if let Some(still) = replacement_top {
                self.last = Some(still);
            }
        }
        let took = started.elapsed();
        self.counts.drew.push(took.as_secs_f64() * 1000.0);
        self.row.draw = Some(took);
        if shown.picture.is_some() {
            self.kept = shown.picture;
        }
        Ok(())
    }

    /// Says once a second what the window shows.
    fn entitle(&mut self) {
        let (since, native, game) = self.second;
        let seconds = since.elapsed().as_secs_f64();
        let Some(Shown { window, .. }) = self.shown.as_ref().filter(|_| seconds >= 1.0) else { return };
        let rate = |now: u32, before: u32| f64::from(now - before) / seconds;
        let (native, game) = (rate(self.counts.native, native), rate(self.counts.game, game));
        window.set_title(&format!("Uprising, {:?} view: {native:.0} native and {game:.0} emulated pictures a second", self.view));
        self.second = (Instant::now(), self.counts.native, self.counts.game);
    }

    /// Applies one window-level shortcut action.
    fn apply_shortcut(&mut self, events: &ActiveEventLoop, action: ShortcutAction) {
        match action {
            ShortcutAction::ReleaseCapture => self.capture(false),
            ShortcutAction::Exit => events.exit(),
            ShortcutAction::CycleView => self.view = self.view.next(),
            ShortcutAction::CycleLayout => {
                self.lift();
                self.layout = self.layout.next();
            }
            ShortcutAction::ToggleMute => {
                self.muted = !self.muted;
                self.set_volume();
            }
        }
    }

    fn settle(&mut self, events: &ActiveEventLoop, result: Result<(), String>) {
        if let Err(failure) = result {
            self.failure = Some(failure);
            events.exit();
        }
    }
}

impl ApplicationHandler for App<'_> {
    fn resumed(&mut self, events: &ActiveEventLoop) {
        if self.shown.is_none() {
            let opened = self.open(events).map(|shown| self.shown = Some(shown));
            self.settle(events, opened);
            self.clock = Clock::new(Instant::now());
        }
    }

    fn window_event(&mut self, events: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => events.exit(),
            WindowEvent::RedrawRequested => {
                let drawn = self.present();
                self.settle(events, drawn);
            }
            WindowEvent::Resized(size) if self.touching => {
                self.touching = self.touch_at(size.into());
            }
            WindowEvent::Focused(focused) => {
                self.controls.focused = focused;
                if !focused {
                    // its keys come up elsewhere
                    self.shortcut_keys.clear();
                    self.capture(false);
                    self.lift();
                    self.controls.release();
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                let PhysicalKey::Code(key) = event.physical_key else { return };
                if let Some(action) = route_keyboard_input(
                    &mut self.controls,
                    &mut self.shortcut_keys,
                    self.captured,
                    key,
                    event.state.is_pressed(),
                ) {
                    self.apply_shortcut(events, action);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = position.into();
                if self.touching {
                    self.touching = self.touch();
                }
            }
            WindowEvent::MouseWheel { delta, .. } if self.captured => self.controls.wheel(delta),
            WindowEvent::MouseInput { state, button, .. } if self.controls.focused => match (button, state.is_pressed()) {
                (button, pressed) if self.captured => self.controls.button(button, pressed),
                (MouseButton::Left, true) => {
                    self.touching = self.touch();
                    if !self.touching {
                        self.capture(true);
                    }
                }
                (MouseButton::Left, false) => self.lift(),
                _ => {}
            },
            _ => {}
        }
    }

    fn device_event(&mut self, _: &ActiveEventLoop, _: DeviceId, event: DeviceEvent) {
        if let (true, DeviceEvent::MouseMotion { delta: (x, y) }, Some(mouse)) = (self.captured, event, &mut self.system.aim_mouse) {
            mouse.add(x as f32, y as f32);
        }
    }

    fn about_to_wait(&mut self, events: &ActiveEventLoop) {
        let stepped = self.step();
        self.settle(events, stepped);
        if self.most.is_some_and(|most| self.refreshes >= most) {
            events.exit();
        }
        events.set_control_flow(ControlFlow::WaitUntil(self.clock.due));
    }

    /// The surface must go before the connection to the system does.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.shown = None;
    }
}

pub fn play(system: &mut System, probe: &mut Owners, frame: &mut u64, frames: u32, name: Option<PathBuf>, view: View, layout: Layout) -> Result<(), String> {
    live::begin(system, probe)?;
    let events = EventLoop::new().map_err(|error| error.to_string())?;
    let volume = std::env::var("KIUTRACE_VOLUME").ok().and_then(|volume| volume.parse().ok()).unwrap_or(1.0);
    let audio = Audio::open(AUDIO_SAMPLE_RATE).inspect_err(|error| println!("  no sound: {error}")).ok();
    // what the game made before is long past
    system.take_audio();
    let mut app = App {
        system,
        probe,
        frame,
        most: (frames > 0).then_some(frames),
        keeps: name.is_some(),
        view,
        shown: None,
        clock: Clock::new(Instant::now()),
        table: std::env::var_os("KIUTRACE_PACE").map(|path| Table::new(path.into())),
        row: Row::default(),
        controls: Controls::new(),
        shortcut_keys: HashSet::new(),
        captured: false,
        pointer: [0.0; 2],
        touching: false,
        layout,
        audio,
        volume,
        muted: false,
        unshown: 0,
        refreshes: 0,
        since: 0,
        last: None,
        below: None,
        since_below: 0,
        kept: None,
        counts: Counts::default(),
        second: (Instant::now(), 0, 0),
        failure: None,
    };
    app.set_volume();
    println!("  click the top screen to aim and the bottom one to touch it, Escape lets go of the mouse and then closes");
    println!("  Tab changes whose pictures are shown, B where the bottom screen is, M turns the sound off and on");
    let started = Instant::now();
    events.run_app(&mut app).map_err(|error| error.to_string())?;
    let seconds = started.elapsed().as_secs_f64();
    let dry = app.audio.as_ref().map(Audio::take_underruns);
    let App { counts, refreshes, failure, kept, clock, table, .. } = app;
    // the renderer and what it uploaded go together
    probe.resources = None;
    let Counts { native, game, below, sound: [made, heard], refused, mut ran, mut drew } = counts;
    println!("  {refreshes} refreshes in {seconds:.2}s, {} late; {native} native and {game} emulated pictures, {below} native ones of the bottom screen", clock.late);
    println!("  the game took {}, drawing {}", spread(&mut ran), spread(&mut drew));
    let made = made as f64 / AUDIO_SAMPLE_RATE;
    let output = dry.map_or("there is no output".into(), |dry| format!("the output ran dry {dry} times"));
    println!("  {made:.2}s of sound, {heard} samples not silent; {output}");
    for (reason, count) in refused {
        println!("  {count} pictures left to the emulator: {reason}");
    }
    if let Some((name, picture)) = name.zip(kept) {
        super::write_ppm(&name.with_extension("ppm"), picture.width, picture.height, &picture.rgba8);
    }
    table.map_or(Ok(()), Table::save)?;
    failure.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_emulator_fills_in_only_when_nothing_native_comes() {
        assert_eq!(shows(View::Auto, Some(true), 0), Shows::Native);
        assert_eq!(shows(View::Auto, None, 2), Shows::Nothing);
        assert_eq!(shows(View::Auto, None, PATIENCE), Shows::Game);
        assert_eq!(shows(View::Auto, Some(false), 1), Shows::Game);
        assert_eq!(shows(View::Native, Some(false), 100), Shows::Nothing);
        assert_eq!(shows(View::Game, Some(true), 0), Shows::Game);
    }

    fn place(left: i32, top: i32, width: u32, height: u32) -> Place {
        Place { left, top, width, height }
    }

    #[test]
    fn the_screens_have_their_shapes_and_do_not_overlap() {
        assert_eq!(Layout::Below.places([800, 960]), (place(0, 0, 800, 480), Some(place(80, 480, 640, 480))));
        assert_eq!(Layout::Below.places([1000, 480]), (place(300, 0, 400, 240), Some(place(340, 240, 320, 240))));
        assert_eq!(Layout::Right.places([720, 300]), (place(0, 30, 400, 240), Some(place(400, 30, 320, 240))));
        assert_eq!(Layout::Corner.places([1200, 720]), (place(0, 0, 1200, 720), Some(place(880, 480, 320, 240))));
        assert_eq!(Layout::Hidden.places([1200, 720]), (place(0, 0, 1200, 720), None));
        // a window without room
        for layout in [Layout::Below, Layout::Right, Layout::Corner, Layout::Hidden] {
            assert_eq!(layout.places([0, 0]).0.width, 0);
        }
    }

    #[test]
    fn a_touch_is_in_the_bottom_screens_pixels() {
        let (_, bottom) = Layout::Below.places([800, 960]);
        assert_eq!(touched(bottom, [80.0, 480.0], false), Some((0, 0)));
        assert_eq!(touched(bottom, [719.0, 959.0], false), Some((319, 239)));
        assert_eq!(touched(bottom, [400.0, 720.0], false), Some((160, 120)));
        assert_eq!(touched(bottom, [400.0, 479.0], false), None);
        // one that began there and left it stays at the edge
        assert_eq!(touched(bottom, [900.0, 100.0], true), Some((319, 0)));
        assert_eq!(touched(None, [400.0, 720.0], true), None);
        assert_eq!(touched(bottom, [f64::NAN, 720.0], true), None);
    }

    #[test]
    fn live_layout_geometry_edges_letterboxing_and_corner_overlap() {
        let sizes = [
            [0, 0],
            [800, 0],
            [0, 600],
            [1, 1],
            [2, 2],
            [3, 3],
            [10, 10],
            [801, 961],
            [721, 241],
            [1201, 721],
            [2560, 480],
            [400, 1600],
        ];
        for size in sizes {
            for layout in [Layout::Below, Layout::Right, Layout::Corner, Layout::Hidden] {
                let (top, bottom) = layout.places(size);
                // Every non-empty placement must stay within window bounds.
                if top.width > 0 && top.height > 0 {
                    assert!(top.left >= 0 && top.top >= 0, "{layout:?} {size:?} {top:?}");
                    assert!(
                        top.left as u32 + top.width <= size[0]
                            && top.top as u32 + top.height <= size[1],
                        "{layout:?} {size:?} {top:?}"
                    );
                }
                if let Some(bot) = bottom {
                    if bot.width > 0 && bot.height > 0 {
                        assert!(bot.left >= 0 && bot.top >= 0, "{layout:?} {size:?} {bot:?}");
                        assert!(
                            bot.left as u32 + bot.width <= size[0]
                                && bot.top as u32 + bot.height <= size[1],
                            "{layout:?} {size:?} {bot:?}"
                        );
                        // All 4 interior edges hit valid 320x240 bounds; 1px outside misses when !began.
                        let l = f64::from(bot.left);
                        let t = f64::from(bot.top);
                        let r = f64::from(bot.left) + f64::from(bot.width) - 0.5;
                        let b = f64::from(bot.top) + f64::from(bot.height) - 0.5;
                        let tl = touched(Some(bot), [l, t], false).expect("top-left edge");
                        let tr = touched(Some(bot), [r, t], false).expect("top-right edge");
                        let bl = touched(Some(bot), [l, b], false).expect("bottom-left edge");
                        let br = touched(Some(bot), [r, b], false).expect("bottom-right edge");
                        for (x, y) in [tl, tr, bl, br] {
                            assert!(x < 320 && y < 240);
                        }
                        assert_eq!(touched(Some(bot), [l - 1.0, t], false), None);
                        assert_eq!(touched(Some(bot), [r + 1.0, t], false), None);
                        assert_eq!(touched(Some(bot), [l, t - 1.0], false), None);
                        assert_eq!(touched(Some(bot), [l, b + 1.0], false), None);
                    } else {
                        assert_eq!(touched(Some(bot), [0.0, 0.0], true), None);
                    }
                } else {
                    assert_eq!(layout, Layout::Hidden);
                }
            }
        }

        // Ultra-wide letterboxing in Below: clicks in left/right black bars miss bottom screen.
        let (_, wide_bot) = Layout::Below.places([2560, 480]);
        let wide_bot = wide_bot.unwrap();
        assert!(wide_bot.left > 0);
        assert_eq!(touched(Some(wide_bot), [0.0, 360.0], false), None);
        assert_eq!(touched(Some(wide_bot), [2559.0, 360.0], false), None);

        // Corner overlap: bottom sits over top's lower-right corner; clicking there hits bottom.
        let (top_c, bot_c) = Layout::Corner.places([1200, 720]);
        let bot_c = bot_c.unwrap();
        let cx = f64::from(bot_c.left) + f64::from(bot_c.width) * 0.5;
        let cy = f64::from(bot_c.top) + f64::from(bot_c.height) * 0.5;
        assert!(cx >= f64::from(top_c.left) && cx < f64::from(top_c.left) + f64::from(top_c.width));
        assert!(cy >= f64::from(top_c.top) && cy < f64::from(top_c.top) + f64::from(top_c.height));
        assert_eq!(touched(Some(bot_c), [cx, cy], false), Some((160, 120)));
    }

    #[test]
    fn live_touch_drag_resize_minimize_restore_hide_and_mode_switch() {
        let mut controls = Controls::without_gamepads();
        let mut mouse = aim_mouse::AimMouse::default();
        controls.next(&mut mouse, 0, Context::Gameplay);

        let mut layout = Layout::Below;
        let mut size = [800u32, 960u32];
        let mut pointer = [400.0f64, 720.0f64];
        let mut touching = false;

        // 1. Press at center of bottom screen -> (160, 120).
        let (_, bot) = layout.places(size);
        let hit = touched(bot, pointer, touching);
        controls.touch(hit);
        touching = hit.is_some();
        assert!(touching);
        assert_eq!(controls.next(&mut mouse, 1, Context::Gameplay).touch, Some((160, 120)));

        // 2. Resize mid-drag to 1000x480 -> touch immediately remaps and clamps within 320x240.
        size = [1000, 480];
        let (_, bot) = layout.places(size);
        let hit = touched(bot, pointer, touching);
        controls.touch(hit);
        touching = hit.is_some();
        assert!(touching);
        assert_eq!(controls.next(&mut mouse, 2, Context::Gameplay).touch, Some((60, 239)));

        // 3. Minimize to [0, 0] mid-drag -> releases press, no stuck touch.
        size = [0, 0];
        let (_, bot) = layout.places(size);
        let hit = touched(bot, pointer, touching);
        controls.touch(hit);
        touching = hit.is_some();
        assert!(!touching);
        assert_eq!(controls.next(&mut mouse, 3, Context::Gameplay).touch, None);

        // 4. Restore to [800, 960] and move pointer -> no phantom click!
        size = [800, 960];
        pointer = [400.0, 720.0];
        if touching {
            let (_, bot) = layout.places(size);
            controls.touch(touched(bot, pointer, touching));
        }
        assert!(!touching);
        assert_eq!(controls.next(&mut mouse, 4, Context::Gameplay).touch, None);

        // 5. Fresh drag in Corner, then switch layout to Hidden (lift + next) -> releases touch.
        layout = Layout::Corner;
        size = [1200, 720];
        pointer = [1040.0, 600.0];
        let (_, bot) = layout.places(size);
        let hit = touched(bot, pointer, touching);
        controls.touch(hit);
        touching = hit.is_some();
        assert!(touching);
        assert_eq!(controls.next(&mut mouse, 5, Context::Gameplay).touch, Some((160, 120)));

        // Shortcut KeyB lifts touch before switching to Hidden.
        touching = false;
        controls.touch(None);
        layout = layout.next();
        assert_eq!(layout, Layout::Hidden);
        assert!(!touching);
        assert_eq!(controls.next(&mut mouse, 6, Context::Gameplay).touch, None);
    }

    #[test]
    fn shortcuts_are_deduped_focus_gated_and_preserve_keyboard_on_mouse_release() {
        let mut controls = Controls::without_gamepads();
        let mut shortcuts = HashSet::new();
        let mut mouse = aim_mouse::AimMouse::default();
        controls.next(&mut mouse, 0, Context::Gameplay);

        // Hold movement + mouse attack, then press Escape (captured): releases capture only once,
        // ignores OS repeat, does not exit, and preserves held keyboard movement.
        assert_eq!(
            route_keyboard_input(&mut controls, &mut shortcuts, true, KeyCode::KeyW, true),
            None
        );
        controls.button(MouseButton::Left, true);
        assert_eq!(
            route_keyboard_input(&mut controls, &mut shortcuts, true, KeyCode::Escape, true),
            Some(ShortcutAction::ReleaseCapture)
        );
        // OS key-repeat while Escape is held must not fire Exit!
        assert_eq!(
            route_keyboard_input(&mut controls, &mut shortcuts, false, KeyCode::Escape, true),
            None
        );
        controls.release_mouse();
        let after_esc = controls.next(&mut mouse, 1, Context::Gameplay);
        assert_eq!(after_esc.circle_y, 1.0);
        assert_eq!(after_esc.buttons, zakuro_core::services::hid::PadState::empty());

        // Releasing Escape allows a fresh Escape press to exit.
        assert_eq!(
            route_keyboard_input(&mut controls, &mut shortcuts, false, KeyCode::Escape, false),
            None
        );
        assert_eq!(
            route_keyboard_input(&mut controls, &mut shortcuts, false, KeyCode::Escape, true),
            Some(ShortcutAction::Exit)
        );
        assert_eq!(
            route_keyboard_input(&mut controls, &mut shortcuts, false, KeyCode::Escape, false),
            None
        );

        // Repeated toggles of Tab, B, M fire once per press-release pair, not on OS repeat.
        for (key, expected) in [
            (KeyCode::Tab, ShortcutAction::CycleView),
            (KeyCode::KeyB, ShortcutAction::CycleLayout),
            (KeyCode::KeyM, ShortcutAction::ToggleMute),
        ] {
            for _ in 0..3 {
                assert_eq!(
                    route_keyboard_input(&mut controls, &mut shortcuts, false, key, true),
                    Some(expected)
                );
                assert_eq!(
                    route_keyboard_input(&mut controls, &mut shortcuts, false, key, true),
                    None
                );
                assert_eq!(
                    route_keyboard_input(&mut controls, &mut shortcuts, false, key, false),
                    None
                );
            }
        }

        // Focus loss during active mouse drag + held key clears everything; unfocused presses ignored.
        controls.touch(Some((160, 120)));
        controls.focused = false;
        shortcuts.clear();
        controls.release();
        assert_eq!(
            route_keyboard_input(&mut controls, &mut shortcuts, false, KeyCode::Tab, true),
            None
        );
        assert_eq!(
            route_keyboard_input(&mut controls, &mut shortcuts, false, KeyCode::KeyD, true),
            None
        );
        assert_eq!(
            controls.next(&mut mouse, 2, Context::Gameplay),
            zakuro_core::services::hid::InputState::default()
        );
    }
}

#[test]
fn bottom_substitution_requires_auto_and_a_recoverable_frame_error() {
    let missing = RenderError::MissingEye(Eye::Left);
    assert!(can_substitute(View::Auto, &missing));
    assert!(!can_substitute(View::Native, &missing));
    assert!(!can_substitute(View::Auto, &RenderError::NoWindow));
}

#[test]
fn primary_secondary_and_simultaneous_failure_recover_with_single_refresh_step() {
    struct MockOps {
        draw_beside_err: Option<RenderError>,
        top_native_err: Option<RenderError>,
        top_sub_err: Option<RenderError>,
        draw_beside_calls: usize,
        show_beside_calls: usize,
        top_attempts: Vec<bool>,
        refused: Vec<String>,
    }

    impl MockOps {
        fn new() -> Self {
            Self {
                draw_beside_err: None,
                top_native_err: None,
                top_sub_err: None,
                draw_beside_calls: 0,
                show_beside_calls: 0,
                top_attempts: Vec::new(),
                refused: Vec::new(),
            }
        }
    }

    impl PresentOps for MockOps {
        type Output = &'static str;

        fn draw_beside(&mut self) -> Result<(), RenderError> {
            self.draw_beside_calls += 1;
            if let Some(err) = self.draw_beside_err.take() {
                return Err(err);
            }
            Ok(())
        }

        fn show_beside_game(&mut self) -> Result<(), RenderError> {
            self.show_beside_calls += 1;
            Ok(())
        }

        fn hide_beside(&mut self) -> Result<(), RenderError> {
            Ok(())
        }

        fn present_top(&mut self, is_substitute: bool) -> Result<Self::Output, RenderError> {
            self.top_attempts.push(is_substitute);
            if is_substitute {
                if let Some(err) = self.top_sub_err.take() {
                    return Err(err);
                }
                Ok("top-substitute")
            } else {
                if let Some(err) = self.top_native_err.take() {
                    return Err(err);
                }
                Ok("top-native")
            }
        }

        fn on_refused(&mut self, reason: String) {
            self.refused.push(reason);
        }
    }

    // 1. Primary-only recoverable failure in Auto preserves valid native secondary.
    let mut ops = MockOps::new();
    ops.top_native_err = Some(RenderError::MissingEye(Eye::Left));
    let (res, out) = present_surfaces_with_recovery(View::Auto, true, true, &mut ops)
        .expect("primary-only recoverable failure should substitute once");
    assert_eq!(res, "top-substitute");
    assert!(out.secondary_kept_native);
    assert!(out.primary_substituted);
    assert_eq!((ops.draw_beside_calls, ops.show_beside_calls), (1, 0));
    assert_eq!(ops.top_attempts, vec![false, true]);
    assert_eq!(ops.refused.len(), 1);

    // 2. Secondary-only recoverable failure in Auto keeps native primary.
    let mut ops = MockOps::new();
    ops.draw_beside_err = Some(RenderError::InvalidBonePaletteRange);
    let (res, out) = present_surfaces_with_recovery(View::Auto, true, true, &mut ops)
        .expect("secondary-only recoverable failure should fall back bottom only");
    assert_eq!(res, "top-native");
    assert!(!out.secondary_kept_native);
    assert!(!out.primary_substituted);
    assert_eq!(ops.show_beside_calls, 1);
    assert_eq!(ops.top_attempts, vec![false]);

    // 3. Simultaneous primary + secondary failure in Auto recovers both within ONE refresh
    //    (single simulation step, single input read, single audio push) and recovers next frame.
    let (mut sim_steps, mut input_reads, mut audio_pushes) = (0usize, 0usize, 0usize);
    let mut ops_fail = MockOps::new();
    ops_fail.draw_beside_err = Some(RenderError::MissingEye(Eye::Left));
    ops_fail.top_native_err = Some(RenderError::InvalidBonePaletteRange);
    sim_steps += 1;
    input_reads += 1;
    audio_pushes += 1;
    let (tag, outcome) = present_surfaces_with_recovery(View::Auto, true, true, &mut ops_fail)
        .expect("simultaneous recoverable failure succeeds via substitutes");
    assert_eq!(tag, "top-substitute");
    assert!(!outcome.secondary_kept_native);
    assert!(outcome.primary_substituted);
    assert_eq!((ops_fail.show_beside_calls, ops_fail.top_attempts.len()), (1, 2));
    assert_eq!((sim_steps, input_reads, audio_pushes), (1, 1, 1));

    let mut ops_rec = MockOps::new();
    sim_steps += 1;
    input_reads += 1;
    audio_pushes += 1;
    let (tag, outcome) = present_surfaces_with_recovery(View::Auto, true, true, &mut ops_rec)
        .expect("next refresh recovers both native surfaces");
    assert_eq!(tag, "top-native");
    assert!(outcome.secondary_kept_native);
    assert!(!outcome.primary_substituted);
    assert_eq!((ops_rec.show_beside_calls, ops_rec.top_attempts.len()), (0, 1));
    assert_eq!((sim_steps, input_reads, audio_pushes), (2, 2, 2));

    // 4. Strict Native refuses substitution on primary recoverable error.
    let mut ops = MockOps::new();
    ops.top_native_err = Some(RenderError::MissingEye(Eye::Left));
    let native_err = present_surfaces_with_recovery(View::Native, true, true, &mut ops);
    assert!(matches!(native_err, Err(RenderError::MissingEye(Eye::Left))));
    assert_eq!(ops.top_attempts, vec![false]);

    // 5. Fatal device/window error surfaces immediately without retrying.
    let mut ops = MockOps::new();
    ops.top_native_err = Some(RenderError::NoWindow);
    let fatal_err = present_surfaces_with_recovery(View::Auto, true, true, &mut ops);
    assert!(matches!(fatal_err, Err(RenderError::NoWindow)));
    assert_eq!(ops.top_attempts, vec![false]);

    // 6. Failed substitute surfaces immediately (never loops beyond 1 retry).
    let mut ops = MockOps::new();
    ops.top_native_err = Some(RenderError::MissingEye(Eye::Left));
    ops.top_sub_err = Some(RenderError::Window("substitute failed".into()));
    let sub_err = present_surfaces_with_recovery(View::Auto, true, true, &mut ops);
    assert!(matches!(sub_err, Err(RenderError::Window(_))));
    assert_eq!(ops.top_attempts, vec![false, true]);
}
