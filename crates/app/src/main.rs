mod file_associations;

use std::ffi::OsString;
use std::path::PathBuf;

#[derive(Debug, PartialEq, Eq)]
enum Launch {
    Gui(Vec<PathBuf>),
    Mcp,
    Help,
}

fn main() {
    match parse_launch(std::env::args_os().skip(1)) {
        Ok(Launch::Mcp) => {
            if let Err(error) = csvx_mcp::run() {
                eprintln!("csv-explorer mcp: {error:#}");
                std::process::exit(1);
            }
        }
        Ok(Launch::Help) => {
            println!(
                "CSV Explorer {}\n\nUsage:\n  csv-explorer [FILE.csv|FILE.tsv ...]  Open the desktop app\n  csv-explorer mcp                     Run the MCP stdio server for a running app\n",
                env!("CARGO_PKG_VERSION")
            );
        }
        Ok(Launch::Gui(paths)) => run_gui(paths),
        Err(message) => {
            eprintln!("{message}\n\nRun `csv-explorer --help`.");
            std::process::exit(2);
        }
    }
}

fn parse_launch(args: impl IntoIterator<Item = OsString>) -> Result<Launch, String> {
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Ok(Launch::Gui(Vec::new()));
    };
    match first.to_string_lossy().as_ref() {
        "mcp" => return Ok(Launch::Mcp),
        "--help" | "-h" => return Ok(Launch::Help),
        _ => {}
    }

    let mut paths = Vec::new();
    let mut positional_only = false;
    for argument in std::iter::once(first).chain(args) {
        let text = argument.to_string_lossy();
        if !positional_only && text == "--" {
            positional_only = true;
            continue;
        }
        if !positional_only && text.starts_with('-') {
            return Err(format!("unknown argument: {text}"));
        }
        let path = PathBuf::from(argument);
        if !csvx_ipc::is_csv_or_tsv(&path) {
            return Err(format!(
                "unsupported file type (expected .csv or .tsv): {}",
                path.display()
            ));
        }
        paths.push(path);
    }
    Ok(Launch::Gui(paths))
}

fn absolute(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        path
    } else {
        std::path::absolute(&path).unwrap_or(path)
    }
}

fn run_gui(paths: Vec<PathBuf>) {
    let paths = paths.into_iter().map(absolute).collect();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();
    let data_dir = csvx_ipc::data_dir();
    match csvx_ipc::acquire_instance_lock(&data_dir) {
        Ok(Some(_lock)) => {
            register_file_associations();
            csvx_ui::run(paths);
        }
        Ok(None) if !paths.is_empty() => {
            if let Err(error) = csvx_ipc::forward_open_files(&data_dir, &paths) {
                eprintln!(
                    "CSV Explorer is already running for this workspace ({}) and could not open the file: {error}",
                    data_dir.display()
                );
                std::process::exit(1);
            }
        }
        Ok(None) => {
            eprintln!(
                "CSV Explorer is already running for this workspace: {}\nClose the other window or start with a different CSVX_DATA_DIR.",
                data_dir.display()
            );
            std::process::exit(1);
        }
        Err(error) => {
            tracing::warn!("failed to acquire workspace instance lock: {error}");
            register_file_associations();
            csvx_ui::run(paths);
        }
    }
}

fn register_file_associations() {
    #[cfg(target_os = "windows")]
    if let Err(error) = file_associations::register() {
        tracing::warn!("could not register CSV/TSV file associations: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn launch(args: &[&str]) -> Result<Launch, String> {
        parse_launch(args.iter().map(OsString::from))
    }

    #[test]
    fn parses_gui_paths_help_and_mcp() {
        assert_eq!(launch(&[]), Ok(Launch::Gui(Vec::new())));
        assert_eq!(launch(&["--help"]), Ok(Launch::Help));
        assert_eq!(launch(&["-h"]), Ok(Launch::Help));
        assert_eq!(launch(&["mcp"]), Ok(Launch::Mcp));
        assert_eq!(
            launch(&["data.csv", "REPORT.TSV"]),
            Ok(Launch::Gui(vec![
                PathBuf::from("data.csv"),
                PathBuf::from("REPORT.TSV")
            ]))
        );
    }

    #[test]
    fn rejects_unknown_options_and_unsupported_files() {
        assert_eq!(
            launch(&["--nope"]),
            Err("unknown argument: --nope".to_string())
        );
        assert_eq!(
            launch(&["notes.txt"]),
            Err("unsupported file type (expected .csv or .tsv): notes.txt".to_string())
        );
        assert_eq!(
            launch(&["--", "-dash.csv"]),
            Ok(Launch::Gui(vec![PathBuf::from("-dash.csv")]))
        );
    }
}
