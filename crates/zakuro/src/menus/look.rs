//! The Frontend Menu's controls, in the game's own look (`native`) where the menu is drawn in it, else in
//! UprisingHack's plain one: the navy of its icon, white letters, a sky-blue accent

use std::ops::RangeInclusive;

use egui::{emath::Numeric, Color32, CornerRadius, FontId, Response, RichText, Stroke, Ui, Vec2};

use super::native;

/// the icon's tile
pub const NAVY: Color32 = Color32::from_rgb(39, 63, 121);
/// panels set into the card
pub const DEEP: Color32 = Color32::from_rgb(26, 43, 86);
/// behind the card
pub const NIGHT: Color32 = Color32::from_rgb(11, 18, 34);
pub const SKY: Color32 = Color32::from_rgb(124, 196, 244);
const SKY_LIT: Color32 = Color32::from_rgb(164, 216, 250);
pub const TEXT: Color32 = Color32::WHITE;
/// the lines under the main ones
pub const SOFT: Color32 = Color32::from_rgb(195, 206, 230);
pub const PROBLEM: Color32 = Color32::from_rgb(240, 122, 122);
const EDGE: Color32 = Color32::from_rgb(70, 98, 160);

/// UprisingHack's icon, the winged arrow on its navy tile
pub const LOGO: &[u8] = include_bytes!("../../../../kiu/branding/icon.png");

/// the card: navy w/ a lighter edge and a soft shadow
pub fn card(margin: i8) -> egui::Frame {
    egui::Frame::new()
        .fill(NAVY)
        .stroke(Stroke::new(1.0, EDGE))
        .corner_radius(10)
        .inner_margin(egui::Margin::same(margin))
        .shadow(egui::Shadow { offset: [0, 8], blur: 24, spread: 0, color: Color32::from_black_alpha(140) })
}

/// a panel set into the card, edged in `edge`
pub fn panel(ui: &mut egui::Ui, edge: Color32, add: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(DEEP).stroke(Stroke::new(1.0, edge)).corner_radius(6).inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        add(ui);
    });
}

/// egui's own widgets, links and tooltips in the card's colours
pub fn visuals(visuals: &mut egui::Visuals) {
    visuals.override_text_color = Some(TEXT);
    visuals.hyperlink_color = SKY;
    visuals.window_fill = DEEP;
    visuals.panel_fill = DEEP;
    visuals.selection.bg_fill = SKY;
    visuals.selection.stroke = Stroke::new(1.0, NIGHT);
    visuals.extreme_bg_color = NIGHT;
    visuals.faint_bg_color = DEEP;
    let widgets = &mut visuals.widgets;
    for (state, fill, edge) in [
        (&mut widgets.inactive, DEEP, EDGE),
        (&mut widgets.hovered, EDGE, SKY),
        (&mut widgets.active, EDGE, SKY_LIT),
        (&mut widgets.open, DEEP, SKY),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, edge);
        state.fg_stroke.color = TEXT;
    }
    widgets.noninteractive.bg_stroke = Stroke::new(1.0, EDGE);
    widgets.noninteractive.fg_stroke.color = SOFT;
}

/// a tab down the side of a window: the one shown is navy w/ a sky-blue bar at its left
pub fn tab(ui: &mut egui::Ui, label: &str, shown: bool) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let lit = response.hovered() || response.has_focus();
        let painter = ui.painter();
        let fill = match (shown, lit) {
            (true, _) => NAVY,
            (false, true) => Color32::from_white_alpha(14),
            (false, false) => Color32::TRANSPARENT,
        };
        painter.rect_filled(rect, CornerRadius::same(5), fill);
        if shown {
            let bar = egui::Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height()));
            painter.rect_filled(bar, CornerRadius::same(1), SKY);
        }
        let color = if shown || lit { TEXT } else { SOFT };
        let galley = painter.layout_no_wrap(label.to_owned(), FontId::proportional(14.0), color);
        painter.galley(egui::pos2(rect.left() + 14.0, rect.center().y - galley.size().y / 2.0), galley, color);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// a button: sky blue w/ navy letters for the one to press, else an outline in white
