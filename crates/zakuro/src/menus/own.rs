//! The Game Preferences on the Settings Window's pages: the settings the game
//! keeps in its own save, which its Options and Pause had pages for (ADR 0027).
use zakuro_core::aim_mouse::{GamePreferences, SubtitlePlace};

use super::{heading, look, look::{Hint, Slide}};

/// what helps in a battle, on the Game page
pub(super) fn battle(ui: &mut egui::Ui, game: &mut GamePreferences) {
    heading(ui, "Battle");
    look::toggle(ui, &mut game.guide_arrow, "Guide Arrow").hint("Shows a green arrow pointing the way to go.");
    look::toggle(ui, &mut game.aim_assist, "Aim Assist").hint("Guides the reticle up or down toward enemies in Land Battles.");
    look::toggle(ui, &mut game.shot_homing, "Shot Homing").hint("Shots home in on enemies. Turning it off is for experts.");
    look::toggle(ui, &mut game.autofire, "Autofire").hint("Fires by itself while the reticle is on an enemy. Together does without it.");
}

/// what is heard and read, on the Sound page
pub(super) fn sound(ui: &mut egui::Ui, game: &mut GamePreferences) {
    let percent = |value: f64| format!("{:.0}%", value * 100.0);
    Slide::new(&mut game.music, 0.0..=1.0, "Music volume").step(0.05).reads(percent).show(ui);
    Slide::new(&mut game.voice, 0.0..=1.0, "Voice volume").step(0.05).reads(percent).show(ui);
    Slide::new(&mut game.sfx, 0.0..=1.0, "Sound effects volume").step(0.05).reads(percent).show(ui);
    let places = [SubtitlePlace::Upper, SubtitlePlace::Lower, SubtitlePlace::Off];
    look::choice(ui, &mut game.subtitles, "Subtitles", places, |place| match place {
        SubtitlePlace::Upper => "Top screen",
        SubtitlePlace::Lower => "Bottom screen",
        SubtitlePlace::Off => "Off",
    })
    .hint("Where what is said is written. The bottom screen shows only in Dual Screen Mode.");
    if let Some(dialogue) = &mut game.dialogue {
        look::toggle(ui, dialogue, "Dialogue").hint("Play with or without what the characters say.");
    }
}
