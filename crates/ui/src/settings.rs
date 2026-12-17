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
    /// Selected downloadable model id. The model file itself lives in the
    /// workspace data directory, never in the app bundle.
    #[serde(default)]
    pub local_model_id: Option<String>,
    /// Path to a user-selected GGUF file. Takes precedence over the built-in
    /// model id; the file stays where the user chose it.
    #[serde(default)]
    pub local_model_path: Option<String>,
    #[serde(default = "default_local_context_tokens")]
    pub local_context_tokens: u32,
    #[serde(default = "default_local_max_output_tokens")]
    pub local_max_output_tokens: u32,
}

fn default_version() -> u32 {
    4
}

fn default_page_size() -> u32 {
    500
}

fn default_memory_limit() -> u8 {
    4
}

fn default_local_context_tokens() -> u32 {
    16_384
}

fn default_local_max_output_tokens() -> u32 {
    2_048
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 4,
            locale: LocaleSetting::System,
            theme: ThemeSetting::System,
            density: Density::Comfortable,
            page_size: 500,
            memory_limit_gb: 4,
            mcp_enabled: false,
            mcp_allow_write_sql: false,
            mcp_allow_write_dashboards: false,
            local_model_id: None,
            local_model_path: None,
            local_context_tokens: 16_384,
            local_max_output_tokens: 2_048,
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
                    if settings.version < 4 {
                        settings.version = 4;
                    }
                    settings.normalize_model_selection();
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
        settings.version = 4;
        let Ok(text) = serde_json::to_string_pretty(&settings) else {
            return;
        };
        if let Err(error) = crate::atomic::write_atomic(&path, text.as_bytes()) {
            tracing::warn!("failed to save settings: {error}");
        }
    }

    pub fn apply(&self, cx: &mut App) {
        set_locale(self.locale.resolve());
        cx.set_global(self.density);
        let appearance = cx.window_appearance();
        Theme::change(self.theme_mode(appearance), None, cx);
        cx.refresh_windows();
    }

    /// A model removed from the catalogue should not stay selected. The file
    /// may remain on disk; the user can delete it manually.
    fn normalize_model_selection(&mut self) {
        if self
            .local_model_id
            .as_deref()
            .is_some_and(|id| csvx_assistant::model(id).is_none())
        {
            self.local_model_id = None;
        }
        if self
            .local_model_path
            .as_deref()
            .is_some_and(|path| path.trim().is_empty())
        {
            self.local_model_path = None;
        }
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

    #[test]
    fn old_settings_get_local_ai_defaults() {
        let settings: Settings = serde_json::from_str(
            r#"{"version":2,"locale":"ru","mcp_enabled":true,"mcp_allow_write_sql":true}"#,
        )
        .expect("old settings");
        assert_eq!(settings.locale, LocaleSetting::Ru);
        assert!(settings.mcp_enabled);
        assert!(settings.local_model_id.is_none());
        assert!(settings.local_model_path.is_none());
        assert_eq!(settings.local_context_tokens, 16_384);
        assert_eq!(settings.local_max_output_tokens, 2_048);
    }

    #[test]
    fn local_ai_settings_round_trip() {
        let settings = Settings {
            local_model_id: Some("qwen3.5-9b-q4_k_m".into()),
            local_context_tokens: 32_768,
            local_max_output_tokens: 4_096,
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).expect("json");
        let parsed: Settings = serde_json::from_str(&text).expect("parse");
        assert_eq!(parsed.local_model_id.as_deref(), Some("qwen3.5-9b-q4_k_m"));
        assert_eq!(parsed.local_context_tokens, 32_768);
        assert_eq!(parsed.local_max_output_tokens, 4_096);
        assert_eq!(parsed.version, 4);
    }

    #[test]
    fn custom_model_path_round_trips_and_blank_paths_are_cleared() {
        let settings = Settings {
            local_model_path: Some("/models/own.gguf".into()),
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).expect("json");
        let parsed: Settings = serde_json::from_str(&text).expect("parse");
        assert_eq!(parsed.local_model_path.as_deref(), Some("/models/own.gguf"));
        assert_eq!(parsed.version, 4);

        let mut blank = Settings {
            local_model_path: Some("  ".into()),
            ..Settings::default()
        };
        blank.normalize_model_selection();
        assert!(blank.local_model_path.is_none());
    }

    #[test]
    fn unknown_model_selection_is_cleared_on_load() {
        let mut settings = Settings {
            local_model_id: Some("qwen3.5-0.8b-q4_k_m".into()),
            ..Settings::default()
        };
        settings.normalize_model_selection();
        assert!(settings.local_model_id.is_none());

        let mut selected = Settings {
            local_model_id: Some("qwen3.5-9b-q4_k_m".into()),
            ..Settings::default()
        };
        selected.normalize_model_selection();
        assert_eq!(
            selected.local_model_id.as_deref(),
            Some("qwen3.5-9b-q4_k_m")
        );

        let mut removed = Settings {
            local_model_id: Some("qwen3.5-2b-q4_k_m".into()),
            ..Settings::default()
        };
        removed.normalize_model_selection();
        assert!(removed.local_model_id.is_none());
    }
}
