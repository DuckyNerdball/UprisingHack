//! The Frontend Menu in the game's own art (`art`): Settings and the Setup Screen as the game's Options Screen,
//! and the menu over a game as the battle's Pause Screen. `look` uses it for its controls while one of them is
//! shown, and has the plain look for a dump without the art.

use std::sync::Arc;

use egui::{pos2, vec2, Align2, Color32, FontId, Mesh, Painter, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2};

use super::{art::Art, cursor, scroll, sounds};

/// the lettering and lines of the Options Screen
pub const INK: Color32 = Color32::from_rgb(52, 18, 92);
const IRON: Color32 = Color32::from_rgb(54, 48, 68);
const VIOLET: Color32 = Color32::from_rgb(120, 20, 235);
/// the Pause Screen's lettering, and its light
const BRONZE: Color32 = Color32::from_rgb(104, 82, 58);
const RED: Color32 = Color32::from_rgb(250, 50, 52);
const SHADE: Color32 = Color32::from_rgb(40, 34, 30);

const fn clear(r: u8, g: u8, b: u8, a: u8) -> Color32 {
    const fn part(c: u8, a: u8) -> u8 {
        (c as u32 * a as u32 / 255) as u8
    }
    Color32::from_rgba_premultiplied(part(r, a), part(g, a), part(b, a), a)
}

/// how the menu on the screen is drawn, kept with egui while it is
#[derive(Clone)]
pub struct Native {
    pub art: Arc<Art>,
    /// as the Pause Screen, rather than the Options Screen
    pub pause: bool,
    /// how large, 1 for a window of 1280 by 720
    pub scale: f32,
}

fn key() -> egui::Id {
    egui::Id::new("native menu")
}

fn hint_key() -> egui::Id {
    egui::Id::new("native menu hint")
}

/// the native look, where `ui` is part of a menu drawn in it
pub fn look(ui: &Ui) -> Option<Native> {
    ui.data(|data| data.get_temp(key()))
}

pub fn active(ctx: &egui::Context) -> Option<Native> {
    ctx.data(|data| data.get_temp(key()))
}

/// the line along the foot of the screen says `text` while the cursor is on `response`
pub fn hint(response: &Response, text: &str) {
    if cursor::on(response) {
        response.ctx.data_mut(|data| data.insert_temp(hint_key(), text.to_owned()));
    }
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    a.lerp_to_gamma(b, t.clamp(0.0, 1.0))
}

fn ramp(stops: &[Color32], t: f32) -> Color32 {
    let at = t.clamp(0.0, 1.0) * (stops.len() - 1) as f32;
    let from = (at as usize).min(stops.len() - 2);
    mix(stops[from], stops[from + 1], at - from as f32)
}

/// the light round what is selected, from its left to its right, as the game runs it
fn glow(t: f32) -> Color32 {
    const STOPS: [Color32; 7] = [
        Color32::from_rgb(150, 30, 255),
        Color32::from_rgb(189, 93, 255),
        Color32::from_rgb(255, 100, 255),
        Color32::from_rgb(255, 140, 255),
        Color32::from_rgb(230, 68, 255),
        Color32::from_rgb(140, 105, 255),
        Color32::from_rgb(150, 30, 255),
    ];
    ramp(&STOPS, t)
}

/// the colours under a title, left to right
fn rainbow(t: f32) -> Color32 {
    ramp(&[Color32::from_rgb(255, 40, 200), Color32::from_rgb(180, 70, 255), Color32::from_rgb(90, 130, 255), Color32::from_rgb(20, 220, 200)], t)
}

pub fn plain(size: f32) -> FontId {
    FontId::new(size, crate::gui::menu_font())
}

/// a label with its words' first letters large, as the game's titles have them
pub fn titled(text: &str) -> String {
    let word = |word: &str| {
        let at = word.find(char::is_alphabetic).unwrap_or(0);
        let mut letters = word[at..].chars();
        let first = letters.next().map(|letter| letter.to_uppercase().to_string()).unwrap_or_default();
        format!("{}{first}{}", &word[..at], letters.as_str())
    };
    text.split(' ').map(|each| if matches!(each, "and" | "at" | "by" | "for" | "in" | "of" | "on" | "or" | "the" | "to" | "with" | "a") { each.to_owned() } else { word(each) }).collect::<Vec<_>>().join(" ")
}

fn wash(painter: &Painter, rect: Rect, top: Color32, bottom: Color32) {
    let mut mesh = Mesh::default();
    for (pos, colour) in [(rect.left_top(), top), (rect.right_top(), top), (rect.left_bottom(), bottom), (rect.right_bottom(), bottom)] {
        mesh.colored_vertex(pos, colour);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(2, 1, 3);
    painter.add(mesh);
}

/// a shape without hollows, its colour by where it is
fn slab(painter: &Painter, points: &[Pos2], colour: impl Fn(Pos2) -> Color32) {
    let mut mesh = Mesh::default();
    for &point in points {
        mesh.colored_vertex(point, colour(point));
    }
    for at in 2..points.len() as u32 {
        mesh.add_triangle(0, at - 1, at);
    }
    painter.add(mesh);
}

fn arrow(painter: &Painter, at: Pos2, side: f32, right: bool, colour: Color32) {
    let along = if right { side } else { -side };
    slab(painter, &[at + vec2(along, 0.0), at + vec2(-along * 0.6, -side), at + vec2(-along * 0.6, side)], |_| colour);
}

/// the icon for a tab or a row, by what its label is about
fn icon_of(label: &str) -> &'static str {
    let label = label.to_lowercase();
    if matches!(label.as_str(), "back" | "not now") {
        return "back";
    }
    let about = |words: &[&str]| words.iter().any(|word| label.contains(word));
    const ICONS: &[(&[&str], &str)] = &[
        (&["default keyboard", "default controller", "default presentation", "reset", "restart", "roll back"], "reset"),
        (&["cancel"], "back"),
        (&["multiplayer"], "pit"),
        (&["fullscreen"], "full"),
        (&["display", "graphics api", "layout"], "monitor"),
        (&["paused", "resume", "play"], "play"),
        (&["keyboard", "keys"], "keyboard"),
        (&["recompile", "renderer", "native only", "rasterizer", "fast", "dash", "developer", "debug", "game code", "try again"], "bolt"),
        (&["aim up", "aim down", "aim left", "aim right", "reticle", "aiming", "marker", "target"], "sight"),
        (&["take aim", "autofire", "shoot", "fire"], "autofire"),
        (&["homing", "assist"], "homing"),
        (&["mouse", "land sensitivity", "air sensitivity"], "mouse"),
        (&["volume", "mute", "sound", "microphone", "music"], "note"),
        (&["subtitle", "language", "voice", "dialogue", "speech", "german", "italian"], "speech"),
        (&["controller", "stick", "gyro", "button", "dead zone", "d-pad"], "buttons"),
        (&["save"], "save"),
        (&["load state", "export", "download", "update", "import"], "load"),
        (&["slot", "depth", "lod"], "depth"),
        (&["european dump", "japanese dump", "another dump"], "load"),
        (&["japanese"], "speech"),
        (&["1080p", "4k"], "monitor"),
        (&["window", "upscaling", "scale", "zoom", "size", "field of view", "resolution"], "grow"),
        (&["mods", "texture", "packs"], "grid"),
        (&["filter", "noise", "grain"], "funnel"),
        (&["antialiasing", "edges"], "edge"),
        (&["shadow"], "half"),
        (&["ssao", "occlusion", "brightness", "hdr", "paper", "peak", "boost"], "shade"),
        (&["reflection", "swap", "3d", "invert", "rotation"], "mirror"),
        (&["blur", "aberration", "frame rate", "presentation"], "blur"),
        (&["screen"], "monitor"),
        (&["graphics"], "brush"),
        (&["more", "cheats", "settings", "memory", "report"], "wrench"),
        (&["setup", "home"], "home"),
        (&["quit"], "power"),
        (&["portrait", "idol"], "pit"),
        (&["move", "up", "down", "left", "right", "walk", "run", "hud", "heart", "health"], "plus"),
        (&["aim", "camera", "picture", "look", "orbit"], "sight"),
        (&["dump", "game"], "wing"),
    ];
    ICONS.iter().find(|(words, _)| about(words)).map_or("wing", |(_, icon)| icon)
}

