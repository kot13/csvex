use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::catalog::{MODELS, ModelSpec, custom_model_memory_bytes, fits_memory, model};

const COPY_BUFFER: usize = 64 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(150);

#[derive(Debug, thiserror::Error)]
pub enum DownloadError {
    #[error("unknown local model: {0}")]
    UnknownModel(String),
    #[error("download cancelled")]
    Cancelled,
    #[error("download failed: {0}")]
    Http(String),
    #[error("could not write model: {0}")]
    Io(#[from] std::io::Error),
    #[error("unexpected download size: expected {expected} bytes, received {actual}")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("model checksum mismatch")]
    ChecksumMismatch,
}

/// What CSV Explorer measured for a user-selected GGUF file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelFileInfo {
    pub size_bytes: u64,
    pub memory_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModelFileError {
    #[error("not a regular file")]
    NotAFile,
    #[error("not a GGUF model file")]
    NotGguf,
    #[error("not enough memory: needs {required_bytes} bytes, {physical_memory_bytes} available")]
    NotEnoughMemory {
        required_bytes: u64,
        physical_memory_bytes: u64,
    },
    #[error("could not read model file: {0}")]
    Io(String),
}

/// Checks that `path` is a readable GGUF file and that its conservative memory
/// estimate fits into physical memory. The file is used in place; nothing is
/// copied or changed.
pub fn inspect_custom_model_file(
    path: &Path,
    physical_memory_bytes: u64,
) -> Result<ModelFileInfo, ModelFileError> {
    let metadata = fs::metadata(path).map_err(|error| ModelFileError::Io(error.to_string()))?;
    if !metadata.is_file() {
        return Err(ModelFileError::NotAFile);
    }
    let mut magic = [0u8; 4];
    File::open(path)
        .and_then(|mut file| file.read_exact(&mut magic))
        .map_err(|error| ModelFileError::Io(error.to_string()))?;
    if magic != *b"GGUF" {
        return Err(ModelFileError::NotGguf);
    }
    let size_bytes = metadata.len();
    let memory_bytes = custom_model_memory_bytes(size_bytes);
    if !fits_memory(memory_bytes, physical_memory_bytes) {
        return Err(ModelFileError::NotEnoughMemory {
            required_bytes: memory_bytes,
            physical_memory_bytes,
        });
    }
    Ok(ModelFileInfo {
        size_bytes,
        memory_bytes,
    })
}

/// Models are stored under `<data_dir>/models/`. A model is considered
/// installed only when the complete file has the expected size.
#[derive(Debug, Clone)]
pub struct ModelStore {
    dir: PathBuf,
}

fn io(error: std::io::Error, doing: &str) -> DownloadError {
    DownloadError::Io(std::io::Error::new(
        error.kind(),
        format!("{doing}: {error}"),
    ))
}

impl ModelStore {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join("models"),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn path(&self, id: &str) -> PathBuf {
        self.dir.join(model_file_name(id))
    }

    pub fn installed(&self, id: &str) -> bool {
        let Some(spec) = model(id) else {
            return false;
        };
        fs::metadata(self.path(id))
            .map(|metadata| metadata.is_file() && metadata.len() == spec.size_bytes)
            .unwrap_or(false)
    }

    pub fn installed_models(&self) -> Vec<&'static ModelSpec> {
        MODELS
            .iter()
            .filter(|spec| self.installed(spec.id))
            .collect()
    }

    /// Removes a downloaded model and any incomplete download.
    pub fn remove(&self, id: &str) -> Result<(), DownloadError> {
        let path = self.path(id);
        if path.exists() {
            fs::remove_file(&path)?;
        }
        let part = part_path(&path);
        if part.exists() {
            fs::remove_file(part)?;
        }
        Ok(())
    }
}

fn model_file_name(id: &str) -> String {
    format!("{id}.gguf")
}

fn part_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

/// Downloads and verifies one built-in model.
///
/// The callback receives `(downloaded_bytes, total_bytes)`. It runs on the
/// calling thread. Cancellation is cooperative between read chunks after the
/// HTTP response has started.
pub fn download_model(
    spec: &ModelSpec,
    store: &ModelStore,
    cancel: &AtomicBool,
    progress: impl FnMut(u64, u64),
) -> Result<PathBuf, DownloadError> {
    fs::create_dir_all(store.dir())?;
    let destination = store.path(spec.id);
    download_to(
        spec.url,
        spec.size_bytes,
        spec.sha256,
        &destination,
        cancel,
        progress,
    )?;
    Ok(destination)
}

/// Downloads one file, verifies its exact size and SHA-256, and only then
/// renames it into place. The partial file is removed on failure.
pub(crate) fn download_to(
    url: &str,
    expected_size: u64,
    expected_sha256: &str,
    destination: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u64, u64),
) -> Result<(), DownloadError> {
    let part = part_path(destination);
    if part.exists() {
        fs::remove_file(&part)
            .map_err(|error| io(error, "removing the previous partial download"))?;
    }
    if destination.exists() {
        fs::remove_file(destination).map_err(|error| io(error, "removing the previous model"))?;
    }
    let result = download_to_part(
        url,
        expected_size,
        expected_sha256,
        &part,
        cancel,
        &mut progress,
    );
    match result {
        Ok(()) => {
            fs::rename(&part, destination)
                .map_err(|error| io(error, "moving the model into place"))?;
            Ok(())
        }
        Err(error) => {
            let _ = fs::remove_file(&part);
            Err(error)
        }
    }
}