pub fn button(ui: &mut egui::Ui, label: &str, size: Vec2, primary: bool) -> egui::Response {
    if let Some(native) = native::look(ui) {
        return native.action(ui, label);
    }
    let (rect, response) = ui.allocate_exact_size(size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let lit = response.hovered() || response.has_focus();
        let down = response.is_pointer_button_down_on();
        let round = CornerRadius::same(5);
        let painter = ui.painter();
        let (fill, stroke, text) = match (primary, lit || down) {
            (true, false) => (SKY, Stroke::NONE, NIGHT),
            (true, true) => (SKY_LIT, Stroke::new(2.0, TEXT), NIGHT),
            (false, false) => (Color32::TRANSPARENT, Stroke::new(1.0, SOFT), TEXT),
            (false, true) => (Color32::from_white_alpha(24), Stroke::new(1.5, SKY), TEXT),
        };
        painter.rect(rect, round, fill, stroke, egui::StrokeKind::Inside);
        let font = FontId::proportional(if primary { 15.0 } else { 13.5 });
        let galley = painter.layout_no_wrap(label.to_owned(), font, text);
        painter.galley(rect.center() - galley.size() / 2.0, galley, text);
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// a thin bar filling in sky blue, `done` from 0 to 1, w/ what it's doing under it
pub fn progress(ui: &mut egui::Ui, done: f32, text: &str) {
    if let Some(native) = native::look(ui) {
        native.progress(ui, done);
        say(ui, RichText::new(text));
        return;
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 8.0), egui::Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(4), NIGHT);
    let mut filled = rect;
    filled.set_width(rect.width() * done.clamp(0.0, 1.0));
    painter.rect_filled(filled, CornerRadius::same(4), SKY);
    ui.add_space(4.0);
    ui.label(egui::RichText::new(text).size(12.5).color(SOFT));
}

/// the title: the game's name in heavy white, w/ a short sky-blue rule under it
pub fn title(ui: &mut egui::Ui, text: &str) {
    ui.label(egui::RichText::new(text).strong().size(22.0).color(TEXT));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(48.0, 3.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, CornerRadius::same(1), SKY);
}

/// the lines under the main ones
pub fn soft(ui: &Ui) -> Color32 {
    if native::look(ui).is_some() { ui.visuals().weak_text_color() } else { SOFT }
}

/// what went wrong
pub fn problem(ui: &Ui) -> Color32 {
    if native::look(ui).is_some() { Color32::from_rgb(190, 0, 34) } else { PROBLEM }
}

/// words on a card, in its middle in the game's look
pub fn say(ui: &mut Ui, text: RichText) {
    if native::look(ui).is_some() {
        ui.vertical_centered(|ui| ui.add(egui::Label::new(text).wrap()));
    } else {
        ui.label(text);
    }
}

/// a line to notice
pub fn warn(ui: &Ui) -> Color32 {
    if native::look(ui).is_some() { Color32::from_rgb(176, 48, 0) } else { Color32::from_rgb(220, 180, 100) }
}

/// what a control does, over it while it is pointed at, or along the foot of the screen in the game's look
pub trait Hint {
    fn hint(self, text: &str) -> Response;
}

impl Hint for Response {
    fn hint(self, text: &str) -> Response {
        if native::active(&self.ctx).is_none() {
            return self.on_hover_text(text);
        }
        native::hint(&self, text);
        self
    }
}

/// a heading inside a page: sky blue, w/ a little room above
pub fn heading(ui: &mut Ui, text: &str) {
    if let Some(native) = native::look(ui) {
        native.heading(ui, text, None);
        return;
    }
    ui.add_space(8.0);
    ui.label(RichText::new(text).strong().size(15.0).color(SKY));
}

/// a part of a page under a heading that folds it; true when that was pressed
pub fn section(ui: &mut Ui, id: &str, text: &str, folded: bool, add: impl FnOnce(&mut Ui)) -> bool {
    if let Some(native) = native::look(ui) {
        let pressed = ui.push_id(id, |ui| native.heading(ui, text, Some(folded))).inner.clicked();
        if !folded {
            add(ui);
        }
        return pressed;
    }
    egui::CollapsingHeader::new(RichText::new(text).strong().color(SKY)).id_salt(id).open(Some(!folded)).show(ui, add).header_response.clicked()
}

/// a small button among words
pub fn press(ui: &mut Ui, label: &str) -> Response {
    match native::look(ui) {
        Some(native) => native.press(ui, label),
        None => ui.button(label),
    }
}

/// short controls side by side, or under each other where each is a row
pub fn beside(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    if native::look(ui).is_some() {
        add(ui);
    } else {
        ui.horizontal(add);
    }
}

/// a button on a line of its own
pub fn action(ui: &mut Ui, label: &str) -> Response {
    match native::look(ui) {
        Some(native) => native.action(ui, label),
        None => ui.button(label),
    }
}

pub fn toggle(ui: &mut Ui, on: &mut bool, label: &str) -> Response {
    match native::look(ui) {
        Some(native) => native.toggle(ui, on, label),
        None => ui.checkbox(on, label),
    }
}

/// one of several choices
pub fn choice<T: Clone + PartialEq, L: Into<String>>(ui: &mut Ui, value: &mut T, label: &str, choices: impl IntoIterator<Item = T>, name: impl Fn(&T) -> L) -> Response {
    let choices: Vec<T> = choices.into_iter().collect();
    let shown: String = name(value).into();
    let before = value.clone();
    let list = |ui: &mut Ui, value: &mut T| {
        for choice in &choices {
            ui.selectable_value(value, choice.clone(), name(choice).into());
        }
    };
    let Some(native) = native::look(ui) else {
        return egui::ComboBox::from_label(label).selected_text(shown).show_ui(ui, |ui| list(ui, value)).response;
    };
    let at = choices.iter().position(|choice| choice == value);
    let (mut stepped, mut picked) = (None, value.clone());
    let mut step = |forward: bool| {
        let to = match (at, forward) {
            (None, _) => 0,
            (Some(at), true) => (at + 1) % choices.len().max(1),
            (Some(at), false) => at.checked_sub(1).unwrap_or(choices.len().saturating_sub(1)),
        };
        stepped = choices.get(to).cloned();
    };
    let mut response = native.choice(ui, label, &shown, Some(&mut step), |ui| list(ui, &mut picked));
    *value = stepped.unwrap_or(picked);
    if *value != before {
        response.mark_changed();
    }
    response
}

/// a choice from a list that `add` fills
pub fn list(ui: &mut Ui, label: &str, shown: &str, add: impl FnOnce(&mut Ui)) -> Response {
    match native::look(ui) {
        Some(native) => native.choice(ui, label, shown, None, add),
        None => egui::ComboBox::from_label(label).selected_text(shown).show_ui(ui, add).response,
    }
}

/// a slider over `range`
pub struct Slide<'a, N> {
    value: &'a mut N,
    range: RangeInclusive<N>,
    label: &'a str,
    step: Option<f64>,
    suffix: &'a str,
    reads: Option<fn(f64) -> String>,
    bare: bool,
}