/// what a row has at its right
pub enum Value<'a> {
    None,
    /// none, of the tab whose page is open
    Open,
    Toggle(bool),
    /// one of several, with arrows to the one before and after
    Choice(&'a str),
    /// one of a list that opens
    List(&'a str),
    /// what was picked for it somewhere else, cut short where it is long
    Picked(&'a str),
    /// how far along its range, and how it reads
    Slide(f32, &'a str),
    /// its inputs, and whether each waits for one
    Keys([(&'a str, bool); 2]),
}

/// how wide the part at the right of a row is at scale 1
fn room_of(value: &Value) -> f32 {
    match value {
        Value::None | Value::Open => 0.0,
        Value::Toggle(_) => 130.0,
        Value::Choice(_) | Value::List(_) => 216.0,
        Value::Slide(..) => 216.0,
        Value::Picked(_) => 250.0,
        Value::Keys(_) => 240.0,
    }
}

const ROW: f32 = 42.0;

impl Native {
    /// whether the cursor is on a control, which every one asks as it is drawn
    fn lit(&self, response: &Response) -> bool {
        sounds::pointed(response);
        cursor::on(response)
    }

    fn ink(&self, lit: bool, enabled: bool) -> Color32 {
        let ink = match (self.pause, lit) {
            (_, true) => Color32::BLACK,
            (true, false) => BRONZE,
            (false, false) => INK,
        };
        if enabled { ink } else { ink.gamma_multiply(0.4) }
    }

    /// a label in the game's lettering, or in the plain font where it lacks a letter, no wider than `room`
    fn label(&self, painter: &Painter, left: Pos2, text: &str, capital: f32, room: f32, colour: Color32) -> f32 {
        if !self.pause && self.art.has_letters(text) {
            let text = titled(text);
            let wide = self.art.width(&text, capital);
            let capital = capital * (room / wide.max(1.0)).min(1.0);
            self.art.letter(painter, &text, left + vec2(0.0, capital / 2.0), capital, colour);
            return wide.min(room);
        }
        self.written(painter, left, text, capital * 1.25, room, colour)
    }

    /// a line in the plain font, no wider than `room`
    fn written(&self, painter: &Painter, left: Pos2, text: &str, size: f32, room: f32, colour: Color32) -> f32 {
        let wide = painter.layout_no_wrap(text.to_owned(), plain(size), colour).size().x;
        let size = (size * (room / wide.max(1.0)).min(1.0) * 4.0).floor() / 4.0;
        painter.text(left, Align2::LEFT_CENTER, text, plain(size.max(6.0)), colour).width()
    }

    /// the ironwork frame, of any size
    fn iron(&self, painter: &Painter, rect: Rect, scale: f32, colour: Color32) {
        let (wide, tall) = (34.0 * scale, 26.0 * scale);
        let tall = tall.min(rect.height() / 2.0);
        for (right, top) in [(false, false), (true, false), (false, true), (true, true)] {
            let across = if right { [1.0, 0.0] } else { [0.0, 1.0] };
            let down = if top { [1.0, 0.0] } else { [0.0, 1.0] };
            let corner = pos2(if right { rect.right() - wide } else { rect.left() }, if top { rect.top() } else { rect.bottom() - tall });
            self.art.part(painter, "iron-end", [across[0], down[0], across[1], down[1]], Rect::from_min_size(corner, vec2(wide, tall)), |_| colour);
        }
        for (top, from, to) in [(rect.top(), 1.0, 0.0), (rect.bottom() - tall, 0.0, 1.0)] {
            let bar = Rect::from_min_max(pos2(rect.left() + wide, top), pos2(rect.right() - wide, top + tall));
            self.art.part(painter, "iron-end", [0.985, from, 0.985, to], bar, |_| colour);
        }
        if rect.height() > 2.0 * tall {
            for right in [false, true] {
                let across = if right { [1.0, 0.0] } else { [0.0, 1.0] };
                let left = if right { rect.right() - wide } else { rect.left() };
                let post = Rect::from_min_max(pos2(left, rect.top() + tall), pos2(left + wide, rect.bottom() - tall));
                self.art.part(painter, "iron-end", [across[0], 0.02, across[1], 0.02], post, |_| colour);
            }
        }
    }

    /// a piece at both ends of `rect`, `wide` each, and its last column between them
    fn ended(&self, painter: &Painter, name: &str, rect: Rect, wide: f32, last: f32, colour: impl Fn(Pos2) -> Color32) {
        self.art.part(painter, name, [0.0, 0.0, last, 1.0], Rect::from_min_size(rect.min, vec2(wide, rect.height())), &colour);
        self.art.part(painter, name, [last, 0.0, last, 1.0], Rect::from_min_max(pos2(rect.left() + wide, rect.top()), pos2(rect.right() - wide, rect.bottom())), &colour);
        self.art.part(painter, name, [last, 0.0, 0.0, 1.0], Rect::from_min_size(pos2(rect.right() - wide, rect.top()), vec2(wide, rect.height())), &colour);
    }

    /// a row's frame and ground
    /// the bar of a row, with the light round it where the cursor is, or dark for the tab whose page is open
    fn frame(&self, painter: &Painter, rect: Rect, lit: bool, open: bool) {
        let scale = rect.height() / 52.0;
        if self.pause {
            let wide = rect.height() * 0.5;
            let held = rect.shrink2(vec2(wide * 0.42, rect.height() * 0.15));
            let (top, bottom) = match (open, lit) {
                (true, _) => (Color32::from_rgb(104, 84, 58), Color32::from_rgb(140, 117, 87)),
                (false, true) => (Color32::from_rgb(250, 240, 210), Color32::from_rgb(238, 226, 190)),
                (false, false) => (Color32::from_rgb(196, 194, 190), Color32::from_rgb(250, 249, 246)),
            };
            wash(painter, held, top, bottom);
            if lit {
                self.ended(painter, "bar-edge", rect, wide, 0.97, |_| RED);
            }
            self.ended(painter, "bar", rect, wide, 0.97, |_| Color32::BLACK);
            return;
        }
        let held = rect.shrink2(vec2(13.0 * scale, 4.0 * scale));
        if lit {
            let tall = rect.height() * 64.0 / 50.0;
            let size = self.art.size("light");
            let round = Rect::from_min_size(pos2(rect.left() - 9.0 * self.scale, rect.top() - rect.height() * 0.11), vec2(rect.width() + 18.0 * self.scale, tall));
            self.ended(painter, "light-edge", round, tall * size.x / size.y, 0.97, |_| Color32::BLACK);
            self.ended(painter, "light", round, tall * size.x / size.y, 0.97, |at| glow((at.x - round.left()) / round.width()));
            wash(painter, held, Color32::WHITE, Color32::WHITE);
            let (near, far) = (held.left() + held.height() * 3.2, held.left() + held.height() * 2.3);
            slab(painter, &[held.left_top(), pos2(near.min(held.right()), held.top()), pos2(far.min(held.right()), held.bottom()), held.left_bottom()], |_| Color32::from_rgb(232, 208, 255));
        } else {
            let middle = Color32::from_rgb(236, 235, 240);
            wash(painter, held.with_max_y(held.center().y), Color32::from_rgb(198, 196, 204), middle);
            wash(painter, held.with_min_y(held.center().y), middle, Color32::WHITE);
        }
        self.iron(painter, rect, scale, if lit { Color32::BLACK } else { IRON });
    }

    /// a row: its icon, its label and its value
    pub fn row(&self, painter: &Painter, rect: Rect, label: &str, value: Value, lit: bool, enabled: bool) {
        #[cfg(test)]
        painter.ctx().data_mut(|data| {
            let rows: &mut Vec<(String, Rect)> = data.get_temp_mut_or_default(egui::Id::new("native rows"));
            rows.retain(|(name, _)| name != label);
            rows.push((label.to_owned(), rect));
        });
        let open = matches!(value, Value::Open);
        self.frame(painter, rect, lit, open);
        let (scale, ink, middle) = (self.scale, if open { Color32::WHITE } else { self.ink(lit, enabled) }, rect.center().y);
        let lead = if self.pause { rect.height() * 0.5 + 4.0 * scale } else { rect.height() * 0.84 };
        self.art.icon(painter, icon_of(label), pos2(rect.left() + lead + rect.height() * 0.32, middle), rect.height() * 0.5, |_| ink);
        let left = rect.left() + lead + rect.height() * 0.82;
        let right = rect.right() - if self.pause { rect.height() * 0.72 } else { 34.0 * scale };
        let room = right - left - if matches!(value, Value::None | Value::Open) { 0.0 } else { room_of(&value) * scale + 8.0 * scale };
        self.label(painter, pos2(left, middle), label, 19.0 * scale, room.max(20.0), ink);
        let chosen = match (self.pause, lit) {
            (true, _) => Color32::WHITE,
            (false, true) => VIOLET,
            (false, false) => ink,
        };
        let text = |at: Pos2, align: Align2, text: &str, most: f32| {
            let wide = painter.layout_no_wrap(text.to_owned(), plain(17.0 * scale), chosen).size().x;
            painter.text(at, align, text, plain((17.0 * (most / wide.max(1.0)).min(1.0) * 4.0).floor() / 4.0 * scale), if self.pause { chosen } else { chosen.gamma_multiply(if enabled { 1.0 } else { 0.5 }) });
        };
        let pill = |rect: Rect| {
            let colour = if lit { Color32::from_rgb(250, 6, 8) } else { Color32::from_rgb(128, 106, 78) };
            self.ended(painter, "pill-end", rect, rect.height() * 0.62, 0.8, |_| if enabled { colour } else { colour.gamma_multiply(0.4) });
        };
        match value {
            Value::None | Value::Open => {}
            Value::Toggle(on) if self.pause => {
                let at = Rect::from_center_size(pos2(right - 62.0 * scale, middle), vec2(124.0 * scale, rect.height() * 0.64));
                pill(at);
                text(at.center(), Align2::CENTER_CENTER, if on { "On" } else { "Off" }, 90.0 * scale);
            }
            Value::Toggle(on) => {
                for (at, (name, set)) in [("On", on), ("Off", !on)].into_iter().enumerate() {
                    let at = Rect::from_min_size(pos2(right - (122.0 - at as f32 * 62.0) * scale, middle - 12.0 * scale), vec2(58.0, 24.0) * scale);
                    let faint = ink.gamma_multiply(0.45);
                    let back = if !set { Color32::TRANSPARENT } else if lit { VIOLET } else { ink };
                    painter.rect(at, 2.0, back, Stroke::new(1.5 * scale, if set { back } else { faint }), StrokeKind::Inside);
                    let colour = if set { Color32::WHITE } else { faint };
                    if self.art.has_letters(name) {
                        let capital = 14.0 * scale;
                        self.art.letter(painter, name, at.center() + vec2(-self.art.width(name, capital) / 2.0, capital / 2.0), capital, colour);
                    } else {
                        painter.text(at.center(), Align2::CENTER_CENTER, name, plain(15.0 * scale), colour);
                    }
                }
            }
            Value::Choice(name) | Value::List(name) => {
                let list = matches!(value, Value::List(_));
                let at = Rect::from_center_size(pos2(right - 100.0 * scale, middle), vec2(166.0 * scale, rect.height() * 0.64));
                if self.pause {
                    pill(at);
                }
                text(at.center(), Align2::CENTER_CENTER, name, 156.0 * scale);
                if list && enabled {
                    let at = pos2(right - 5.0 * scale, middle);
                    let side = 5.5 * scale;
                    slab(painter, &[at + vec2(-side, -side * 0.6), at + vec2(side, -side * 0.6), at + vec2(0.0, side * 0.8)], |_| if self.pause { ink } else { chosen });
                } else if lit && enabled {
                    for (x, forward) in [(at.left() - 11.0 * scale, false), (at.right() + 11.0 * scale, true)] {
                        if self.pause {
                            arrow(painter, pos2(x, middle), 9.0 * scale, forward, Color32::WHITE);
                        }
                        arrow(painter, pos2(x, middle), 7.0 * scale, forward, if self.pause { Color32::from_rgb(210, 20, 30) } else { VIOLET });
                    }
                }
            }
            Value::Picked(name) => {
                let mut job = egui::text::LayoutJob::simple_singleline(name.to_owned(), plain(16.0 * scale), chosen);
                job.wrap = egui::text::TextWrapping::truncate_at_width(250.0 * scale);
                let galley = painter.layout_job(job);
                painter.galley(pos2(right - galley.size().x, middle - galley.size().y / 2.0), galley, chosen);
            }
            Value::Slide(along, name) => {
                let (from, to) = self.slide_of(rect);
                let edge = |t: f32| middle + (7.0 - 16.0 * t) * scale;
                let wedge = |t: f32, drop: f32, colour: &dyn Fn(Pos2) -> Color32| {
                    let (end, foot) = (from + (to - from) * t, middle + (9.0 + drop) * scale);
                    slab(painter, &[pos2(from, foot), pos2(from, edge(0.0) + drop * scale), pos2(end, edge(t) + drop * scale), pos2(end, foot)], colour);
                };
                wedge(1.0, 3.0, &|_| clear(40, 20, 70, 90));
                wedge(1.0, 0.0, &|_| Color32::from_rgb(206, 202, 216));
                if along > 0.01 && enabled {
                    wedge(along, 0.0, &|at| {
                        let t = (at.x - from) / (to - from);
                        match (self.pause, lit) {
                            (true, true) => mix(Color32::from_rgb(255, 150, 90), RED, t),
                            (true, false) => mix(Color32::from_rgb(190, 170, 140), BRONZE, t),
                            (false, true) => glow(0.15 + 0.5 * t),
                            (false, false) => mix(Color32::from_rgb(150, 130, 190), INK, t),
                        }
                    });
                }
                // Volume's marker: black in white in red
                let at = pos2(from + (to - from) * along, middle - 1.0 * scale);
                for (size, colour) in [(1.0, Color32::from_rgb(200, 24, 36)), (0.84, Color32::WHITE), (0.56, Color32::BLACK)] {
                    let (wide, tall) = (8.5 * size * scale, 11.5 * size * scale);
                    slab(painter, &[at + vec2(-wide, -tall), at + vec2(wide, -tall), at + vec2(0.0, tall)], |_| colour);
                }
                let colour = if self.pause { ink } else { chosen };
                self.right(painter, pos2(right, middle), name, 16.0 * scale, 54.0 * scale, colour);
            }
            Value::Keys(keys) => {
                for (at, (name, waits)) in self.keys_of(rect).into_iter().zip(keys) {
                    self.cap(painter, at, name, waits, lit);
                }
            }
        }
    }

    fn right(&self, painter: &Painter, at: Pos2, text: &str, size: f32, room: f32, colour: Color32) {
        let wide = painter.layout_no_wrap(text.to_owned(), plain(size), colour).size().x;
        painter.text(at, Align2::RIGHT_CENTER, text, plain((size * (room / wide.max(1.0)).min(1.0) * 4.0).floor() / 4.0), colour);
    }

    /// where a slider's wedge starts and ends in its row
    fn slide_of(&self, rect: Rect) -> (f32, f32) {
        let right = rect.right() - if self.pause { rect.height() * 0.72 } else { 34.0 * self.scale };
        (right - 200.0 * self.scale, right - 64.0 * self.scale)
    }

    /// where a binding's two inputs are in its row
    fn keys_of(&self, rect: Rect) -> [Rect; 2] {
        let right = rect.right() - if self.pause { rect.height() * 0.72 } else { 34.0 * self.scale };
        [232.0, 112.0].map(|from| Rect::from_min_size(pos2(right - from * self.scale, rect.center().y - 12.5 * self.scale), vec2(112.0, 24.0) * self.scale))
    }

    /// a key, white, or filled while it waits for an input
    fn cap(&self, painter: &Painter, rect: Rect, text: &str, waits: bool, lit: bool) {
        let (scale, line) = (self.scale, if self.pause { BRONZE } else { INK });
        let empty = text == "—";
        if !empty || lit {
            painter.rect_filled(rect.translate(vec2(0.0, 2.0 * scale)), 6.0 * scale, clear(30, 10, 60, 110));
            let edge = match (lit, self.pause) {
                (true, true) => Stroke::new(2.5 * scale, RED),
                (true, false) => Stroke::new(2.5 * scale, VIOLET),
                _ => Stroke::new(1.5 * scale, line),
            };
            painter.rect(rect, 6.0 * scale, if waits { line } else { Color32::WHITE }, edge, StrokeKind::Inside);
        }
        let colour = if waits { Color32::WHITE } else if empty { Color32::from_rgb(140, 128, 160) } else { line };
        let (size, wide) = (14.5 * scale, painter.layout_no_wrap(text.to_owned(), plain(14.5 * scale), colour).size().x);
        painter.text(rect.center(), Align2::CENTER_CENTER, text, plain((size * ((rect.width() - 10.0 * scale) / wide.max(1.0)).min(1.0) * 4.0).floor() / 4.0), colour);
    }

    /// room for a row across what is left, which takes clicks, or also drags
    fn allocate(&self, ui: &mut Ui, sense: Sense) -> (Rect, Response) {
        let wide = ui.available_width();
        let (rect, response) = ui.allocate_exact_size(vec2(wide, ROW * self.scale), sense);
        follow(&response, &response);
        if sense == Sense::click() && ui.is_enabled() {
            in_page(&response);
        }
        (rect, response.on_hover_cursor(egui::CursorIcon::PointingHand))
    }

    /// a row that is pressed
    pub fn action(&self, ui: &mut Ui, label: &str) -> Response {
        let (rect, response) = self.allocate(ui, Sense::click());
        if ui.is_rect_visible(rect) {
            self.row(ui.painter(), rect, label, Value::None, self.lit(&response), ui.is_enabled());
        }
        named(&response, egui::WidgetType::Button, ui.is_enabled(), label);
        response
    }

    /// a row for a file to pick, and the one picked
    pub fn file(&self, ui: &mut Ui, label: &str, shown: &str) -> Response {
        let (rect, response) = self.allocate(ui, Sense::click());
        if ui.is_rect_visible(rect) {
            self.row(ui.painter(), rect, label, Value::Picked(shown), self.lit(&response), ui.is_enabled());
        }
        named(&response, egui::WidgetType::Button, ui.is_enabled(), label);
        response
    }

    pub fn toggle(&self, ui: &mut Ui, on: &mut bool, label: &str) -> Response {
        let (rect, mut response) = self.allocate(ui, Sense::click());
        if response.clicked() {
            *on = !*on;
            response.mark_changed();
        }
        if ui.is_rect_visible(rect) {
            self.row(ui.painter(), rect, label, Value::Toggle(*on), self.lit(&response), ui.is_enabled());
        }
        let (enabled, on) = (ui.is_enabled(), *on);
        noted(&response, label);
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, enabled, on, label));
        response
    }

    /// a row that opens a list, drawn by `list`. `step` takes a click on the arrows: back or forward.
    pub fn choice(&self, ui: &mut Ui, label: &str, shown: &str, step: Option<&mut dyn FnMut(bool)>, list: impl FnOnce(&mut Ui)) -> Response {
        let (rect, mut response) = self.allocate(ui, Sense::click());
        let arrows = step.is_some();
        // the arrows step; the rest of the row opens the list
        let pressed = response.interact_pointer_pos().filter(|_| response.clicked_by(egui::PointerButton::Primary));
        let middle = rect.right() - if self.pause { rect.height() * 0.72 } else { 34.0 * self.scale } - 100.0 * self.scale;
        let side = pressed.map(|at| at.x - middle).filter(|from| (78.0 * self.scale..125.0 * self.scale).contains(&from.abs()));
        let mut open = response.clicked();
        if let (Some(step), Some(side)) = (step, side) {
            step(side > 0.0);
            sounds::play(ui.ctx(), sounds::Sound::Change);
            response.mark_changed();
            open = false;
        }
        if ui.is_rect_visible(rect) {
            let value = if arrows { Value::Choice(shown) } else { Value::List(shown) };
            let lit = self.lit(&response) || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&response));
            self.row(ui.painter(), rect, label, value, lit, ui.is_enabled());
        }
        let enabled = ui.is_enabled();
        let under = Rect::from_center_size(pos2(middle, rect.center().y), vec2(190.0 * self.scale, rect.height()));
        let (ground, edge) = if self.pause { (Color32::from_rgb(244, 243, 240), BRONZE) } else { (Color32::from_rgb(246, 244, 252), INK) };
        egui::Popup::from_response(&response)
            .anchor(under)
            .open_memory(open.then_some(egui::SetOpenCommand::Toggle))
            .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
            .align(egui::RectAlign::BOTTOM)
            .layout(egui::Layout::top_down_justified(egui::Align::Min))
            .width(under.width())
            .gap(2.0)
            .frame(egui::Frame::new().fill(ground).stroke(Stroke::new(2.0 * self.scale, edge)).corner_radius(4).inner_margin(6).shadow(egui::Shadow { offset: [0, 4], blur: 12, spread: 0, color: Color32::from_black_alpha(90) }))
            .show(|ui| {
                self.style(ui);
                ui.set_min_width(under.width());
                egui::ScrollArea::vertical().max_height(260.0 * self.scale).show(ui, |ui| {
                    list(ui);
                    scroll::by_stick(ui);
                });
            });
        noted(&response, label);
        response.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::ComboBox, enabled, format!("{label}, {shown}")));
        response
    }

    /// a row with a slider; gives how far along it is set to
    pub fn slide(&self, ui: &mut Ui, label: &str, along: f32, shown: &str, step: f32) -> (Response, Option<f32>) {
        let (rect, response) = self.allocate(ui, Sense::click_and_drag());
        let (from, to) = self.slide_of(rect);
        let mut set = None;
        // a press starts on the wedge, and can leave it
        let on = |at: Pos2| (from - 14.0 * self.scale..to + 14.0 * self.scale).contains(&at.x);
        if let Some(at) = response.interact_pointer_pos().filter(|_| response.is_pointer_button_down_on() || response.clicked()) {
            if on(ui.input(|input| input.pointer.press_origin()).unwrap_or(at)) {
                set = Some(((at.x - from) / (to - from)).clamp(0.0, 1.0));
            }
        }
        if response.has_focus() {
            ui.memory_mut(|memory| memory.set_focus_lock_filter(response.id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
            let steps = ui.input(|input| input.num_presses(egui::Key::ArrowRight) as f32 - input.num_presses(egui::Key::ArrowLeft) as f32);
            if steps != 0.0 {
                set = Some((along + steps * step).clamp(0.0, 1.0));
            }
        }
        if ui.is_rect_visible(rect) {
            self.row(ui.painter(), rect, label, Value::Slide(along.clamp(0.0, 1.0), shown), self.lit(&response) || response.dragged(), ui.is_enabled());
        }
        named(&response, egui::WidgetType::Slider, ui.is_enabled(), label);
        (response, set)
    }

    /// a row with an action's two inputs, each pressed by itself
    pub fn binding(&self, ui: &mut Ui, label: &str, keys: [(&str, bool); 2]) -> [Response; 2] {
        let (rect, whole) = self.allocate(ui, Sense::hover());
        let places = self.keys_of(rect);
        let caps = [0, 1].map(|at| ui.interact(places[at], whole.id.with(at), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand));
        for (cap, (key, _)) in caps.iter().zip(keys) {
            follow(cap, &whole);
            named(cap, egui::WidgetType::Button, ui.is_enabled(), &format!("{label}, {key}"));
        }
        in_page(&caps[0]);
        if ui.is_rect_visible(rect) {
            let waits = keys.iter().any(|(_, waits)| *waits);
            let lit = waits || cursor::over(&whole) || caps.iter().any(|cap| self.lit(cap));
            self.row(ui.painter(), rect, label, Value::Keys(keys), lit, ui.is_enabled());
            for at in [0, 1].into_iter().filter(|&at| self.lit(&caps[at])) {
                self.cap(ui.painter(), places[at], keys[at].0, keys[at].1, true);
            }
        }
        caps
    }

    /// a small button among words
    pub fn press(&self, ui: &mut Ui, label: &str) -> Response {
        let font = plain(15.0 * self.scale);
        let wide = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), INK).size().x;
        let (rect, response) = ui.allocate_exact_size(vec2(wide + 26.0 * self.scale, 28.0 * self.scale), Sense::click());
        follow(&response, &response);
        if ui.is_rect_visible(rect) {
            let (lit, line) = (self.lit(&response), if self.pause { BRONZE } else { INK });
            let line = if ui.is_enabled() { line } else { line.gamma_multiply(0.45) };
            let fill = match (lit, self.pause) {
                (false, _) => Color32::from_white_alpha(200),
                (true, true) => RED,
                (true, false) => VIOLET,
            };
            ui.painter().rect(rect.shrink(1.0), 4.0 * self.scale, fill, Stroke::new(1.5 * self.scale, if lit { fill } else { line }), StrokeKind::Inside);
            ui.painter().text(rect.center(), Align2::CENTER_CENTER, label, font, if lit { Color32::WHITE } else { line });
        }
        named(&response, egui::WidgetType::Button, ui.is_enabled(), label);
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// a heading over a page's rows, with a line to its right; pressed when it folds them
    pub fn heading(&self, ui: &mut Ui, text: &str, folded: Option<bool>) -> Response {
        let scale = self.scale;
        ui.add_space(4.0 * scale);
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 32.0 * scale), if folded.is_some() { Sense::click() } else { Sense::hover() });
        follow(&response, &response);
        if ui.is_rect_visible(rect) {
            let lit = folded.is_some() && self.lit(&response);
            let ink = match (self.pause, lit) {
                (true, true) => RED,
                (true, false) => SHADE,
                (false, true) => VIOLET,
                (false, false) => INK,
            };
            let (left, middle) = (rect.left(), rect.center().y);
            let wide = self.label(ui.painter(), pos2(left, middle), text, 21.0 * scale, rect.width() * 0.8, ink);
            let mut end = rect.right();
            if let Some(folded) = folded {
                let (at, side) = (pos2(end - 6.0 * scale, middle), 6.0 * scale);
                if folded {
                    arrow(ui.painter(), at, side, false, ink);
                } else {
                    slab(ui.painter(), &[at + vec2(-side, -side * 0.6), at + vec2(side, -side * 0.6), at + vec2(0.0, side)], |_| ink);
                }
                end -= 20.0 * scale;
            }
            ui.painter().hline(left + wide + 12.0 * scale..=end.max(left + wide + 12.0 * scale), middle, Stroke::new(1.5 * scale, ink.gamma_multiply(0.45)));
        }
        if folded.is_some() {
            named(&response, egui::WidgetType::CollapsingHeader, ui.is_enabled(), text);
        }
        response
    }

    /// a feathered tab, as Controls, Volume and Other are on the Options Screen: white with the light round it where the
    /// cursor `glows`, dark where it is only `lit`, as the open page's is
    pub fn feather(&self, painter: &Painter, rect: Rect, icon: &str, name: &str, lit: bool, glows: bool) {
        let (line, edge, fill) = if lit { ("tab-lit", "tab-lit-edge", "tab-lit-fill") } else { ("tab", "tab-edge", "tab-fill") };
        let size = self.art.size(line);
        let drawn = rect.height() / size.y;
        // where the picture is cut to be made longer: past the round end, before the feathers
        let cut = if lit { 0.54 } else { 0.507 };
        let (left, right) = (size.x * cut * drawn, size.x * (1.0 - cut) * drawn);
        let parts = [(0.0, cut, rect.left(), rect.left() + left), (cut, cut, rect.left() + left, rect.right() - right), (cut, 1.0, rect.right() - right, rect.right())];
        let draw = |name: &str, colour: &dyn Fn(Pos2) -> Color32| {
            for (from, to, start, end) in parts {
                self.art.part(painter, name, [from, 0.0, to, 1.0], Rect::from_min_max(pos2(start, rect.top()), pos2(end, rect.bottom())), colour);
            }
        };
        let along = |at: Pos2| (at.x - rect.left()) / rect.width();
        if lit {
            draw(fill, &|at| if glows { mix(Color32::WHITE, Color32::from_rgb(214, 170, 255), (along(at) - 0.35) * 1.5) } else { mix(INK, Color32::from_rgb(104, 62, 158), along(at)) });
            draw(edge, &|_| Color32::BLACK);
            draw(line, &|at| if glows { glow(0.35 + 0.65 * along(at)) } else { INK });
        } else {
            for (from, to, start, end) in parts {
                // darker above, white below
                for (top, bottom, colour) in [(0.0, 0.5, Color32::from_rgb(200, 190, 218)), (0.5, 1.0, Color32::from_rgb(243, 240, 252))] {
                    let at = Rect::from_min_max(pos2(start, rect.top() + rect.height() * top), pos2(end, rect.top() + rect.height() * bottom));
                    self.art.part(painter, fill, [from, top, to, bottom], at, |_| colour);
                }
            }
            draw(line, &|_| INK);
        }
        let ink = match (lit, glows) {
            (true, true) => Color32::BLACK,
            (true, false) => Color32::WHITE,
            (false, _) => INK,
        };
        let hue = |at: Pos2| if lit && !glows { Color32::from_rgb(214, 190, 255) } else if lit { ramp(&[Color32::from_rgb(170, 40, 255), Color32::from_rgb(70, 0, 255)], (at.x - rect.left() - rect.height() * 0.3) / (rect.height() * 0.5)) } else { mix(INK, Color32::from_rgb(140, 110, 180), 0.25) };
        self.art.icon(painter, icon, rect.left_top() + vec2(0.53, 0.48) * rect.height(), rect.height() * 0.46, hue);
        self.label(painter, rect.left_top() + vec2(0.96, if lit { 0.45 } else { 0.43 }) * rect.height(), name, rect.height() * 0.33, rect.width() - rect.height() * 1.5, ink);
    }

    /// a tab of the menu, in the list down its side
    pub fn tab(&self, ui: &mut Ui, name: &str, shown: bool) -> Response {
        let scale = self.scale;
        if self.pause {
            let (rect, response) = self.allocate(ui, Sense::click());
            if ui.is_rect_visible(rect) {
                self.row(ui.painter(), rect, name, if shown { Value::Open } else { Value::None }, self.lit(&response), true);
            }
            named(&response, egui::WidgetType::SelectableLabel, true, name);
            if shown {
                place(&response, SHOWN_TAB);
            }
            into_page(&response);
            return response;
        }
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 78.0 * scale), Sense::click());
        follow(&response, &response);
        if ui.is_rect_visible(rect) {
            let wide = if name.len() > 12 { rect.width() - 10.0 * scale } else { rect.width() - 74.0 * scale };
            let (left, tall) = if shown { (rect.left() + 8.0 * scale, 78.0) } else { (rect.left(), 68.0) };
            let at = Rect::from_min_size(pos2(left, rect.center().y - tall * scale / 2.0), vec2(wide, tall * scale));
            // the open page's is dark and larger, and the light round one is the cursor
            let lit = self.lit(&response);
            self.feather(ui.painter(), at, icon_of(name), name, shown || lit, lit);
        }
        named(&response, egui::WidgetType::SelectableLabel, true, name);
        if shown {
            place(&response, SHOWN_TAB);
        }
        into_page(&response);
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// the black banner of the Pause Screen's Resume and Retreat
    pub fn banner(&self, ui: &mut Ui, rect: Rect, name: &str) -> Response {
        let response = ui.interact(rect, ui.id().with(name), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let painter = ui.painter();
        // the picture is its upper half
        let both = |name: &str, colour: Color32| {
            self.art.part(painter, name, [0.0, 0.0, 1.0, 1.0], rect.with_max_y(rect.center().y), |_| colour);
            self.art.part(painter, name, [0.0, 1.0, 1.0, 0.0], rect.with_min_y(rect.center().y), |_| colour);
        };
        if self.lit(&response) {
            both("banner-edge", RED);
        }
        both("banner", Color32::BLACK);
        let capital = rect.height() * 0.36;
        let middle = rect.center() - vec2(rect.width() * 0.06, 0.0);
        if self.art.has_letters(name) {
            self.art.letter(painter, name, middle + vec2(-self.art.width(name, capital) / 2.0, capital / 2.0), capital, Color32::WHITE);
        } else {
            painter.text(middle, Align2::CENTER_CENTER, name, plain(capital * 1.25), Color32::WHITE);
        }
        self.art.icon(painter, icon_of(name), pos2(rect.right() - rect.width() * 0.235, rect.center().y), rect.height() * 0.38, |_| Color32::from_rgb(120, 205, 235));
        named(&response, egui::WidgetType::Button, true, name);
        response
    }

    /// egui's own text, lists and scroll bars in this look's colours
    pub fn style(&self, ui: &mut Ui) {
        let (scale, pause) = (self.scale, self.pause);
        let (ink, soft, line) = if pause { (SHADE, Color32::from_rgb(96, 84, 70), BRONZE) } else { (INK, Color32::from_rgb(88, 70, 118), INK) };
        let style = ui.style_mut();
        // sizes follow the window's, so they fall between pixels
        #[cfg(debug_assertions)]
        {
            style.debug.show_unaligned = false;
        }
        style.text_styles.insert(egui::TextStyle::Body, plain(15.0 * scale));
        style.text_styles.insert(egui::TextStyle::Button, plain(15.0 * scale));
        style.text_styles.insert(egui::TextStyle::Small, plain(13.0 * scale));
        style.spacing.item_spacing = vec2(8.0, 7.0) * scale;
        style.spacing.interact_size.y = 26.0 * scale;
        style.spacing.button_padding = vec2(8.0, 3.0) * scale;
        style.spacing.scroll = egui::style::ScrollStyle { bar_width: 12.0 * scale, bar_inner_margin: 8.0 * scale, handle_min_length: 40.0 * scale, foreground_color: true, dormant_handle_opacity: 0.85, active_handle_opacity: 0.85, interact_handle_opacity: 1.0, ..egui::style::ScrollStyle::solid() };
        let visuals = &mut style.visuals;
        *visuals = egui::Visuals::light();
        visuals.override_text_color = Some(ink);
        visuals.weak_text_color = Some(soft);
        visuals.hyperlink_color = if pause { Color32::from_rgb(180, 20, 26) } else { VIOLET };
        visuals.selection.bg_fill = if pause { RED } else { Color32::from_rgb(214, 180, 255) };
        visuals.selection.stroke = Stroke::new(1.0, ink);
        visuals.extreme_bg_color = clear(85, 82, 96, 60);
        for (state, fill) in [
            (&mut visuals.widgets.inactive, Color32::from_rgb(232, 231, 238)),
            (&mut visuals.widgets.hovered, Color32::WHITE),
            (&mut visuals.widgets.active, Color32::WHITE),
            (&mut visuals.widgets.open, Color32::WHITE),
        ] {
            state.bg_fill = fill;
            state.weak_bg_fill = fill;
            state.bg_stroke = Stroke::new(1.5, line);
            state.fg_stroke.color = line;
        }
    }

    /// `text` with an outline, in the game's lettering where it has the letters
    fn outlined(&self, painter: &Painter, left: Pos2, text: &str, capital: f32, [colour, line]: [Color32; 2], width: f32) {
        let lettered = self.art.has_letters(text);
        let draw = |by: Vec2, colour: Color32| {
            if lettered {
                self.art.letter(painter, text, left + by + vec2(0.0, capital / 2.0), capital, colour);
            } else {
                painter.text(left + by, Align2::LEFT_CENTER, text, plain(capital * 1.25), colour);
            }
        };
        for turn in 0..16 {
            draw(Vec2::angled(turn as f32 / 16.0 * std::f32::consts::TAU) * width, line);
        }
        draw(Vec2::ZERO, colour);
    }

    fn flourish(&self, painter: &Painter, middle: Pos2, wide: f32) {
        let size = self.art.size("flourish");
        let tall = wide * size.y / size.x / 1.35;
        let hue = |at: Pos2| rainbow((at.x - middle.x + wide) / (2.0 * wide));
        for (uv, left) in [([0.0, 0.0, 1.0, 1.0], middle.x - wide * 0.94), ([1.0, 0.0, 0.0, 1.0], middle.x - wide * 0.06)] {
            self.art.part(painter, "flourish", uv, Rect::from_min_size(pos2(left, middle.y - tall / 2.0), vec2(wide, tall)), hue);
        }
    }

    /// the Options Screen's ground: ruled paper, gears, vines, the title and the black strip along the foot
    fn paper(&self, painter: &Painter, screen: Rect, title: &str) {
        let scale = self.scale;
        // distances from the left and right, and down the screen, at scale 1
        let down = |y: f32| screen.top() + screen.height() * y / 720.0;
        let (left, right) = (|x: f32| screen.left() + x * scale, |x: f32| screen.right() - x * scale);
        let (pale, grey) = (Color32::from_rgb(244, 243, 248), Color32::from_rgb(158, 156, 184));
        wash(painter, screen.with_max_y(down(300.0)), Color32::WHITE, pale);
        wash(painter, screen.with_min_y(down(300.0)), pale, grey);
        let mut y = screen.top() + 14.0 * scale;
        while y < screen.bottom() {
            painter.rect_filled(Rect::from_min_max(pos2(screen.left(), y), pos2(screen.right(), y + 3.0 * scale)), 0.0, clear(120, 110, 150, 26));
            y += 26.0 * scale;
        }
        let gear = clear(150, 110, 190, 46);
        self.art.icon(painter, "gear", pos2(right(270.0), down(430.0)), 430.0 * scale, |_| gear);
        self.art.icon(painter, "gear-thin", pos2(right(-10.0), down(120.0)), 240.0 * scale, |_| gear);
        let soft = clear(128, 104, 178, 90);
        let art = |name: &str, uv: [f32; 4], rect: Rect, colour: &dyn Fn(Pos2) -> Color32| self.art.part(painter, name, uv, rect, colour);
        // standing on the foot of the screen, whatever its height, or hanging from its top
        let standing = |from: f32, to: f32, tall: f32, foot: f32| Rect::from_min_max(pos2(right(from), screen.bottom() - (foot + tall) * scale), pos2(right(to), screen.bottom() - foot * scale));
        // a narrow window's rows go as far as the plants, whose black would swallow words between rows
        let plants = screen.width() >= 1150.0 * scale || title.is_empty();
        let hanging = |from: f32, to: f32, top: f32, bottom: f32| Rect::from_min_max(pos2(right(from), screen.top() + top * scale), pos2(right(to), screen.top() + bottom * scale));
        if plants {
            art("vine-long", [1.0, 0.0, 0.0, 1.0], standing(165.0, 5.0, 570.0, 20.0), &|_| soft);
            let red = |at: Pos2| ramp(&[Color32::from_rgb(214, 0, 34), Color32::from_rgb(170, 0, 60), Color32::from_rgb(92, 0, 120)], (at.x - right(270.0)) / (270.0 * scale));
            art("ivy", [0.0, 0.0, 1.0, 1.0], hanging(250.0, -30.0, -40.0, 240.0), &red);
            art("vine-curl", [1.0, 1.0, 0.0, 0.0], hanging(160.0, -30.0, -60.0, 230.0), &red);
            art("laurel", [1.0, 0.0, 0.0, 1.0], standing(350.0, 220.0, 235.0, 30.0), &|_| clear(120, 70, 110, 90));
            art("laurel", [0.0, 0.0, 1.0, 1.0], standing(295.0, 175.0, 220.0, 30.0), &|_| Color32::BLACK);
            art("tree", [0.0, 0.0, 1.0, 1.0], standing(270.0, -30.0, 360.0, 30.0), &|_| Color32::BLACK);
        }
        let corner = Rect::from_min_max(pos2(left(-50.0), screen.bottom() - 160.0 * scale), pos2(left(110.0), screen.bottom() - 5.0 * scale));
        art("ivy", [1.0, 1.0, 0.0, 0.0], corner, &|_| Color32::BLACK);
        let ground = |x: f32, up: f32| pos2(screen.left() + screen.width() * x, screen.bottom() - up * scale);
        for (from, to) in [((0.0, 58.0), (0.3, 48.0)), ((0.3, 48.0), (0.64, 56.0)), ((0.64, 56.0), (1.0, 72.0))] {
            slab(painter, &[ground(from.0, from.1), ground(to.0, to.1), ground(to.0, 0.0), ground(from.0, 0.0)], |_| Color32::BLACK);
        }
        if !title.is_empty() {
            self.title(painter, pos2(left(154.0), screen.top() + 42.0 * scale), title, 42.0 * scale);
        }
    }

    /// a title in the middle of its flourish
    pub fn title(&self, painter: &Painter, middle: Pos2, text: &str, capital: f32) {
        self.flourish(painter, middle + vec2(0.0, capital * 0.95), capital * 2.9);
        let wide = if self.art.has_letters(text) { self.art.width(text, capital) } else { painter.layout_no_wrap(text.to_owned(), plain(capital * 1.25), INK).size().x };
        self.outlined(painter, middle - vec2(wide / 2.0, 0.0), text, capital, [Color32::BLACK, Color32::WHITE], capital * 0.06);
    }

    /// the Back arrow in the lower left, which leaves a menu that has no other way out. Over a game Resume does.
    fn leave(&self, ui: &mut Ui, screen: Rect, label: &str) -> Response {
        let scale = self.scale;
        let foot = screen.bottom();
        let size = vec2(150.0, 52.0) * scale;
        let rect = Rect::from_min_size(pos2(screen.left(), foot - size.y), size);
        let response = ui.interact(rect, ui.id().with("leave"), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
        let lit = self.lit(&response);
        let painter = ui.painter();
        let colour = if lit { glow(0.45) } else { Color32::WHITE };
        self.art.icon(painter, "back", pos2(screen.left() + 42.0 * scale, foot - 26.0 * scale), 40.0 * scale, |_| colour);
        self.label(painter, pos2(screen.left() + 74.0 * scale, foot - 26.0 * scale), label, 16.0 * scale, 90.0 * scale, colour);
        named(&response, egui::WidgetType::Button, true, label);
        response
    }

    /// the line along the foot of the screen: what is pointed at, or else `text`
    fn foot(&self, ui: &Ui, screen: Rect, text: &str) {
        let hint: Option<String> = ui.data_mut(|data| data.remove_temp(hint_key()));
        let text = hint.unwrap_or_else(|| text.to_owned());
        if text.is_empty() {
            return;
        }
        let (scale, side) = (self.scale, if self.pause { 24.0 } else { 170.0 } * self.scale);
        let room = screen.width() - side - 24.0 * scale;
        let size = [17.0, 15.0, 13.0, 11.5].map(|size| size * scale);
        let lay = |size: f32| ui.painter().layout(text.clone(), plain(size), Color32::WHITE, room);
        let most = if self.pause { 78.0 } else { 46.0 } * scale;
        let galley = size.iter().map(|&size| lay(size)).find(|galley| galley.size().y <= most).unwrap_or_else(|| lay(size[3]));
        // in the middle of the screen where it fits there
        let left = (screen.center().x - galley.size().x / 2.0).max(screen.left() + side).min(screen.right() - 24.0 * scale - galley.size().x);
        let at = pos2(left, screen.bottom() - 26.0 * scale - galley.size().y / 2.0);
        if self.pause {
            // the game's own subtitles are behind it
            let strip = Rect::from_min_max(pos2(screen.left(), at.y - 6.0 * scale), pos2(screen.right(), (at.y + galley.size().y + 6.0 * scale).min(screen.bottom())));
            ui.painter().rect_filled(strip, 0.0, Color32::from_black_alpha(170));
            for turn in 0..8 {
                ui.painter().galley_with_override_text_color(at + Vec2::angled(turn as f32 / 8.0 * std::f32::consts::TAU) * 1.5 * scale, galley.clone(), SHADE);
            }
        }
        ui.painter().galley(at, galley, Color32::WHITE);
    }
}

/// kept for the tests to find a control by its label
fn noted(_response: &Response, _label: &str) {
    #[cfg(test)]
    _response.ctx.data_mut(|data| data.insert_temp(egui::Id::new("native row").with(_label), _response.id));
}

fn named(response: &Response, kind: egui::WidgetType, enabled: bool, label: &str) {
    noted(response, label);
    response.widget_info(|| egui::WidgetInfo::labeled(kind, enabled, label));
}

/// `key` goes from `response`, which has focus, to `to`: egui only looks for the nearest thing roughly straight on,
/// which passes tabs, or finds Resume before a page's rows
fn route(response: &Response, key: egui::Key, to: impl FnOnce(&egui::util::IdTypeMap) -> Option<egui::Id>) {
    let ctx = &response.ctx;
    if response.has_focus() && ctx.input(|input| input.key_pressed(key)) {
        if let Some(to) = ctx.data(to) {
            ctx.memory_mut(|memory| {
                memory.move_focus(egui::FocusDirection::None);
                memory.request_focus(to);
            });
        }
    }
}

/// scrolls to `row` once `focus` has the focus. egui's gained_focus misses the arrow keys' moves.
fn follow(focus: &Response, row: &Response) {
    let key = egui::Id::new("native focus");
    if focus.has_focus() && focus.ctx.data(|data| data.get_temp(key)) != Some(focus.id) {
        focus.ctx.data_mut(|data| data.insert_temp(key, focus.id));
        if cursor::leads(&focus.ctx) {
            row.scroll_to_me(None);
        }
    }
}

fn placed(name: &str) -> impl FnOnce(&egui::util::IdTypeMap) -> Option<egui::Id> + '_ {
    move |data| data.get_temp(egui::Id::new(name))
}

