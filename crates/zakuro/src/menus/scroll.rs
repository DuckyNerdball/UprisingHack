//! a controller's right stick scrolling the menu, wherever the mouse is:
//! the page, the list open over it, or the window on top.

use egui::{Id, LayerId, Ui};

/// how many times its own height what is shown moves in a second at full lean
const SPEED: f32 = 1.5;
/// how far the stick rests off its middle
const DEAD_ZONE: f32 = 0.2;
/// the longest a frame counts for, so a slow one doesn't skip over anything
const LONGEST: f32 = 0.1;

fn leaning() -> Id {
    Id::new("menu scroll lean")
}

fn owner() -> Id {
    Id::new("menu scroll owner")
}

fn claimed() -> Id {
    Id::new("menu scroll claimed")
}

/// before a frame: how the stick leans, up positive, for what was on top in the last one
pub fn lean(ctx: &egui::Context, stick: [f32; 2]) {
    let up = crate::gamepad::lean_past(stick, DEAD_ZONE).map_or(0.0, |lean| crate::gamepad::stick_response(lean)[1]);
    ctx.data_mut(|data| {
        data.insert_temp(leaning(), up);
        let on_top = data.get_temp::<LayerId>(claimed());
        data.remove::<LayerId>(claimed());
        data.insert_temp(owner(), on_top);
    });
}

/// scrolls the scroll area this is called in, after all it holds, as the stick leans. What is drawn last is on top.
pub fn by_stick(ui: &Ui) {
    // the open list's turn, not what it is open over
    if egui::Popup::is_any_open(ui.ctx()) && ui.layer_id().order != egui::Order::Foreground {
        return;
    }
    let layer = ui.layer_id();
    let up = ui.data_mut(|data| {
        // a list is drawn in the middle of its page, which doesn't claim while it is open
        data.insert_temp(claimed(), layer);
        if data.get_temp(owner()) == Some(Some(layer)) { data.remove_temp::<f32>(leaning()) } else { None }
    });
    if let Some(up) = up.filter(|up| *up != 0.0) {
        let moved = up * SPEED * ui.clip_rect().height() * ui.input(|input| input.unstable_dt).min(LONGEST);
        ui.scroll_with_delta_animation(egui::vec2(0.0, moved), egui::style::ScrollAnimation::none());
        ui.ctx().request_repaint();
    }
}
