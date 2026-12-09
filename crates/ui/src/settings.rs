use std::path::PathBuf;

use gpui_kit::component::{Theme, ThemeMode, set_locale};
use gpui_kit::{App, WindowAppearance};
use serde::{Deserialize, Serialize};

use crate::i18n::locale_code;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocaleSetting {
    System,
    En,
    Ru,
}

impl Default for LocaleSetting {
    fn default() -> Self {
        Self::System
    }
}

impl LocaleSetting {
    pub fn resolve(self) -> &'static str {
        match self {
            Self::System => locale_code(),
            Self::En => "en",
            Self::Ru => "ru",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeSetting {
    System,
    Light,
    Dark,
}

impl Default for ThemeSetting {
    fn default() -> Self {
        Self::System
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Comfortable,
    Compact,
}

impl Default for Density {
    fn default() -> Self {
        Self::Comfortable
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub locale: LocaleSetting,
    #[serde(default)]
    pub theme: ThemeSetting,
    #[serde(default)]
    pub density: Density,
    #[serde(default = "default_page_size")]
    pub page_size: u32,
    #[serde(default = "default_memory_limit")]
    pub memory_limit_gb: u8,
}

fn default_version() -> u32 {
    1
}

fn default_page_size() -> u32 {
    500
}

fn default_memory_limit() -> u8 {
    4
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            locale: LocaleSetting::System,
            theme: ThemeSetting::System,
            density: Density::Comfortable,
            page_size: 500,
            memory_limit_gb: 4,
        }
    }
}

impl Settings {
    pub fn data_dir() -> PathBuf {
        if let Ok(dir) = std::env::var("CSVX_DATA_DIR") {
            return PathBuf::from(dir);
        }
        if let Some(dirs) = directories::ProjectDirs::from("dev", "csvx", "CSV Explorer") {
            dirs.data_dir().to_path_buf()
        } else {
            std::env::temp_dir().join("csv-explorer")
        }
    }

    pub fn db_path() -> PathBuf {
        Self::data_dir().join("workspace.duckdb")
    }

    pub fn path() -> PathBuf {
        Self::data_dir().join("settings.json")
    }

    pub fn load() -> Self {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match serde_json::from_str(&text) {
                Ok(settings) => settings,
                Err(error) => {
                    tracing::warn!("failed to parse {}: {error}", path.display());
                    Self::default()
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                tracing::warn!("failed to read {}: {error}", path.display());
                Self::default()
            }
        }
    }

    pub fn save(&self) {
        let path = Self::path();
        let Some(parent) = path.parent() else {
            return;
        };
        if let Err(error) = std::fs::create_dir_all(parent) {
            tracing::warn!("failed to create settings directory: {error}");
            return;
        }
        let Ok(text) = serde_json::to_string_pretty(self) else {
            return;
        };
        let temp = path.with_extension("json.tmp");
        if let Err(error) = std::fs::write(&temp, text) {
            tracing::warn!("failed to write settings: {error}");
            return;
        }
        if let Err(error) = std::fs::rename(&temp, &path) {
            tracing::warn!("failed to replace settings: {error}");
        }
    }

    pub fn apply(&self, cx: &mut App) {
        set_locale(self.locale.resolve());
        let appearance = cx.window_appearance();
        Theme::change(self.theme_mode(appearance), None, cx);
        cx.refresh_windows();
    }

    pub fn theme_mode(&self, appearance: WindowAppearance) -> ThemeMode {
        match self.theme {
            ThemeSetting::Light => ThemeMode::Light,
            ThemeSetting::Dark => ThemeMode::Dark,
            ThemeSetting::System => match appearance {
                WindowAppearance::Dark | WindowAppearance::VibrantDark => ThemeMode::Dark,
                _ => ThemeMode::Light,
            },
        }
    }
}
