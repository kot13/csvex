fn main() {
    let argument = std::env::args().nth(1);
    match argument.as_deref() {
        Some("mcp") => {
            if let Err(error) = csvx_mcp::run() {
                eprintln!("csv-explorer mcp: {error:#}");
                std::process::exit(1);
            }
        }
        Some("--help" | "-h") => {
            println!(
                "CSV Explorer {}\n\nUsage:\n  csv-explorer          Open the desktop app\n  csv-explorer mcp      Run the MCP stdio server for a running app\n",
                env!("CARGO_PKG_VERSION")
            );
        }
        Some(other) => {
            eprintln!("unknown argument: {other}\n\nRun `csv-explorer --help`.");
            std::process::exit(2);
        }
        None => {
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::INFO)
                .init();
            let data_dir = csvx_ipc::data_dir();
            match csvx_ipc::acquire_instance_lock(&data_dir) {
                Ok(Some(_lock)) => csvx_ui::run(),
                Ok(None) => {
                    eprintln!(
                        "CSV Explorer is already running for this workspace: {}\nClose the other window or start with a different CSVX_DATA_DIR.",
                        data_dir.display()
                    );
                    std::process::exit(1);
                }
                Err(error) => {
                    tracing::warn!("failed to acquire workspace instance lock: {error}");
                    csvx_ui::run();
                }
            }
        }
    }
}
