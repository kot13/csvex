use std::path::PathBuf;
use std::sync::Arc;

use rmcp::handler::server::skill_catalog::SkillCatalog;

pub const SKILL_URIS: &[&str] = &[
    "skill://explore-dataset/SKILL.md",
    "skill://duckdb-sql/SKILL.md",
    "skill://compare-csv/SKILL.md",
    "skill://analyze-activity/SKILL.md",
    "skill://export-results/SKILL.md",
];

pub fn load() -> Option<Arc<SkillCatalog>> {
    let dir = skills_dir()?;
    match SkillCatalog::from_dir(&dir) {
        Ok(catalog) => Some(Arc::new(catalog)),
        Err(error) => {
            tracing::error!("could not load MCP skills from {}: {error}", dir.display());
            None
        }
    }
}

fn skills_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("CSVX_SKILLS_DIR") {
        return Some(PathBuf::from(dir));
    }
    if let Ok(executable) = std::env::current_exe()
        && let Some(bundle) = executable
            .parent()
            .map(|parent| parent.join("../Resources/skills"))
        && bundle.is_dir()
    {
        return Some(bundle);
    }
    let development = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills");
    development.is_dir().then_some(development)
}

pub fn instructions(has_skills: bool) -> String {
    let mut text = String::from(
        "CSV Explorer is a local CSV analytics app. When the user refers to the open tab, \
         call get_active_dataset first; otherwise call list_datasets. Never guess dataset ids. \
         execute_sql returns a result_id, metadata, and a small sample; the full result stays \
         in the app. Use get_result for pages and export_csv for a file. Write SQL only when \
         the user enabled it in Settings → MCP.",
    );
    if has_skills {
        text.push_str(" Skills: ");
        text.push_str(&SKILL_URIS.join(", "));
        text.push('.');
    }
    text
}
