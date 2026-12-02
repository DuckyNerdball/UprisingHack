//! the Move Data Window: on a portable copy's first start, it offers to bring the player's data over from the system's folders

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use egui::{RichText, Vec2};

use super::look::{self, NIGHT, PROBLEM, SOFT};
use super::{Action, Menus};
use crate::move_data::{size_text, Plan, Progress};

/// what the Move Data Window knows between frames
pub struct MoveData {
    pub plan: Arc<Plan>,
    /// UserData
    pub root: PathBuf,
    /// the bytes free on UserData's drive, none when the system wouldn't say
    pub free: Option<u64>,
    /// Delete the old folders afterwards
    pub delete: bool,
    pub state: MoveState,
}

pub enum MoveState {
    Asking,
    Moving(Arc<Progress>),
    Failed(String),
}

impl MoveData {
    pub fn new(plan: Plan, root: PathBuf) -> MoveData {
        let free = crate::move_data::free_space(&root);
        MoveData { plan: Arc::new(plan), root, free, delete: false, state: MoveState::Asking }
    }

    /// how many more bytes UserData's drive needs, none when it has room or can't say
    pub fn short_by(&self) -> Option<u64> {
        self.free.filter(|&free| free < self.plan.bytes).map(|free| self.plan.bytes - free)
    }
}

const WIDTH: f32 = 460.0;
const BUTTON: Vec2 = Vec2::new(360.0, 34.0);
const SMALL: Vec2 = Vec2::new(112.0, 30.0);

impl Menus {
    /// the Move Data Window, a card like the Setup Screen's in its place
    pub fn move_data(&mut self, ctx: &egui::Context) -> Option<Action> {
        let data = self.move_data.as_mut()?;
        let mut action = None;
        let width = (ctx.content_rect().width() - 32.0).clamp(280.0, WIDTH);
        egui::Modal::new(egui::Id::new("move data"))
            .frame(look::card(20))
            // the Setup Screen behind takes no input while this shows, so it isn't shown either
            .backdrop_color(NIGHT)
            .show(ctx, |ui| {
                look::visuals(ui.visuals_mut());
                ui.set_width(width);
                ui.vertical_centered(|ui| {
                    look::title(ui, "Bring your data here?");
                    ui.add_space(4.0);
                    ui.label(RichText::new(format!("{} in the system's folders", size_text(data.plan.bytes))).size(14.0).color(SOFT));
                });
                ui.add_space(12.0);
                ui.label(
                    "This copy of UprisingHack keeps everything in its UserData folder, which is empty. \
                     Your saves, save states, settings, mods, cheats and recompiled game from before are still in the system's folders.",
                );
                ui.add_space(4.0);
                ui.label(RichText::new("To keep using the system's folders instead, close UprisingHack and delete portable.txt beside it.").color(SOFT));
                ui.add_space(12.0);
                match &data.state {
                    MoveState::Moving(progress) => {
                        let copied = progress.copied.load(Ordering::Relaxed).min(data.plan.bytes);
                        let share = if data.plan.bytes == 0 { 1.0 } else { copied as f32 / data.plan.bytes as f32 };
                        ui.label(RichText::new("Moving your data").strong().size(14.0));
                        ui.add_space(6.0);
                        look::progress(ui, share, &format!("{} of {}", size_text(copied), size_text(data.plan.bytes)));
                        ui.add_space(10.0);
                        let cancelling = progress.cancel.load(Ordering::Relaxed);
                        let label = if cancelling { "Cancelling…" } else { "Cancel" };
                        if centred(ui, |ui| look::button(ui, label, SMALL, false)).clicked() && !cancelling {
                            action = Some(Action::CancelMoveData);
                        }
                        ctx.request_repaint();
                    }
                    state => {
                        if let MoveState::Failed(error) = state {
                            look::panel(ui, PROBLEM, |ui| {
                                ui.label(RichText::new("The data couldn't be moved").strong().size(14.0).color(PROBLEM));
                                ui.add_space(4.0);
                                ui.label(format!("Nothing was changed. {error}"));
                            });
                            ui.add_space(10.0);
                        }
                        let short = data.short_by();
                        if let Some(short) = short {
                            look::panel(ui, PROBLEM, |ui| {
                                ui.label(RichText::new(format!("The drive UserData is on needs {} more free space.", size_text(short))).color(PROBLEM));
                            });
                            ui.add_space(10.0);
                        }
                        ui.vertical_centered(|ui| ui.checkbox(&mut data.delete, "Delete the old folders afterwards"));
                        ui.add_space(10.0);
                        let label = if matches!(data.state, MoveState::Failed(_)) { "Retry" } else { "Move my data here" };
                        let moved = ui.add_enabled_ui(short.is_none(), |ui| centred(ui, |ui| look::button(ui, label, BUTTON, true))).inner;
                        if moved.clicked() {
                            action = Some(Action::MoveData);
                        }
                        ui.add_space(8.0);
                        if centred(ui, |ui| look::button(ui, "Start fresh", BUTTON, false)).clicked() {
                            action = Some(Action::StartFresh);
                        }
                    }
                }
                ui.add_space(4.0);
            });
        action
    }
}

/// a button in the middle of the card
fn centred(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> egui::Response) -> egui::Response {
    ui.vertical_centered(add).inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::move_data::{Places, Plan};

    /// each state of the window draws whole inside a 640 by 480 window
    #[test]
    fn every_state_draws_inside_a_small_window() {
        let home = std::env::temp_dir().join(format!("uprisinghack-move-window-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("config")).unwrap();
        std::fs::write(home.join("config/settings.toml"), "x").unwrap();
        let plan = Plan::find(&Places { config: Some(home.join("config")), ..Places::default() }).unwrap();
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(640.0, 480.0));
        for (state, free) in [
            (MoveState::Asking, None),
            (MoveState::Asking, Some(0)),
            (MoveState::Moving(Arc::default()), None),
            (MoveState::Failed("C:\\Users\\player\\AppData\\Roaming\\UprisingHack\\states: access denied".to_owned()), Some(0)),
        ] {
            let data = MoveData { plan: Arc::new(plan.clone()), root: home.join("UserData"), free, delete: false, state };
            let mut menus = Menus { move_data: Some(data), ..Menus::default() };
            for _ in 0..3 {
                let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
                ctx.run_ui(input, |ui| drop(menus.move_data(ui.ctx()))).drop_without_applying_deltas();
            }
            let card = ctx.memory(|memory| memory.area_rect(egui::Id::new("move data"))).unwrap();
            assert!(screen.contains_rect(card), "{card:?} in {screen:?}");
        }
        let _ = std::fs::remove_dir_all(&home);
    }
}
