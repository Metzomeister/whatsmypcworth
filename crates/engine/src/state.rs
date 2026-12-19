//! What the engine remembers between runs (`<data_dir>/state.json`).
//!
//! Never the hardware snapshot: only the user's own edits and the automatic matches. Reading is
//! tolerant: unknown fields are ignored, missing or malformed fields (and single malformed list
//! entries) fall back to their defaults instead of discarding the whole file.

use crate::matches::SavedMatch;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use wmpcw_model::{ComponentKind, Country, MatchedProduct};

/// File name inside the data folder.
pub(crate) const STATE_FILE: &str = "state.json";
/// Format version written into the file.
const VERSION: u32 = 1;

/// A part the user added by hand.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ManualEntry {
    pub id: String,
    pub kind: ComponentKind,
    pub text: String,
    #[serde(default = "one")]
    pub quantity: u32,
}

fn one() -> u32 {
    1
}

/// A per-component setting. `name` ties it to the part it was made for: when another part
/// shows up under the same id after a hardware change, the setting no longer applies.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct QuantityOverride {
    pub component: String,
    pub name: String,
    pub quantity: u32,
}

/// A component left out of the total, or removed from the list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct ComponentMark {
    pub component: String,
    pub name: String,
}

/// A product the user chose by hand.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Pin {
    pub component: String,
    pub name: String,
    pub product: MatchedProduct,
    /// Market the product was chosen in.
    #[serde(default)]
    pub country: Option<Country>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub(crate) struct SavedState {
    pub version: u32,
    /// Country chosen by hand (`None` = detect).
    pub country: Option<Country>,
    pub manual: Vec<ManualEntry>,
    pub quantities: Vec<QuantityOverride>,
    pub excluded: Vec<ComponentMark>,
    /// Detected components the user removed from the list.
    pub removed: Vec<ComponentMark>,
    pub pins: Vec<Pin>,
    pub matches: Vec<SavedMatch>,
}

