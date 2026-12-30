//! Pages opened from Solo Pause. Only the entry button uses a game text slot.
use super::{Settings, SettingsTab, heading};
use crate::row_settings::{self, Group::*};

enum Section {
    Controls(row_settings::Group),
    Hud,
}

use Section::*;

macro_rules! pages {
    ($($page:ident, $title:literal => [$($heading:literal => $section:expr),+ $(,)?];)+) => {
        #[derive(Clone, Copy, PartialEq, Eq)]
        pub(super) enum Page { $($page,)+ }

        pub(super) const TABS: &[(SettingsTab, &str)] = &[
            $((SettingsTab::Pc(Page::$page), $title),)+
        ];

        impl Page {
            fn sections(self) -> &'static [(&'static str, Section)] {
                match self {
                    $(Self::$page => &[$(($heading, $section),)+],)+
                }
            }
        }
    };
}

pages! {
    Movement, "Movement" => [
        "Keyboard and controller" => Controls(Both),
        "Keyboard" => Controls(Movement),
    ];
    Aim, "Aim" => [
        "Aiming mode" => Controls(AimMode),
        "Mouse" => Controls(Mouse),
        "Controller" => Controls(Stick),
    ];
    Camera, "Camera" => [
        "Battles" => Controls(Camera),
        "Idol View" => Controls(Idols),
    ];
    Display, "HUD" => ["Battle HUD" => Hud];
}

impl Page {
    pub(super) fn show(self, ui: &mut egui::Ui, settings: &mut Settings) {
        for &(label, ref section) in self.sections() {
            ui.push_id(label, |ui| {
                heading(ui, label);
                match section {
                    Controls(group) => row_settings::controls(ui, settings, *group),
                    Hud => crate::settings_registry::hud(ui, &mut settings.pc.presentation),
                }
            });
        }
    }
}