/// from a tab to the page's row at its height
fn into_page(tab: &Response) {
    let middle = tab.rect.center().y;
    route(tab, egui::Key::ArrowRight, |data| {
        let rows: Vec<(egui::Id, f32)> = data.get_temp(egui::Id::new(ROWS))?;
        rows.into_iter().min_by(|a, b| (a.1 - middle).abs().total_cmp(&(b.1 - middle).abs())).map(|(id, _)| id)
    });
}

/// a row of the page drawn now: Left of it is the tab shown
fn in_page(row: &Response) {
    let page = row.ctx.data_mut(|data| {
        let rows: Option<Vec<(egui::Id, f32)>> = data.get_temp(egui::Id::new(DRAWN));
        rows.map(|mut rows| {
            rows.push((row.id, row.rect.center().y));
            data.insert_temp(egui::Id::new(DRAWN), rows);
        })
    });
    if page.is_some() {
        route(row, egui::Key::ArrowLeft, placed(SHOWN_TAB));
    }
}

/// the rows of the page in the last frame, and of the one being drawn
const ROWS: &str = "native page rows";
const DRAWN: &str = "native page rows so far";

fn place(response: &Response, name: &str) {
    response.ctx.data_mut(|data| data.insert_temp(egui::Id::new(name), response.id));
}