impl<'a, N: Numeric> Slide<'a, N> {
    pub fn new(value: &'a mut N, range: RangeInclusive<N>, label: &'a str) -> Self {
        Slide { value, range, label, step: None, suffix: "", reads: None, bare: false }
    }

    pub fn step(self, step: f64) -> Self {
        Slide { step: Some(step), ..self }
    }

    pub fn suffix(self, suffix: &'a str) -> Self {
        Slide { suffix, ..self }
    }

    /// how a value reads, other than as its number
    pub fn reads(self, reads: fn(f64) -> String) -> Self {
        Slide { reads: Some(reads), ..self }
    }

    /// no number beside it in the plain look
    pub fn bare(self) -> Self {
        Slide { bare: true, ..self }
    }

    pub fn show(self, ui: &mut Ui) -> Response {
        let Slide { value, range, label, step, suffix, reads, bare } = self;
        let Some(native) = native::look(ui) else {
            // a value of the settings file past the range stays until it is changed here
            let mut slider = egui::Slider::new(value, range).clamping(egui::SliderClamping::Edits).text(label).suffix(suffix).show_value(!bare);
            if let Some(step) = step {
                slider = slider.step_by(step);
            }
            if let Some(reads) = reads {
                slider = slider.custom_formatter(move |value, _| reads(value));
            }
            return ui.add(slider);
        };
        let (low, high, now) = (range.start().to_f64(), range.end().to_f64(), value.to_f64());
        let shown = match reads {
            Some(reads) => reads(now),
            None if N::INTEGRAL => format!("{now:.0}{suffix}"),
            None if step.is_some_and(|step| step >= 1.0) => format!("{now:.0}{suffix}"),
            None => format!("{now:.2}{suffix}"),
        };
        let least = step.unwrap_or(if N::INTEGRAL { 1.0 } else { 0.01 });
        let keyed = step.unwrap_or(if N::INTEGRAL { ((high - low) / 20.0).max(1.0).round() } else { 0.05 });
        let along = ((now - low) / (high - low)) as f32;
        let (mut response, set) = native.slide(ui, label, along, &shown, (keyed / (high - low)) as f32);
        if let Some(along) = set {
            let to = (low + (f64::from(along) * (high - low) / least).round() * least).clamp(low, high);
            // two decimals, as the game's own rows keep, so the file has no 0.55000001
            let to = N::from_f64((to * 100.0).round() / 100.0);
            if to != *value {
                *value = to;
                super::sounds::play(ui.ctx(), super::sounds::Sound::Change);
                response.mark_changed();
            }
        }
        response
    }
}
