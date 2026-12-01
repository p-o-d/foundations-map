//! Persistent app settings stored via eframe's Storage trait.

use serde::{Deserialize, Serialize};

const STORAGE_KEY: &str = "foundations-map-settings";

fn default_true() -> bool {
    true
}

fn default_locale() -> u32 {
    44
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    /// X4 locale ID — 44 (English) by default.
    #[serde(default = "default_locale")]
    pub locale: u32,

    // ── 2D Map preferences ────────────────────────────────────────────────
    #[serde(default = "default_true")]
    pub show_map_badges: bool,
    #[serde(default = "default_true")]
    pub show_cluster_labels: bool,
    #[serde(default = "default_true")]
    pub animate_highways: bool,

    // ── 3D Sector View preferences ────────────────────────────────────────
    #[serde(default = "default_true")]
    pub show_3d_starfield: bool,
    #[serde(default = "default_true")]
    pub show_3d_grid: bool,
    #[serde(default = "default_true")]
    pub show_3d_stems: bool,
    #[serde(default = "default_true")]
    pub show_3d_gate_labels: bool,
    #[serde(default = "default_true")]
    pub show_3d_ships: bool,
    #[serde(default = "default_true")]
    pub show_3d_stations: bool,
    #[serde(default = "default_true")]
    pub show_3d_wrecks: bool,
    #[serde(default = "default_true")]
    pub show_3d_gates: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            locale: 44,
            show_map_badges: true,
            show_cluster_labels: true,
            animate_highways: true,
            show_3d_starfield: true,
            show_3d_grid: true,
            show_3d_stems: true,
            show_3d_gate_labels: true,
            show_3d_ships: true,
            show_3d_stations: true,
            show_3d_wrecks: true,
            show_3d_gates: true,
        }
    }
}

/// Load persisted settings. Falls back to `AppSettings::default()` if storage
/// is absent (first run, or no persistence backend available).
pub fn load(storage: Option<&dyn eframe::Storage>) -> AppSettings {
    storage
        .and_then(|s| s.get_string(STORAGE_KEY))
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default()
}

/// Persist settings. Called from `eframe::App::save`.
pub fn save(storage: &mut dyn eframe::Storage, s: &AppSettings) {
    if let Ok(json) = serde_json::to_string(s) {
        storage.set_string(STORAGE_KEY, json);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_locale_is_english() {
        let s = AppSettings::default();
        assert_eq!(s.locale, 44);
        assert!(s.show_3d_grid);
        assert!(s.show_3d_stems);
    }

    #[test]
    fn settings_serde_roundtrip() {
        let s = AppSettings {
            locale: 49,
            show_3d_stems: false,
            ..Default::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back.locale, 49);
        assert!(!back.show_3d_stems);
        assert!(back.show_3d_grid);
    }

    #[test]
    fn legacy_locale_only_json_deserializes_with_defaults() {
        let back: AppSettings = serde_json::from_str(r#"{"locale":33}"#).unwrap();
        assert_eq!(back.locale, 33);
        assert!(back.show_map_badges);
        assert!(back.show_3d_starfield);
    }
}
