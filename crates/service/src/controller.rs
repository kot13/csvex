use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::QueryService;
use crate::ipc::{IpcServer, IpcStartError, TabHost};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpStatus {
    Disabled,
    Running {
        endpoint: PathBuf,
        codex_launcher_error: Option<String>,
    },
    AnotherInstance,
    Error(String),
}

struct Inner {
    server: Option<IpcServer>,
    status: McpStatus,
}

/// Owns the optional IPC listener for the GUI process.
pub struct McpController {
    query: Arc<QueryService>,
    host: Arc<dyn TabHost>,
    inner: Mutex<Inner>,
}

impl McpController {
    pub fn new(query: Arc<QueryService>, host: Arc<dyn TabHost>) -> Self {
        Self {
            query,
            host,
            inner: Mutex::new(Inner {
                server: None,
                status: McpStatus::Disabled,
            }),
        }
    }

    pub fn start(&self) {
        let mut inner = self.inner.lock().expect("mcp controller");
        if inner.server.is_some() {
            return;
        }
        let data_dir = csvx_ipc::data_dir();
        let endpoint = csvx_ipc::endpoint_path(&data_dir);
        match IpcServer::start(self.query.clone(), self.host.clone(), endpoint.clone()) {
            Ok(server) => {
                let codex_launcher_error = std::env::current_exe()
                    .and_then(|executable| csvx_ipc::install_codex_launcher(&executable, &data_dir))
                    .err()
                    .map(|error| error.to_string());
                inner.server = Some(server);
                inner.status = McpStatus::Running {
                    endpoint,
                    codex_launcher_error,
                };
            }
            Err(IpcStartError::AlreadyRunning) => {
                inner.status = McpStatus::AnotherInstance;
            }
            Err(IpcStartError::Io(error)) => {
                inner.status = McpStatus::Error(error.to_string());
            }
        }
    }

    pub fn stop(&self) {
        let mut inner = self.inner.lock().expect("mcp controller");
        if let Some(server) = inner.server.take() {
            drop(server);
        }
        inner.status = McpStatus::Disabled;
    }

    pub fn status(&self) -> McpStatus {
        self.inner.lock().expect("mcp controller").status.clone()
    }
}

impl Drop for McpController {
    fn drop(&mut self) {
        self.stop();
    }
}
