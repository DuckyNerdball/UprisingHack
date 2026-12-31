//! Ordered host settings. Actions such as picking files stay with the window.
use super::*;

/// a dump's program id and the languages imported for it, the Language choices are theirs
pub(super) type Dump<'a> = (Option<u64>, &'a [Language]);
/// for the groups without the Language setting
pub(super) const NO_DUMP: Dump<'static> = (None, &[]);

macro_rules! editor {
    (language, $id:expr) => {
        |ui, value| language(ui, value, $id.0, $id.1)
    };
    ($plain:ident, $id:expr) => {
        $plain
    };
}

macro_rules! shared {
    ($($group:ident [$($before:ident),*] { $($field:ident => $editor:ident,)* } [$($after:ident),*])*) => {
        #[derive(Clone, Copy, PartialEq)]
        pub(super) enum Group { $($group,)* }

        pub(super) fn show(ui: &mut egui::Ui, settings: &mut Settings, group: Group, id: Dump<'_>, hz: Option<f64>) {
            match group {
                $(Group::$group => {
                    $(local!(ui, settings, hz, $before);)*
                    $(
                        let enabled = match stringify!($field) {
                            "resolution" | "texture_packs" => settings.hardware_rasterizer,
                            "depth_3d" => settings.stereo != Stereo3d::Off,
                            _ => true,
                        };
                        ui.add_enabled_ui(enabled, |ui| (editor!($editor, id))(ui, &mut settings.$field));
                    )*
                    $(local!(ui, settings, hz, $after);)*
                },)*
            }
        }

        pub(super) fn overrides(ui: &mut egui::Ui, game: &mut GameSettings, general: &Settings, id: u64, imported: &[Language]) {
            ui.heading("Graphics");
            $(
                if Group::$group == Group::Display {
                    ui.separator();
                    ui.heading("Display");
                }
                if Group::$group == Group::Emulation {
                    ui.separator();
                    ui.heading("Emulation");
                }
                $(own(ui, &mut game.$field, &general.$field, editor!($editor, (Some(id), imported)));)*
            )*
        }
    };
}

fn choice<T: Copy + PartialEq, L: Into<egui::WidgetText>>(
    ui: &mut egui::Ui,
    value: &mut T,
    label: &str,
    choices: impl IntoIterator<Item = T>,
    name: impl Fn(T) -> L,
) -> egui::Response {
    egui::ComboBox::from_label(label)
        .selected_text(name(*value))
        .show_ui(ui, |ui| {
            for option in choices {
                ui.selectable_value(value, option, name(option));
            }
        })
        .response
}

macro_rules! local {
    ($ui:ident, $s:ident, $hz:ident, dual_screen) => { dual_screen($ui, $s) };
    ($ui:ident, $s:ident, $hz:ident, renderer) => {
        choice($ui, &mut $s.renderer, "Graphics API", [Renderer::Vulkan, Renderer::OpenGl],
            |v| match v { Renderer::Vulkan => "Vulkan", Renderer::OpenGl => "OpenGL" })
    };
    ($ui:ident, $s:ident, $hz:ident, frame_rate) => {
        if let Some(hz) = $hz {
            choice($ui, &mut $s.frame_rate, "Frame rate", crate::row_settings::rates(hz), |v|v.name(hz))
                .on_hover_text("How often the game updates and shows a picture. Refresh locks need V-Sync, which Auto picks. A cap or Uncapped can judder on displays without variable refresh.");
        }
    };
    ($ui:ident, $s:ident, $hz:ident, swap_eyes) => {
        $ui.add_enabled_ui($s.stereo != Stereo3d::Off, |ui| {
            ui.checkbox(&mut $s.swap_eyes, "Swap eyes").on_hover_text("Each eye gets the other's picture, for cross-eyed viewing, glasses worn backwards or a display that counts its halves or rows the other way.");
        })
    };
    ($ui:ident, $s:ident, $hz:ident, volume) => {
        $ui.add(egui::Slider::new(&mut $s.volume, 0.0..=1.0).text("Volume").show_value(false))
    };
    ($ui:ident, $s:ident, $hz:ident, show_log) => {
        if cfg!(windows) {
            $ui.checkbox(&mut $s.show_log, "Show the log window").on_hover_text("The console window beside the game. The log is still written to its file.");
        }
    };
    ($ui:ident, $s:ident, $hz:ident, $field:ident) => { $field($ui, &mut $s.$field) };
}

macro_rules! host_editors {
    (choices { $($field:ident: $ty:ty, $label:literal, $help:literal;)* }
     toggles { $($flag:ident, $title:literal, $hint:literal;)* }) => {
        $(fn $field(ui: &mut egui::Ui, value: &mut $ty) {
            let response = choice(ui, value, $label, <$ty>::ALL, <$ty>::name);
            if !$help.is_empty() { response.on_hover_text($help); }
        })*
        $(fn $flag(ui: &mut egui::Ui, value: &mut bool) {
            let response = ui.checkbox(value, $title);
            if !$hint.is_empty() { response.on_hover_text($hint); }
        })*
    };
}

host_editors! {
    choices {
        microphone: MicrophoneSource, "Microphone", "What the console's microphone hears. The computer's microphone is open only while the game listens. Holding M blows into it either way.";
        camera: CameraSource, "Cameras", "What the console's cameras see. The computer's camera turns on only while a game takes pictures.";
        presentation: Presentation, "Presentation", "V-Sync waits for each refresh. Adaptive V-Sync lets a late picture through at once and can tear. Fast V-Sync shows the newest picture at each refresh without waiting. Off shows each picture at once and can tear. Auto chooses based on the frame rate when High Refresh Mode is active. OpenGL supports V-Sync on or off.";
        update_channel: crate::updater::UpdateChannel, "Update channel", "";
    }
    toggles {
        recompile_on_startup, "Automatically recompile on startup", "When off, startup uses a compatible build or opens the Setup Screen, where you can recompile manually.";
        mute, "Mute", "";
        show_fps, "Show the frame rate", "";
        developer_tools, "Developer tools", "The Debug window, on F7 while playing: warp to any part of a chapter, invincibility and hearts. The game saves what it changes.";
    }
}

crate::settings::host_fields!(shared);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_all_groups_preserves_values_and_inheritance() {
        let mut settings = Settings::default();
        settings.pc.aim.air_mouse_sensitivity = 0.731;
        settings.pc.presentation.field_of_view = 1.13;
        let before = settings.clone();
        let mut game = GameSettings::default();
        egui::Context::default()
            .run_ui(Default::default(), |ui| {
                macro_rules! open {
                ($($group:ident $before:tt $shared:tt $after:tt)*) => {
                    $(show(ui, &mut settings, Group::$group, NO_DUMP, Some(60.0));)*
                };
            }
                crate::settings::host_fields!(open);
                overrides(ui, &mut game, &settings, 1, &[]);
                use crate::row_settings::{Group::*, controls};
                for group in [Movement, Both, Mouse, Stick, Idols, Camera] {
                    controls(ui, &mut settings, group);
                }
            })
            .drop_without_applying_deltas();
        assert_eq!(settings, before);
        assert_eq!(game, GameSettings::default());
    }
}
