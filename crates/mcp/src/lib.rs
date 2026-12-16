//! MCP stdio server for CSV Explorer.
//!
//! The process talks to the running GUI over a local Unix socket. It has no
//! DuckDB dependency and never opens the workspace database.

mod client;
mod server;
mod skills;

use std::sync::Arc;

use anyhow::Context as _;
use rmcp::ServiceExt;
use rmcp::transport::stdio;

pub use client::{ClientError, IpcClient};
pub use server::{CsvExplorerMcp, tool_catalog};

pub fn run() -> anyhow::Result<()> {
    let _ = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(tracing::Level::INFO)
        .try_init();

    let skills = skills::load();
    if skills.is_none() {
        tracing::warn!("MCP skills are unavailable; tools will still work");
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .context("build tokio runtime")?;
    runtime.block_on(async move {
        let server = CsvExplorerMcp::new(Arc::new(IpcClient::new()), skills);
        let service = server
            .serve(stdio())
            .await
            .context("start MCP stdio server")?;
        service.waiting().await.context("wait for MCP shutdown")?;
        Ok(())
    })
}
