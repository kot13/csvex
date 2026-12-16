//! Atomic replacement of small JSON state files on every platform.
//!
//! `std::fs::rename` replaces an existing destination on Unix but fails on
//! Windows. `tempfile::NamedTempFile::persist` uses the replace flag on
//! Windows (and rename on Unix), so callers keep crash-safe replacement on
//! both platforms.

use std::io::{self, Write};
use std::path::Path;

/// Writes `bytes` to a temporary sibling of `destination` and replaces it.
pub(crate) fn write_atomic(destination: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = destination
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    temporary.write_all(bytes)?;
    temporary.flush()?;
    temporary
        .persist(destination)
        .map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn write_atomic_replaces_an_existing_file() {
        let directory = tempfile::tempdir().expect("tempdir");
        let destination = directory.path().join("settings.json");
        std::fs::write(&destination, "old").expect("old file");
        super::write_atomic(&destination, b"new").expect("replace");
        assert_eq!(
            std::fs::read_to_string(&destination).expect("new file"),
            "new"
        );
    }
}
