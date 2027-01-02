//! the menus' one cursor: what the mouse is on or what has the keyboard's
//! focus, whichever moved last, so that two controls are never lit at once.

use egui::{Context, Event, Id, Key, Pos2, Response};

/// who has the cursor
#[derive(Clone, Copy, PartialEq, Debug)]
enum By {
    Mouse,
    /// the keyboard, or a controller, with the mouse resting here
    Keys(Option<Pos2>),
}

fn key() -> Id {
    Id::new("menu cursor")
}

/// a controller is in use, whose cursor is the focus
pub fn to_keys(ctx: &Context) {
    let rests = ctx.input(|input| input.pointer.latest_pos());
    ctx.data_mut(|data| data.insert_temp(key(), By::Keys(rests)));
}

/// whether the mouse has the cursor, by the last of this frame's events to say
fn by_mouse(ctx: &Context) -> bool {
    let was = ctx.data(|data| data.get_temp(key())).unwrap_or(By::Mouse);
    let by = ctx.input(|input| {
        input.events.iter().fold(was, |by, event| match (event, by) {
            (Event::Key { key: Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::Tab | Key::Enter | Key::Space, pressed: true, .. }, _) => By::Keys(input.pointer.latest_pos()),
            (Event::PointerButton { .. }, _) => By::Mouse,
            // a mouse at rest can be said to be where it already was
            (Event::PointerMoved(to), By::Keys(rests)) if rests.is_none_or(|rests| rests.distance(*to) > 1.0) => By::Mouse,
            _ => by,
        })
    });
    if by != was {
        ctx.data_mut(|data| data.insert_temp(key(), by));
    }
    by == By::Mouse
}

/// whether the cursor is on `control`. The focus goes along with the mouse, so the keys go on from there.
pub fn on(control: &Response) -> bool {
    let ctx = &control.ctx;
    // an open list has the cursor, not what it is open over
    if egui::Popup::is_any_open(ctx) && control.layer_id.order != egui::Order::Foreground {
        return false;
    }
    if !by_mouse(ctx) {
        return control.has_focus();
    }
    if control.hovered() && !control.has_focus() && control.sense.is_focusable() && !ctx.text_edit_focused()
        && ctx.input(|input| !input.pointer.any_down() && input.events.iter().any(|event| matches!(event, Event::PointerMoved(_))))
    {
        control.request_focus();
    }
    control.hovered()
}

/// whether the cursor is the mouse's and somewhere on `area`, which takes no presses itself
pub fn over(area: &Response) -> bool {
    area.hovered() && by_mouse(&area.ctx) && !egui::Popup::is_any_open(&area.ctx)
}

/// whether a control the focus came to should be scrolled to, which the mouse needs not
pub fn leads(ctx: &Context) -> bool {
    !by_mouse(ctx)
}
