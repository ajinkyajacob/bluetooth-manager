//! Application preferences stored as JSON in `%APPDATA%\bluetooth-manager`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePref {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemePref {
    pub fn label(self) -> &'static str {
        match self {
            ThemePref::System => "System",
            ThemePref::Light => "Light",
            ThemePref::Dark => "Dark",
        }
    }

    pub const ALL: [ThemePref; 3] = [ThemePref::System, ThemePref::Light, ThemePref::Dark];
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub theme: ThemePref,
    /// Closing the main window hides it to the tray instead of quitting.
    pub close_to_tray: bool,
    /// Start hidden in the tray when launched without arguments.
    pub start_minimized: bool,
    /// Mirror of the HKCU Run registry entry, for display only.
    pub autostart: bool,
    /// Last outer window size in logical points.
    pub window_size: Option<[f32; 2]>,
    /// Last outer window position in logical points.
    pub window_pos: Option<[f32; 2]>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: ThemePref::System,
            close_to_tray: true,
            start_minimized: false,
            autostart: false,
            window_size: None,
            window_pos: None,
        }
    }
}

pub fn config_dir() -> PathBuf {
    match std::env::var("APPDATA") {
        Ok(dir) if !dir.is_empty() => PathBuf::from(dir).join("bluetooth-manager"),
        _ => PathBuf::from(".bluetooth-manager"),
    }
}

pub fn prefs_path() -> PathBuf {
    config_dir().join("prefs.json")
}

impl Preferences {
    pub fn load() -> Preferences {
        Preferences::load_from(&prefs_path())
    }

    /// Load preferences from a specific path, falling back to defaults when
    /// the file is missing or corrupt.
    pub fn load_from(path: &Path) -> Preferences {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.save_to(&prefs_path())
    }

    pub fn save_to(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(self)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
        std::fs::write(path, json)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let p = Preferences::default();
        assert_eq!(p.theme, ThemePref::System);
        assert!(p.close_to_tray);
        assert!(!p.start_minimized);
        assert!(!p.autostart);
        assert!(p.window_size.is_none());
    }

    #[test]
    fn round_trips_through_json() {
        let p = Preferences {
            theme: ThemePref::Dark,
            close_to_tray: false,
            start_minimized: true,
            autostart: true,
            window_size: Some([980.0, 640.0]),
            window_pos: Some([120.0, 80.0]),
        };
        let s = serde_json::to_string(&p).unwrap();
        let back: Preferences = serde_json::from_str(&s).unwrap();
        assert_eq!(p, back);
    }

    #[test]
    fn unknown_and_missing_fields_use_defaults() {
        let p: Preferences = serde_json::from_str(r#"{"theme":"dark","future_field":42}"#).unwrap();
        assert_eq!(p.theme, ThemePref::Dark);
        assert!(p.close_to_tray);
        assert!(!p.start_minimized);
    }

    #[test]
    fn load_from_missing_or_corrupt_file_gives_defaults() {
        let dir = std::env::temp_dir().join(format!(
            "bluetooth-manager-test-{}",
            std::process::id()
        ));
        let missing = dir.join("does-not-exist.json");
        assert_eq!(Preferences::load_from(&missing), Preferences::default());

        let corrupt = dir.join("corrupt.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&corrupt, "{not json").unwrap();
        assert_eq!(Preferences::load_from(&corrupt), Preferences::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_then_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "bluetooth-manager-test-save-{}",
            std::process::id()
        ));
        let path = dir.join("prefs.json");
        let p = Preferences {
            theme: ThemePref::Light,
            window_size: Some([900.0, 600.0]),
            ..Default::default()
        };
        p.save_to(&path).unwrap();
        assert_eq!(Preferences::load_from(&path), p);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
