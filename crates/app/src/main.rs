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
            csvx_ui::run();
        }
    }
}