/// Up from the first tab goes to Resume
pub fn up_to_resume(tab: &Response) {
    route(tab, egui::Key::ArrowUp, placed(RESUME));
}

const RESUME: &str = "native resume";
const SHOWN_TAB: &str = "native shown tab";

/// what was pressed round a page
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Left {
    No,
    Close,
    Quit,
}

/// how large the menu is drawn in a window of this size
fn scale_for(screen: Rect) -> f32 {
    (screen.width() / 1280.0).min(screen.height() / 720.0).clamp(0.72, 4.0)
}

/// a menu filling the window, its controls in the native look while `add` runs
fn full(ctx: &egui::Context, id: &str, art: &Arc<Art>, pause: bool, add: impl FnOnce(&mut Ui, &Native, Rect)) {
    let screen = ctx.content_rect();
    let native = Native { art: art.clone(), pause, scale: scale_for(screen) };
    ctx.data_mut(|data| data.insert_temp(key(), native.clone()));
    egui::Area::new(egui::Id::new(id)).order(egui::Order::Background).fixed_pos(screen.min).constrain(false).fade_in(false).show(ctx, |ui| {
        ui.set_clip_rect(screen);
        ui.allocate_rect(screen, Sense::hover());
        native.style(ui);
        add(ui, &native, screen);
    });
    ctx.data_mut(|data| data.remove::<Native>(key()));
}

