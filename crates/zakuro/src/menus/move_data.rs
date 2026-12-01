//! the Move Data Window: on a portable copy's first start, it offers to bring the player's data over from the system's folders

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use egui::{RichText, Vec2};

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
    fn short_by(&self) -> Option<u64> {
        self.free.filter(|&free| free < self.plan.bytes).map(|free| self.plan.bytes - free)
    }
}

const WIDTH: f32 = 460.0;

impl Menus {
    /// the Move Data Window, over the Setup Screen while there's one
    pub fn move_data(&mut self, ctx: &egui::Context) -> Option<Action> {
        let data = self.move_data.as_mut()?;
        let mut action = None;
        egui::Modal::new(egui::Id::new("move data")).show(ctx, |ui| {
            ui.set_width(WIDTH);
            ui.heading("Bring your data here?");
            ui.add_space(6.0);
            ui.label(format!(
                "This copy of UprisingHack keeps everything in its UserData folder, which is empty. \
                 Your saves, save states, settings, mods and cheats from before are still in the system's folders, {} in all.",
                size_text(data.plan.bytes)
            ));
            ui.add_space(4.0);
            ui.label(
                RichText::new("The recompiled game and the shader cache stay where they are, and UprisingHack still finds them there. To keep using the system's folders instead, close UprisingHack and delete portable.txt beside it.")
                    .small()
                    .weak(),
            );
            ui.add_space(8.0);
            match &data.state {
                MoveState::Moving(progress) => {
                    let copied = progress.copied.load(Ordering::Relaxed).min(data.plan.bytes);
                    let share = if data.plan.bytes == 0 { 1.0 } else { copied as f32 / data.plan.bytes as f32 };
                    ui.add(egui::ProgressBar::new(share).text(format!("{} of {}", size_text(copied), size_text(data.plan.bytes))));
                    ui.add_space(6.0);
                    if ui.add_enabled(!progress.cancel.load(Ordering::Relaxed), egui::Button::new("Cancel")).clicked() {
                        action = Some(Action::CancelMoveData);
                    }
                    ctx.request_repaint();
                }
                state => {
                    if let MoveState::Failed(error) = state {
                        ui.colored_label(super::look::PROBLEM, format!("The data couldn't be moved, and nothing was changed: {error}"));
                        ui.add_space(6.0);
                    }
                    let short = data.short_by();
                    if let Some(short) = short {
                        ui.colored_label(super::look::PROBLEM, format!("The drive UserData is on needs {} more free space to take it.", size_text(short)));
                    }
                    ui.checkbox(&mut data.delete, "Delete the old folders afterwards");
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let label = if matches!(data.state, MoveState::Failed(_)) { "Retry" } else { "Move my data here" };
                        if ui.add_enabled(short.is_none(), egui::Button::new(label).min_size(Vec2::new(160.0, 28.0))).clicked() {
                            action = Some(Action::MoveData);
                        }
                        if ui.add(egui::Button::new("Start fresh").min_size(Vec2::new(110.0, 28.0))).clicked() {
                            action = Some(Action::StartFresh);
                        }
                    });
                }
            }
        });
        action
    }
}
