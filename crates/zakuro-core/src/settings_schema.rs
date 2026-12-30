//! Data shared by built-in menus and declarative Mod settings.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Toggle(bool),
    Number(f64),
    Choice(String),
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Control {
    Toggle,
    Slider { min: f64, max: f64, step: f64 },
    Choice { choices: Vec<String> },
}

impl Control {
    // Compare slider positions, since e.g. a 0.3 manifest value can be
    // produced by the widget as three steps of 0.1.
    fn matches(&self, selected: &Value, expected: &Value) -> bool {
        match (self, selected, expected) {
            (Self::Slider { min, step, .. }, Value::Number(a), Value::Number(b)) => {
                ((a - min) / step).round() == ((b - min) / step).round()
            }
            _ => selected == expected,
        }
    }

    pub fn accepts(&self, value: &Value) -> bool {
        match (self, value) {
            (Self::Toggle, Value::Toggle(_)) => true,
            (Self::Choice { choices }, Value::Choice(v)) => choices.contains(v),
            (Self::Slider { min, max, step }, Value::Number(v)) => {
                let index = (v - min) / step;
                v >= min && v <= max && (index - index.round()).abs() < 1e-6
            }
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Field {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    pub default: Value,
    pub requires: Option<String>,
    #[serde(flatten)]
    pub control: Control,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Menu {
    title: String,
    version: u32,
}

/// A Mod can select an extra pack below variants/<folder>/textures.
/// The path is one component, never a user-entered path or command.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Variant {
    setting: String,
    equals: Value,
    folder: String,
}

pub type Values = BTreeMap<String, Value>;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schema {
    menu: Menu,
    pub settings: Vec<Field>,
    #[serde(default)]
    variants: Vec<Variant>,
    #[serde(default)]
    translations: BTreeMap<String, BTreeMap<String, String>>,
}

fn identifier(id: &str) -> bool {
    (1..=64).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

impl Schema {
    pub fn parse(text: &str) -> Result<Self, String> {
        let schema: Self = toml::from_str(text).map_err(|e| e.to_string())?;
        if schema.menu.version != 1
            || schema.menu.title.trim().is_empty()
            || !(1..=128).contains(&schema.settings.len())
        {
            return Err("Expected a version 1 menu with a title and 1–128 settings".into());
        }
        let mut known = BTreeMap::new();
        for field in &schema.settings {
            let id = &field.id;
            if !identifier(id) || known.contains_key(id) || field.label.trim().is_empty() {
                return Err(format!("Invalid or duplicate setting {id:?}"));
            }
            if let Some(parent) = &field.requires {
                if !matches!(known.get(parent), Some(Control::Toggle)) {
                    return Err(format!("{id} requires an earlier toggle named {parent}"));
                }
            }
            match &field.control {
                Control::Slider { min, max, step } => {
                    let count = (max - min) / step;
                    if !step.is_finite()
                        || *step <= 0.0
                        || !(1.0..=100000.0).contains(&count)
                        || (count - count.round()).abs() > 1e-6
                    {
                        return Err(format!("Invalid slider range or step for {id}"));
                    }
                }
                Control::Choice { choices } => {
                    if !(2..=64).contains(&choices.len())
                        || choices
                            .iter()
                            .enumerate()
                            .any(|(i, c)| c.trim().is_empty() || choices[..i].contains(c))
                    {
                        return Err(format!("Invalid choices for {id}"));
                    }
                }
                Control::Toggle => {}
            }
            if !field.control.accepts(&field.default) {
                return Err(format!("Invalid default for {id}"));
            }
            known.insert(id.clone(), field.control.clone());
        }
        for variant in &schema.variants {
            if !identifier(&variant.folder)
                || !known
                    .get(&variant.setting)
                    .is_some_and(|c| c.accepts(&variant.equals))
            {
                return Err(format!("Invalid texture variant for {}", variant.setting));
            }
        }
        Ok(schema)
    }

    pub fn text<'a>(&'a self, locale: &str, key: &str, fallback: &'a str) -> &'a str {
        self.translations
            .get(locale)
            .and_then(|table| table.get(key))
            .map_or(fallback, String::as_str)
    }

    pub fn title(&self, locale: &str) -> &str {
        self.text(locale, "title", &self.menu.title)
    }

    pub fn resolve(&self, saved: &Values) -> Values {
        self.settings
            .iter()
            .map(|f| {
                let value = saved
                    .get(&f.id)
                    .filter(|v| f.control.accepts(v))
                    .unwrap_or(&f.default);
                (f.id.clone(), value.clone())
            })
            .collect()
    }

    pub fn enabled(&self, field: &Field, values: &Values) -> bool {
        let mut next = field.requires.as_ref();
        while let Some(id) = next {
            if values.get(id) != Some(&Value::Toggle(true)) {
                return false;
            }
            next = self
                .settings
                .iter()
                .find(|f| &f.id == id)
                .and_then(|f| f.requires.as_ref());
        }
        true
    }
}

/// A title and installed folder form the namespace. Keep preferences outside
/// the Mod, including when it is replaced, removed or temporarily disabled.
#[derive(Clone, Debug)]
pub struct ModSettings {
    pub schema: Schema,
    pub values: Values,
    path: PathBuf,
}

fn read(path: &Path) -> Result<Option<String>, String> {
    use std::io::Read;
    const LIMIT: u64 = 256 * 1024;
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.to_string()),
    };
    let mut text = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > LIMIT {
        return Err("Settings file exceeds 256 KiB".into());
    }
    Ok(Some(text))
}

impl ModSettings {
    pub fn load(data: &Path, title: u64, item: &crate::mods::Mod) -> Result<Option<Self>, String> {
        if item.loose() {
            return Ok(None);
        }
        let Some(text) = read(&item.dir.join("settings.toml"))? else {
            return Ok(None);
        };
        let schema = Schema::parse(&text)?;
        let path = data
            .join("mod-settings")
            .join(format!("{title:016X}"))
            .join(&item.name)
            .join("values.toml");
        let saved = match read(&path)? {
            Some(text) => toml::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?,
            None => Values::new(),
        };
        let values = schema.resolve(&saved);
        Ok(Some(Self {
            schema,
            values,
            path,
        }))
    }

    pub fn save(&self) -> Result<(), String> {
        let text = toml::to_string_pretty(&self.schema.resolve(&self.values))
            .map_err(|e| e.to_string())?;
        let fresh = self.path.with_extension("toml.new");
        std::fs::create_dir_all(self.path.parent().unwrap())
            .and_then(|_| std::fs::write(&fresh, text))
            .and_then(|_| std::fs::rename(fresh, &self.path))
            .map_err(|e| format!("{}: {e}", self.path.display()))
    }

    pub fn packs(&self, dir: &Path) -> Vec<PathBuf> {
        self.schema
            .variants
            .iter()
            .filter(|v| {
                self.schema.settings.iter().any(|f| {
                    f.id == v.setting
                        && self.schema.enabled(f, &self.values)
                        && self
                            .values
                            .get(&f.id)
                            .is_some_and(|selected| f.control.matches(selected, &v.equals))
                })
            })
            .map(|v| dir.join("variants").join(&v.folder).join("textures"))
            .filter(|p| p.is_dir())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SAMPLE: &str = include_str!("../../../kiu/examples/marker-pack/settings.toml");

    #[test]
    fn rejects_bad_manifests() {
        for (old, new) in [
            ("version = 1", "version = 99"),
            ("id = \"style\"", "id = \"custom\""),
            ("step = 0.5", "step = 0.0"),
            ("max = 1.0", "max = nan"),
            ("default = 0.5", "default = 0.7"),
            ("default = true", "default = 1"),
            ("default = \"Classic\"", "default = \"Other\""),
            ("requires = \"custom\"", "requires = \"style\""),
            ("folder = \"bright\"", "folder = \"../outside\""),
            ("equals = 1.0", "equals = 1.5"),
        ] {
            assert!(Schema::parse(&SAMPLE.replace(old, new)).is_err(), "{new}");
        }
    }

    #[test]
    fn slider_comparisons_use_the_step_index() {
        let control = Control::Slider {
            min: 0.,
            max: 1.,
            step: 0.1,
        };
        assert!(control.matches(&Value::Number(0.3), &Value::Number(3. * 0.1)));
        assert!(!control.matches(&Value::Number(0.4), &Value::Number(3. * 0.1)));
    }

    #[test]
    fn fallback_and_nested_dependencies() {
        let schema = Schema::parse(SAMPLE).unwrap();
        assert_eq!(schema.title("fr"), "Options des marqueurs");
        assert_eq!(schema.title("de"), "Marker pack settings");
        let mut values = schema.resolve(&Values::from([
            ("brightness".into(), Value::Number(-1.0)),
            ("style".into(), Value::Choice("Old".into())),
        ]));
        assert_eq!(values, schema.resolve(&Values::new()));
        values.insert("custom".into(), Value::Toggle(false));
        assert!(!schema.enabled(&schema.settings[1], &values));
        assert!(schema.enabled(&schema.settings[0], &values));
        let nested = Schema::parse(
            &SAMPLE
                .replace(
                    "[[settings]]\nid = \"style\"",
                    r#"[[settings]]
id = "more"
type = "toggle"
label = "More"
requires = "custom"
default = true

[[settings]]
id = "style""#,
                )
                .replace(
                    "default = \"Classic\"\nrequires = \"custom\"",
                    "default = \"Classic\"\nrequires = \"more\"",
                ),
        )
        .unwrap();
        let values = nested.resolve(&values);
        assert!(!nested.enabled(&nested.settings[2], &values));
    }
}
