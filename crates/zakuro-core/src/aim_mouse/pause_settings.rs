//! The Solo Pause → More Controls pages. Native rows retain their save and
//! input handlers. Drawing and touch share the active page and viewport.

use super::region::game;
use super::{
    AimMouse, LIST_CENTER_Y, OPTIONS_PAGE, OPTIONS_PAGE_NEXT, PAUSE_CURSOR, PAUSE_STATE, ROW_LEFT,
    ROW_SCALE, ROW_STEP, ROW_WIDTH, System, flushed_quads, get, read_word, set,
};

const OPTIONS: u32 = 0;
const NATIVE_OPTIONS_ROWS: u32 = 4;
const OPTIONS_ROWS: u32 = 2;
const HIDDEN_OPTIONS_ROWS: u32 = NATIVE_OPTIONS_ROWS - OPTIONS_ROWS;
const MORE_CONTROLS: u32 = 1;
// The native slide orders its three list slots by number. Keep the live
// settings in slot 1 and use the adjacent slot for the departing list.
const BACK_SOURCE: u32 = 2;
const CAMERA: u32 = super::CAMERA_PAGE;
const VOLUME: u32 = super::VOLUME_PAGE;
const ROW_COUNT: u32 = 0x680;
const HELP_SELECTION: u32 = 0x6E4;
const VISIBLE: usize = 7;
/// Sprites a frame needs without the icons, of one page and of two that
/// slide, with some to spare: 205 and 272 were counted, of 400.
const PAGE_SPRITES: u32 = 240;
const SLIDE_SPRITES: u32 = 280;

/// What a List's page does while another takes its place.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Slide {
    #[default]
    None,
    In,
    Out,
}

pub(super) const ICON_FLUSH: u32 = 0x00A04B34;
pub(super) const BAND_FLUSH: u32 = 0x00A01B40;
pub(super) const SCROLLBAR_LEFT: f32 = 282.0;
pub(super) const SCROLLBAR: [f32; 4] = [SCROLLBAR_LEFT, 21.0, 12.0, ROW_STEP * VISIBLE as f32];
const LIST_BACKGROUND: u32 = 0x00A01EF4;
const LIST_DRAW: u32 = 0x00A03078;
const ROW_DRAW: u32 = 0x00A031A0;
const ROW_DRAWN: u32 = 0x00A031A4;
const LIST_TOUCH: u32 = 0x00A0621C;
const LIST_MISS: u32 = 0x00A06378;
const ROW_TOUCHED: u32 = 0x00A06384;
const ROW_MAP: u32 = 0x00B52608;
const OPTIONS_ACTIVATE: u32 = 0x00A022C8;
const CHANGE_PAGE: u32 = 0x00A02B64;
const ROW_ACTIVATE: u32 = 0x00A02364;
const ACTIVATE_ALLOWED: u32 = 0x00A0236C;
const ROW_APPLY: u32 = 0x00A03DEC;
const ROW_HELP: u32 = 0x00A05798;
const FONT: u32 = 0x005138EC;
const FONT_TEXT: u32 = 0x00513940;
const FONT_LENGTH: u32 = 0x00513988;
const FONT_QUEUE: u32 = 0x00513A78;

const HELP_SLOT: u32 = 76;
/// the native atlas: 81 slots, each a message at `+0x24` and its box at
/// `ATLAS`, in a 512 by 128 texture
const SLOTS: u32 = 81;
const ATLAS_SIZE: (f32, f32) = (512.0, 128.0);
/// the box the help line may fill, two lines of the widest help
const HELP_BAND: [f32; 4] = [0.0, 0.0, 366.0, 32.0];
/// the native boxes More Controls fills only once it opens, after Options
/// has packed its titles (USA Solo Pause): kept free from the start, so a
/// title never has to move off them, which blanks it for a frame
const LATE_NATIVE: [[f32; 4]; 10] = [
    [1.0, 89.0, 75.0, 15.0], [77.0, 89.0, 78.6, 15.0], [157.0, 89.0, 63.6, 15.0], [222.0, 89.0, 48.6, 15.0],
    [272.0, 89.0, 54.6, 15.0], [328.0, 89.0, 53.4, 15.0], [382.0, 89.0, 17.1, 14.75], [400.0, 89.0, 18.9, 14.75],
    [420.0, 89.0, 36.6, 14.75], [1.0, 109.0, 36.6, 14.75],
];
/// an added title's box in the atlas
const TITLE_HEIGHT: f32 = 17.0;
/// the bottom-screen x a Row's left arrow takes a click from, scaled
/// proportionally around x = 160 from the native 27 + 149..27 + 167 range.
const LEFT_ARROW: std::ops::Range<i32> = 174..189;
/// the widest box a title gets: a longer one the font narrows to it, so it
/// ends before the arrow left of the Row's value
const TITLE_WIDEST: f32 = 110.0;
const LABEL_SLOT: u32 = 9;
/// the slot the native renderer draws a Row's first value from when the Row
/// has one choice or three: `14 + value`, against `12 + value` for On and Off
const VALUE_SLOT: u32 = 14;
/// a value's box in the atlas, the same whatever its text, so a value can
/// change without moving another. The font narrows a longer text to it, and
/// it fits the native value plate, 67 pixels wide. 49 px packs ten values
/// across the 512 px strip between the help and label bands.
const VALUE_WIDTH: f32 = 49.0;
const VALUE_HEIGHT: f32 = 15.0;
/// the most of a value drawn, in characters
const VALUE_LENGTH: usize = 16;
const ATLAS: u32 = 0x168;

pub(super) const PLACES: [u32; 14] = [
    LIST_BACKGROUND,
    LIST_DRAW,
    ROW_DRAW,
    ROW_DRAWN,
    LIST_TOUCH,
    ROW_MAP,
    OPTIONS_ACTIVATE,
    CHANGE_PAGE,
    ROW_ACTIVATE,
    ROW_APPLY,
    ROW_HELP,
    FONT_TEXT,
    FONT_LENGTH,
    FONT_QUEUE,
];

pub(super) const TARGETS: [u32; 3] = [LIST_MISS, ROW_TOUCHED, ACTIVATE_ALLOWED];

use super::native_menu::{self, List};

mod icons;

use icons::Icon;

#[derive(Clone, Copy)]
struct Row {
    title: &'static str,
    action: Action,
    icon: Option<Icon>,
    hint: &'static str,
}
type Action = native_menu::Action<Page, Command>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Mods,
    PcSettings,
}

impl Command {
    fn run(self, mouse: &mut AimMouse) {
        mouse.pause_settings.command = Some(self);
    }
}

/// which way a Row of `SETTING_ROWS` is to change its value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowStep {
    /// Left: the value before, if any
    Back,
    /// Right: the value after, if any
    Forward,
    /// A or a click: the value after, and the first one after the last
    Around,
}

const HUD_ROWS: &[Row] = &[
    row("HUD Scale", Action::Step("hud_scale"), Icon::Hud, "Resize the battle HUD and reticle.\n100% is the original size."),
    row("Markers", Action::Step("target_markers"), Icon::Marker, "Set item and enemy markers to normal\nsize, half size or hidden."),
    row("Portrait Scale", Action::Step("portrait_scale"), Icon::Portrait, "Resize the portraits shown during\ndialogue. 0% hides them."),
    row("Health", Action::Toggle("health"), Icon::Health, "Show Pit's health in battle."),
    row("Powers", Action::Toggle("powers"), Icon::Powers, "Show the list of equipped Powers in\nbattle."),
    row("Special Orb", Action::Toggle("specialorb"), Icon::Orb, "Show the orb that charges for a\nSpecial Attack."),
    row("Portraits", Action::Toggle("portraits"), Icon::Portrait, "Show characters' portraits when they\nspeak."),
    row("Score", Action::Toggle("score"), Icon::Chart, "Show the current score in battle."),
    row("Hearts", Action::Toggle("hearts"), Icon::Heart, "Show the heart total and intensity\nbeside the chapter title."),
    row("View Prompt", Action::Toggle("view"), Icon::Camera, "Show the Change View prompt in battle."),
    row("Autosave Icon", Action::Toggle("autosave"), Icon::Save, "Show the autosave icon while the game\nis saving."),
    row("Wi-Fi Icon", Action::Toggle("wifi"), Icon::Wifi, "Show the connection indicator in\nlobbies and Together."),
    row("Battery", Action::Toggle("battery"), Icon::Battery, "Show the console battery indicator."),
];

const MOUSE_ROWS: &[Row] = &[
    row("Air Sensitivity", Action::Step("air_mouse_sensitivity"), Icon::Wings, "Adjust how quickly the reticle follows\nthe mouse in Air Battles."),
    row("Land Sensitivity", Action::Step("land_mouse_sensitivity"), Icon::Boot, "Adjust how quickly the mouse turns the\ncamera in Land Battles."),
    row("Acceleration", Action::Toggle("mouseaccel"), Icon::Mouse, "Turn farther with fast mouse swipes.\nSlow movements stay precise."),
    row("Invert X", Action::Toggle("mousex"), Icon::Horizontal, "Reverse horizontal mouse aiming."),
    row("Invert Y", Action::Toggle("mousey"), Icon::Vertical, "Reverse vertical mouse aiming."),
];

const CONTROLLER_ROWS: &[Row] = &[
    row("Air Sensitivity", Action::Step("air_stick_sensitivity"), Icon::Wings, "Adjust how quickly the stick moves the\nreticle in Air Battles."),
    row("Land Sensitivity", Action::Step("land_stick_sensitivity"), Icon::Boot, "Adjust how quickly the stick turns the\ncamera in Land Battles."),
    row("Dead Zone", Action::Step("dead_zone"), Icon::Target, "Set how far the aim stick must move\nbefore it responds."),
    row("Invert X", Action::Toggle("stickx"), Icon::Horizontal, "Reverse horizontal stick aiming."),
    row("Invert Y", Action::Toggle("sticky"), Icon::Vertical, "Reverse vertical stick aiming."),
    row("Aim Assist", Action::Toggle("aimassist"), Icon::Target, "Help controller aim lock on and track\nwith Modern Aiming."),
];

const GYRO_ROWS: &[Row] = &[
    row("Gyro Mode", Action::Step("gyro_mode"), Icon::Gyro, "Use motion aiming always, while\nholding Gyro Aim, or never."),
    row("Gyro Sensitivity", Action::Step("gyro_sensitivity"), Icon::Gyro, "Adjust how strongly controller motion\nmoves your aim."),
    row("Invert X", Action::Toggle("gyrox"), Icon::Horizontal, "Reverse horizontal motion aiming."),
    row("Invert Y", Action::Toggle("gyroy"), Icon::Vertical, "Reverse vertical motion aiming."),
];

const MOVEMENT_ROWS: &[Row] = &[
    row("Flick to Dash", Action::Toggle("flick"), Icon::Bolt, "Flick the movement control to dash or\ndodge."),
    row("Walk by Default", Action::Toggle("walk"), Icon::Boot, "Walk by default in Land Battles. Hold\nRun to dash and sprint."),
    row("Walk Speed", Action::Step("walk_speed"), Icon::Gauge, "Adjust how fast Pit moves while\nwalking with the keyboard."),
];

const CAMERA_ROWS: &[Row] = &[
    row("Reticle/Camera", Action::NativePage(CAMERA), Icon::Target, "Open the game's reticle and camera\ncontrols."),
    row("Modern Aiming", Action::Toggle("modernaim"), Icon::Target, "Hold Take Aim to zoom in and show\nthe reticle in Land Battles."),
    row("Field of View", Action::Step("field_of_view"), Icon::Horizontal, "Adjust how much of the battlefield the\ncamera shows."),
    row("Camera Distance", Action::Step("land_camera_distance"), Icon::Camera, "Adjust how far the camera sits behind\nPit in Land Battles."),
];

const GAMEPLAY_ROWS: &[Row] = &[
    native_row_entry(0),
    native_row_entry(1),
    native_row_entry(2),
    native_row_entry(3),
];

const AUDIO_ROWS: &[Row] = &[
    row("Volume", Action::NativePage(VOLUME), Icon::Speaker, "Open the game's music, effects and\nvoice volume settings."),
    row("Master Volume", Action::Step("master_volume"), Icon::Speaker, "Adjust the overall volume of game\naudio."),
    row("Mute", Action::Toggle("mute"), Icon::Mute, "Silence all game audio."),
    native_row_entry(4),
    native_row_entry(5),
];

const DISPLAY_ROWS: &[Row] = &[
    row("Frame Rate", Action::Step("frame_rate"), Icon::Gauge, "Choose how many frames per second the\ngame aims to draw."),
    row("Resolution", Action::Step("resolution"), Icon::Display, "Change the internal rendering\nresolution. 1x is original."),
    row("V-Sync", Action::Step("vsync"), Icon::Sync, "Choose how frames sync to the display\nto reduce tearing."),
    row("Filter", Action::Step("filter"), Icon::Filter, "Choose how the game picture is\nfiltered when scaled."),
    row("Integer Scale", Action::Toggle("integer"), Icon::Grid, "Scale the game picture in whole-number\nsteps."),
    row("Dual Screen", Action::Toggle("dualscreen"), Icon::Screens, "Show both screens with their original\ngame layouts."),
    row("Screen Layout", Action::Step("screen_layout"), Icon::Screens, "Choose where the screens appear when\nDual Screen is on."),
    row("Stereo 3D", Action::Step("stereo_3d"), Icon::Glasses, "Choose how the top screen is presented\nin stereo 3D."),
    row("3D Depth", Action::Step("depth_3d"), Icon::Depth, "Adjust how far apart the two views are\nin Stereo 3D."),
    row("Show FPS", Action::Toggle("pcrow"), Icon::Chart, "Show the current frame rate in a\ncorner of the screen."),
];

