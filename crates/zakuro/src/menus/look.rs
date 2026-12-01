//! UprisingHack's own look for the Frontend Menu's cards: the navy of its icon, white letters, a sky-blue accent

use egui::{Color32, CornerRadius, FontId, Stroke, Vec2};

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