fn download_to_part(
    url: &str,
    expected_size: u64,
    expected_sha256: &str,
    part: &Path,
    cancel: &AtomicBool,
    progress: &mut impl FnMut(u64, u64),
) -> Result<(), DownloadError> {
    let agent = ureq::AgentBuilder::new()
        .user_agent(concat!("CSV Explorer/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(30))
        .build();
    let response = agent
        .get(url)
        .call()
        .map_err(|error| DownloadError::Http(error.to_string()))?;
    if response.status() != 200 {
        return Err(DownloadError::Http(format!(
            "server returned HTTP {}",
            response.status()
        )));
    }
    let advertised = response
        .header("Content-Length")
        .and_then(|value| value.parse::<u64>().ok());
    if let Some(advertised) = advertised
        && advertised != expected_size
    {
        return Err(DownloadError::SizeMismatch {
            expected: expected_size,
            actual: advertised,
        });
    }

    let mut reader = response.into_reader();
    let mut file = File::create(part).map_err(|error| io(error, "creating the model file"))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; COPY_BUFFER];
    let mut downloaded = 0u64;
    let mut last_report = Instant::now();
    progress(0, expected_size);
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(DownloadError::Cancelled);
        }
        let read = reader
            .read(&mut buffer)
            .map_err(|error| io(error, "reading the download"))?;
        if read == 0 {
            break;
        }
        downloaded = downloaded.saturating_add(read as u64);
        if downloaded > expected_size {
            return Err(DownloadError::SizeMismatch {
                expected: expected_size,
                actual: downloaded,
            });
        }
        hasher.update(&buffer[..read]);
        file.write_all(&buffer[..read])
            .map_err(|error| io(error, "writing the model file"))?;
        if last_report.elapsed() >= PROGRESS_INTERVAL {
            last_report = Instant::now();
            progress(downloaded, expected_size);
        }
    }
    file.flush()
        .map_err(|error| io(error, "flushing the model file"))?;
    file.sync_all()
        .map_err(|error| io(error, "syncing the model file"))?;
    progress(downloaded, expected_size);
    if downloaded != expected_size {
        return Err(DownloadError::SizeMismatch {
            expected: expected_size,
            actual: downloaded,
        });
    }
    let actual_sha256 = format!("{:x}", hasher.finalize());
    if !actual_sha256.eq_ignore_ascii_case(expected_sha256) {
        return Err(DownloadError::ChecksumMismatch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    fn serve(body: &'static [u8]) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = listener.local_addr().expect("address");
        thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                // Real HTTP servers consume the request before replying. Doing
                // the same avoids a macOS-only ureq socket-reset failure in
                // which returning the connection to the pool sees EINVAL.
                let mut request = Vec::new();
                let mut buffer = [0u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let Ok(read) = stream.read(&mut buffer) else {
                        return;
                    };
                    if read == 0 {
                        return;
                    }
                    request.extend_from_slice(&buffer[..read]);
                }
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.write_all(body);
            }
        });
        format!("http://{address}/model.gguf")
    }

    fn sha256(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    #[test]
    fn downloads_verifies_and_replaces_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let destination = dir.path().join("model.gguf");
        let body = b"small model fixture";
        let url = serve(body);
        let mut reports = Vec::new();
        download_to(
            &url,
            body.len() as u64,
            &sha256(body),
            &destination,
            &AtomicBool::new(false),
            |done, total| reports.push((done, total)),
        )
        .expect("download");
        assert_eq!(fs::read(&destination).expect("read"), body);
        assert!(!part_path(&destination).exists());
        assert_eq!(
            reports.last(),
            Some(&(body.len() as u64, body.len() as u64))
        );
    }

    #[test]
    fn rejects_wrong_checksum_and_removes_partial_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let destination = dir.path().join("model.gguf");
        let body = b"small model fixture";
        let url = serve(body);
        let error = download_to(
            &url,
            body.len() as u64,
            &"0".repeat(64),
            &destination,
            &AtomicBool::new(false),
            |_, _| {},
        )
        .expect_err("checksum");
        assert!(matches!(error, DownloadError::ChecksumMismatch));
        assert!(!destination.exists());
        assert!(!part_path(&destination).exists());
    }

    #[test]
    fn installed_requires_the_exact_size() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = ModelStore::new(dir.path());
        fs::create_dir_all(store.dir()).expect("models dir");
        let spec = &MODELS[0];
        fs::write(store.path(spec.id), b"partial").expect("partial");
        assert!(!store.installed(spec.id));
    }

    #[test]
    fn remove_deletes_the_model_and_any_partial_download() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = ModelStore::new(dir.path());
        fs::create_dir_all(store.dir()).expect("models dir");
        let spec = &MODELS[0];
        let path = store.path(spec.id);
        let part = part_path(&path);
        fs::write(&path, b"model").expect("model");
        fs::write(&part, b"partial").expect("partial");

        store.remove(spec.id).expect("remove");
        assert!(!path.exists());
        assert!(!part.exists());
        store.remove(spec.id).expect("removing twice is harmless");
    }

    #[test]
    fn custom_model_file_is_checked_for_gguf_magic_and_memory() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("own-model.gguf");
        fs::write(&path, b"GGUF fixture").expect("model file");

        let info = inspect_custom_model_file(&path, 16_u64 << 30).expect("valid GGUF");
        assert_eq!(info.size_bytes, 12);
        assert_eq!(info.memory_bytes, 1_000_000_014);

        fs::write(&path, b"not a model").expect("bad model file");
        assert_eq!(
            inspect_custom_model_file(&path, 16_u64 << 30),
            Err(ModelFileError::NotGguf)
        );

        fs::write(&path, b"GGUF fixture").expect("model file");
        assert_eq!(
            inspect_custom_model_file(&path, 1),
            Err(ModelFileError::NotEnoughMemory {
                required_bytes: 1_000_000_014,
                physical_memory_bytes: 1,
            })
        );
    }
}