const SYSTEM_ROWS: &[Row] = &[
    row("Mods", Action::Button(Command::Mods), Icon::Box, "Open the Mod List to manage installed\nmods and their settings."),
    row("PC Settings", Action::Button(Command::PcSettings), Icon::Gear, "Open the PC settings for movement,\naim, camera and HUD."),
];

macro_rules! binding_rows {
    ($($action:ident, $section:ident, [$($device:ident)?], $label:literal $(, ($index:literal, $key:literal, $short:literal, $icon:ident, $hint:literal))?;)*) => {
        const COUNT: usize = [$($($key,)?)*].len();
        pub const BINDING_ROWS: [(&str, &str); COUNT] = {
            let mut rows = [("", ""); COUNT];
            $($(rows[$index] = ($key, $short);)?)*
            rows
        };
        const BINDINGS: [Row; COUNT] = {
            let mut rows = [native_row_entry(0); COUNT];
            $($(rows[$index] = row($short, Action::Bind($key), Icon::$icon, $hint);)?)*
            rows
        };
    };
}
crate::binding_catalogue!(binding_rows);
/// the Rows with a text of the frontend's: `BINDING_ROWS`, then `SETTING_ROWS`
const VALUE_COUNT: usize = BINDING_ROWS.len() + SETTING_ROWS.len();

/// Page order also determines the title indices in the text atlas.
macro_rules! pages {
    ($($page:ident => $rows:expr,)+) => {
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
        enum Page {
            #[default]
            Categories,
            $($page,)+
        }

        const TITLE_PAGES: [Page; [Page::Categories, $(Page::$page,)+].len()] =
            [Page::Categories, $(Page::$page,)+];

        impl Page {
            const fn rows(self) -> &'static [Row] {
                match self {
                    Self::Categories => CATEGORIES,
                    $(Self::$page => const { $rows },)+
                }
            }
        }
    };
}

const fn row(title: &'static str, action: Action, icon: Icon, hint: &'static str) -> Row {
    Row { title, action, icon: Some(icon), hint }
}

const fn native_row_entry(index: usize) -> Row {
    Row { title: "", action: Action::NativeRow(index), icon: None, hint: "" }
}

const fn has_title(row: Row) -> bool {
    !matches!(row.action, Action::NativeRow(_))
}

const CATEGORIES: &[Row] = &[
    row("Controls", Action::Open(Page::Controls), Icon::Controller, "Set bindings, aiming, movement and\ncamera controls."),
    row("Gameplay", Action::Open(Page::Gameplay), Icon::Target, "Adjust the original gameplay assists."),
    row("HUD", Action::Open(Page::Hud), Icon::Hud, "Set the size and visibility of battle\ninformation."),
    row("Audio", Action::Open(Page::Audio), Icon::Speaker, "Set volume, subtitles and dialogue."),
    row("Display", Action::Open(Page::Display), Icon::Display, "Set frame rate, picture scaling and\nscreen layout."),
    row("System", Action::Open(Page::System), Icon::Gear, "Open the Mod List or PC Settings."),
];

pages! {
    Controls => &[
        row("Bindings", Action::Open(Page::Bindings), Icon::Buttons, "Select a battle action, then press the\nnew controller button."),
        row("Mouse", Action::Open(Page::Mouse), Icon::Mouse, "Adjust mouse sensitivity, acceleration\nand inversion."),
        row("Controller", Action::Open(Page::Controller), Icon::Controller, "Set stick sensitivity, dead zone,\ninversion and aim assist."),
        row("Gyro", Action::Open(Page::Gyro), Icon::Gyro, "Set controller motion aiming,\nsensitivity and inversion."),
        row("Movement", Action::Open(Page::Movement), Icon::Boot, "Adjust walking, dashing and dodging."),
        row("Camera", Action::Open(Page::Camera), Icon::Camera, "Set the camera view and how aiming\nchanges it."),
    ],
    Bindings => &BINDINGS,
    Mouse => MOUSE_ROWS,
    Controller => CONTROLLER_ROWS,
    Gyro => GYRO_ROWS,
    Movement => MOVEMENT_ROWS,
    Camera => CAMERA_ROWS,
    Gameplay => GAMEPLAY_ROWS,
    Hud => HUD_ROWS,
    Audio => AUDIO_ROWS,
    Display => DISPLAY_ROWS,
    System => SYSTEM_ROWS,
}

impl Page {
    /// the page's visible row at `display_index`, omitting native rows
    /// absent in this mode (e.g., Dialogue when `native < 6`).
    fn visible_row(self, native: usize, display_index: usize) -> Option<(usize, Row)> {
        if native < 5 {
            return None;
        }
        self.rows()
            .iter()
            .copied()
            .enumerate()
            .filter(|&(_, row)| !matches!(row.action, Action::NativeRow(index) if index >= native))
            .nth(display_index)
    }

    fn visible_count(self, native: usize) -> usize {
        if native < 5 {
            return native;
        }
        self.rows()
            .iter()
            .filter(|row| !matches!(row.action, Action::NativeRow(index) if index >= native))
            .count()
    }

    /// the page whose row opens this one: a category's is Categories
    fn parent(self) -> Page {
        TITLE_PAGES.into_iter().find(|page| {
            page.rows().iter().any(|row| matches!(row.action, Action::Open(child) if child == self))
        }).unwrap_or(Self::Categories)
    }

    /// the cursor on the parent page that sits on the row opening this one
    fn category_cursor(self) -> u32 {
        self.parent()
            .rows()
            .iter()
            .position(|row| matches!(row.action, Action::Open(page) if page == self))
            .map_or(1, |index| index as u32 + 1)
    }

    /// the cursor on this page that sits on the row opening a native page
    fn native_cursor(self, native_page: u32) -> Option<u32> {
        let index = self
            .rows()
            .iter()
            .position(|row| matches!(row.action, Action::NativePage(page) if page == native_page))?;
        Some(index as u32 + 1)
    }
}

