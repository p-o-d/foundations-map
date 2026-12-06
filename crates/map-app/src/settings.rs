//! Native cross-platform settings persistence (`settings.json`).
//!
//! Stored in the OS-standard application configuration directory via `dirs::config_dir()`:
//! - **Linux**:   `$XDG_CONFIG_HOME/foundations-map/settings.json`
//!   (defaults to `~/.config/foundations-map/settings.json`)
//! - **Windows**: `%APPDATA%\foundations-map\settings.json`
//! - **macOS**:   `~/Library/Application Support/foundations-map/settings.json`

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

const APP_CONFIG_DIR: &str = "foundations-map";
const SETTINGS_FILENAME: &str = "settings.json";

fn default_true() -> bool {
    true
}

fn default_locale() -> u32 {
    44
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// Manual override for the X4 Foundations installation directory (`None` = auto-detect).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_dir: Option<PathBuf>,
    /// Manual override for the X4 savegame directory (`None` = auto-detect).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub save_dir: Option<PathBuf>,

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
    #[serde(default = "default_true")]
    pub show_3d_vaults: bool,
    #[serde(default = "default_true")]
    pub show_3d_model_preview: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            game_dir: None,
            save_dir: None,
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
            show_3d_vaults: true,
            show_3d_model_preview: true,
        }
    }
}

/// Platform-native path to `settings.json`.
pub fn settings_file_path() -> Option<PathBuf> {
    dirs::config_dir().map(|base| base.join(APP_CONFIG_DIR).join(SETTINGS_FILENAME))
}

/// Load persisted settings from the platform-native `settings.json` file.
/// Returns `(settings, existed_on_disk)`. Falls back to `AppSettings::default()`
/// when the file does not exist or cannot be parsed.
pub fn load_from_disk() -> (AppSettings, bool) {
    let Some(path) = settings_file_path() else {
        return (AppSettings::default(), false);
    };
    load_from_path(&path)
}

/// Load settings from an explicit path (used directly by unit tests).
pub fn load_from_path(path: &Path) -> (AppSettings, bool) {
    if !path.exists() {
        return (AppSettings::default(), false);
    }
    match std::fs::read_to_string(path) {
        Ok(json) => match serde_json::from_str::<AppSettings>(&json) {
            Ok(settings) => (settings, true),
            Err(e) => {
                eprintln!(
                    "[map] Invalid settings file {:?} ({e}); using defaults",
                    path
                );
                (AppSettings::default(), false)
            }
        },
        Err(e) => {
            eprintln!("[map] Failed to read settings file {:?}: {e}", path);
            (AppSettings::default(), false)
        }
    }
}

/// Persist settings to the platform-native `settings.json` file.
pub fn save_to_disk(settings: &AppSettings) -> std::io::Result<PathBuf> {
    let path = settings_file_path().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Could not resolve OS configuration directory",
        )
    })?;
    save_to_path(&path, settings)?;
    Ok(path)
}

/// Atomically persist pretty-printed JSON settings to `path`, creating parent
/// directories as needed.
pub fn save_to_path(path: &Path, settings: &AppSettings) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(settings)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let tmp_path = path.with_extension("json.tmp");
    if std::fs::write(&tmp_path, &json).is_ok() && std::fs::rename(&tmp_path, path).is_ok() {
        return Ok(());
    }
    let _ = std::fs::remove_file(&tmp_path);
    std::fs::write(path, json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_locale_is_english() {
        let s = AppSettings::default();
        assert_eq!(s.locale, 44);
        assert!(s.game_dir.is_none());
        assert!(s.save_dir.is_none());
        assert!(s.show_3d_grid);
        assert!(s.show_3d_stems);
    }

    #[test]
    fn settings_serde_roundtrip() {
        let s = AppSettings {
            game_dir: Some(PathBuf::from("/games/X4 Foundations")),
            save_dir: Some(PathBuf::from("/saves/x4/save")),
            locale: 49,
            show_3d_stems: false,
            ..Default::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        let back: AppSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn legacy_locale_only_json_deserializes_with_defaults() {
        let back: AppSettings = serde_json::from_str(r#"{"locale":33}"#).unwrap();
        assert_eq!(back.locale, 33);
        assert!(back.game_dir.is_none());
        assert!(back.save_dir.is_none());
        assert!(back.show_map_badges);
        assert!(back.show_3d_starfield);
        assert!(back.show_3d_vaults);
        assert!(back.show_3d_model_preview);
    }

    #[test]
    fn disk_save_and_load_roundtrip_creates_parents_atomically() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("foundations-map").join("settings.json");

        let (initial, existed) = load_from_path(&path);
        assert!(!existed);
        assert_eq!(initial, AppSettings::default());

        let custom = AppSettings {
            game_dir: Some(PathBuf::from(
                r"D:\SteamLibrary\steamapps\common\X4 Foundations",
            )),
            save_dir: Some(PathBuf::from(
                r"C:\Users\Pilot\Documents\Egosoft\X4\12345\save",
            )),
            locale: 7,
            show_map_badges: false,
            ..Default::default()
        };
        save_to_path(&path, &custom).unwrap();
        assert!(path.is_file());
        assert!(!path.with_extension("json.tmp").exists());

        let (loaded, existed) = load_from_path(&path);
        assert!(existed);
        assert_eq!(loaded, custom);
    }
}