/// what a menu with tabs says round its page
pub struct Words<'a> {
    pub title: &'a str,
    /// what leaves the menu is called: Resume's banner over a game, or else the Back arrow
    pub close: &'a str,
    /// along the foot while nothing is pointed at
    pub foot: &'a str,
    /// the page's own name, to keep how far down it is
    pub page: &'a str,
    /// over the battle's own Pause, which is hidden so that its words don't show through these
    pub over_pause: bool,
}

/// the menu with its tabs at the left, drawn by `tabs`, and the page shown, drawn by `page`
pub fn tabbed(ctx: &egui::Context, art: &Arc<Art>, pause: bool, words: &Words, tabs: impl FnOnce(&mut Ui, &Native), page: impl FnOnce(&mut Ui)) -> Left {
    let mut left = Left::No;
    full(ctx, "settings", art, pause, |ui, native, screen| {
        let scale = native.scale;
        let (side, body) = if pause {
            let painter = ui.painter();
            painter.rect_filled(screen, 0.0, clear(138, 133, 124, if words.over_pause { 255 } else { 176 }));
            let foot = (screen.bottom() - 92.0 * scale).max(screen.top() + screen.height() * 0.6);
            // a short window has no room for the banners
            let tall = screen.height() >= 560.0 * scale;
            let top = screen.top() + if tall { 190.0 } else { 74.0 } * scale;
            let band = Rect::from_min_max(pos2(screen.left(), top), pos2(screen.right(), foot));
            painter.rect_filled(band, 0.0, clear(244, 243, 240, if words.over_pause { 255 } else { 232 }));
            let title = screen.left_top() + vec2(40.0, 44.0) * scale;
            native.outlined(painter, title, words.title, 46.0 * scale, [Color32::WHITE, SHADE], 2.5 * scale);
            let size = vec2(236.0, 70.0) * scale * if tall { 1.0 } else { 0.8 };
            let from = if tall { pos2(screen.center().x - size.x - 16.0 * scale, screen.top() + 110.0 * scale) } else { pos2(screen.right() - 2.0 * size.x - 40.0 * scale, screen.top() + 8.0 * scale) };
            for (at, name, press) in [(0.0, words.close, Left::Close), (1.0, "Quit", Left::Quit)] {
                let response = native.banner(ui, Rect::from_min_size(from + vec2(at * (size.x + 32.0 * scale), 0.0), size), name);
                route(&response, egui::Key::ArrowDown, placed(SHOWN_TAB));
                if press == Left::Close {
                    place(&response, RESUME);
                }
                if response.clicked() {
                    left = press;
                }
            }
            let inner = band.shrink2(vec2(0.0, 10.0 * scale));
            let wide = screen.width().min(1480.0 * scale);
            let start = screen.center().x - wide / 2.0;
            let split = start + wide * 0.38;
            (
                Rect::from_min_max(pos2(start + 30.0 * scale, inner.top()), pos2(split - 16.0 * scale, inner.bottom())),
                Rect::from_min_max(pos2(split + 16.0 * scale, inner.top()), pos2(start + wide - 30.0 * scale, inner.bottom())),
            )
        } else {
            native.paper(ui.painter(), screen, words.title);
            let foot = screen.bottom() - 66.0 * scale;
            let start = screen.left() + 350.0 * scale;
            // past the page is where the vines are, in a window wide enough for both
            let end = (start + 690.0 * scale).min(screen.right() - 16.0 * scale);
            (
                Rect::from_min_max(pos2(screen.left() + 20.0 * scale, screen.top() + 116.0 * scale), pos2(start - 16.0 * scale, foot)),
                Rect::from_min_max(pos2(start, screen.top() + 20.0 * scale), pos2(end, foot)),
            )
        };
        let inside = |ui: &mut Ui, name: &str, rect: Rect| ui.new_child(egui::UiBuilder::new().id_salt(name).max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)));
        // room at each side for the light round a selected row
        let room = egui::Frame::new().inner_margin(egui::Margin::symmetric((12.0 * scale) as i8, 0));
        {
            let ui = &mut inside(ui, "tabs", side);
            egui::ScrollArea::vertical().id_salt("settings tabs").auto_shrink([false, false]).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded).show(ui, |ui| if pause { room.show(ui, |ui| tabs(ui, native)); } else { tabs(ui, native) });
        }
        {
            let ui = &mut inside(ui, "page", body);
            ui.data_mut(|data| data.insert_temp(egui::Id::new(DRAWN), Vec::<(egui::Id, f32)>::new()));
            egui::ScrollArea::vertical().id_salt(words.page).auto_shrink([false, false]).show(ui, |ui| {
                // room for the light round the first and last rows
                ui.add_space(6.0 * scale);
                room.show(ui, page);
                ui.add_space(8.0 * scale);
                scroll::by_stick(ui);
            });
            ui.data_mut(|data| {
                let rows: Vec<(egui::Id, f32)> = data.remove_temp(egui::Id::new(DRAWN)).unwrap_or_default();
                data.insert_temp(egui::Id::new(ROWS), rows);
            });
        }
        if !pause && native.leave(ui, screen, words.close).clicked() {
            left = Left::Close;
        }
        native.foot(ui, screen, words.foot);
    });
    left
}

