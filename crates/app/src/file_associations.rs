//! Per-user Windows registration for the Explorer "Open with" menu.
//!
//! The Windows package is a portable ZIP rather than an installer, so the GUI
//! registers its own CSV/TSV handlers under HKCU when it starts. No
//! administrator rights are needed and a moved executable refreshes the
//! command path the next time it is launched.

#![cfg(any(target_os = "windows", test))]

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileType {
    extension: &'static str,
    prog_id: &'static str,
    description: &'static str,
}

const FILE_TYPES: [FileType; 2] = [
    FileType {
        extension: ".csv",
        prog_id: "CSVExplorer.CSV",
        description: "CSV Document",
    },
    FileType {
        extension: ".tsv",
        prog_id: "CSVExplorer.TSV",
        description: "TSV Document",
    },
];

fn open_command(executable: &Path) -> String {
    format!("\"{}\" \"%1\"", executable.display())
}

fn icon_reference(executable: &Path) -> String {
    format!("\"{}\",0", executable.display())
}

#[cfg(target_os = "windows")]
pub fn register() -> std::io::Result<()> {
    use std::borrow::Cow;

    use winreg::HKCU;
    use winreg::RegValue;
    use winreg::enums::REG_NONE;

    let executable = std::env::current_exe()?;
    let command = open_command(&executable);
    let icon = icon_reference(&executable);
    let executable_name = executable
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("csv-explorer.exe");

    let (capabilities, _) = HKCU.create_subkey(r"Software\CSV Explorer\Capabilities")?;
    capabilities.set_value("ApplicationName", &"CSV Explorer")?;
    capabilities.set_value(
        "ApplicationDescription",
        &"Preview and explore CSV and TSV files",
    )?;
    capabilities.set_value("ApplicationIcon", &icon)?;
    let (file_associations, _) = capabilities.create_subkey("FileAssociations")?;

    let (registered, _) = HKCU.create_subkey(r"Software\RegisteredApplications")?;
    registered.set_value("CSV Explorer", &r"Software\CSV Explorer\Capabilities")?;

    let (application, _) =
        HKCU.create_subkey(format!(r"Software\Classes\Applications\{executable_name}"))?;
    application.set_value("FriendlyAppName", &"CSV Explorer")?;
    let (application_icon, _) = application.create_subkey("DefaultIcon")?;
    application_icon.set_value("", &icon)?;
    let (application_command, _) = application.create_subkey(r"shell\open\command")?;
    application_command.set_value("", &command)?;
    let (supported_types, _) = application.create_subkey("SupportedTypes")?;

    let empty = RegValue {
        bytes: Cow::Owned(Vec::new()),
        vtype: REG_NONE,
    };
    for file_type in FILE_TYPES {
        let (prog_id, _) =
            HKCU.create_subkey(format!(r"Software\Classes\{}", file_type.prog_id))?;
        prog_id.set_value("", &file_type.description)?;
        let (prog_id_icon, _) = prog_id.create_subkey("DefaultIcon")?;
        prog_id_icon.set_value("", &icon)?;
        let (prog_id_command, _) = prog_id.create_subkey(r"shell\open\command")?;
        prog_id_command.set_value("", &command)?;

        let (open_with, _) = HKCU.create_subkey(format!(
            r"Software\Classes\{}\OpenWithProgids",
            file_type.extension
        ))?;
        open_with.set_raw_value(file_type.prog_id, &empty)?;
        file_associations.set_value(file_type.extension, &file_type.prog_id)?;
        supported_types.set_value(file_type.extension, &"")?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_open_command_quotes_paths_and_file_placeholder() {
        assert_eq!(
            open_command(Path::new(r"C:\Program Files\CSV Explorer\csv-explorer.exe")),
            r#""C:\Program Files\CSV Explorer\csv-explorer.exe" "%1""#
        );
        assert_eq!(
            icon_reference(Path::new(r"C:\Program Files\CSV Explorer\csv-explorer.exe")),
            r#""C:\Program Files\CSV Explorer\csv-explorer.exe",0"#
        );
        assert_eq!(
            FILE_TYPES.map(|file_type| file_type.extension),
            [".csv", ".tsv"]
        );
    }
}
