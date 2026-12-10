use std::io::{self, BufWriter, Write};
use std::path::Path;

use csvx_engine::QueryResult;

pub fn write_record<'a>(
    output: &mut impl Write,
    delimiter: u8,
    fields: impl IntoIterator<Item = Option<&'a str>>,
) -> io::Result<()> {
    for (index, field) in fields.into_iter().enumerate() {
        if index > 0 {
            output.write_all(&[delimiter])?;
        }
        let Some(value) = field else { continue };
        if value.is_empty()
            || value
                .bytes()
                .any(|byte| matches!(byte, b'"' | b'\r' | b'\n') || byte == delimiter)
        {
            output.write_all(b"\"")?;
            for (index, part) in value.split('"').enumerate() {
                if index > 0 {
                    output.write_all(b"\"\"")?;
                }
                output.write_all(part.as_bytes())?;
            }
            output.write_all(b"\"")?;
        } else {
            output.write_all(value.as_bytes())?;
        }
    }
    Ok(())
}

pub fn export_result(result: &QueryResult, path: &Path) -> io::Result<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut output = BufWriter::new(temporary.as_file_mut());
        write_record(
            &mut output,
            b',',
            result.columns.iter().map(|name| Some(name.as_str())),
        )?;
        output.write_all(b"\r\n")?;
        for row in &result.rows {
            write_record(&mut output, b',', row.iter().map(Option::as_deref))?;
            output.write_all(b"\r\n")?;
        }
        output.flush()?;
    }
    temporary.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_snapshot_distinguishes_null_from_empty_text_and_preserves_quoting() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("result.csv");
        let result = QueryResult {
            columns: vec!["a,b".into(), "empty".into(), "null".into()],
            rows: vec![vec![Some("a\"b\nc".into()), Some(String::new()), None]],
            ..QueryResult::default()
        };
        export_result(&result, &path).unwrap();
        assert_eq!(
            std::fs::read_to_string(path).unwrap(),
            "\"a,b\",empty,null\r\n\"a\"\"b\nc\",\"\",\r\n"
        );
    }

    #[test]
    fn tsv_snapshot_preserves_tabs_and_line_breaks_within_cells() {
        let mut bytes = Vec::new();
        write_record(&mut bytes, b'\t', [Some("a\tb"), Some("a\nb"), None]).unwrap();
        assert_eq!(bytes, b"\"a\tb\"\t\"a\nb\"\t");
    }
}