const TITLE_COUNT: usize = {
    let mut count = 0;
    let mut page = 0;
    while page < TITLE_PAGES.len() {
        let rows = TITLE_PAGES[page].rows();
        let mut index = 0;
        while index < rows.len() {
            if has_title(rows[index]) {
                count += 1;
            }
            index += 1;
        }
        page += 1;
    }
    count
};
/// Derive the frontend value slots directly from the visible stepped Rows.
const fn setting_keys<const N: usize>() -> ([&'static str; N], usize) {
    let mut keys = [""; N];
    let mut count = 0;
    let mut page = 0;
    while page < TITLE_PAGES.len() {
        let rows = TITLE_PAGES[page].rows();
        let mut index = 0;
        while index < rows.len() {
            if let Action::Step(key) = rows[index].action {
                keys[count] = key;
                count += 1;
            }
            index += 1;
        }
        page += 1;
    }
    (keys, count)
}

const STEP_COUNT: usize = setting_keys::<TITLE_COUNT>().1;
pub const SETTING_ROWS: &[&str] = &setting_keys::<STEP_COUNT>().0;

/// everything the port draws into the atlas: the titles, then a value for
/// each of `BINDING_ROWS` and `SETTING_ROWS`
const TEXT_COUNT: usize = TITLE_COUNT + VALUE_COUNT;

/// one value for each atlas text: an array, which past 32 has no Default
struct PerText<T>([T; TEXT_COUNT]);

impl<T: Copy + Default> Default for PerText<T> {
    fn default() -> Self {
        Self([T::default(); TEXT_COUNT])
    }
}

impl<T> std::ops::Deref for PerText<T> {
    type Target = [T; TEXT_COUNT];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> std::ops::DerefMut for PerText<T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

fn titles() -> impl Iterator<Item = &'static Row> {
    TITLE_PAGES.into_iter().flat_map(Page::rows).filter(|row| has_title(**row))
}

fn title_index(page: Page, raw_index: usize) -> usize {
    let before: usize = TITLE_PAGES
        .into_iter()
        .take_while(|&earlier| earlier != page)
        .map(|earlier| earlier.rows().iter().filter(|row| has_title(**row)).count())
        .sum();
    let within = page.rows()[..raw_index].iter().filter(|row| has_title(**row)).count();
    before + within
}

/// a title's box: at least its text as the font draws it at 0.6, and the
/// pixel the queue clears on each side. The letters' widths are fitted to
/// the widths the titles came to.
fn title_width(title: &str) -> f32 {
    let letters: f32 = title
        .chars()
        .map(|letter| match letter {
            'i' | 'I' | 'l' => 3.2,
            '-' | 'f' | 'r' | 't' | '/' | ' ' => 4.9,
            'm' | 'M' | 'w' | 'W' => 12.0,
            'A'..='Z' => 9.0,
            _ => 7.4,
        })
        .sum();
    (letters + 4.0).ceil().min(TITLE_WIDEST)
}

/// the atlas text holding the value of an added Row, if it has one
fn value_index(action: Action) -> Option<usize> {
    let (Action::Bind(key) | Action::Step(key)) = action else { return None };
    value_of(key).map(|value| TITLE_COUNT + value)
}

/// a Row's place among the values, by its key
fn value_of(key: &str) -> Option<usize> {
    BINDING_ROWS.iter().map(|&(row, _)| row).chain(SETTING_ROWS.iter().copied()).position(|row| row == key)
}

/// the choices and the value that make the native renderer draw a Row's
/// plate with the arrows asked for: the left one shows above value 0, the
/// right one below the last
fn arrows(left: bool, right: bool) -> (u32, u32) {
    match (left, right) {
        (false, false) => (1, 0),
        (false, true) => (3, 0),
        (true, true) => (3, 1),
        (true, false) => (3, 2),
    }
}

/// an atlas text's box size
fn text_size(index: usize) -> (f32, f32) {
    match titles().nth(index) {
        Some(row) => (title_width(row.title), TITLE_HEIGHT),
        None => (VALUE_WIDTH, VALUE_HEIGHT),
    }
}

fn shown(mouse: &AimMouse, body: &str) -> bool {
    mouse.menu_toggle(body).unwrap_or(true)
}

fn set_shown(mouse: &mut AimMouse, body: &str, on: bool) {
    if shown(mouse, body) != on {
        mouse.set_menu_toggle(body, on);
    }
}

#[derive(Default)]
pub(super) struct PauseSettings {
    owner: u32,
    count: usize,
    seen: Option<u64>,
    page: Page,
    outgoing: Option<(u32, Page)>,
    flick_to_dash_changed: bool,
    command: Option<Command>,
    ignore_held_touch: bool,
    return_cursor: Option<u32>,
    first: usize,
    selected: i32,
    wheel: f32,
    drag: Option<f32>,
    draw_scrollbar: bool,
    band_rows: Option<usize>,
    /// the visible slot currently being drawn, and its unscaled center (cx, cy)
    drawing_row: Option<(usize, f32, f32)>,
    row_icon: Option<Icon>,
    /// whether the Row's page is still, or slides with another
    slide: Slide,
    /// the sprites that icons added this frame
    icon_sprites: (u64, u32),
    /// each text's box as drawn, for the renderer: the titles, then the values
    titles: PerText<[u8; 16]>,
    /// the box a value had before the change queued this frame, still whole
    /// until the queue runs; empty when the change drew over it
    before: [[u8; 16]; VALUE_COUNT],
    /// the values the frontend wants shown, and those in the atlas
    values: [String; VALUE_COUNT],
    values_drawn: [String; VALUE_COUNT],
    /// whether each value has one before it and one after it
    around: [(bool, bool); VALUE_COUNT],
    /// the steps the player asked for, until the frontend takes them
    steps: Vec<(&'static str, RowStep)>,
    /// the x of the last touch on a Row, for the ROW_APPLY it makes
    touch_x: i32,
    /// the Row waiting for the frontend's new value, by its key
    waiting: Option<&'static str>,
    /// the titles whole in the atlas, each in its box in `places`
    drawn: Vec<usize>,
    /// the frame titles were queued for drawing, and those titles
    fresh: Option<(u64, Vec<usize>)>,
    /// the box each title was last painted into, while no other title
    /// has been painted over it: drawing it there again changes nothing
    painted: PerText<Option<(f32, f32)>>,
    /// where each title is drawn in the atlas, found as the List opens
    places: PerText<(f32, f32)>,
    /// remaining title indices queued for drawing into the atlas
    pending_titles: Vec<usize>,
    font: Option<FontCall>,
    hint: Option<(u32, usize)>,
    restored: Vec<(u32, [u8; 16])>,
}

#[derive(Clone, Copy)]
enum FontTarget {
    Title(usize),
    Hint(usize),
}

struct FontCall {
    target: FontTarget,
    registers: [u32; 16],
    floats: [u32; 32],
    flags: zakuro_cpu::psr::Psr,
    fpscr: u32,
    owner: u32,
    message: u32,
    uv: [u8; 16],
    text: u32,
    length: u32,
}

impl PauseSettings {
    pub(super) fn reset(&mut self) {
        *self = Self {
            flick_to_dash_changed: self.flick_to_dash_changed,
            values: std::mem::take(&mut self.values),
            around: self.around,
            ..Self::default()
        };
    }

    /// a new pause object starts on Categories with an atlas of its own
    fn adopt(&mut self, owner: u32) {
        if self.owner != owner {
            self.owner = owner;
            self.drawn.clear();
            self.painted = PerText::default();
            self.pending_titles.clear();
            self.page = Page::Categories;
            self.outgoing = None;
            self.return_cursor = None;
            self.waiting = None;
            self.reset_viewport();
        }
    }

    fn reset_viewport(&mut self) {
        self.first = 0;
        self.wheel = 0.0;
        self.selected = -1;
        self.drag = None;
        self.draw_scrollbar = false;
    }

    fn last_start(&self) -> usize {
        List::new(self.count, VISIBLE).last()
    }

    pub(super) fn scrollable(&self, frame: u64) -> bool {
        self.last_start() > 0 && self.seen.is_some_and(|seen| frame <= seen + 3)
    }

    pub(super) fn drawing_slot(&self) -> Option<usize> {
        self.drawing_row.map(|(slot, _, _)| slot)
    }

    pub(super) fn scroll(&mut self, point: Option<(f32, f32)>, dy: f32) -> bool {
        if !dy.is_finite()
            || dy == 0.0
            || !point.is_some_and(|(x, y)| (45.0..300.0).contains(&x) && (18.0..186.0).contains(&y))
        {
            return false;
        }
        self.first = List::new(self.count, VISIBLE).scroll(self.first, &mut self.wheel, dy);
        true
    }

    fn thumb(&self) -> [f32; 4] {
        List::new(self.count, VISIBLE).thumb(self.first, SCROLLBAR)
    }

    fn touch_scrollbar(&mut self, x: i32, y: i32, began: bool) -> bool {
        let y = y as f32;
        let [left, top, width, height] = SCROLLBAR;
        if self.last_start() == 0
            || (self.drag.is_none()
                && !((left..left + width).contains(&(x as f32))
                    && (top..top + height).contains(&y)))
        {
            return false;
        }
        let thumb = self.thumb();
        self.first = List::new(self.count, VISIBLE).drag(self.first, &mut self.drag, y, began, SCROLLBAR, thumb);
        true
    }

    pub(super) fn release_scrollbar(&mut self) {
        self.drag = None;
    }

    /// whether a Row waits for the frontend: the keys and touches meanwhile
    /// are not the menu's
    pub(super) fn waiting(&self) -> bool {
        self.waiting.is_some()
    }

    pub(super) fn ignore_touch(&mut self, touching: bool, began: bool) -> bool {
        if !touching || began {
            self.ignore_held_touch = false;
        }
        self.ignore_held_touch || self.waiting()
    }

    fn reveal(&mut self, cursor: i32) {
        if cursor > 0 {
            let index = cursor as usize - 1;
            self.first = List::new(self.count, VISIBLE).reveal(self.first, index);
        }
    }

    fn observe(&mut self, owner: u32, count: usize, cursor: i32, frame: u64) {
        self.owner = owner;
        self.count = count;
        self.seen = Some(frame);
        if cursor != self.selected {
            self.selected = cursor;
            self.reveal(cursor);
        }
    }
}

fn write(system: &mut System, addr: u32, word: u32) {
    system.memory.write_bytes(addr, &word.to_le_bytes());
}

fn row_center_y(count: usize, slot: usize) -> f32 {
    let visible = count.min(VISIBLE) as f32;
    LIST_CENTER_Y + (slot as f32 - (visible - 1.0) * 0.5) * ROW_STEP
}

fn viewport_top(count: usize) -> i32 {
    (LIST_CENTER_Y - count.min(VISIBLE) as f32 * ROW_STEP * 0.5) as i32
}

fn native_rows(system: &mut System, owner: u32) -> usize {
    let flags = read_word(system, owner);
    if flags & 0x20000 != 0 {
        4
    } else if flags & 0x10000 != 0 {
        6
    } else {
        5
    }
}

fn list_page(system: &System, owner: u32, native_page: u32) -> Page {
    let state = &system.aim_mouse.as_ref().unwrap().pause_settings;
    if let Some((slot, page)) = state.outgoing {
        if state.owner == owner && slot == native_page {
            return page;
        }
    }
    if native_page == OPTIONS {
        Page::Categories
    } else if state.owner == owner && state.page != Page::Categories {
        state.page
    } else {
        Page::Gameplay
    }
}

fn custom_row(system: &mut System, owner: u32, native_page: u32, index: usize) -> Option<(usize, Row)> {
    let page = list_page(system, owner, native_page);
    let native = native_rows(system, owner);
    let (raw, row) = page.visible_row(native, index)?;
    has_title(row).then_some((raw, row))
}

fn count(system: &mut System, owner: u32, native_page: u32) -> usize {
    let native = native_rows(system, owner);
    if native_page == OPTIONS && native < 5 {
        return OPTIONS_ROWS as usize;
    }
    let page = list_page(system, owner, native_page);
    page.visible_count(native)
}

fn custom_list(system: &mut System, owner: u32, page: u32) -> bool {
    page == MORE_CONTROLS
        || (page == OPTIONS && native_rows(system, owner) >= 5)
        || (page == BACK_SOURCE && list_page_is_outgoing(system, owner, page))
}

fn list_page_is_outgoing(system: &System, owner: u32, page: u32) -> bool {
    let state = &system.aim_mouse.as_ref().unwrap().pause_settings;
    state.owner == owner && state.outgoing.is_some_and(|(slot, _)| slot == page)
}

/// Translate a displayed zero-based index at the native label/value lookup.
fn native_row(system: &mut System, owner: u32, index: u32) -> Option<u32> {
    let native = native_rows(system, owner);
    if native < 5 {
        return (index < native as u32).then_some(index);
    }
    let page = list_page(system, owner, MORE_CONTROLS);
    let (_, row) = page.visible_row(native, index as usize)?;
    match row.action {
        Action::NativeRow(native_index) => Some(native_index as u32),
        _ => None,
    }
}

pub(super) fn update(system: &mut System, owner: u32) {
    if system.aim_mouse.is_none() {
        return;
    }
    let page = read_word(system, owner + OPTIONS_PAGE);
    let options_open = read_word(system, owner + PAUSE_STATE) == 7;
    if !options_open || !matches!(page, OPTIONS | MORE_CONTROLS) {
        let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
        state.seen = None;
        state.waiting = None;
        if !options_open {
            state.outgoing = None;
            state.drawn.clear();
            state.pending_titles.clear();
        }
        return;
    }
    let frame = system.frames;
    let native = native_rows(system, owner);
    let count = count(system, owner, page);
    let previous_count = read_word(system, owner + ROW_COUNT);
    let cursor = read_word(system, owner + PAUSE_CURSOR) as i32;
    let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
    state.adopt(owner);
    let cursor_override = state.return_cursor.take().or_else(|| {
        if page == OPTIONS && native < 5 && (3..=NATIVE_OPTIONS_ROWS).contains(&previous_count) && cursor > 0 {
            Some((cursor as u32).saturating_sub(previous_count - OPTIONS_ROWS).max(1))
        } else if cursor > count as i32 {
            Some(1)
        } else {
            None
        }
    });
    write(system, owner + ROW_COUNT, count as u32);
    if page == OPTIONS && native >= 5 && previous_count != count as u32 {
        write(system, owner + HELP_SELECTION, u32::MAX);
    }
    let cursor = if let Some(cursor) = cursor_override {
        write(system, owner + PAUSE_CURSOR, cursor);
        write(system, owner + HELP_SELECTION, u32::MAX);
        cursor as i32
    } else {
        cursor
    };
    if let Some(mouse) = system.aim_mouse.as_mut() {
        mouse.pause_settings.observe(owner, count, cursor, frame);
    }
}

fn atlas_uv(owner: u32, slot: u32) -> u32 {
    owner + ATLAS + slot * 16
}

/// Draw a host string into the native atlas using its normal glyph renderer.
fn queue_text(system: &mut System, owner: u32, target: FontTarget, words: &str, layout: [f32; 7]) {
    let utf16: Vec<u8> = words
        .encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect();
    let stack = system.cpu.regs[13] - (utf16.len() as u32 + 4).next_multiple_of(8);
    let text = stack + 4;
    let mut uv = [0; 16];
    system.memory.read_bytes(atlas_uv(owner, HELP_SLOT), &mut uv);
    let message_addr = owner + 0x24 + HELP_SLOT * 4;
    let call = FontCall {
        target,
        registers: system.cpu.regs,
        floats: system.cpu.vfp.regs,
        flags: system.cpu.cpsr,
        fpscr: system.cpu.vfp.fpscr,
        owner,
        message: read_word(system, message_addr),
        uv,
        text,
        length: utf16.len() as u32,
    };
    system.aim_mouse.as_mut().unwrap().pause_settings.font = Some(call);
    system.memory.write_bytes(text, &utf16);
    write(system, stack, 0);
    write(system, message_addr, 0);
    let font = game(system, FONT);
    let cpu = &mut system.cpu;
    let priority = match target {
        FontTarget::Title(_) => 0,
        FontTarget::Hint(_) => 2000,
    };
    cpu.regs[0..4].copy_from_slice(&[owner, HELP_SLOT, 1, priority]);
    let back = cpu.regs[15];
    cpu.regs[13..16].copy_from_slice(&[stack, back, font]);
    cpu.vfp.regs[..7].copy_from_slice(&layout.map(f32::to_bits));
}

fn finish_text(system: &mut System, call: &FontCall) {
    write(system, call.owner + 0x24 + HELP_SLOT * 4, call.message);
    system.cpu.regs = call.registers;
    system.cpu.vfp.regs = call.floats;
    system.cpu.cpsr = call.flags;
    system.cpu.vfp.fpscr = call.fpscr;
}

fn draw_title(system: &mut System, owner: u32, index: usize) {
    let title = titles().nth(index).map(|row| row.title);
    let state = &system.aim_mouse.as_ref().unwrap().pause_settings;
    let words = title.map_or_else(|| state.values_drawn[index - TITLE_COUNT].clone(), str::to_owned);
    let (x, y) = state.places[index];
    let (width, height) = text_size(index);
    // The queue clears a pixel on both sides of the text. Values use the
    // native plate's smaller scale and line height.
    let [sx, sy] = if title.is_some() { [0.6, 0.6] } else { [0.5, 0.52] };
    queue_text(system, owner, FontTarget::Title(index), &words, [sx, sy, x, y, width - 2.0, height, 0.0]);
}

fn finish_hint(system: &mut System, call: &FontCall, index: usize) {
    let drawn = system.cpu.regs[0] != 0;
    system.aim_mouse.as_mut().unwrap().pause_settings.hint = drawn.then_some((call.owner, index));
    finish_text(system, call);
    write(system, call.owner + HELP_SELECTION, if drawn { HELP_SLOT } else { u32::MAX });
}

fn queue_hint(system: &mut System, owner: u32, page: u32, raw: usize, row: Row) -> bool {
    let index = title_index(list_page(system, owner, page), raw);
    let hint = system.aim_mouse.as_ref().unwrap().pause_settings.hint;
    if hint == Some((owner, index)) && read_word(system, owner + HELP_SELECTION) == HELP_SLOT {
        return false;
    }
    // The Hint is drawn with 8 pixels around its words, as the game queues
    // its own: a smaller margin leaves the end of the last hint in view.
    queue_text(system, owner, FontTarget::Hint(index), row.hint, [0.6, 0.6, 8.0, 0.0, 234.0, 29.0, 8.0]);
    true
}

fn draw_help(system: &mut System, owner: u32, selection: u32) {
    let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
    if let Some(call) = state.font.take() {
        let FontTarget::Hint(index) = call.target else { unreachable!() };
        finish_hint(system, &call, index);
        return_to_caller(system);
        return;
    }
    let page = read_word(system, owner + OPTIONS_PAGE);
    let custom = selection != 0 && custom_list(system, owner, page);
    if custom {
        if let Some((raw, row)) = custom_row(system, owner, page, selection.wrapping_sub(1) as usize) {
            if !queue_hint(system, owner, page, raw, row) {
                return_to_caller(system);
            }
            return;
        }
    }
    // Slot 76 is also a stock help message. Force the game to repaint it
    // if the next native selection happens to use the same slot.
    let hint = system.aim_mouse.as_mut().unwrap().pause_settings.hint.take();
    if hint.is_some_and(|(at, _)| at == owner) && read_word(system, owner + HELP_SELECTION) == HELP_SLOT {
        write(system, owner + HELP_SELECTION, u32::MAX);
    }
    if custom && page == MORE_CONTROLS {
        if let Some(row) = native_row(system, owner, selection.wrapping_sub(1)) {
            system.cpu.regs[1] = row + 1;
        }
    } else if page == OPTIONS && (1..=OPTIONS_ROWS).contains(&selection) {
        system.cpu.regs[1] = selection + HIDDEN_OPTIONS_ROWS;
    }
}

fn title_box(index: usize, place: (f32, f32)) -> [f32; 4] {
    let (width, height) = text_size(index);
    [place.0, place.1, width, height]
}

fn boxes_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

fn pack_titles(taken: &mut Vec<[f32; 4]>, indices: &[usize]) -> Option<Vec<(usize, (f32, f32))>> {
    // the values first, from below the help band: only they fit between it
    // and the native labels' first band. The titles then take what is left,
    // widest first.
    let mut ordered: Vec<(usize, (f32, f32))> = indices.iter().map(|&index| (index, text_size(index))).collect();
    ordered.sort_by_key(|&(index, (width, _))| (index < TITLE_COUNT, std::cmp::Reverse(width as u32)));
    let mut placed = Vec::with_capacity(ordered.len());
    for (index, (width, height)) in ordered {
        let last = (ATLAS_SIZE.1 - height) as u32;
        let first = if index < TITLE_COUNT { 0 } else { HELP_BAND[3] as u32 + 1 };
        let found = (first..=last).chain(0..first).find_map(|y| {
            (0..=(ATLAS_SIZE.0 - width) as u32).step_by(2).find_map(|x| {
                let (x, y) = (x as f32, y as f32);
                let clear = taken.iter().all(|&[left, top, w, h]| {
                    x + width + 1.0 <= left || left + w + 1.0 <= x || y + height + 1.0 <= top || top + h + 1.0 <= y
                });
                clear.then_some((x, y))
            })
        })?;
        taken.push([found.0, found.1, width, height]);
        placed.push((index, found));
    }
    Some(placed)
}

/// The texts a page shows, titles and values.
fn page_texts(page: Page) -> impl Iterator<Item = usize> {
    let rows = page.rows();
    let title_indices = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| has_title(**row))
        .map(move |(raw, _)| title_index(page, raw));
    title_indices.chain(rows.iter().filter_map(|row| value_index(row.action)))
}

/// The texts to hold for the Lists shown: their own, and, once the page has
/// stopped sliding, those of the page Back goes to, so it shows them at
/// once. Only these need boxes, as the atlas has no room for every page's.
fn wanted_titles(lists: &[Page], settled: bool) -> Vec<usize> {
    let mut wanted: Vec<usize> = Vec::new();
    let parents = lists.iter().filter(|_| settled).map(|page| page.parent());
    for page in parents.chain(lists.iter().copied()) {
        for index in page_texts(page) {
            if !wanted.contains(&index) {
                wanted.push(index);
            }
        }
    }
    wanted
}

/// Where a parent page's titles go so that its largest child page fits
/// around them: the child opens while the parent still shows, so the
/// parent's titles can't move for it. Respects `taken` (already-kept texts
/// on screen) so the planned spots never collide with the departing page.
fn parent_places(base: &[[f32; 4]], parent: Page, largest_child: Page) -> Vec<(usize, (f32, f32))> {
    let mut taken = base.to_vec();
    let texts: Vec<usize> = page_texts(parent).chain(page_texts(largest_child)).collect();
    let mut places = pack_titles(&mut taken, &texts).unwrap_or_default();
    places.retain(|&(index, _)| page_texts(parent).any(|own| own == index));
    places
}

/// Where the wanted titles go, and which of them to draw. A drawn title
/// that no native box covers now keeps its box, so it is never drawn over
/// itself; the rest get free boxes around those, or, with no room left,
/// every wanted title is packed afresh. `leaving` are the boxes of values
/// about to change, kept clear if there is room, as they still show.
fn plan_titles(
    used: &[[f32; 4]],
    places: &[(f32, f32); TEXT_COUNT],
    drawn: &[usize],
    wanted: &[usize],
    leaving: &[[f32; 4]],
) -> Option<([(f32, f32); TEXT_COUNT], Vec<usize>)> {
    let attempt = |kept: &[usize], reserve: bool, leaving: &[[f32; 4]], pin_parents: bool| {
        let mut taken: Vec<[f32; 4]> = used.to_vec();
        taken.push(HELP_BAND);
        taken.extend(leaving);
        if reserve {
            taken.extend(LATE_NATIVE);
        }
        taken.extend(kept.iter().map(|&index| title_box(index, places[index])));
        let missing: Vec<usize> = wanted.iter().copied().filter(|index| !kept.contains(index)).collect();
        let mut placed = Vec::new();
        if pin_parents {
            for (parent, child) in [(Page::Categories, Page::Display), (Page::Controls, Page::Bindings)] {
                if page_texts(parent).any(|index| missing.contains(&index)) {
                    for (index, place) in parent_places(&taken, parent, child) {
                        if missing.contains(&index) && !placed.iter().any(|&(done, _)| done == index) {
                            let own = title_box(index, place);
                            if !taken.iter().any(|&other| boxes_overlap(own, other)) {
                                taken.push(own);
                                placed.push((index, place));
                            }
                        }
                    }
                }
            }
        }
        let rest: Vec<usize> = missing.iter().copied().filter(|index| !placed.iter().any(|(done, _)| done == index)).collect();
        placed.extend(pack_titles(&mut taken, &rest)?);
        let mut updated = *places;
        for (index, pos) in placed {
            updated[index] = pos;
        }
        Some((updated, missing))
    };
    let kept: Vec<usize> = wanted
        .iter()
        .copied()
        .filter(|index| drawn.contains(index))
        .filter(|&index| !used.iter().any(|&native| boxes_overlap(title_box(index, places[index]), native)))
        .collect();
    if wanted.iter().all(|index| kept.contains(index)) {
        return Some((*places, Vec::new()));
    }
    attempt(&kept, true, leaving, true)
        .or_else(|| attempt(&kept, true, &[], true))
        .or_else(|| attempt(&kept, true, leaving, false))
        .or_else(|| attempt(&kept, true, &[], false))
        .or_else(|| attempt(&kept, false, &[], false))
        .or_else(|| attempt(&[], true, &[], true))
        .or_else(|| attempt(&[], true, &[], false))
        .or_else(|| attempt(&[], false, &[], false))
}

/// The titles still whole in the atlas once `to_draw` goes into its boxes:
/// those drawn, and the new ones, less any a new box covers.
fn still_drawn(places: &[(f32, f32); TEXT_COUNT], drawn: &[usize], to_draw: &[usize]) -> Vec<usize> {
    let mut kept: Vec<usize> = drawn
        .iter()
        .copied()
        .filter(|index| !to_draw.contains(index))
        .filter(|&index| {
            !to_draw.iter().any(|&new| boxes_overlap(title_box(index, places[index]), title_box(new, places[new])))
        })
        .collect();
    kept.extend_from_slice(to_draw);
    kept
}

fn used_boxes(system: &mut System, owner: u32) -> Vec<[f32; 4]> {
    (0..SLOTS)
        .map(|slot| std::array::from_fn(|i| f32::from_bits(read_word(system, atlas_uv(owner, slot) + i as u32 * 4))))
        .filter(|uv: &[f32; 4]| uv.iter().all(|v| v.is_finite()) && uv[2] > 0.0 && uv[3] > 0.0)
        .collect()
}

/// The texts the Lists on the bottom screen need now. While one page slides
/// out and another in, `OPTIONS_PAGE` and `OPTIONS_PAGE_NEXT` differ, and both are
/// drawn: nothing may be drawn over either's.
/// With them, those of the Lists shown alone.
fn wanted_now(system: &mut System, owner: u32) -> (Vec<usize>, Vec<usize>) {
    let native = [read_word(system, owner + OPTIONS_PAGE), read_word(system, owner + OPTIONS_PAGE_NEXT)];
    let settled = native[0] == native[1];
    let mut lists = Vec::new();
    for page in native {
        if custom_list(system, owner, page) {
            lists.push(list_page(system, owner, page));
        }
    }
    (wanted_titles(&lists, settled), wanted_titles(&lists, false))
}

fn draw_list(system: &mut System) {
    let mut resumed_hint = false;
    if let Some(call) = system
        .aim_mouse
        .as_mut()
        .and_then(|mouse| mouse.pause_settings.font.take())
    {
        match call.target {
            FontTarget::Hint(index) => {
                finish_hint(system, &call, index);
                resumed_hint = true;
            }
            FontTarget::Title(index) => {
                let mut uv = [0; 16];
                system.memory.read_bytes(atlas_uv(call.owner, HELP_SLOT), &mut uv);
                system.memory.write_bytes(atlas_uv(call.owner, HELP_SLOT), &call.uv);
                finish_text(system, &call);
                let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
                if index >= TITLE_COUNT {
                    // Lift the smaller value text to the plate's middle.
                    let height = f32::from_le_bytes(uv[12..].try_into().unwrap());
                    uv[12..].copy_from_slice(&(height + 1.0).to_le_bytes());
                }
                state.titles[index] = uv;
                if let Some(next) = state.pending_titles.pop() {
                    draw_title(system, call.owner, next);
                    return;
                }
            }
        }
    }
    let [owner, _, page, _] = system.cpu.regs[..4].try_into().unwrap();
    if !matches!(page, OPTIONS | MORE_CONTROLS) && !list_page_is_outgoing(system, owner, page) {
        return;
    }
    system.cpu.regs[3] = count(system, owner, page) as u32;
    if native_rows(system, owner) >= 5 && read_word(system, owner + 0x20) != 0 {
        // Opening a page, or More Controls filling native slots (y=89,
        // y=109) that were empty when Categories first packed its titles,
        // asks for titles the atlas doesn't hold whole: draw those.
        let frame = system.frames;
        // Options draws while it opens, before update() sees the pause
        // object: take it here, so its first titles aren't redrawn later
        system.aim_mouse.as_mut().unwrap().pause_settings.adopt(owner);
        if !resumed_hint
            && page == read_word(system, owner + OPTIONS_PAGE)
            && page == read_word(system, owner + OPTIONS_PAGE_NEXT)
            && read_word(system, owner + HELP_SELECTION) == u32::MAX
        {
            let selected = read_word(system, owner + PAUSE_CURSOR);
            if let Some((raw, row)) = custom_row(system, owner, page, selected.wrapping_sub(1) as usize) {
                if queue_hint(system, owner, page, raw, row) {
                    return;
                }
            }
        }
        let (mut wanted, shown_now) = wanted_now(system, owner);
        let used = used_boxes(system, owner);
        let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
        // an empty value is not drawn, and a changed one is drawn again
        wanted.retain(|&index| index < TITLE_COUNT || !state.values[index - TITLE_COUNT].is_empty());
        let mut leaving = Vec::new();
        for index in TITLE_COUNT..TEXT_COUNT {
            let value = index - TITLE_COUNT;
            if state.values[value] == state.values_drawn[value] {
                continue;
            }
            if state.drawn.contains(&index) {
                state.drawn.retain(|&drawn| drawn != index);
                leaving.push((value, title_box(index, state.places[index])));
            }
            state.painted[index] = None;
        }
        let leaving_boxes: Vec<[f32; 4]> = leaving.iter().map(|&(_, at)| at).collect();
        let mut plan = plan_titles(&used, &state.places, &state.drawn, &wanted, &leaving_boxes);
        if plan.is_none() {
            // another language's native boxes may leave no room for the
            // page Back goes to: hold only the Lists shown
            wanted.retain(|index| shown_now.contains(index));
            plan = plan_titles(&used, &state.places, &state.drawn, &wanted, &leaving_boxes);
        }
        let Some((places, to_draw)) = plan else {
            log::warn!("Pause More Controls: no room in the atlas for the added titles");
            return;
        };
        if let Some((&first, rest)) = to_draw.split_first() {
            let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
            state.drawn = still_drawn(&places, &state.drawn, &to_draw);
            // only a title new to its box shows unfinished this frame; the
            // game asks for its titles again every frame while Options opens
            let fresh: Vec<usize> = to_draw.iter().copied().filter(|&index| state.painted[index] != Some(places[index])).collect();
            for &index in &fresh {
                let new = title_box(index, places[index]);
                for other in 0..TEXT_COUNT {
                    if state.painted[other].is_some_and(|place| boxes_overlap(title_box(other, place), new)) {
                        state.painted[other] = None;
                    }
                }
            }
            for &index in &to_draw {
                state.painted[index] = Some(places[index]);
            }
            state.before = [[0; 16]; VALUE_COUNT];
            for (value, old) in leaving {
                let covered = to_draw.iter().any(|&index| boxes_overlap(title_box(index, places[index]), old));
                if !covered && !used.iter().any(|&native| boxes_overlap(native, old)) {
                    state.before[value] = state.titles[TITLE_COUNT + value];
                }
            }
            for &index in to_draw.iter().filter(|&&index| index >= TITLE_COUNT) {
                state.values_drawn[index - TITLE_COUNT] = state.values[index - TITLE_COUNT].clone();
            }
            state.fresh = Some((frame, fresh));
            *state.places = places;
            state.pending_titles = rest.iter().copied().rev().collect();
            draw_title(system, owner, first);
        }
    }
}

/// Gives a native slot one of our boxes for the Row about to be drawn.
fn lend_slot(system: &mut System, addr: u32, uv: [u8; 16]) {
    let mut old = [0; 16];
    system.memory.read_bytes(addr, &mut old);
    system.memory.write_bytes(addr, &uv);
    system.aim_mouse.as_mut().unwrap().pause_settings.restored.push((addr, old));
}

pub(super) fn apply(system: &mut System, pc: u32) -> bool {
    let [r0, r1, r2, r3] = system.cpu.regs[..4].try_into().unwrap();
    let Some(mouse) = system.aim_mouse.as_ref() else {
        return false;
    };
    match pc {
        LIST_BACKGROUND => {
            let list = matches!(r2, OPTIONS | MORE_CONTROLS) || list_page_is_outgoing(system, r0, r2);
            let count = if list { count(system, r0, r2) } else { r3 as usize };
            if list {
                // Keep native r3 within the game's original 6-row range;
                // draw_band_and_scrollbar sizes the band quad to the scaled rows.
                system.cpu.regs[3] = count.min(6) as u32;
            }
            let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
            state.band_rows = list.then_some(count.min(VISIBLE));
            state.draw_scrollbar = r2 == MORE_CONTROLS && count > VISIBLE;
        }
        LIST_DRAW => draw_list(system),
        ROW_DRAW => {
            let page = system.cpu.regs[9];
            if !custom_list(system, r0, page) {
                return true;
            }
            let owner = r0;
            let index = system.cpu.regs[4] as usize;
            let count = system.cpu.regs[5] as usize;
            let first = system.aim_mouse.as_ref().unwrap().pause_settings.first;
            let window = List::new(count, VISIBLE).window(first);
            let Some(slot) = index.checked_sub(window.start).filter(|&slot| slot < window.len()) else {
                system.cpu.regs[15] = game(system, ROW_DRAWN);
                return true;
            };
            let center_y = row_center_y(count, slot);
            let y = center_y - 15.0;
            system.cpu.vfp.regs[1] = y.to_bits();
            system.cpu.vfp.regs[2] = center_y.to_bits();
            let row_x = f32::from_bits(system.cpu.vfp.regs[0]);
            let center_x = row_x + 133.0;
            let custom = custom_row(system, owner, page, index);
            let next = read_word(system, owner + OPTIONS_PAGE_NEXT);
            let slide = if read_word(system, owner + OPTIONS_PAGE) == next { Slide::None } else if page == next { Slide::In } else { Slide::Out };
            let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
            state.slide = slide;
            state.drawing_row = Some((slot, center_x, center_y));
            state.row_icon = custom.and_then(|(_, row)| row.icon);
            if let Some((raw, row)) = custom {
                let title = title_index(list_page(system, owner, page), raw);
                let frame = system.frames;
                let state = &system.aim_mouse.as_ref().unwrap().pause_settings;
                // a text queued this frame isn't in the atlas until the
                // queue runs: an empty box draws nothing meanwhile, and a
                // value that changed shows as it was
                let uv = |index: usize| {
                    let fresh = state.fresh.as_ref().is_some_and(|(at, texts)| *at == frame && texts.contains(&index));
                    match index.checked_sub(TITLE_COUNT) {
                        Some(value) if fresh => state.before[value],
                        Some(value) if state.values[value].is_empty() => [0; 16],
                        _ if fresh => [0; 16],
                        _ => state.titles[index],
                    }
                };
                let label = (LABEL_SLOT, uv(title));
                let value = value_index(row.action).map(|index| {
                    let (left, right) = state.around[index - TITLE_COUNT];
                    (VALUE_SLOT + arrows(left, right).1, uv(index))
                });
                for (slot, uv) in [Some(label), value].into_iter().flatten() {
                    lend_slot(system, atlas_uv(owner, slot), uv);
                }
                system.cpu.regs[2] = LABEL_SLOT;
            }
        }
        ROW_DRAWN => {
            let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
            state.drawing_row = None;
            state.row_icon = None;
            for (addr, old) in std::mem::take(&mut state.restored) {
                system.memory.write_bytes(addr, &old);
            }
        }
        LIST_TOUCH => {
            let owner = system.cpu.regs[6];
            let page = read_word(system, owner + OPTIONS_PAGE);
            if !custom_list(system, owner, page) {
                if page == OPTIONS {
                    system.cpu.regs[7] = OPTIONS_ROWS;
                }
                return true;
            }
            let x = system.cpu.regs[9] as i32;
            let y = system.cpu.regs[8] as i32;
            let count = count(system, owner, page);
            let began = system.cpu.regs[10] != 0;
            let mouse = system.aim_mouse.as_mut().unwrap();
            if mouse.pause_settings.touch_scrollbar(x, y, began) {
                if let Some(hovering) = mouse.hovering.as_mut() {
                    hovering.looked = true;
                    hovering.found = true;
                }
                system.cpu.regs[15] = game(system, LIST_MISS);
                return true;
            }
            let window = List::new(count, VISIBLE).window(mouse.pause_settings.first);
            let left = ROW_LEFT.floor() as i32;
            let right = (ROW_LEFT + ROW_WIDTH).ceil() as i32;
            let row = (left..=right)
                .contains(&x)
                .then_some(y - viewport_top(count))
                .filter(|&y| y >= 0)
                .map(|y| y as usize / ROW_STEP as usize)
                .filter(|&slot| slot < window.len());
            if let Some(row) = row {
                let index = row + window.start;
                system.aim_mouse.as_mut().unwrap().pause_settings.touch_x = x;
                let opens_page = custom_row(system, owner, page, index)
                    .is_some_and(|(_, row)| row.action.activates_on_press());
                system.cpu.regs[4] = (index + 1) as u32;
                // A category opens on its first click, like the native Back Control.
                system.cpu.regs[5] = u32::from(opens_page);
                system.cpu.regs[15] = game(system, ROW_TOUCHED);
                let mouse = system.aim_mouse.as_mut().unwrap();
                if opens_page && began {
                    mouse.pause_settings.ignore_held_touch = true;
                }
                if let Some(hovering) = mouse.hovering.as_mut() {
                    hovering.looked = true;
                    hovering.found = true;
                }
            } else {
                system.cpu.regs[15] = game(system, LIST_MISS);
            }
        }
        ROW_MAP => {
            if custom_list(system, r0, r1) {
                if let Some((_, row)) = custom_row(system, r0, r1, r2 as usize) {
                    let mouse = system.aim_mouse.as_ref().unwrap();
                    let (choices, value) = match row.action {
                        Action::Open(_) | Action::NativePage(_) | Action::NativeRow(_) | Action::Button(_) => (0, 0),
                        Action::Toggle(body) => (2, u32::from(!shown(mouse, body))),
                        Action::Bind(key) | Action::Step(key) => {
                            let (left, right) = value_of(key).map_or((false, false), |value| mouse.pause_settings.around[value]);
                            arrows(left, right)
                        }
                    };
                    let result = read_word(system, system.cpu.regs[13]);
                    write(system, r3, choices);
                    write(system, result, value);
                    system.cpu.regs[0] = LABEL_SLOT;
                    return_to_caller(system);
                } else if r1 == MORE_CONTROLS {
                    if let Some(row) = native_row(system, r0, r2) {
                        system.cpu.regs[2] = row;
                    }
                }
            } else if r1 == OPTIONS && r2 < OPTIONS_ROWS {
                system.cpu.regs[2] = r2 + HIDDEN_OPTIONS_ROWS;
            }
        }
        OPTIONS_ACTIVATE => {
            let page = read_word(system, r0 + OPTIONS_PAGE);
            if custom_list(system, r0, page) {
                if let Some((_, row)) = custom_row(system, r0, page, r1.wrapping_sub(1) as usize) {
                    let target = match row.action {
                        Action::Open(category) => {
                            let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
                            state.owner = r0;
                            state.page = category;
                            MORE_CONTROLS
                        }
                        Action::NativePage(target) => target,
                        Action::Button(command) => {
                            command.run(system.aim_mouse.as_mut().unwrap());
                            return_to_caller(system);
                            return true;
                        }
                        _ => return true,
                    };
                    system.cpu.regs[1] = target;
                    system.cpu.regs[2] = 1;
                    system.cpu.regs[15] = game(system, CHANGE_PAGE);
                }
            } else if page == OPTIONS && (1..=OPTIONS_ROWS).contains(&r1) {
                system.cpu.regs[1] = r1 + HIDDEN_OPTIONS_ROWS;
            } else if page == CAMERA && r1 == 0 && native_rows(system, r0) >= 5 {
                // Reticle/Camera's OK leaves Options for the pause menu
                // (0x00A02970) without a page change; opened from a page
                // of ours, it goes back there as Back (9) does.
                let state = &system.aim_mouse.as_ref().unwrap().pause_settings;
                if state.owner == r0 && state.page.native_cursor(CAMERA).is_some() {
                    system.cpu.regs[1] = 9;
                }
            }
        }
        CHANGE_PAGE => {
            let from = read_word(system, r0 + OPTIONS_PAGE);
            let native = native_rows(system, r0);
            let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
            if native >= 5 {
                state.outgoing = None;
                if from == MORE_CONTROLS && r1 == MORE_CONTROLS {
                    state.outgoing = Some((OPTIONS, state.page.parent()));
                }
                if r1 == OPTIONS {
                    let page = state.page;
                    state.return_cursor = match from {
                        // Back from a sub-page goes up to the page that opened it
                        MORE_CONTROLS if page.parent() != Page::Categories => {
                            system.cpu.regs[1] = MORE_CONTROLS;
                            state.outgoing = Some((BACK_SOURCE, page));
                            state.page = page.parent();
                            Some(page.category_cursor())
                        }
                        MORE_CONTROLS => Some(page.category_cursor()),
                        VOLUME | CAMERA if state.owner == r0 && page.native_cursor(from).is_some() => {
                            system.cpu.regs[1] = MORE_CONTROLS;
                            page.native_cursor(from)
                        }
                        VOLUME => Some(1),
                        _ => None,
                    };
                }
                state.reset_viewport();
                // CHANGE_PAGE copies the current slot, count and cursor into
                // the outgoing snapshot before setting up the destination.
                if let Some((slot, _)) = state.outgoing {
                    write(system, r0 + OPTIONS_PAGE, slot);
                }
            }
        }
        ROW_ACTIVATE => {
            if r0 == MORE_CONTROLS {
                let owner = system.cpu.regs[4];
                if custom_row(system, owner, r0, r1.wrapping_sub(1) as usize).is_some()
                    || native_row(system, owner, r1.wrapping_sub(1)).is_some()
                {
                    system.cpu.regs[15] = game(system, ACTIVATE_ALLOWED);
                }
            }
        }
        ROW_APPLY => {
            if r1 == MORE_CONTROLS {
                let Some((_, row)) = custom_row(system, r0, r1, r2.wrapping_sub(1) as usize) else {
                    return true;
                };
                match row.action {
                    Action::Toggle(body) => {
                        let mouse = system.aim_mouse.as_mut().unwrap();
                        let next = toggle_value(shown(mouse, body), r3);
                        set_shown(mouse, body, next);
                    }
                    // Left and Right have nothing to choose from
                    Action::Bind(key) => {
                        if !matches!(r3, 0 | 1) {
                            system.aim_mouse.as_mut().unwrap().pause_settings.waiting = Some(key);
                        }
                    }
                    Action::Step(key) => {
                        let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
                        let step = match r3 {
                            0 => Some(RowStep::Back),
                            1 => Some(RowStep::Forward),
                            4 | 6 | 9 => Some(RowStep::Around),
                            // a touch, in the call that found its Row: the
                            // left arrow steps back, the value and the right
                            // arrow forward, the title around
                            u32::MAX if LEFT_ARROW.contains(&state.touch_x) => Some(RowStep::Back),
                            u32::MAX if state.touch_x >= LEFT_ARROW.end => Some(RowStep::Forward),
                            u32::MAX => Some(RowStep::Around),
                            _ => None,
                        };
                        state.steps.extend(step.map(|step| (key, step)));
                    }
                    Action::Button(command) => {
                        if matches!(r3, 4 | 6 | 9 | u32::MAX) {
                            command.run(system.aim_mouse.as_mut().unwrap());
                        }
                    }
                    Action::Open(_) | Action::NativePage(_) | Action::NativeRow(_) => return true,
                }
                system.cpu.regs[0] = u32::MAX;
                return_to_caller(system);
            }
        }
        ROW_HELP => draw_help(system, r0, r1),
        FONT_TEXT | FONT_LENGTH => {
            if let Some(call) = mouse.pause_settings.font.as_ref() {
                system.cpu.regs[0] = if pc == FONT_TEXT {
                    call.text
                } else {
                    call.length
                };
                system.cpu.regs[15] = game(system, pc) + 4;
            }
        }
        FONT_QUEUE => {
            if mouse.pause_settings.font.is_some() {
                // The draw is deferred. Copy the UTF-16 into the font queue
                // before the guest stack area is used again.
                write(system, system.cpu.regs[13], 1);
            }
        }
        _ => return false,
    }
    true
}

/// Scale every quad flushed by the native Row renderer proportionally about
/// the Row's center so 7 shrunk Rows fit cleanly above the Hint strip.
pub(super) fn scale_row(system: &mut System, caller: u32) {
    let Some((_, cx, cy)) = system
        .aim_mouse
        .as_ref()
        .and_then(|mouse| mouse.pause_settings.drawing_row)
    else {
        return;
    };
    if caller == ICON_FLUSH {
        if let Some(icon) = system.aim_mouse.as_ref().unwrap().pause_settings.row_icon {
            draw_icon(system, icon);
        }
    }
    let Some((at, mut quads)) = flushed_quads(system) else {
        return;
    };
    for corner in (0..quads.len()).step_by(0x18) {
        let x = cx + (get(&quads, corner) - cx) * ROW_SCALE;
        let y = cy + (get(&quads, corner + 4) - cy) * ROW_SCALE;
        set(&mut quads, corner, x);
        set(&mut quads, corner + 4, y);
    }
    system.memory.write_bytes(at, &quads);
}

/// Replace the stock icon's quad with runs of filled pixels in the same
/// batch. Sample the solid center of the stock icon so the new silhouette
/// inherits the native tint, opacity and texture state.
fn draw_icon(system: &mut System, icon: Icon) {
    let Some((at, template)) = flushed_quads(system).filter(|(_, quads)| quads.len() == 0x60) else {
        return;
    };
    let batch = system.cpu.regs[0];
    let count = read_word(system, batch + 0x3C);
    let [left, top, right, bottom] = super::quad_bounds(&template);
    let x = (left + right) * 0.5;
    let y = (top + bottom) * 0.5;
    let center_uv = |axis: usize| (0..4).map(|i| get(&template, i * 0x18 + axis)).sum::<f32>() / 4.0;
    let (u, v) = (center_uv(0x10), center_uv(0x14));
    let pixel = (right - left).min(bottom - top) / 11.0;
    let mut quads = Vec::new();
    for [column, line, width, height] in icon.rectangles() {
        let mut quad = [0; 0x60];
        quad.copy_from_slice(&template);
        for corner in (0..quad.len()).step_by(0x18) {
            let far = usize::from(get(&template, corner) > left);
            let low = usize::from(get(&template, corner + 4) > top);
            set(&mut quad, corner, x + ((column + far * width) as f32 - 4.5) * pixel);
            set(&mut quad, corner + 4, y + ((line + low * height) as f32 - 3.5) * pixel);
            set(&mut quad, corner + 0x10, u);
            set(&mut quad, corner + 0x14, v);
        }
        quads.extend_from_slice(&quad);
    }
    let capacity = super::sprite_batch::capacity(system, batch);
    let frame = system.frames;
    let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
    let room = match state.slide {
        Slide::None => capacity.saturating_sub(PAGE_SPRITES),
        Slide::In => capacity.saturating_sub(SLIDE_SPRITES),
        // there is only room for one page's, and this one is gone in a moment
        Slide::Out => 0,
    };
    if state.icon_sprites.0 != frame {
        state.icon_sprites = (frame, 0);
    }
    let more = quads.len() as u32 / 0x60 - 1;
    if state.icon_sprites.1 + more > room || !system.memory.is_writable(at, quads.len() as u32) {
        // no icon is better than another's
        quads.clear();
    } else {
        state.icon_sprites.1 += more;
    }
    system.memory.write_bytes(at, &quads);
    write(system, batch + 0x38, at + quads.len() as u32);
    write(system, batch + 0x3C, count.saturating_sub(1) + quads.len() as u32 / 0x60);
}

/// An icon was on a hidden copy of the List, and its sprites are free again.
pub(super) fn icon_hidden(system: &mut System, sprites: u32) {
    let used = &mut system.aim_mouse.as_mut().unwrap().pause_settings.icon_sprites.1;
    *used = used.saturating_sub(sprites.saturating_sub(1));
}

/// Resize the Options band quad to match the scaled visible Rows, then
/// extend the batch with the scrollbar when the List overflows.
pub(super) fn draw_band_and_scrollbar(system: &mut System) {
    let Some((band_rows, draw_bar, thumb)) = system.aim_mouse.as_mut().map(|mouse| {
        let state = &mut mouse.pause_settings;
        let band_rows = state.band_rows;
        let draw_bar = std::mem::take(&mut state.draw_scrollbar) && state.last_start() > 0;
        (band_rows, draw_bar, state.thumb())
    }) else {
        return;
    };
    let Some((at, mut template)) = flushed_quads(system).filter(|(_, quads)| quads.len() == 0x60) else {
        return;
    };
    let band = super::quad_bounds(&template);
    if band[2] <= band[0] || band[3] <= band[1] {
        return;
    }
    if let Some(vis) = band_rows.filter(|&vis| vis > 0) {
        let half = vis as f32 * ROW_STEP * 0.5 + 3.0;
        let new_top = LIST_CENTER_Y - half;
        let new_bottom = LIST_CENTER_Y + half;
        for corner in (0..0x60).step_by(0x18) {
            let bottom = get(&template, corner + 4) > band[1];
            set(&mut template, corner + 4, if bottom { new_bottom } else { new_top });
        }
        system.memory.write_bytes(at, &template);
    }
    if !draw_bar {
        return;
    }
    let [_, thumb_y, _, thumb_height] = thumb;
    let batch = system.cpu.regs[0];
    let end = read_word(system, batch + 0x38);
    let count = read_word(system, batch + 0x3C);
    if count.saturating_add(2) > super::sprite_batch::capacity(system, batch)
        || !system.memory.is_writable(end, 0xC0)
    {
        return;
    }
    let [left, top, width, height] = SCROLLBAR;
    let band = super::quad_bounds(&template);
    let opacity = template[15];
    let mut quad = [0; 0x60];
    for (index, (y, height, color)) in [
        (top, height, 0x606060u32),
        (thumb_y, thumb_height, 0xC0C0C0),
    ]
    .into_iter()
    .enumerate()
    {
        quad.copy_from_slice(&template);
        for at in (0..0x60).step_by(0x18) {
            let right = get(&template, at) > band[0];
            let bottom = get(&template, at + 4) > band[1];
            set(&mut quad, at, left + if right { width } else { 0.0 });
            set(&mut quad, at + 4, y + if bottom { height } else { 0.0 });
            quad[at + 12..at + 16]
                .copy_from_slice(&(color | u32::from(opacity) << 24).to_le_bytes());
        }
        system.memory.write_bytes(end + index as u32 * 0x60, &quad);
    }
    write(system, batch + 0x38, end + 0xC0);
    write(system, batch + 0x3C, count + 2);
}

fn toggle_value(enabled: bool, input: u32) -> bool {
    match input {
        0 => true,
        1 => false,
        4 | 6 | 9 | u32::MAX => !enabled,
        _ => enabled,
    }
}

impl AimMouse {
    /// The text a Row of `BINDING_ROWS` or `SETTING_ROWS` shows, from the
    /// frontend.
    pub fn set_row_text(&mut self, key: &str, text: &str) {
        let Some(index) = value_of(key) else { return };
        let value = &mut self.pause_settings.values[index];
        if !text.chars().take(VALUE_LENGTH).eq(value.chars()) {
            *value = text.chars().take(VALUE_LENGTH).collect();
        }
    }

    /// Whether a Row of `SETTING_ROWS` has a value before the one it shows
    /// and one after it: each has its arrow on the Row.
    pub fn set_row_arrows(&mut self, key: &str, before: bool, after: bool) {
        if let Some(index) = value_of(key) {
            self.pause_settings.around[index] = (before, after);
        }
    }

    /// Open a frontend window without changing the game’s current page or Cursor.
    pub fn take_pause_command(&mut self) -> Option<Command> {
        self.pause_settings.command.take()
    }

    /// The steps the player gave the Rows of `SETTING_ROWS` since last asked,
    /// oldest first, each by its Row's key.
    pub fn take_row_steps(&mut self) -> Vec<(&'static str, RowStep)> {
        std::mem::take(&mut self.pause_settings.steps)
    }

    /// The Row the player picked to give a new value, by its key: the pause
    /// menu takes no input until `end_row_wait`.
    pub fn waiting_row(&self) -> Option<&'static str> {
        self.pause_settings.waiting
    }

    /// Gives the pause menu its input back.
    pub fn end_row_wait(&mut self) {
        self.pause_settings.waiting = None;
    }

    pub fn take_changed_flick_to_dash(&mut self) -> Option<bool> {
        std::mem::take(&mut self.pause_settings.flick_to_dash_changed)
            .then_some(self.flick_to_dash)
    }

    /// Flick to Dash set in the game's menus, for the frontend to save
    pub(super) fn set_flick_to_dash(&mut self, on: bool) {
        self.flick_to_dash = on;
        self.pause_settings.flick_to_dash_changed = true;
    }
}