impl SavedState {
    /// Reads the state from `dir`. A missing or unreadable file gives the default state.
    pub fn load(dir: &Path) -> SavedState {
        let path = dir.join(STATE_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => SavedState::from_json(&text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => SavedState::default(),
            Err(e) => {
                log::warn!("cannot read {}: {e}", path.display());
                SavedState::default()
            }
        }
    }

    /// Parses the file content, keeping whatever is readable.
    pub fn from_json(text: &str) -> SavedState {
        let value: serde_json::Value = match serde_json::from_str(text) {
            Ok(v) => v,
            Err(e) => {
                log::warn!("saved state is not valid JSON ({e}); starting fresh");
                return SavedState::default();
            }
        };
        let Some(obj) = value.as_object() else {
            log::warn!("saved state is not a JSON object; starting fresh");
            return SavedState::default();
        };
        SavedState {
            version: field(obj, "version").unwrap_or(VERSION),
            country: field(obj, "country"),
            manual: list(obj, "manual"),
            quantities: list(obj, "quantities"),
            excluded: list(obj, "excluded"),
            removed: list(obj, "removed"),
            pins: list(obj, "pins"),
            matches: list(obj, "matches"),
        }
    }

    /// Writes the state atomically (temporary file + rename) into `dir`.
    pub fn save(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut out = self.clone();
        out.version = VERSION;
        let bytes = serde_json::to_vec_pretty(&out).map_err(|e| e.to_string())?;
        let target = dir.join(STATE_FILE);
        let temp: PathBuf = dir.join(format!("{STATE_FILE}.{}.tmp", std::process::id()));
        std::fs::write(&temp, &bytes).map_err(|e| format!("{}: {e}", temp.display()))?;
        std::fs::rename(&temp, &target).map_err(|e| {
            let _ = std::fs::remove_file(&temp);
            format!("{}: {e}", target.display())
        })
    }

    pub fn quantity(&self, id: &str, name: &str) -> Option<u32> {
        self.quantities.iter().find(|q| q.component == id && q.name == name).map(|q| q.quantity)
    }

    pub fn is_excluded(&self, id: &str, name: &str) -> bool {
        self.excluded.iter().any(|m| m.component == id && m.name == name)
    }

    pub fn is_removed(&self, id: &str, name: &str) -> bool {
        self.removed.iter().any(|m| m.component == id && m.name == name)
    }

    pub fn pin(&self, id: &str, name: &str) -> Option<&Pin> {
        self.pins.iter().find(|p| p.component == id && p.name == name)
    }

    /// Drops every setting that refers to component `id`.
    pub fn forget_component(&mut self, id: &str) {
        self.quantities.retain(|q| q.component != id);
        self.excluded.retain(|m| m.component != id);
        self.pins.retain(|p| p.component != id);
        self.matches.retain(|m| m.component != id);
    }
}

fn field<T: DeserializeOwned>(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Option<T> {
    let value = obj.get(key)?;
    if value.is_null() {
        return None;
    }
    match serde_json::from_value(value.clone()) {
        Ok(v) => Some(v),
        Err(e) => {
            log::warn!("saved state: ignoring field {key:?}: {e}");
            None
        }
    }
}

fn list<T: DeserializeOwned>(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> Vec<T> {
    let Some(items) = obj.get(key).and_then(|v| v.as_array()) else { return Vec::new() };
    items
        .iter()
        .filter_map(|item| match serde_json::from_value(item.clone()) {
            Ok(v) => Some(v),
            Err(e) => {
                log::warn!("saved state: ignoring an entry of {key:?}: {e}");
                None
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wmpcw_model::ProductRef;

    fn sample() -> SavedState {
        let product =
            ProductRef { provider: "geizhals".into(), id: "123".into(), url: "https://geizhals.de/a123".into() };
        SavedState {
            version: VERSION,
            country: Some(Country::AT),
            manual: vec![ManualEntry {
                id: "manual-1".into(),
                kind: ComponentKind::PowerSupply,
                text: "be quiet! Pure Power 12 M 750W".into(),
                quantity: 1,
            }],
            quantities: vec![QuantityOverride {
                component: "disk-0".into(),
                name: "Samsung 990 Pro 2TB".into(),
                quantity: 2,
            }],
            excluded: vec![ComponentMark { component: "gpu-0".into(), name: "X".into() }],
            removed: vec![ComponentMark { component: "disk-1".into(), name: "Y".into() }],
            pins: vec![Pin {
                component: "cpu-0".into(),
                name: "Intel Core i5-14600K".into(),
                product: MatchedProduct {
                    product: product.clone(),
                    title: "Intel Core i5-14600K".into(),
                    image_url: None,
                    score: 100,
                    pinned: true,
                },
                country: Some(Country::DE),
            }],
            matches: vec![SavedMatch {
                component: "cpu-0".into(),
                name: "Intel Core i5-14600K".into(),
                country: Country::DE,
                product,
                title: "t".into(),
                image_url: None,
                score: 90,
            }],
        }
    }

    #[test]
    fn round_trip_through_a_folder() {
        let dir = tempfile::tempdir().unwrap();
        let state = sample();
        state.save(dir.path()).unwrap();
        assert_eq!(SavedState::load(dir.path()), state);
        // Saving again replaces the file (rename over an existing file).
        let mut changed = state.clone();
        changed.country = None;
        changed.save(dir.path()).unwrap();
        assert_eq!(SavedState::load(dir.path()), changed);
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn missing_file_and_garbage_give_defaults() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(SavedState::load(dir.path()), SavedState::default());
        assert_eq!(SavedState::from_json("not json"), SavedState::default());
        assert_eq!(SavedState::from_json("[1,2]"), SavedState::default());
    }

    #[test]
    fn tolerant_of_unknown_missing_and_broken_fields() {
        let text = r#"{
            "future_field": {"x": 1},
            "country": "nope!",
            "manual": [
                {"id": "manual-1", "kind": "Cooler", "text": "Noctua NH-D15", "extra": true},
                {"id": "manual-2", "kind": "NoSuchKind", "text": "?"},
                {"id": "manual-3", "kind": "Fan", "text": "Arctic P12", "quantity": 5}
            ],
            "quantities": "wrong type"
        }"#;
        let state = SavedState::from_json(text);
        assert_eq!(state.country, None);
        assert_eq!(state.manual.len(), 2);
        assert_eq!(state.manual[0].quantity, 1);
        assert_eq!(state.manual[1].quantity, 5);
        assert!(state.quantities.is_empty());
        assert!(state.pins.is_empty());
    }

    #[test]
    fn settings_are_tied_to_the_part_name() {
        let state = sample();
        assert_eq!(state.quantity("disk-0", "Samsung 990 Pro 2TB"), Some(2));
        assert_eq!(state.quantity("disk-0", "Another drive"), None);
        assert!(state.is_excluded("gpu-0", "X"));
        assert!(!state.is_excluded("gpu-0", "Z"));
        assert!(state.pin("cpu-0", "Intel Core i5-14600K").is_some());
        let mut s = state;
        s.forget_component("cpu-0");
        assert!(s.pins.is_empty() && s.matches.is_empty());
    }
}
