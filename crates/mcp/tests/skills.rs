use std::path::PathBuf;

use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use rmcp::handler::server::skill_catalog::SkillCatalog;
use rmcp::model::{ResourceContents, SkillResources};

#[test]
fn skills_catalog_has_five_valid_skills() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../skills");
    let catalog = SkillCatalog::from_dir(root).expect("skills");
    let listing = catalog.list_skills();
    assert_eq!(listing.skills.len(), 5);

    let names = listing
        .skills
        .iter()
        .map(|skill| skill.name().to_string())
        .collect::<Vec<_>>();
    for expected in [
        "analyze-activity",
        "compare-csv",
        "duckdb-sql",
        "explore-dataset",
        "export-results",
    ] {
        assert!(
            names.iter().any(|name| name == expected),
            "missing {expected}"
        );
    }

    let sql = listing
        .skills
        .iter()
        .find(|skill| skill.name() == "duckdb-sql")
        .expect("duckdb-sql");
    assert_eq!(sql.uri, "skill://duckdb-sql/SKILL.md");
    sql.validate().expect("valid skill");
    let fetched = catalog
        .get_skill("skill://duckdb-sql/SKILL.md")
        .expect("skills/get");
    assert_eq!(fetched.skill.frontmatter.name, "duckdb-sql");
    let SkillResources::Files(files) = &sql.resources else {
        panic!("static skills must have a manifest");
    };
    assert!(
        files
            .iter()
            .any(|file| file.uri.ends_with("references/examples.sql"))
    );

    let example = catalog
        .read_resource("skill://duckdb-sql/references/examples.sql")
        .expect("example resource");
    let contents = example.contents.first().expect("content");
    let text = match contents {
        ResourceContents::TextResourceContents { text, .. } => text.clone(),
        ResourceContents::BlobResourceContents { blob, .. } => {
            String::from_utf8(BASE64_STANDARD.decode(blob).expect("base64")).expect("utf8")
        }
        _ => panic!("unexpected resource"),
    };
    assert!(text.contains("DuckDB examples"));

    let directory = catalog
        .read_resource_directory("skill://duckdb-sql/references")
        .expect("directory");
    assert!(
        directory
            .resources
            .iter()
            .any(|resource| resource.uri.ends_with("examples.sql"))
    );
}