/// the Setup Screen: a framed card, its contents drawn by `card`; true when its Back arrow, Quit, is pressed
pub fn setup(ctx: &egui::Context, art: &Arc<Art>, foot: &str, card: impl FnOnce(&mut Ui, &Native)) -> bool {
    let mut quit = false;
    full(ctx, "setup screen", art, false, |ui, native, screen| {
        let scale = native.scale;
        native.paper(ui.painter(), screen, if screen.width() >= 1150.0 * scale { "Setup" } else { "" });
        let room = Rect::from_min_max(screen.min, pos2(screen.right(), screen.bottom() - 62.0 * scale));
        // as tall as what it holds, known from the frame before
        let key = ui.id().with("card");
        let held: f32 = ui.data(|data| data.get_temp(key)).unwrap_or(440.0 * scale);
        let size = vec2((620.0 * scale).min(room.width() - 24.0 * scale), (held + 56.0 * scale).min(room.height() - 12.0 * scale));
        let rect = Rect::from_center_size(room.center(), size);
        let painter = ui.painter();
        painter.rect_filled(rect.shrink(14.0 * scale).translate(vec2(0.0, 10.0 * scale)), 4.0, Color32::from_black_alpha(60));
        let ground = rect.shrink(13.0 * scale);
        wash(painter, ground, Color32::from_rgb(238, 236, 244), Color32::WHITE);
        let mut y = ground.top() + 17.0 * scale;
        while y < ground.bottom() - 4.0 * scale {
            painter.rect_filled(Rect::from_min_max(pos2(ground.left(), y), pos2(ground.right(), y + 2.0 * scale)), 0.0, clear(120, 110, 150, 18));
            y += 26.0 * scale;
        }
        native.iron(painter, rect, 1.5 * scale, INK);
        {
            let ui = &mut ui.new_child(egui::UiBuilder::new().id_salt("card").max_rect(rect.shrink2(vec2(40.0, 28.0) * scale)).layout(egui::Layout::top_down(egui::Align::Min)));
            let shown = egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                card(ui, native);
                scroll::by_stick(ui);
            });
            if (shown.content_size.y - held).abs() > 0.5 {
                ui.data_mut(|data| data.insert_temp(key, shown.content_size.y));
                ui.ctx().request_discard("the card's height");
            }
        }
        quit = native.leave(ui, screen, "Quit").clicked();
        native.foot(ui, screen, foot);
    });
    quit
}

