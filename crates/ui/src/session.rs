use std::path::PathBuf;

use csvx_engine::{ColumnSpec, GridQuery};
use serde::{Deserialize, Serialize};

use crate::settings::Settings;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionTab {
    pub title: String,
    pub table: String,
    pub columns: Vec<ColumnSpec>,
    pub query: GridQuery,
    pub filter_column: String,
    pub filter_value: String,
    #[serde(default)]
    pub widths: Vec<f32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Session {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub tabs: Vec<SessionTab>,
    #[serde(default)]
    pub active: Option<usize>,
}

fn default_version() -> u32 {
    1
}

impl Session {
    pub fn path() -> PathBuf {
        Settings::data_dir().join("workspace.json")
    }

    pub fn load() -> Option<Self> {
        let path = Self::path();
        let text = std::fs::read_to_string(&path).ok()?;
        match serde_json::from_str(&text) {
            Ok(session) => Some(session),
            Err(error) => {
                tracing::warn!("failed to parse {}: {error}", path.display());
                None
            }
        }
    }

    pub fn save(&self) {
        let path = Self::path();
        let Some(parent) = path.parent() else {
            return;
        };
        if let Err(error) = std::fs::create_dir_all(parent) {
            tracing::warn!("failed to create session directory: {error}");
            return;
        }
        let Ok(text) = serde_json::to_string_pretty(self) else {
            return;
        };
        let temp = path.with_extension("json.tmp");
        if let Err(error) = std::fs::write(&temp, text) {
            tracing::warn!("failed to write session: {error}");
            return;
        }
        if let Err(error) = std::fs::rename(&temp, &path) {
            tracing::warn!("failed to replace session: {error}");
        }
    }
}