fn return_to_caller(system: &mut System) {
    let return_address = system.cpu.regs[14];
    system.cpu.cpsr.thumb = return_address & 1 != 0;
    system.cpu.regs[15] = return_address & !1;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// the boxes More Controls holds on the USA Solo Pause (Chapter 17)
    const NATIVE: [[f32; 4]; 16] = [
        [401.0, 1.0, 47.4, 15.0], [1.0, 49.0, 130.8, 15.0], [133.0, 49.0, 95.4, 15.0], [229.0, 49.0, 45.6, 15.0],
        [276.0, 49.0, 85.8, 15.0], [1.0, 89.0, 75.0, 15.0], [77.0, 89.0, 78.6, 15.0], [157.0, 89.0, 63.6, 15.0],
        [222.0, 89.0, 48.6, 15.0], [272.0, 89.0, 54.6, 15.0], [328.0, 89.0, 53.4, 15.0], [382.0, 89.0, 17.1, 14.75],
        [400.0, 89.0, 18.9, 14.75], [420.0, 89.0, 36.6, 14.75], [1.0, 109.0, 36.6, 14.75], [9.0, 1.0, 226.2, 29.4],
    ];

    fn assert_apart(places: &[(f32, f32); TEXT_COUNT], titles: &[usize], native: &[[f32; 4]]) {
        let apart = |a: [f32; 4], b: [f32; 4]| a[0] + a[2] <= b[0] || b[0] + b[2] <= a[0] || a[1] + a[3] <= b[1] || b[1] + b[3] <= a[1];
        for (i, &index) in titles.iter().enumerate() {
            let title = title_box(index, places[index]);
            assert!(title[0] + title[2] <= ATLAS_SIZE.0 && title[1] + title[3] <= ATLAS_SIZE.1, "{title:?} inside");
            assert!(native.iter().chain([&HELP_BAND]).all(|&native| apart(title, native)), "{title:?} clear of the native boxes");
            assert!(
                titles[i + 1..].iter().all(|&other| apart(title, title_box(other, places[other]))),
                "{title:?} clear of the other titles"
            );
        }
    }

    #[test]
    fn every_child_has_one_way_in_and_a_way_back_to_options() {
        for child in TITLE_PAGES.into_iter().skip(1) {
            let links = titles().filter(|row| matches!(row.action, Action::Open(target) if target == child));
            assert_eq!(links.count(), 1, "{child:?} needs exactly one parent Row");
            let mut page = child;
            for _ in TITLE_PAGES {
                if page == Page::Categories {
                    break;
                }
                let parent = page.parent();
                let index = page.category_cursor() as usize - 1;
                assert!(matches!(parent.rows()[index].action, Action::Open(target) if target == page));
                page = parent;
            }
            assert_eq!(page, Page::Categories, "cycle above {child:?}");
        }
    }

    #[test]
    fn every_page_fits_beside_its_parent_in_the_atlas() {
        for page in TITLE_PAGES {
            let wanted = wanted_titles(&[page], true);
            let (places, to_draw) = plan_titles(&NATIVE, &[(0.0, 0.0); TEXT_COUNT], &[], &wanted, &[]).expect("room for the page");
            assert_eq!(to_draw, wanted);
            assert_apart(&places, &wanted, &NATIVE);
        }
    }

    /// the widths of the text the font drew on the USA Solo Pause
    #[test]
    fn a_titles_box_holds_its_text() {
        for (title, drawn) in [
            ("HUD", 28.8), ("Aim", 23.4), ("Volume", 45.6), ("System", 45.0), ("Filter", 31.8), ("Mute", 31.8), ("Hearts", 40.2),
            ("Accessibility", 75.6), ("Wi-Fi Icon", 61.8), ("Dead Zone", 65.4), ("Field of View", 78.6), ("Camera Distance", 103.8),
            ("Invert Mouse X", 91.8), ("Invert Gyro Y", 79.2), ("Battery Display", 93.0), ("Autosave Icon", 85.2),
            ("Land Mouse Sensitivity", 142.2), ("Air Stick Sensitivity", 118.2), ("Screen Layout", 87.0), ("Reticle/Camera", 95.4),
        ] {
            let width = title_width(title);
            let room: f32 = drawn + 2.0;
            assert!((room.min(TITLE_WIDEST)..room + 10.0).contains(&width), "{title}: {width} for {drawn}");
        }
    }

    #[test]
    fn opening_a_page_keeps_the_categories_where_they_are() {
        let categories = wanted_titles(&[Page::Categories], true);
        let (mut places, to_draw) = plan_titles(&NATIVE, &[(0.0, 0.0); TEXT_COUNT], &[], &categories, &[]).unwrap();
        let mut drawn = still_drawn(&places, &[], &to_draw);
        for page in [Page::Controls, Page::Gameplay, Page::Hud, Page::Audio, Page::Display, Page::System, Page::Controls] {
            let wanted = wanted_titles(&[page], true);
            let before = places;
            let (next, to_draw) = plan_titles(&NATIVE, &places, &drawn, &wanted, &[]).expect("room for the page");
            assert!(to_draw.iter().all(|index| !categories.contains(index)), "{to_draw:?} redraws a category");
            for &index in &categories {
                assert_eq!(next[index], before[index], "category {index} moved");
            }
            drawn = still_drawn(&next, &drawn, &to_draw);
            places = next;
            assert!(wanted.iter().all(|index| drawn.contains(index)));
            assert_apart(&places, &wanted, &NATIVE);
            // nothing to draw on the next frame
            assert!(plan_titles(&NATIVE, &places, &drawn, &wanted, &[]).unwrap().1.is_empty());
        }
    }

    #[test]
    fn back_from_a_sub_page_needs_no_redraw() {
        for sub in TITLE_PAGES.into_iter().filter(|page| page.parent() == Page::Controls) {
            let wanted = wanted_titles(&[sub], true);
            let (places, to_draw) = plan_titles(&NATIVE, &[(0.0, 0.0); TEXT_COUNT], &[], &wanted, &[]).unwrap();
            let drawn = still_drawn(&places, &[], &to_draw);
            // both pages show while they slide
            let sliding = wanted_titles(&[sub, sub.parent()], false);
            assert!(plan_titles(&NATIVE, &places, &drawn, &sliding, &[]).unwrap().1.is_empty(), "{sub:?} back redraws");
            // then the categories come back, for the next Back, over the
            // page left and never over the one shown
            let settled = wanted_titles(&[sub.parent()], true);
            let (next, to_draw) = plan_titles(&NATIVE, &places, &drawn, &settled, &[]).unwrap();
            assert_eq!(to_draw, page_texts(Page::Categories).collect::<Vec<_>>());
            assert!(page_texts(sub.parent()).all(|index| next[index] == places[index]));
            assert_apart(&next, &settled, &NATIVE);
        }
    }

    #[test]
    fn late_more_controls_native_boxes_never_cover_an_options_title() {
        // First visit to Options only has the y=1 and y=49 native slots populated; More Controls' y=89/y=109 slots are empty.
        let options_only: Vec<[f32; 4]> = NATIVE.iter().copied().filter(|b| b[1] < 80.0).collect();
        for page in TITLE_PAGES {
            let wanted = wanted_titles(&[page], true);
            let (initial, to_draw) = plan_titles(&options_only, &[(0.0, 0.0); TEXT_COUNT], &[], &wanted, &[]).expect("initial packing");
            let drawn = still_drawn(&initial, &[], &to_draw);
            // More Controls then fills the rest of NATIVE (y=89, y=109): nothing moves
            let (repacked, to_draw) = plan_titles(&NATIVE, &initial, &drawn, &wanted, &[]).expect("repack");
            assert!(to_draw.is_empty(), "{page:?} redraws {to_draw:?}");
            assert_eq!(repacked, initial);
        }
    }

    #[test]
    fn a_native_box_over_a_title_redraws_only_that_title() {
        let wanted = wanted_titles(&[Page::Hud], true);
        let (initial, to_draw) = plan_titles(&NATIVE, &[(0.0, 0.0); TEXT_COUNT], &[], &wanted, &[]).unwrap();
        let drawn = still_drawn(&initial, &[], &to_draw);
        let covered = wanted[3];
        let mut used = NATIVE.to_vec();
        used.push(title_box(covered, initial[covered]));
        let (repacked, to_draw) = plan_titles(&used, &initial, &drawn, &wanted, &[]).expect("repack");
        assert_eq!(to_draw, vec![covered]);
        for &index in &wanted {
            if index != covered {
                assert_eq!(repacked[index], initial[index], "uncovered title {index} moved");
            }
        }
        assert_apart(&repacked, &wanted, &used);
    }

    #[test]
    fn options_keeps_the_native_actions_for_volume_and_more_controls() {
        let mut system = System::new(crate::Config::default());
        let owner = 0x1400_0000;
        system.memory.map(
            owner,
            0x2000_0000,
            0x1000,
            crate::memory::Permission::RW,
            crate::memory::MemoryState::Private,
        );
        system.aim_mouse = Some(AimMouse::default());
        write(&mut system, owner + PAUSE_STATE, 7);
        write(&mut system, owner + OPTIONS_PAGE, OPTIONS);
        write(&mut system, owner, 0x20000);

        for (count, cursor, expected) in [(4, 0, 0), (4, 1, 1), (4, 2, 1), (4, 3, 1), (4, 4, 2), (3, 2, 1), (3, 3, 2)] {
            write(&mut system, owner + ROW_COUNT, count);
            write(&mut system, owner + PAUSE_CURSOR, cursor);
            update(&mut system, owner);
            assert_eq!(read_word(&mut system, owner + ROW_COUNT), 2);
            assert_eq!(read_word(&mut system, owner + PAUSE_CURSOR), expected);
        }

        for (cursor, native) in [(0, 0), (1, 3), (2, 4)] {
            system.cpu.regs[..2].copy_from_slice(&[owner, cursor]);
            assert!(apply(&mut system, OPTIONS_ACTIVATE));
            assert_eq!(system.cpu.regs[1], native);
        }
    }

    #[test]
    fn native_submenus_keep_the_original_row_indices() {
        for native in [5, 6] {
            let gameplay: Vec<usize> = (0..Page::Gameplay.visible_count(native))
                .filter_map(|i| match Page::Gameplay.visible_row(native, i)?.1.action {
                    Action::NativeRow(idx) => Some(idx),
                    _ => None,
                })
                .collect();
            assert_eq!(gameplay, [0, 1, 2, 3]);
            let audio_native: Vec<(usize, usize)> = (0..Page::Audio.visible_count(native))
                .filter_map(|i| match Page::Audio.visible_row(native, i)?.1.action {
                    Action::NativeRow(idx) => Some((i, idx)),
                    _ => None,
                })
                .collect();
            if native == 5 {
                assert_eq!(audio_native, [(3, 4)]);
                assert_eq!(Page::Audio.visible_count(native), 4);
            } else {
                assert_eq!(audio_native, [(3, 4), (4, 5)]);
                assert_eq!(Page::Audio.visible_count(native), 5);
            }
            assert_eq!(Page::Controls.visible_count(native), 6);
        }
        assert_eq!(Page::Categories.visible_count(4), 4);
        assert!(Page::Categories.visible_row(4, 0).is_none());
    }

    #[test]
    fn back_from_a_controls_page_returns_to_controls_then_options() {
        let mut system = System::new(crate::Config::default());
        let owner = 0x1400_0000;
        system.memory.map(owner, 0x2000_0000, 0x1000, crate::memory::Permission::RW, crate::memory::MemoryState::Private);
        // a Solo pause: five native More Controls rows
        write(&mut system, owner, 0);
        let mut mouse = AimMouse::default();
        mouse.pause_settings.owner = owner;
        mouse.pause_settings.page = Page::Camera;
        system.aim_mouse = Some(mouse);
        let back = |system: &mut System, from: u32| {
            write(system, owner + OPTIONS_PAGE, from);
            system.cpu.regs[..2].copy_from_slice(&[owner, OPTIONS]);
            assert!(apply(system, CHANGE_PAGE));
            let state = &mut system.aim_mouse.as_mut().unwrap().pause_settings;
            (system.cpu.regs[1], state.page, state.return_cursor.take())
        };
        for (cursor, child) in [
            (1, Page::Bindings),
            (2, Page::Mouse),
            (3, Page::Controller),
            (4, Page::Gyro),
            (5, Page::Movement),
            (6, Page::Camera),
        ] {
            system.aim_mouse.as_mut().unwrap().pause_settings.page = Page::Controls;
            write(&mut system, owner + OPTIONS_PAGE, MORE_CONTROLS);
            system.cpu.regs[..2].copy_from_slice(&[owner, cursor]);
            assert!(apply(&mut system, OPTIONS_ACTIVATE));
            assert_eq!(system.cpu.regs[1], MORE_CONTROLS);
            assert!(apply(&mut system, CHANGE_PAGE));
            let source = read_word(&mut system, owner + OPTIONS_PAGE);
            assert!(source < system.cpu.regs[1]);
            assert_eq!(list_page(&system, owner, source), Page::Controls);
            assert_eq!(list_page(&system, owner, MORE_CONTROLS), child);

            assert_eq!(back(&mut system, MORE_CONTROLS), (MORE_CONTROLS, Page::Controls, Some(cursor)));
            let source = read_word(&mut system, owner + OPTIONS_PAGE);
            assert!(source > system.cpu.regs[1]);
            assert!(custom_list(&mut system, owner, source));
            assert_eq!(count(&mut system, owner, source), child.rows().len());
            assert_eq!(list_page(&system, owner, source), child);
            assert_eq!(list_page(&system, owner, MORE_CONTROLS), Page::Controls);
        }
        // Controls' Back goes to Options, on the Controls row (1)
        assert_eq!(back(&mut system, MORE_CONTROLS), (OPTIONS, Page::Controls, Some(1)));
        assert_eq!(list_page(&system, owner, OPTIONS), Page::Categories);
        assert!(!custom_list(&mut system, owner, BACK_SOURCE));
        // the native Reticle/Camera page goes back to Camera, on its row
        system.aim_mouse.as_mut().unwrap().pause_settings.page = Page::Camera;
        assert_eq!(back(&mut system, CAMERA), (MORE_CONTROLS, Page::Camera, Some(1)));
        // the native Volume page goes back to Audio, on its row
        system.aim_mouse.as_mut().unwrap().pause_settings.page = Page::Audio;
        assert_eq!(back(&mut system, VOLUME), (MORE_CONTROLS, Page::Audio, Some(1)));
    }

    #[test]
    fn flick_to_dash_row_updates_the_live_setting_and_reports_the_change_once() {
        let mut system = System::new(crate::Config::default());
        let owner = 0x1400_0000;
        system.memory.map(
            owner,
            0x2000_0000,
            0x1000,
            crate::memory::Permission::RW,
            crate::memory::MemoryState::Private,
        );
        let mut mouse = AimMouse::default();
        mouse.pause_settings.owner = owner;
        mouse.pause_settings.page = Page::Movement;
        assert!(mouse.flick_to_dash);
        system.aim_mouse = Some(mouse);

        system.cpu.regs[..4].copy_from_slice(&[owner, MORE_CONTROLS, 1, 4]);
        assert!(apply(&mut system, ROW_APPLY));
        let mouse = system.aim_mouse.as_mut().unwrap();
        assert!(!mouse.flick_to_dash);
        assert_eq!(mouse.take_changed_flick_to_dash(), Some(false));
        assert_eq!(mouse.take_changed_flick_to_dash(), None);
    }

    #[test]
    fn each_row_shares_a_generated_rows_setting() {
        let mut settings = super::super::RowSettings::default();
        for row in TITLE_PAGES.into_iter().flat_map(Page::rows) {
            if let Action::Toggle(body) = row.action {
                if body == "flick" { continue; } // Live input flag, tested separately.
                assert!(settings.value(body).is_some(), "{body}");
                settings.set_value(body, false);
            }
        }
        // every Pause toggle has its Row (motion_control stays for Main Menu's Controls)
        assert_eq!(settings, super::super::RowSettings {
            show_fps: false, motion_control: false, health: false, score: false, battery: false, wifi: false, view: false,
            autosave: false, portraits: false, special_orb: false, powers: false, hearts: false, walk_by_default: false,
            mouse_acceleration: false, mouse_invert_x: false, mouse_invert_y: false, stick_invert_x: false, stick_invert_y: false,
            gyro_invert_x: false, gyro_invert_y: false, modern_aiming: false, aim_assist: false,
            mute: false, dual_screen: false, integer_scale: false,
        });
    }

    /// every setting with a value has one Row, and every Row a value to show
    #[test]
    fn each_setting_row_is_on_one_page() {
        let mut keys: Vec<&str> = titles().filter_map(|row| if let Action::Step(key) = row.action { Some(key) } else { None }).collect();
        let mut settings = SETTING_ROWS.to_vec();
        keys.sort_unstable();
        settings.sort_unstable();
        keys.dedup();
        assert_eq!(keys, settings);
        for value in 0..VALUE_COUNT {
            assert_eq!(titles().filter(|row| value_index(row.action) == Some(TITLE_COUNT + value)).count(), 1, "value {value}");
        }
    }

    fn page_system(page: Page) -> (System, u32) {
        let mut system = System::new(crate::Config::default());
        let owner = 0x1400_0000;
        system.memory.map(owner, 0x2000_0000, 0x1000, crate::memory::Permission::RW, crate::memory::MemoryState::Private);
        let mut mouse = AimMouse::default();
        mouse.pause_settings.owner = owner;
        mouse.pause_settings.page = page;
        system.aim_mouse = Some(mouse);
        (system, owner)
    }

    #[test]
    fn custom_hints_follow_the_selection_and_release_the_native_slot() {
        let (mut system, owner) = page_system(Page::Mouse);
        let select = |system: &mut System, index| {
            system.cpu.regs[0] = owner;
            system.cpu.regs[1] = index;
            system.cpu.regs[13] = owner + 0xFF0;
            system.cpu.regs[14] = 0x00A05A40;
            system.cpu.regs[15] = ROW_HELP;
            assert!(apply(system, ROW_HELP));
        };
        write(&mut system, owner + OPTIONS_PAGE, MORE_CONTROLS);
        for selection in [1, 2] {
            select(&mut system, selection);
            assert_eq!(system.cpu.regs[15], FONT);
            let state = &system.aim_mouse.as_ref().unwrap().pause_settings;
            let call = state.font.as_ref().unwrap();
            let row = MOUSE_ROWS[selection as usize - 1];
            let expected: Vec<_> = row.hint.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            let (at, len) = (call.text, call.length as usize);
            let mut actual = vec![0; len];
            system.memory.read_bytes(at, &mut actual);
            assert_eq!(actual, expected);

            system.cpu.regs[0] = 1;
            system.cpu.regs[15] = ROW_HELP;
            assert!(apply(&mut system, ROW_HELP));
            assert_eq!(read_word(&mut system, owner + HELP_SELECTION), HELP_SLOT);
            select(&mut system, selection);
            assert_eq!(system.cpu.regs[15], 0x00A05A40);
        }

        write(&mut system, owner + OPTIONS_PAGE, CAMERA);
        select(&mut system, 3);
        assert_eq!(system.cpu.regs[15], ROW_HELP);
        assert_eq!(system.cpu.regs[1], 3);
        assert_eq!(read_word(&mut system, owner + HELP_SELECTION), u32::MAX);
    }

    /// two values changing at once, as a swap does, keep every other text
    /// where it is, and find boxes clear of the ones still shown
    #[test]
    fn changed_values_move_no_other_text() {
        let wanted = wanted_titles(&[Page::Bindings], true);
        let (places, to_draw) = plan_titles(&NATIVE, &[(0.0, 0.0); TEXT_COUNT], &[], &wanted, &[]).unwrap();
        let drawn = still_drawn(&places, &[], &to_draw);
        for value in 0..BINDING_ROWS.len() {
            let changed = [TITLE_COUNT + value, TITLE_COUNT + (value + 1) % BINDING_ROWS.len()];
            let left: Vec<usize> = drawn.iter().copied().filter(|index| !changed.contains(index)).collect();
            let leaving = changed.map(|index| title_box(index, places[index]));
            let (next, to_draw) = plan_titles(&NATIVE, &places, &left, &wanted, &leaving).unwrap();
            assert_eq!(to_draw.len(), 2);
            assert!(left.iter().all(|&index| next[index] == places[index]));
            assert!(changed.iter().all(|&index| leaving.iter().all(|&old| !boxes_overlap(title_box(index, next[index]), old))));
            assert_apart(&next, &wanted, &NATIVE);
        }
    }

    #[test]
    fn a_binding_row_shows_one_choice_from_the_value_slot() {
        let (mut system, owner) = page_system(Page::Bindings);
        let stack = owner + 0xF00;
        write(&mut system, stack, stack + 8);
        system.cpu.regs[..4].copy_from_slice(&[owner, MORE_CONTROLS, 0, stack + 4]);
        system.cpu.regs[13] = stack;
        assert!(apply(&mut system, ROW_MAP));
        assert_eq!((read_word(&mut system, stack + 4), read_word(&mut system, stack + 8)), (1, 0));

        // the Row borrows both slots, and gives them back once drawn
        let boxes = [LABEL_SLOT, VALUE_SLOT].map(|slot| atlas_uv(owner, slot));
        for addr in boxes {
            write(&mut system, addr, 7);
        }
        let mouse = system.aim_mouse.as_mut().unwrap();
        mouse.set_row_text("attack", "RT");
        mouse.pause_settings.titles[title_index(Page::Bindings, 0)] = [1; 16];
        mouse.pause_settings.titles[TITLE_COUNT] = [2; 16];
        system.cpu.regs[..6].copy_from_slice(&[owner, 0, 0, 0, 0, BINDING_ROWS.len() as u32]);
        system.cpu.regs[9] = MORE_CONTROLS;
        assert!(apply(&mut system, ROW_DRAW));
        assert_eq!(boxes.map(|addr| read_word(&mut system, addr)), [0x0101_0101, 0x0202_0202]);
        assert!(apply(&mut system, ROW_DRAWN));
        assert_eq!(boxes.map(|addr| read_word(&mut system, addr)), [7, 7]);
    }

    #[test]
    fn using_a_binding_row_waits_for_the_frontend() {
        let (mut system, owner) = page_system(Page::Bindings);
        let used = |system: &mut System, input: u32| {
            system.cpu.regs[..4].copy_from_slice(&[owner, MORE_CONTROLS, 3, input]);
            assert!(apply(system, ROW_APPLY));
            system.aim_mouse.as_ref().unwrap().waiting_row()
        };
        // Left and Right choose nothing
        assert_eq!(used(&mut system, 0), None);
        assert_eq!(used(&mut system, 1), None);
        // A, and a touch (cursor 3 is row index 2: Dodge)
        assert_eq!(used(&mut system, 4), Some("dodge"));
        let mouse = system.aim_mouse.as_mut().unwrap();
        assert!(mouse.pause_settings.ignore_touch(true, true), "a touch is not the menu's while it waits");
        mouse.end_row_wait();
        assert!(!mouse.pause_settings.ignore_touch(true, true));
        assert_eq!(used(&mut system, u32::MAX), Some("dodge"));
        // leaving Options gives it up
        write(&mut system, owner + PAUSE_STATE, 2);
        update(&mut system, owner);
        assert_eq!(system.aim_mouse.as_ref().unwrap().waiting_row(), None);
    }

    #[test]
    fn a_long_value_is_cut_to_what_the_font_call_holds() {
        let mut mouse = AimMouse::default();
        mouse.set_row_text("pause", "a very long value of thirty characters");
        assert_eq!(mouse.pause_settings.values[BINDING_ROWS.len() - 1].len(), VALUE_LENGTH);
    }

    /// a setting's value changes again and again while a direction is held:
    /// it always finds a box clear of the one it leaves, and nothing else
    /// on its page is drawn again
    #[test]
    fn a_stepped_value_moves_no_other_text_on_any_page() {
        for page in TITLE_PAGES {
            let wanted = wanted_titles(&[page], true);
            let (mut places, to_draw) = plan_titles(&NATIVE, &[(0.0, 0.0); TEXT_COUNT], &[], &wanted, &[]).unwrap();
            let drawn = still_drawn(&places, &[], &to_draw);
            for index in page_texts(page).filter(|&index| index >= TITLE_COUNT) {
                for _ in 0..4 {
                    let left: Vec<usize> = drawn.iter().copied().filter(|&other| other != index).collect();
                    let leaving = [title_box(index, places[index])];
                    let (next, to_draw) = plan_titles(&NATIVE, &places, &left, &wanted, &leaving).unwrap();
                    assert_eq!(to_draw, [index], "{page:?}");
                    assert!(left.iter().all(|&other| next[other] == places[other]), "{page:?}");
                    assert!(!boxes_overlap(title_box(index, next[index]), leaving[0]), "{page:?} has no spare box");
                    assert_apart(&next, &wanted, &NATIVE);
                    places = next;
                }
            }
        }
    }

    #[test]
    fn buttons_request_the_frontend_once_and_keep_the_page() {
        for command in [Command::Mods, Command::PcSettings] {
            let (mut system, owner) = page_system(Page::System);
            write(&mut system, owner + OPTIONS_PAGE, MORE_CONTROLS);
            let slot = Page::System.rows().iter().position(|r| matches!(r.action, Action::Button(c) if c == command)).unwrap() as u32 + 1;
            system.cpu.regs[..2].copy_from_slice(&[owner, slot]);
            assert!(apply(&mut system, OPTIONS_ACTIVATE));
            let mouse = system.aim_mouse.as_mut().unwrap();
            assert_eq!(mouse.take_pause_command(), Some(command));
            assert_eq!(mouse.take_pause_command(), None);
            assert_eq!(mouse.pause_settings.page, Page::System);
            for input in [0, 1, 4, u32::MAX] {
                system.cpu.regs[..4].copy_from_slice(&[owner, MORE_CONTROLS, slot, input]);
                assert!(apply(&mut system, ROW_APPLY));
                assert_eq!(system.aim_mouse.as_mut().unwrap().take_pause_command(), (input > 1).then_some(command));
            }
        }
    }

    #[test]
    fn a_setting_row_asks_the_frontend_for_each_step() {
        let (mut system, owner) = page_system(Page::Mouse);
        for input in [0, 1, 4, u32::MAX, 2] {
            system.cpu.regs[..4].copy_from_slice(&[owner, MORE_CONTROLS, 2, input]);
            assert!(apply(&mut system, ROW_APPLY));
        }
        let mouse = system.aim_mouse.as_mut().unwrap();
        let key = "land_mouse_sensitivity";
        assert_eq!(mouse.take_row_steps(), [(key, RowStep::Back), (key, RowStep::Forward), (key, RowStep::Around), (key, RowStep::Around)]);
        assert!(mouse.take_row_steps().is_empty());
        assert_eq!(mouse.waiting_row(), None);
    }

    /// a click on the left arrow steps back, on the value or the right arrow
    /// forward, and on the title around, as A does
    #[test]
    fn a_click_steps_the_way_of_the_arrow_it_lands_on() {
        let (mut system, owner) = page_system(Page::Mouse);
        let key = "land_mouse_sensitivity";
        for (x, expected) in [(LEFT_ARROW.start - 1, RowStep::Around), (LEFT_ARROW.start, RowStep::Back), (LEFT_ARROW.end - 1, RowStep::Back), (LEFT_ARROW.end, RowStep::Forward), (260, RowStep::Forward), (80, RowStep::Around)] {
            system.aim_mouse.as_mut().unwrap().pause_settings.touch_x = x;
            system.cpu.regs[..4].copy_from_slice(&[owner, MORE_CONTROLS, 2, u32::MAX]);
            assert!(apply(&mut system, ROW_APPLY));
            assert_eq!(system.aim_mouse.as_mut().unwrap().take_row_steps(), [(key, expected)], "x {x}");
        }
        // A goes around, wherever the last touch was
        system.aim_mouse.as_mut().unwrap().pause_settings.touch_x = LEFT_ARROW.start;
        system.cpu.regs[..4].copy_from_slice(&[owner, MORE_CONTROLS, 2, 4]);
        assert!(apply(&mut system, ROW_APPLY));
        assert_eq!(system.aim_mouse.as_mut().unwrap().take_row_steps(), [(key, RowStep::Around)]);
    }

    /// the arrows follow the values around the one shown, and the text is
    /// lent to the slot the renderer reads for them
    #[test]
    fn a_setting_rows_arrows_follow_its_value() {
        let (mut system, owner) = page_system(Page::Mouse);
        let stack = owner + 0xF00;
        write(&mut system, stack, stack + 8);
        let value = value_of("air_mouse_sensitivity").unwrap();
        for (before, after, expected) in [(false, true, (3, 0)), (true, true, (3, 1)), (true, false, (3, 2)), (false, false, (1, 0))] {
            let mouse = system.aim_mouse.as_mut().unwrap();
            mouse.set_row_text("air_mouse_sensitivity", "0.50");
            mouse.set_row_arrows("air_mouse_sensitivity", before, after);
            mouse.pause_settings.titles[TITLE_COUNT + value] = [2; 16];
            system.cpu.regs[..4].copy_from_slice(&[owner, MORE_CONTROLS, 0, stack + 4]);
            system.cpu.regs[13] = stack;
            assert!(apply(&mut system, ROW_MAP));
            assert_eq!((read_word(&mut system, stack + 4), read_word(&mut system, stack + 8)), expected);
            let slot = atlas_uv(owner, VALUE_SLOT + expected.1);
            write(&mut system, slot, 7);
            system.cpu.regs[..6].copy_from_slice(&[owner, 0, 0, 0, 0, Page::Mouse.rows().len() as u32]);
            system.cpu.regs[9] = MORE_CONTROLS;
            assert!(apply(&mut system, ROW_DRAW));
            assert_eq!(read_word(&mut system, slot), 0x0202_0202);
            assert!(apply(&mut system, ROW_DRAWN));
            assert_eq!(read_word(&mut system, slot), 7);
        }
    }

    /// both screens' Lists have their icons within what the batch has left
    #[test]
    fn a_sliding_page_has_room_for_its_icons() {
        for page in TITLE_PAGES {
            let sprites: Vec<u32> = page.rows().iter().filter_map(|row| row.icon).map(|icon| icon.rectangles().len() as u32 - 1).collect();
            let most = sprites.windows(VISIBLE.min(sprites.len()).max(1)).map(|shown| shown.iter().sum::<u32>() * 2).max().unwrap_or(0);
            assert!(most <= 400 - SLIDE_SPRITES, "{page:?} needs {most}");
        }
    }

    /// a sprite for each filled pixel, and none twice
    #[test]
    fn an_icons_rectangles_are_its_pixels() {
        for icon in TITLE_PAGES.iter().flat_map(|page| page.rows()).filter_map(|row| row.icon) {
            let mut covered = [[0; 9]; 7];
            for [left, top, width, height] in icon.rectangles() {
                covered[top..top + height].iter_mut().for_each(|line| line[left..left + width].iter_mut().for_each(|pixel| *pixel += 1));
            }
            let pixels = icon.pixels().map(|line| std::array::from_fn::<_, 9, _>(|i| i32::from(line.as_bytes().get(i) == Some(&b'#'))));
            assert_eq!(covered, pixels);
        }
    }

    /// every way through the pages, from Options and back: a text still
    /// shown is never drawn again, so none blinks as a page slides
    #[test]
    fn no_route_through_the_pages_redraws_a_shown_text() {
        let routes = |page: Page| {
            let children = page.rows().iter().filter_map(|row| if let Action::Open(child) = row.action { Some(child) } else { None });
            let back = (page != Page::Categories).then(|| page.parent());
            children.filter(|child| TITLE_PAGES.contains(child)).chain(back).collect::<Vec<_>>()
        };
        let mut pending = vec![(vec![Page::Categories], [(0.0, 0.0); TEXT_COUNT], Vec::new())];
        while let Some((route, mut places, mut drawn)) = pending.pop() {
            let page = *route.last().unwrap();
            let mut show = |lists: &[Page], settled: bool, shown: &[usize]| {
                let wanted = wanted_titles(lists, settled);
                let (next, to_draw) = plan_titles(&NATIVE, &places, &drawn, &wanted, &[]).unwrap_or_else(|| panic!("{route:?} has no room"));
                assert!(to_draw.iter().all(|index| !shown.contains(index)), "{route:?} redraws {to_draw:?}");
                assert_apart(&next, &wanted, &NATIVE);
                drawn = still_drawn(&next, &drawn, &to_draw);
                places = next;
            };
            if let [.., from, _] = route[..] {
                show(&[from, page], false, &page_texts(from).collect::<Vec<_>>());
                show(&[page], true, &page_texts(page).collect::<Vec<_>>());
            } else {
                show(&[page], true, &[]);
            }
            // whatever the route, a value that changes here has a spare box
            for index in page_texts(page).filter(|&index| index >= TITLE_COUNT) {
                let left: Vec<usize> = drawn.iter().copied().filter(|&other| other != index).collect();
                let old = title_box(index, places[index]);
                let (next, to_draw) = plan_titles(&NATIVE, &places, &left, &wanted_titles(&[page], true), &[old]).unwrap();
                assert_eq!(to_draw, [index], "{route:?}");
                assert!(!boxes_overlap(title_box(index, next[index]), old), "{route:?} has no spare box");
            }
            if route.len() < 6 {
                for next in routes(page) {
                    pending.push(([&route[..], &[next]].concat(), places, drawn.clone()));
                }
            }
        }
    }
}
