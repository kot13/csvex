use std::path::PathBuf;

use gpui_kit::component::{Theme, ThemeMode, set_locale};
use gpui_kit::{App, Global, WindowAppearance};
use serde::{Deserialize, Serialize};

use crate::i18n::locale_code;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum LocaleSetting {
    #[default]
    System,
    En,
    Ru,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeSetting {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    #[default]
    Comfortable,
    Compact,
}
impl Global for Density {}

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
    #[serde(default)]
    pub mcp_enabled: bool,
    #[serde(default)]
    pub mcp_allow_write_sql: bool,
    #[serde(default)]
    pub mcp_allow_write_dashboards: bool,
}

fn default_version() -> u32 {
    2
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
            version: 2,
            locale: LocaleSetting::System,
            theme: ThemeSetting::System,
            density: Density::Comfortable,
            page_size: 500,
            memory_limit_gb: 4,
            mcp_enabled: false,
            mcp_allow_write_sql: false,
            mcp_allow_write_dashboards: false,
        }
    }
}

impl Settings {
    pub fn data_dir() -> PathBuf {
        csvx_ipc::data_dir()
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
            Ok(text) => match serde_json::from_str::<Self>(&text) {
                Ok(mut settings) => {
                    if settings.version < 2 {
                        settings.version = 2;
                    }
                    settings
                }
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
        let mut settings = self.clone();
        settings.version = 2;
        let Ok(text) = serde_json::to_string_pretty(&settings) else {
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
        cx.set_global(self.density);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_default_dashboard_writes_off() {
        let settings: Settings =
            serde_json::from_str(r#"{"version":2,"mcp_enabled":true,"mcp_allow_write_sql":true}"#)
                .expect("old settings");
        assert!(settings.mcp_allow_write_sql);
        assert!(!settings.mcp_allow_write_dashboards);
    }

    #[test]
    fn dashboard_write_setting_round_trips() {
        let settings = Settings {
            mcp_allow_write_dashboards: true,
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).expect("json");
        let parsed: Settings = serde_json::from_str(&text).expect("parse");
        assert!(parsed.mcp_allow_write_dashboards);
    }
}