impl Native {
    /// the large tab pressed to go on
    pub fn main(&self, ui: &mut Ui, label: &str) -> Response {
        let scale = self.scale;
        let wide = ui.available_width().min(if label.len() > 12 { 440.0 } else { 336.0 } * scale);
        let (rect, response) = ui.allocate_exact_size(vec2(wide, 96.0 * scale), Sense::click());
        let lit = self.lit(&response);
        self.feather(ui.painter(), if lit { rect.expand(2.0 * scale) } else { rect }, icon_of(label), label, true, lit);
        named(&response, egui::WidgetType::Button, true, label);
        response.on_hover_cursor(egui::CursorIcon::PointingHand)
    }

    /// the way back and the way on, side by side: a row and a feathered tab, lit once it can be pressed
    pub fn turn(&self, ui: &mut Ui, back: &str, on: &str, can: bool) -> [Response; 2] {
        let scale = self.scale;
        ui.columns(2, |columns| {
            let [left, right] = columns else { unreachable!("there are two") };
            left.add_space((68.0 - ROW) / 2.0 * scale);
            let back = self.action(left, back);
            let (rect, response) = right.allocate_exact_size(vec2(right.available_width(), 68.0 * scale), if can { Sense::click() } else { Sense::hover() });
            follow(&response, &response);
            let lit = can && self.lit(&response);
            self.feather(right.painter(), if lit { rect.expand(2.0 * scale) } else { rect }, "play", on, can, lit);
            named(&response, egui::WidgetType::Button, can, on);
            [back, if can { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response }]
        })
    }

