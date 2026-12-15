use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ColumnSpec {
    pub name: String,
    pub duck_type: String,
}

/// A column whose DuckDB type differs in a replacement file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnTypeChange {
    pub name: String,
    pub from: String,
    pub to: String,
}

/// How a replacement CSV schema relates to the schema of a saved dataset.
///
/// Added columns are safe for existing dashboards and are reported separately.
/// Missing columns and changed types block an update because dashboards, saved
/// views and open tabs may still refer to the old schema.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportFormatCheck {
    pub missing: Vec<String>,
    pub added: Vec<ColumnSpec>,
    pub changed_types: Vec<ColumnTypeChange>,
}

impl ImportFormatCheck {
    pub fn is_compatible(&self) -> bool {
        self.missing.is_empty() && self.changed_types.is_empty()
    }

    pub fn problem_summary(&self) -> String {
        let mut parts = Vec::new();
        if !self.missing.is_empty() {
            parts.push(format!("missing columns: {}", self.missing.join(", ")));
        }
        if !self.changed_types.is_empty() {
            let changes = self
                .changed_types
                .iter()
                .map(|change| format!("{} ({} -> {})", change.name, change.from, change.to))
                .collect::<Vec<_>>()
                .join(", ");
            parts.push(format!("changed column types: {changes}"));
        }
        parts.join("; ")
    }
}

/// Compares the existing dataset schema with the schema detected in a new file.
pub fn check_import_format(existing: &[ColumnSpec], incoming: &[ColumnSpec]) -> ImportFormatCheck {
    let mut result = ImportFormatCheck::default();
    for old in existing {
        let Some(new) = incoming.iter().find(|column| column.name == old.name) else {
            result.missing.push(old.name.clone());
            continue;
        };
        if !old
            .duck_type
            .trim()
            .eq_ignore_ascii_case(new.duck_type.trim())
        {
            result.changed_types.push(ColumnTypeChange {
                name: old.name.clone(),
                from: old.duck_type.clone(),
                to: new.duck_type.clone(),
            });
        }
    }
    for new in incoming {
        if !existing.iter().any(|old| old.name == new.name) {
            result.added.push(new.clone());
        }
    }
    result
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CsvSpec {
    pub path: String,
    pub delimiter: char,
    pub quote: char,
    pub escape: char,
    pub has_header: bool,
    pub skip_rows: u32,
    pub columns: Vec<ColumnSpec>,
}

#[derive(Debug, Clone)]
pub struct Inspection {
    pub spec: CsvSpec,
    /// First 100 rows, already rendered as strings; `None` is SQL NULL.
    pub preview: Vec<Vec<Option<String>>>,
    pub file_size: u64,
    /// True when the schema was detected from a sample rather than the whole file.
    pub sampled: bool,
}

#[derive(Debug, Clone)]
pub struct TableInfo {
    pub name: String,
    pub columns: Vec<ColumnSpec>,
    pub rows: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedTable {
    pub name: String,
    pub title: String,
    /// User description stored as the DuckDB table comment.
    pub description: String,
}

/// User descriptions for one saved table and its columns.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TableNotes {
    pub description: String,
    pub columns: Vec<ColumnNote>,
}

/// The description of one column, stored as its DuckDB column comment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnNote {
    pub name: String,
    pub description: String,
}

/// One table or view visible to SQL completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogTable {
    pub name: String,
    pub title: String,
    pub temporary: bool,
    pub columns: Vec<ColumnSpec>,
}

/// The schema available to the SQL editor, fetched in one round trip.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Catalog {
    pub tables: Vec<CatalogTable>,
}

#[derive(Debug, Clone)]
pub struct Page {
    pub offset: u64,
    pub rows: Vec<Vec<Option<String>>>,
    pub row_numbers: Vec<u64>,
}

#[derive(Debug, Clone, Default)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub column_types: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    pub truncated: bool,
    pub elapsed_ms: u128,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterOp {
    Eq,
    NotEq,
    Gt,
    Gte,
    Lt,
    Lte,
    Contains,
    StartsWith,
    EndsWith,
    IsNull,
    IsNotNull,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Filter {
    pub column: String,
    pub op: FilterOp,
    pub value: String,
}

impl Filter {
    /// An empty target applies a contains filter across all columns.
    pub fn all_columns(value: String) -> Self {
        Self {
            column: String::new(),
            op: FilterOp::Contains,
            value,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SortKey {
    pub column: String,
    pub descending: bool,
}

impl SortKey {
    pub fn row_number(descending: bool) -> Self {
        Self {
            column: String::new(),
            descending,
        }
    }

    pub fn is_row_number(&self) -> bool {
        self.column.is_empty()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GridQuery {
    pub filters: Vec<Filter>,
    /// Quick search across every text-castable column.
    pub search: String,
    pub sort: Option<SortKey>,
}

#[derive(Debug, Clone)]
pub struct ColumnSum {
    pub column: String,
    pub value: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Stats {
    pub rows: u64,
    pub sums: Vec<ColumnSum>,
}

#[derive(Debug, Clone)]
pub struct ProgressEvent {
    pub phase: String,
    pub pct: Option<f64>,
    pub rows: u64,
    pub total: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, duck_type: &str) -> ColumnSpec {
        ColumnSpec {
            name: name.into(),
            duck_type: duck_type.into(),
        }
    }

    #[test]
    fn import_format_check_reports_added_missing_and_changed_columns() {
        let existing = vec![
            column("id", "BIGINT"),
            column("name", "VARCHAR"),
            column("amount", "DOUBLE"),
        ];
        let incoming = vec![
            column("id", "BIGINT"),
            column("amount", "VARCHAR"),
            column("region", "VARCHAR"),
        ];
        let check = check_import_format(&existing, &incoming);
        assert!(!check.is_compatible());
        assert_eq!(check.missing, ["name"]);
        assert_eq!(
            check.added,
            [column("region", "VARCHAR")],
            "new columns are reported but do not block an update"
        );
        assert_eq!(
            check.changed_types,
            [ColumnTypeChange {
                name: "amount".into(),
                from: "DOUBLE".into(),
                to: "VARCHAR".into(),
            }]
        );
        assert!(check.problem_summary().contains("missing columns: name"));
        assert!(
            check
                .problem_summary()
                .contains("changed column types: amount (DOUBLE -> VARCHAR)")
        );
    }

    #[test]
    fn import_format_check_allows_new_columns_and_type_case() {
        let existing = vec![column("id", "BIGINT")];
        let incoming = vec![column("id", "bigint"), column("region", "VARCHAR")];
        let check = check_import_format(&existing, &incoming);
        assert!(check.is_compatible());
        assert!(check.missing.is_empty());
        assert!(check.changed_types.is_empty());
        assert_eq!(check.added.len(), 1);
    }
}
