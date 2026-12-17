//! Local activation channel used to hand CSV/TSV paths to the running GUI.
//!
//! The MCP socket is optional and only runs when MCP is enabled. File
//! associations must work regardless, so this separate endpoint is always
//! started by the GUI process that owns the workspace instance lock.

use std::io::{self, BufReader};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::transport::{Listener, Stream};
use crate::{Request, methods, read_frame, write_frame};
use serde::{Deserialize, Serialize};

const SOCKET_NAME: &str = "open.sock";
const MAX_CONNECTIONS: usize = 8;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpenFilesParams {
    paths: Vec<PathBuf>,
}

/// The local endpoint that accepts paths from file-association launches.
pub fn activation_endpoint(data_dir: &Path) -> PathBuf {
    crate::endpoint_path(data_dir).with_file_name(SOCKET_NAME)
}

/// Forwards file paths to a running GUI process for the same data directory.
///
/// A freshly started GUI may not have opened its listener yet, so connection
/// attempts are retried briefly. The request is fire-and-forget: the sender
/// waits only until the complete frame was flushed to the listener.
pub fn forward_open_files(data_dir: &Path, paths: &[PathBuf]) -> io::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let endpoint = activation_endpoint(data_dir);
    let params = serde_json::to_value(OpenFilesParams {
        paths: paths.to_vec(),
    })
    .map_err(io::Error::other)?;
    let request = Request::new(0, methods::OPEN_FILES, params);
    let deadline = Instant::now() + CONNECT_TIMEOUT;

    loop {
        match Stream::connect(&endpoint) {
            Ok(stream) => {
                return write_frame(&mut &stream, &request)
                    .map_err(|error| io::Error::other(error.to_string()));
            }
            Err(error) if Instant::now() < deadline => {
                let _ = error;
                thread::sleep(Duration::from_millis(25));
            }
            Err(error) => return Err(error),
        }
    }
}

/// Accepts file-open requests from other processes in the same workspace.
///
/// The listener lives for as long as this value and invokes `on_open` on its
/// connection thread for every valid request.
pub struct ActivationServer {
    endpoint: PathBuf,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ActivationServer {
    pub fn start<F>(endpoint: &Path, on_open: F) -> io::Result<Self>
    where
        F: Fn(Vec<PathBuf>) + Send + Sync + 'static,
    {
        crate::ensure_private_dir(&crate::socket_dir(endpoint))?;
        let mut listener = Listener::bind(endpoint)?;
        let stop = Arc::new(AtomicBool::new(false));
        let active_connections = Arc::new(AtomicUsize::new(0));
        let on_open = Arc::new(on_open);
        let thread = {
            let stop = stop.clone();
            thread::Builder::new()
                .name("csvx-open-files".into())
                .spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        let stream = match listener.accept() {
                            Ok(stream) => stream,
                            Err(error) => {
                                if stop.load(Ordering::SeqCst) {
                                    break;
                                }
                                let _ = error;
                                continue;
                            }
                        };
                        if stop.load(Ordering::SeqCst) {
                            break;
                        }
                        if active_connections.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                            continue;
                        }
                        active_connections.fetch_add(1, Ordering::SeqCst);
                        let on_open = on_open.clone();
                        let active_connections = active_connections.clone();
                        let _ = thread::Builder::new()
                            .name("csvx-open-files-client".into())
                            .spawn(move || {
                                handle_connection(&stream, on_open.as_ref());
                                active_connections.fetch_sub(1, Ordering::SeqCst);
                            });
                    }
                })
                .map_err(io::Error::other)?
        };
        Ok(Self {
            endpoint: endpoint.to_path_buf(),
            stop,
            thread: Some(thread),
        })
    }

    pub fn endpoint(&self) -> &Path {
        &self.endpoint
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept loop.
        let wake = Stream::connect(&self.endpoint);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        drop(wake);
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.endpoint);
    }
}

impl Drop for ActivationServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_connection<F>(stream: &Stream, on_open: &F)
where
    F: Fn(Vec<PathBuf>),
{
    let mut reader = BufReader::new(stream);
    let Ok(Some(frame)) = read_frame(&mut reader) else {
        return;
    };
    let Ok(request) = serde_json::from_value::<Request>(frame) else {
        return;
    };
    if request.method != methods::OPEN_FILES {
        return;
    }
    let Ok(params) = serde_json::from_value::<OpenFilesParams>(request.params) else {
        return;
    };
    on_open(params.paths);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn activation_endpoint_uses_a_separate_file_next_to_mcp_socket() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mcp = crate::endpoint_path(dir.path());
        let activation = activation_endpoint(dir.path());
        assert_ne!(mcp, activation);
        assert_eq!(activation.parent(), mcp.parent());
        assert_eq!(
            activation.file_name(),
            Some(std::ffi::OsStr::new("open.sock"))
        );
    }

    #[test]
    fn activation_server_forwards_file_paths() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (sender, receiver) = mpsc::channel();
        let endpoint = activation_endpoint(dir.path());
        let mut server = ActivationServer::start(&endpoint, move |paths| {
            sender.send(paths).expect("receive paths");
        })
        .expect("start activation server");
        let paths = vec![
            PathBuf::from("/tmp/with space/table.csv"),
            PathBuf::from("/tmp/table.tsv"),
        ];

        forward_open_files(dir.path(), &paths).expect("forward paths");
        let received = receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("forwarded paths");
        assert_eq!(received, paths);
        server.stop();
    }
}
