//! Typed bindings for the HUD catalogue. No second store of player settings.
use crate::preferences::Presentation;
use crate::settings::Language;
#[cfg(test)]
use serde_json::{Value as Json, json};
use std::sync::LazyLock;
use zakuro_core::aim_mouse::RowSettings;
use zakuro_core::settings_schema::{Control, Field, ModSettings, Value, Values};
use zakuro_gpu::TargetMarkers;

pub(crate) struct Binding {
    pub field: Field,
    pub read: fn(&Presentation) -> Value,
    pub write: fn(&mut Presentation, Value),
}

macro_rules! binding {
    ($id:ident, $label:literal, $help:literal, slider($range:ident, $step:literal)) => {{
        let (min, max) = Presentation::$range;
        bind(
            stringify!($id),
            $label,
            $help,
            Control::Slider {
                min: min.into(),
                max: max.into(),
                step: $step,
            },
            |p| Value::Number(p.$id.into()),
            |p, value| {
                if let Value::Number(n) = value {
                    p.$id = n as f32
                }
            },
        )
    }};
    ($id:ident, $label:literal, $help:literal, choice($ty:ident)) => {{
        let choices = $ty::ALL.iter().map(|v| v.name().to_owned()).collect();
        bind(
            stringify!($id),
            $label,
            $help,
            Control::Choice { choices },
            |p| Value::Choice(p.$id.name().to_owned()),
            |p, value| {
                if let Value::Choice(name) = value {
                    if let Some(v) = $ty::ALL.into_iter().find(|v| v.name() == name) {
                        p.$id = v;
                    }
                }
            },
        )
    }};
}

fn bind(
    id: &str,
    label: &str,
    help: &str,
    control: Control,
    read: fn(&Presentation) -> Value,
    write: fn(&mut Presentation, Value),
) -> Binding {
    Binding {
        field: Field {
            id: id.into(),
            label: label.into(),
            description: help.into(),
            control,
            default: read(&Presentation::default()),
            requires: None,
        },
        read,
        write,
    }
}

macro_rules! bindings {
    (steps { $($step:ident : $kind:ident $args:tt, $initial:expr, $short:literal, $label:literal, $help:literal;)* }
        toggles { $($field:ident : $flag:ident, $default:literal, $key:literal, $title:literal, $long:literal, $hint:literal, $art:expr;)* }) => {
        pub(crate) static HUD: LazyLock<Vec<Binding>> = LazyLock::new(|| vec![
            $(binding!($step, $label, $help, $kind $args),)*
            $(bind(stringify!($field), $long, $hint, Control::Toggle,
                |p| Value::Toggle(p.$field), |p, v| if let Value::Toggle(on) = v { p.$field = on }),)*
        ]);

        pub(crate) fn send(p: &Presentation, rows: &mut RowSettings) {
            $(rows.$flag = p.$field;)*
        }

        pub(crate) fn receive(p: &mut Presentation, rows: &RowSettings) -> bool {
            let mut changed = false;
            $(changed |= std::mem::replace(&mut p.$field, rows.$flag) != rows.$flag;)*
            changed
        }
    };
}
zakuro_core::hud_settings!(bindings);

pub(crate) fn lookup(key: &str) -> Option<&'static Binding> {
    HUD.iter().find(|b| b.field.id == key)
}

pub(crate) fn validate(p: &mut Presentation) {
    for b in HUD.iter() {
        if let Control::Slider { min, max, .. } = b.field.control {
            if let Value::Number(n) = (b.read)(p) {
                (b.write)(
                    p,
                    if n.is_finite() {
                        Value::Number(n.clamp(min, max))
                    } else {
                        b.field.default.clone()
                    },
                );
            }
        }
    }
}

