use crate::chart::kline::{ChartPreset, SettingsSnapshot};
use crate::layout::MAX_NAME_LENGTH;
use serde_json::{Map, Value};
use std::path::PathBuf;
use uuid::Uuid;

/// Extension of a template shared as a file (Export… / Import… in the Templates section).
pub const TEMPLATE_EXTENSION: &str = "vaynex-template";
const TEMPLATE_FORMAT: &str = "vaynex-template";
const TEMPLATE_VERSION: u64 = 1;

#[derive(Default)]
pub struct Library {
    presets: Vec<ChartPreset>,
}

#[derive(Debug, Clone)]
pub enum Command {
    Create {
        name: String,
        settings: Box<SettingsSnapshot>,
    },
    Save {
        id: Uuid,
        settings: Box<SettingsSnapshot>,
    },
    Rename {
        id: Uuid,
        name: String,
    },
    Duplicate(Uuid),
    /// A template read from a .vaynex-template file, added to the list without applying it.
    Import {
        name: String,
        settings: Box<SettingsSnapshot>,
    },
    Remove(Uuid),
    Reorder {
        index: usize,
        target: usize,
    },
}

impl Library {
    pub fn from_config(presets: Vec<ChartPreset>) -> Self {
        Self {
            presets: presets
                .into_iter()
                .map(|mut preset| {
                    preset.settings = preset.settings.normalized_preset();
                    preset
                })
                .collect(),
        }
    }

    pub fn entries(&self) -> &[ChartPreset] {
        &self.presets
    }

    pub fn get(&self, id: Option<Uuid>) -> Option<&ChartPreset> {
        self.presets.iter().find(|preset| Some(preset.id) == id)
    }

    pub fn unique_name(&self, proposed: &str, except: Option<Uuid>) -> String {
        crate::util::unique_name(
            if proposed.trim().is_empty() {
                "Preset"
            } else {
                proposed
            },
            self.presets
                .iter()
                .filter(|preset| Some(preset.id) != except)
                .map(|preset| preset.name.as_str()),
            MAX_NAME_LENGTH,
        )
    }

    fn get_mut(&mut self, id: Uuid) -> Result<&mut ChartPreset, String> {
        self.presets
            .iter_mut()
            .find(|preset| preset.id == id)
            .ok_or_else(|| "This preset no longer exists.".to_owned())
    }

    fn add(&mut self, name: &str, settings: SettingsSnapshot) -> Uuid {
        let id = Uuid::new_v4();
        self.presets.push(ChartPreset {
            id,
            name: self.unique_name(name, None),
            settings: settings.normalized_preset(),
        });
        id
    }

    pub fn update(&mut self, command: Command) -> Result<Option<Uuid>, String> {
        match command {
            Command::Create { name, settings } => {
                if name.trim().is_empty() {
                    return Err("Enter a preset name.".into());
                }
                Ok(Some(self.add(&name, *settings)))
            }
            Command::Save { id, settings } => {
                self.get_mut(id)?.settings = settings.normalized_preset();
                Ok(None)
            }
            Command::Rename { id, name } => {
                if name.trim().is_empty() {
                    return Err("Enter a preset name.".into());
                }
                let name = self.unique_name(&name, Some(id));
                self.get_mut(id)?.name = name;
                Ok(None)
            }
            Command::Duplicate(id) => {
                let preset = self.get(Some(id)).ok_or("This preset no longer exists.")?;
                let name = format!("{} copy", preset.name);
                self.add(&name, preset.settings.clone());
                Ok(None)
            }
            Command::Import { name, settings } => {
                let name = if name.trim().is_empty() {
                    "Imported".to_owned()
                } else {
                    name
                };
                self.add(&name, *settings);
                Ok(None)
            }
            Command::Remove(id) => {
                self.get_mut(id)?;
                self.presets.retain(|preset| preset.id != id);
                Ok(None)
            }
            Command::Reorder { index, target } => {
                crate::util::reorder_vec(&mut self.presets, index, target)
                    .ok_or("This preset order is no longer available.")?;
                Ok(None)
            }
        }
    }
}

/// A template read from a file.
#[derive(Debug, Clone)]
pub struct ImportedTemplate {
    pub name: String,
    pub settings: SettingsSnapshot,
    /// Parts of the file this version could not read (left at their defaults).
    pub skipped: Vec<String>,
    /// Indicators the file uses that are not installed here (custom scripts of the other PC).
    pub missing_indicators: Vec<String>,
    /// The file comes from a newer VAYNEX.
    pub newer: bool,
}