    /// one of a few to pick between, as a tab w/ `amount` and what it is `about` beside it
    pub fn option(&self, ui: &mut Ui, name: &str, about: &str, amount: &str, picked: bool, can: bool) -> Response {
        let scale = self.scale;
        let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 72.0 * scale), if can { Sense::click() } else { Sense::hover() });
        follow(&response, &response);
        if ui.is_rect_visible(rect) {
            let (left, tall) = if picked { (rect.left() + 8.0 * scale, 72.0) } else { (rect.left(), 62.0) };
            let tab = Rect::from_min_size(pos2(left, rect.center().y - tall * scale / 2.0), vec2(262.0, tall) * scale);
            let soft = ui.visuals().weak_text_color();
            let lit = can && self.lit(&response);
            self.feather(ui.painter(), tab, icon_of(name), name, picked || lit, lit);
            let (start, painter) = (rect.left() + 288.0 * scale, ui.painter());
            let amount = painter.layout_no_wrap(amount.to_owned(), plain(18.0 * scale), if can { INK } else { soft });
            let about = painter.layout(about.to_owned(), plain(14.0 * scale), soft, rect.right() - start);
            let held = if amount.text().is_empty() { 0.0 } else { amount.size().y };
            let top = rect.center().y - (held + about.size().y) / 2.0;
            painter.galley(pos2(start, top), amount, INK);
            painter.galley(pos2(start, top + held), about, soft);
        }
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, can, picked, name));
        noted(&response, name);
        if can { response.on_hover_cursor(egui::CursorIcon::PointingHand) } else { response }
    }

    /// the name over the Setup Screen's card, as wide as it is
    pub fn name(&self, ui: &mut Ui, text: &str) {
        let tall = 42.0 * self.scale;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), tall * 1.75), Sense::hover());
        let wide = if self.art.has_letters(text) { self.art.width(text, tall) } else { tall * text.len() as f32 * 0.7 };
        let tall = tall * (rect.width() * 0.94 / wide).min(1.0);
        self.title(ui.painter(), pos2(rect.center().x, rect.top() + tall * 0.6), text, tall);
    }

    /// things side by side in the middle, as wide as they were the frame before
    pub fn centred(&self, ui: &mut Ui, id: &str, add: impl FnOnce(&mut Ui)) {
        let key = ui.id().with(id);
        let wide: f32 = ui.data(|data| data.get_temp(key)).unwrap_or(0.0);
        ui.horizontal(|ui| {
            ui.add_space(((ui.available_width() - wide) / 2.0).max(0.0));
            let now = ui.scope(|ui| ui.horizontal(add)).response.rect.width();
            if (now - wide).abs() > 0.5 {
                ui.data_mut(|data| data.insert_temp(key, now));
                ui.ctx().request_discard("how wide it is");
            }
        });
    }

    /// how far a recompile is
    pub fn progress(&self, ui: &mut Ui, done: f32) {
        let scale = self.scale;
        let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0 * scale), Sense::hover());
        let rect = rect.shrink2(vec2(10.0, 2.0) * scale);
        ui.painter().rect_filled(rect, 3.0 * scale, Color32::from_rgb(206, 202, 216));
        let filled = rect.with_max_x(rect.left() + rect.width() * done.clamp(0.0, 1.0));
        let steps = 24;
        for step in 0..steps {
            let at = |step: i32| filled.left() + filled.width() * step as f32 / steps as f32;
            slab(ui.painter(), &[pos2(at(step), filled.top()), pos2(at(step + 1), filled.top()), pos2(at(step + 1), filled.bottom()), pos2(at(step), filled.bottom())], |at| glow((at.x - rect.left()) / rect.width()));
        }
        ui.painter().rect_stroke(rect, 3.0 * scale, Stroke::new(1.5 * scale, INK), StrokeKind::Outside);
    }
}