fn widget(
    ui: &mut egui::Ui,
    field: &Field,
    value: &mut Value,
    label: &str,
    help: &str,
    name: impl Fn(&str) -> String,
) {
    ui.push_id(&field.id, |ui| {
        let response = match (&field.control, value) {
            (Control::Toggle, Value::Toggle(on)) => ui.checkbox(on, label),
            (Control::Slider { min, max, step }, Value::Number(n)) => {
                // Existing desktop values can fall between two pause-menu steps.
                ui.add(
                    egui::Slider::new(n, *min..=*max)
                        .text(label)
                        .step_by(*step)
                        .clamping(egui::SliderClamping::Edits),
                )
            }
            (Control::Choice { choices }, Value::Choice(choice)) => {
                egui::ComboBox::from_label(label)
                    .selected_text(name(choice))
                    .show_ui(ui, |ui| {
                        for option in choices {
                            ui.selectable_value(choice, option.clone(), name(option));
                        }
                    })
                    .response
            }
            _ => return,
        };
        if !help.is_empty() {
            response.on_hover_text(help);
        }
    });
}

pub(crate) fn hud(ui: &mut egui::Ui, p: &mut Presentation) {
    for b in HUD.iter() {
        let mut value = (b.read)(p);
        let f = &b.field;
        widget(ui, f, &mut value, &f.label, &f.description, str::to_owned);
        if value != (b.read)(p) {
            (b.write)(p, value);
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Panel {
    settings: ModSettings,
    saved: Values,
    error: Option<String>,
}

impl Panel {
    pub fn new(settings: ModSettings) -> Self {
        Self {
            saved: settings.values.clone(),
            settings,
            error: None,
        }
    }

    pub fn show(&mut self, ui: &mut egui::Ui, language: Language) -> bool {
        let locale = match language {
            Language::French => "fr",
            Language::Italian => "it",
            Language::Spanish => "es",
            Language::German => "de",
            Language::Japanese => "ja",
            _ => "en",
        };
        let mut saved = false;
        let schema = &self.settings.schema;
        let values = &mut self.settings.values;
        ui.collapsing(schema.title(locale), |ui| {
            for field in &schema.settings {
                if !schema.enabled(field, values) {
                    continue;
                }
                let id = &field.id;
                let label = schema.text(locale, id, &field.label);
                let help = schema.text(locale, &format!("{id}.help"), &field.description);
                widget(
                    ui,
                    field,
                    values.get_mut(id).unwrap(),
                    label,
                    help,
                    |name| {
                        schema
                            .text(locale, &format!("{id}.{name}"), name)
                            .to_owned()
                    },
                );
            }
            ui.horizontal(|ui| {
                if ui.button("Restore defaults").clicked() {
                    *values = schema.resolve(&Values::new());
                }
                if ui
                    .add_enabled(*values != self.saved, egui::Button::new("Apply"))
                    .clicked()
                {
                    saved = true;
                }
            });
            if let Some(error) = &self.error {
                ui.colored_label(egui::Color32::LIGHT_RED, error);
            }
        });
        if saved {
            self.error = self.settings.save().err();
            if self.error.is_none() {
                self.saved.clone_from(&self.settings.values);
                return true;
            }
        }
        false
    }
}

/// RecompLauncher writes TOML literals into the existing settings file.
#[cfg(test)]
fn launcher_hud() -> Vec<Json> {
    let mut items = Vec::new();
    for binding in HUD.iter() {
        let field = &binding.field;
        let literal = |v: &Value| match v {
            Value::Toggle(on) => on.to_string(),
            Value::Number(n) => format!("{:?}", *n as f32),
            Value::Choice(_) => {
                // Use the typed preference's actual serialized key, independent of its label.
                let mut p = Presentation::default();
                (binding.write)(&mut p, v.clone());
                let table = toml::Table::try_from(p).unwrap();
                table[&field.id].to_string()
            }
        };
        let key = format!("pc.presentation/{}", field.id);
        let mut item = json!({
            "id": field.id, "group":"Presentation", "label":field.label, "help":field.description,
            "defaults":{(key.clone()):literal(&field.default)}
        });
        let choice = |label: &str, value: Value| json!({"label":label, "set":{(key.clone()):literal(&value)}});
        match &field.control {
            Control::Toggle => {
                item["choices"] = json!([
                    choice("Off", Value::Toggle(false)),
                    choice("On", Value::Toggle(true))
                ])
            }
            Control::Choice { choices } => {
                item["choices"] = Json::Array(
                    choices
                        .iter()
                        .map(|v| choice(v, Value::Choice(v.clone())))
                        .collect(),
                )
            }
            Control::Slider { min, max, step } => {
                item["slider"] = json!({"key": key,"min":min,"max":max,"step":step,"format":"%.2f"})
            }
        }
        items.push(item);
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    fn launcher_settings() -> Vec<Json> {
        // Launcher-only switches and compound writes need their own encoding.
        let mut items: Vec<Json> =
            serde_json::from_str(include_str!("menus/launcher.json")).unwrap();
        let controls = crate::row_settings::launcher_controls();
        let pos = |items: &[Json], id: &str| items.iter().position(|v| v["id"] == id).unwrap();
        let language = pos(&items, "language");
        items.splice(language..language, launcher_hud());
        let sound = pos(&items, "volume");
        items.splice(sound..sound, controls);
        items
    }

    #[test]
    #[ignore = "writes the launcher manifest"]
    fn regenerate_launcher_settings() {
        let path =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../recomplauncher.json");
        let text = std::fs::read_to_string(&path).unwrap();
        let start = text.find("  \"settings\": [").unwrap();
        let end = text.find("  \"actions\": [").unwrap();
        let rows = launcher_settings()
            .iter()
            .map(|item| {
                let mut lines = vec![];
                for key in [
                    "id", "label", "group", "in", "advanced", "help", "defaults", "slider", "choices",
                ] {
                    if let Some(value) = item.get(key) {
                        let rendered = if let Some(choices) = value.as_array() {
                            let lines = choices
                                .iter()
                                .map(|v| format!("        {v}"))
                                .collect::<Vec<_>>()
                                .join(",\n");
                            format!("[\n{lines}\n      ]")
                        } else {
                            value.to_string()
                        };
                        lines.push(format!("      \"{key}\": {rendered}"));
                    }
                }
                format!("    {{\n{}\n    }}", lines.join(",\n"))
            })
            .collect::<Vec<_>>()
            .join(",\n");
        let updated = format!(
            "{}  \"settings\": [\n{}\n  ],\n{}",
            &text[..start],
            rows,
            &text[end..]
        );
        let parsed: Json = serde_json::from_str(&updated).unwrap();
        assert_eq!(parsed["settings"], Json::Array(launcher_settings()));
        std::fs::write(path, updated).unwrap();
    }

    #[test]
    fn launcher_and_registry_agree() {
        let manifest: Json =
            serde_json::from_str(include_str!("../../../recomplauncher.json")).unwrap();
        let entries = launcher_settings();
        let mut ids = std::collections::HashSet::new();
        for item in &entries {
            assert!(ids.insert(item["id"].as_str().unwrap()));
        }
        assert_eq!(manifest["settings"], Json::Array(entries));
    }
    #[test]
    fn opening_hud_keeps_existing_values() {
        let mut p = Presentation {
            hud_scale: 0.73,
            ..Presentation::default()
        };
        let before = p.clone();
        egui::Context::default()
            .run_ui(Default::default(), |ui| hud(ui, &mut p))
            .drop_without_applying_deltas();
        assert_eq!(p, before);
    }

    #[test]
    fn toggles_round_trip() {
        let mut p = Presentation::default();
        let mut rows = RowSettings::default();
        send(&p, &mut rows);
        assert!(!receive(&mut p, &rows));
        for b in HUD
            .iter()
            .filter(|b| matches!(b.field.control, Control::Toggle))
        {
            let Value::Toggle(v) = b.field.default else {
                unreachable!()
            };
            (b.write)(&mut p, Value::Toggle(!v));
        }
        send(&p, &mut rows);
        let mut copy = Presentation::default();
        assert!(receive(&mut copy, &rows));
        assert_eq!(p, copy);
    }
}