/// A template as a self-contained, portable JSON file: indicators with their settings, candle
/// colours, panels and chart options. It holds no paths or IDs of this PC (a new ID is given on
/// import), so it opens the same on any computer.
pub fn template_json(preset: &ChartPreset) -> Result<String, String> {
    let settings = serde_json::to_value(preset.settings.clone().normalized_preset())
        .map_err(|e| format!("Could not write the template: {e}"))?;
    let file = serde_json::json!({
        "format": TEMPLATE_FORMAT,
        "version": TEMPLATE_VERSION,
        "app": format!("VAYNEX {}", env!("CARGO_PKG_VERSION")),
        "name": preset.name,
        "settings": settings,
    });
    serde_json::to_string_pretty(&file).map_err(|e| format!("Could not write the template: {e}"))
}

/// Reads a template file. Accepts this format, a bare saved preset (`{id, name, settings}`) or
/// bare chart settings; unknown fields are ignored and parts an older or newer VAYNEX wrote
/// differently are skipped one by one instead of failing the whole file. `fallback_name` (the
/// file name) names a file without one.
pub fn parse_template(text: &str, fallback_name: &str) -> Result<ImportedTemplate, String> {
    let value: Value = serde_json::from_str(text.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("This is not a VAYNEX template file ({e})."))?;
    let Value::Object(mut root) = value else {
        return Err("This is not a VAYNEX template file.".into());
    };
    if let Some(format) = root.get("format").and_then(Value::as_str)
        && format != TEMPLATE_FORMAT
    {
        return Err(format!(
            "This file is a \"{format}\", not a VAYNEX template."
        ));
    }
    let newer = root
        .get("version")
        .and_then(Value::as_u64)
        .is_some_and(|v| v > TEMPLATE_VERSION);
    let name = root
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(fallback_name)
        .chars()
        .take(MAX_NAME_LENGTH)
        .collect::<String>();
    let settings = match root.remove("settings") {
        Some(settings @ Value::Object(_)) => settings,
        Some(_) => return Err("The template's settings are damaged.".into()),
        None if root.contains_key("format") => {
            return Err("The template file has no settings.".into());
        }
        // bare chart settings
        None => Value::Object(root),
    };
    let (settings, skipped) = lenient_settings(settings);
    let settings = settings.normalized_preset();
    let mut missing_indicators: Vec<String> = settings
        .indicator_instances
        .iter()
        .filter(|instance| !instance.kind.is_registered())
        .map(|instance| instance.kind.id().to_owned())
        .collect();
    missing_indicators.dedup();
    Ok(ImportedTemplate {
        name,
        settings,
        skipped,
        missing_indicators,
        newer,
    })
}

/// Chart settings from JSON, keeping every part that reads: a field this version cannot read
/// is dropped (default), and in a list only the entries that cannot be read are dropped.
fn lenient_settings(value: Value) -> (SettingsSnapshot, Vec<String>) {
    if let Ok(settings) = serde_json::from_value::<SettingsSnapshot>(value.clone()) {
        return (settings, Vec::new());
    }
    let Value::Object(map) = value else {
        return (SettingsSnapshot::default(), vec!["settings".into()]);
    };
    let reads = |key: &str, v: Value| {
        let mut one = Map::new();
        one.insert(key.to_owned(), v);
        serde_json::from_value::<SettingsSnapshot>(Value::Object(one)).is_ok()
    };
    let mut kept = Map::new();
    let mut skipped = Vec::new();
    for (key, v) in map {
        if reads(&key, v.clone()) {
            kept.insert(key, v);
            continue;
        }
        if let Value::Array(items) = v {
            let total = items.len();
            let good: Vec<Value> = items
                .into_iter()
                .filter(|item| reads(&key, Value::Array(vec![item.clone()])))
                .collect();
            skipped.push(format!("{} of {total} {key}", total - good.len()));
            kept.insert(key, Value::Array(good));
        } else {
            skipped.push(key);
        }
    }
    match serde_json::from_value::<SettingsSnapshot>(Value::Object(kept)) {
        Ok(settings) => (settings, skipped),
        Err(_) => (SettingsSnapshot::default(), vec!["settings".into()]),
    }
}

