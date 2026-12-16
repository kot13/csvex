use std::path::PathBuf;
use std::sync::Arc;

use rmcp::handler::server::skill_catalog::SkillCatalog;

const EXPLORE_DATASET_URI: &str = "skill://explore-dataset/SKILL.md";
const DUCKDB_SQL_URI: &str = "skill://duckdb-sql/SKILL.md";

const SKILL_URIS: &[&str] = &[
    EXPLORE_DATASET_URI,
    DUCKDB_SQL_URI,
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
        && let Some(dir) = packaged_skills_dir(&executable)
    {
        return Some(dir);
    }
    let development = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills");
    development.is_dir().then_some(development)
}

/// Packaged layouts: `Contents/Resources/skills` in the macOS app bundle and
/// `skills/` next to `csv-explorer.exe` in the Windows ZIP.
fn packaged_skills_dir(executable: &std::path::Path) -> Option<PathBuf> {
    let parent = executable.parent()?;
    let bundle = parent.join("../Resources/skills");
    if bundle.is_dir() {
        return Some(bundle);
    }
    let beside = parent.join("skills");
    beside.is_dir().then_some(beside)
}

pub fn instructions(has_skills: bool) -> String {
    let mut text = if has_skills {
        format!(
            "CSV Explorer workflows. Before profiling a column, read {EXPLORE_DATASET_URI}. \
             Before analyzing the current slice or running a saved report, read {DUCKDB_SQL_URI}. \
             Use the Codex read_mcp_resource tool with the configured CSV Explorer server name \
             (csv-explorer by default) and the indicated URI. If needed, list this server's MCP \
             resources first. Then apply the workflow to the user's request. "
        )
    } else {
        String::new()
    };
    text.push_str(
        "CSV Explorer is a local CSV analytics app. When the user refers to the open tab, \
         call get_active_dataset first. Use list_datasets to find a dataset and list_saved_views \
         to find a saved view or named query. describe_dataset returns the dataset and column \
         descriptions written by the user; read them before interpreting ambiguous columns. \
         For a saved dashboard, use list_dashboards, \
         get_active_dashboard, get_dashboard and get_dashboard_data. Inspect ignored_filters per widget. \
         Use validate_dashboard to preview changes, add_widgets or update_widgets for incremental edits, \
         and open_dashboard to show the result. create_dashboard, update_dashboard, duplicate_dashboard and \
         delete_dashboard require dashboard writes in Settings → MCP. A dashboard widget \
         may also carry its own read-only sql with column or label/value bindings. Chart widgets \
         store kind, category limit and extra series in their chart object. Never guess ids. Use profile_column for a column's \
         distribution and run_analysis for structured grouping and aggregates. Both run_analysis \
         and analytical execute_sql calls return a result_id, metadata, and a small sample. Use \
         get_result for pages and export_csv for a file. Write SQL only when the user enabled it \
         in Settings → MCP.",
    );
    if has_skills {
        text.push_str(" Skills: ");
        text.push_str(&SKILL_URIS.join(", "));
        text.push('.');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_skills_are_found_beside_the_executable() {
        let scratch = tempfile::tempdir().expect("tempdir");
        let executable = scratch.path().join("csv-explorer.exe");
        std::fs::create_dir_all(scratch.path().join("skills")).expect("skills dir");
        assert_eq!(
            packaged_skills_dir(&executable),
            Some(scratch.path().join("skills"))
        );
        let empty = tempfile::tempdir().expect("empty tempdir");
        assert_eq!(
            packaged_skills_dir(&empty.path().join("csv-explorer.exe")),
            None
        );
    }

    #[test]
    fn skill_reading_guidance_is_in_the_initial_server_instructions() {
        let guidance = instructions(true);
        let preview = guidance.chars().take(512).collect::<String>();
        assert!(preview.contains(EXPLORE_DATASET_URI));
        assert!(preview.contains(DUCKDB_SQL_URI));
        assert!(preview.contains("read_mcp_resource"));

        let without_skills = instructions(false);
        assert!(!without_skills.contains("skill://"));
        assert!(!without_skills.contains("read_mcp_resource"));
    }
}
