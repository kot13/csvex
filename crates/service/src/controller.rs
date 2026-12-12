use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use crate::QueryService;
use crate::ipc::{IpcServer, IpcStartError, TabHost};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpStatus {
    Disabled,
    Running { endpoint: PathBuf },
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
        let endpoint = csvx_ipc::endpoint_path(&csvx_ipc::data_dir());
        match IpcServer::start(self.query.clone(), self.host.clone(), endpoint.clone()) {
            Ok(server) => {
                inner.server = Some(server);
                inner.status = McpStatus::Running { endpoint };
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