/// A file name for a template: its name without characters Windows, macOS or Linux reject.
pub fn template_file_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_end_matches('.');
    let stem = if clean.is_empty() { "Template" } else { clean };
    format!("{stem}.{TEMPLATE_EXTENSION}")
}

/// Where the file dialogs open: "VAYNEX Templates" in the user's Documents, made on first use.
pub fn templates_dir() -> Option<PathBuf> {
    let dir = dirs_next::document_dir()?.join("VAYNEX Templates");
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::kline::IndicatorInstance;

    fn sample() -> ChartPreset {
        let mut settings = SettingsSnapshot::default();
        settings.options.candlestick.opacity_percent = 55;
        settings.primary_scale_inverted = true;
        let kind = crate::chart::kline::IndicatorId::parse("core.volume").unwrap();
        settings.indicator_instances = vec![IndicatorInstance::new(
            crate::chart::kline::IndicatorInstanceId::default_for(&kind),
            kind,
        )];
        ChartPreset {
            id: Uuid::new_v4(),
            name: "Gold scalping".into(),
            settings,
        }
    }

    #[test]
    fn template_file_round_trips() {
        let preset = sample();
        let text = template_json(&preset).unwrap();
        assert!(text.contains("\"format\": \"vaynex-template\""));
        assert!(!text.contains(&preset.id.to_string()), "no IDs of this PC");
        let back = parse_template(&text, "file").unwrap();
        assert_eq!(back.name, "Gold scalping");
        assert_eq!(back.settings, preset.settings.clone().normalized_preset());
        assert!(back.skipped.is_empty() && !back.newer);

        let mut library = Library::default();
        library
            .update(Command::Import {
                name: back.name.clone(),
                settings: Box::new(back.settings.clone()),
            })
            .unwrap();
        library
            .update(Command::Import {
                name: back.name,
                settings: Box::new(back.settings),
            })
            .unwrap();
        let names: Vec<&str> = library.entries().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names.len(), 2);
        assert_ne!(names[0], names[1], "a second import gets its own name");
    }

    #[test]
    fn unknown_and_broken_parts_are_skipped() {
        let preset = sample();
        let mut file: Value = serde_json::from_str(&template_json(&preset).unwrap()).unwrap();
        file["version"] = Value::from(99);
        file["future_field"] = Value::from("ignored");
        let settings = file["settings"].as_object_mut().unwrap();
        settings.insert("brand_new_option".into(), Value::from(true));
        settings.insert("primary_scale_inverted".into(), Value::from("not a bool"));
        settings
            .get_mut("indicator_instances")
            .and_then(Value::as_array_mut)
            .unwrap()
            .push(Value::from(42));
        let back = parse_template(&file.to_string(), "file").unwrap();
        assert!(back.newer);
        assert!(
            !back.settings.primary_scale_inverted,
            "unreadable field falls back to default"
        );
        assert_eq!(
            back.settings.indicator_instances.len(),
            1,
            "the readable indicator is kept"
        );
        assert_eq!(back.settings.options.candlestick.opacity_percent, 55);
        assert_eq!(back.skipped.len(), 2);
    }

    #[test]
    fn older_shapes_and_bad_files() {
        let preset = sample();
        // a preset as stored in saved-state.json, and bare chart settings
        let stored = serde_json::to_string(&preset).unwrap();
        assert_eq!(parse_template(&stored, "x").unwrap().name, "Gold scalping");
        let bare = serde_json::to_string(&preset.settings).unwrap();
        let back = parse_template(&bare, "From file").unwrap();
        assert_eq!(back.name, "From file");
        assert_eq!(back.settings.options.candlestick.opacity_percent, 55);
        // a custom indicator of another PC is listed, not an error
        let mut file: Value = serde_json::from_str(&template_json(&preset).unwrap()).unwrap();
        file["settings"]["indicator_instances"][0]["indicator"] = Value::from("user.someone-else");
        let back = parse_template(&file.to_string(), "x").unwrap();
        assert_eq!(back.missing_indicators, ["user.someone-else"]);

        assert!(parse_template("not json", "x").is_err());
        assert!(parse_template("[1,2]", "x").is_err());
        assert!(parse_template(r#"{"format":"something-else","settings":{}}"#, "x").is_err());
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(
            template_file_name("Gold: 1m/5m?"),
            "Gold_ 1m_5m_.vaynex-template"
        );
        assert_eq!(template_file_name("  "), "Template.vaynex-template");
    }
}
