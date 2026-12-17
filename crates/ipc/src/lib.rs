//! Local IPC contract shared by the GUI process and the MCP subprocess.
//!
//! The transport is a local IPC channel carrying one JSON object per line
//! (NDJSON): a Unix domain socket on macOS and a named pipe on Windows. This
//! crate deliberately has no dependency on DuckDB or GPUI: the MCP process
//! must not be able to open the workspace database.

use std::ffi::OsStr;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub mod activation;
pub mod transport;
pub use activation::{ActivationServer, activation_endpoint, forward_open_files};

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
pub const SOCKET_DIR: &str = "run";
pub const SOCKET_NAME: &str = "mcp.sock";
const INSTANCE_LOCK_NAME: &str = "instance.lock";
/// macOS `sockaddr_un.sun_path` is 104 bytes including the terminating NUL.
#[cfg(unix)]
const MAX_SOCKET_PATH: usize = 100;

pub mod methods {
    pub const HELLO: &str = "ipc/hello";
    pub const PING: &str = "ipc/ping";
    pub const DATASETS_LIST: &str = "datasets/list";
    pub const DATASETS_DESCRIBE: &str = "datasets/describe";
    pub const DATASETS_PREVIEW: &str = "datasets/preview";
    pub const DATASETS_ACTIVE: &str = "datasets/active";
    pub const DATASETS_PROFILE_COLUMN: &str = "datasets/profile_column";
    pub const ANALYSIS_RUN: &str = "analysis/run";
    pub const VIEWS_LIST: &str = "views/list";
    pub const VIEWS_GET: &str = "views/get";
    pub const DASHBOARDS_LIST: &str = "dashboards/list";
    pub const DASHBOARDS_GET: &str = "dashboards/get";
    pub const DASHBOARDS_DATA: &str = "dashboards/data";
    pub const DASHBOARDS_VALIDATE: &str = "dashboards/validate";
    pub const DASHBOARDS_OPEN: &str = "dashboards/open";
    pub const DASHBOARDS_ACTIVE: &str = "dashboards/active";
    pub const DASHBOARDS_DUPLICATE: &str = "dashboards/duplicate";
    pub const DASHBOARDS_CREATE: &str = "dashboards/create";
    pub const DASHBOARDS_UPDATE: &str = "dashboards/update";
    pub const DASHBOARDS_DELETE: &str = "dashboards/delete";
    pub const SQL_EXECUTE: &str = "sql/execute";
    pub const RESULTS_GET: &str = "results/get";
    pub const RESULTS_OPEN_TAB: &str = "results/open_tab";
    pub const RESULTS_EXPORT: &str = "results/export";
    pub const RESULTS_RELEASE: &str = "results/release";
    pub const OPEN_FILES: &str = "app/open_files";
}

pub mod codes {
    pub const PARSE_ERROR: i32 = -32700;
    pub const INVALID_REQUEST: i32 = -32600;
    pub const METHOD_NOT_FOUND: i32 = -32601;
    pub const INVALID_PARAMS: i32 = -32602;
    pub const INTERNAL_ERROR: i32 = -32603;

    pub const APP_UNAVAILABLE: i32 = -32000;
    pub const MCP_DISABLED: i32 = -32001;
    pub const DATASET_NOT_FOUND: i32 = -32002;
    pub const RESULT_NOT_FOUND: i32 = -32003;
    pub const RESULT_TOO_LARGE: i32 = -32004;
    pub const EXPORT_DENIED: i32 = -32005;
    pub const QUERY_CANCELLED: i32 = -32006;
    pub const QUERY_FAILED: i32 = -32007;
    pub const TAB_UNAVAILABLE: i32 = -32008;
    pub const PROTOCOL_MISMATCH: i32 = -32009;
    pub const RESULT_STORE_FULL: i32 = -32010;
    pub const SQL_NOT_ALLOWED: i32 = -32011;
    pub const RESPONSE_TOO_LARGE: i32 = -32012;
    pub const RESULT_IN_USE: i32 = -32013;
    pub const EXPORT_FAILED: i32 = -32014;
    pub const VIEW_NOT_FOUND: i32 = -32015;
    pub const DASHBOARD_NOT_FOUND: i32 = -32016;
    pub const DASHBOARD_WRITE_NOT_ALLOWED: i32 = -32017;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcError {
    pub code: i32,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl IpcError {
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub params: Value,
}

impl Request {
    pub fn new(id: u64, method: impl Into<String>, params: Value) -> Self {
        Self {
            id,
            method: method.into(),
            params,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Response {
    pub id: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<IpcError>,
}

impl Response {
    pub fn ok(id: u64, result: Value) -> Self {
        Self {
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn err(id: u64, error: IpcError) -> Self {
        Self {
            id,
            result: None,
            error: Some(error),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("frame exceeds {MAX_FRAME_BYTES} bytes")]
    TooLarge,
    #[error("invalid json: {0}")]
    Json(#[from] serde_json::Error),
}

/// Reads one NDJSON frame. Blank lines are ignored; `None` means EOF.
pub fn read_frame<R: BufRead>(reader: &mut R) -> Result<Option<Value>, FrameError> {
    loop {
        let mut frame = Vec::new();
        let mut seen_eof = false;
        loop {
            let available = reader.fill_buf()?;
            if available.is_empty() {
                seen_eof = true;
                break;
            }
            if let Some(newline) = available.iter().position(|byte| *byte == b'\n') {
                if frame.len() + newline > MAX_FRAME_BYTES {
                    return Err(FrameError::TooLarge);
                }
                frame.extend_from_slice(&available[..newline]);
                reader.consume(newline + 1);
                break;
            }
            if frame.len() + available.len() > MAX_FRAME_BYTES {
                return Err(FrameError::TooLarge);
            }
            let len = available.len();
            frame.extend_from_slice(available);
            reader.consume(len);
        }

        if frame.iter().all(u8::is_ascii_whitespace) {
            if seen_eof {
                return Ok(None);
            }
            continue;
        }
        return Ok(Some(serde_json::from_slice(&frame)?));
    }
}

/// Writes one NDJSON frame.
pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, value: &T) -> Result<(), FrameError> {
    let line = serde_json::to_vec(value)?;
    if line.len() > MAX_FRAME_BYTES {
        return Err(FrameError::TooLarge);
    }
    writer.write_all(&line)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    Ok(())
}

/// The data directory shared by the GUI and the MCP process.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("CSVX_DATA_DIR") {
        let dir = PathBuf::from(dir);
        return std::path::absolute(&dir).unwrap_or(dir);
    }
    default_data_dir()
}

pub fn default_data_dir() -> PathBuf {
    if let Some(dirs) = directories::ProjectDirs::from("dev", "csvx", "CSV Explorer") {
        dirs.data_dir().to_path_buf()
    } else {
        std::env::temp_dir().join("csv-explorer")
    }
}

/// Whether a path has the `.csv` or `.tsv` extension, ignoring ASCII case.
pub fn is_csv_or_tsv(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("csv") || extension.eq_ignore_ascii_case("tsv")
        })
}

/// Logical endpoint path for the given data directory.
///
/// On Unix this is the socket path. macOS limits `sun_path` to 104 bytes, so
/// a long custom `CSVX_DATA_DIR` falls back to a short per-user path in
/// `/tmp`. The fallback is derived from a stable hash, not from `TMPDIR`, so
/// both processes agree even when their environments differ.
///
/// On Windows the path is not opened directly: the transport derives a named
/// pipe name (`\\.\pipe\csvx-ipc-<hash>`) from it.
pub fn endpoint_path(data_dir: &Path) -> PathBuf {
    let candidate = data_dir.join(SOCKET_DIR).join(SOCKET_NAME);
    #[cfg(unix)]
    {
        if path_len(&candidate) <= MAX_SOCKET_PATH {
            return candidate;
        }

        let uid = current_uid();
        let hash = stable_hash(data_dir.as_os_str());
        PathBuf::from(format!("/tmp/csvx-{uid}-{hash:016x}")).join(SOCKET_NAME)
    }
    #[cfg(not(unix))]
    {
        candidate
    }
}

pub fn socket_dir(endpoint: &Path) -> PathBuf {
    endpoint
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// An exclusive lock for one workspace data directory.
///
/// The lock is held for as long as this value is alive. The operating system
/// releases it automatically if the process exits or crashes.
pub struct InstanceLock {
    _file: std::fs::File,
}

/// Tries to become the only running app instance for a workspace.
///
/// Returns `Ok(None)` when another process already owns the workspace, and
/// `Ok(Some(lock))` after acquiring the lock. The lock file lives under `run/`
/// and carries the owner PID for diagnostics.
pub fn acquire_instance_lock(data_dir: &Path) -> io::Result<Option<InstanceLock>> {
    let directory = data_dir.join(SOCKET_DIR);
    ensure_private_dir(&directory)?;
    let path = directory.join(INSTANCE_LOCK_NAME);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(&path)?;

    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;

        loop {
            let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if result == 0 {
                break;
            }
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if error.kind() == io::ErrorKind::WouldBlock {
                return Ok(None);
            }
            return Err(error);
        }
    }

    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;

        use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
        use windows_sys::Win32::Storage::FileSystem::{
            LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY, LockFileEx,
        };
        use windows_sys::Win32::System::IO::OVERLAPPED;

        // SAFETY: a zeroed OVERLAPPED is a valid input for a synchronous
        // byte-range lock. Lock a byte far beyond the PID text: Windows locks
        // are mandatory, and a lock at offset 0 would make the diagnostics
        // file unreadable through any other handle.
        let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
        overlapped.Anonymous.Anonymous.Offset = 1 << 20;
        let result = unsafe {
            LockFileEx(
                file.as_raw_handle(),
                LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
                0,
                1,
                0,
                &mut overlapped,
            )
        };
        if result == 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
                // Another instance holds the lock.
                return Ok(None);
            }
            return Err(error);
        }
    }

    let _ = file.set_len(0);
    let _ = writeln!(file, "{}", std::process::id());
    let _ = file.flush();
    Ok(Some(InstanceLock { _file: file }))
}

/// Creates an IPC directory with owner-only permissions.
pub fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let metadata = std::fs::symlink_metadata(dir)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "IPC directory is not a real directory",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.uid() != current_uid() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "IPC directory is owned by another user",
            ));
        }
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

pub fn restrict_socket(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// POSIX shell quoting for a single argument.
pub fn shell_quote(value: &str) -> String {
    if value.is_empty() {
        return "''".to_string();
    }
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// PowerShell literal quoting for a single argument.
#[cfg(windows)]
fn powershell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[cfg(unix)]
fn codex_launcher_path(data_dir: &Path) -> PathBuf {
    data_dir.join("mcp").join("csv-explorer-mcp")
}

/// The Codex registration command.
///
/// On Unix it points at the workspace launcher script that pins the current
/// executable. Windows registers the executable directly because `.cmd`
/// scripts are not executable images for every MCP host; `--env` carries a
/// custom data directory there.
pub fn codex_add_command(executable: &Path, data_dir: &Path) -> String {
    #[cfg(windows)]
    {
        let mut command = String::from("codex mcp add csv-explorer");
        if data_dir != default_data_dir() {
            command.push_str(" --env ");
            command.push_str(&powershell_quote(&format!(
                "CSVX_DATA_DIR={}",
                data_dir.display()
            )));
        }
        command.push_str(" -- ");
        command.push_str(&powershell_quote(&executable.to_string_lossy()));
        command.push_str(" mcp");
        command
    }
    #[cfg(not(windows))]
    {
        let _ = executable;
        format!(
            "codex mcp add csv-explorer -- {}",
            shell_quote(&codex_launcher_path(data_dir).to_string_lossy())
        )
    }
}

/// Refreshes the workspace's launcher once this app owns the MCP socket.
#[cfg(unix)]
pub fn install_codex_launcher(executable: &Path, data_dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let data_dir = std::path::absolute(data_dir)?;
    let executable = std::path::absolute(executable)?;
    let path = codex_launcher_path(&data_dir);
    let directory = data_dir.join("mcp");
    let (Some(data_dir), Some(executable)) = (data_dir.to_str(), executable.to_str()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Codex launcher requires UTF-8 paths",
        ));
    };
    ensure_private_dir(&directory)?;
    let mut launcher = tempfile::NamedTempFile::new_in(&directory)?;
    let data_dir = shell_quote(data_dir);
    let executable = shell_quote(executable);
    write!(
        launcher,
        r#"#!/bin/sh
export CSVX_DATA_DIR={data_dir}
csvx_executable={executable}
if [ ! -e "$csvx_executable" ]; then
    printf 'CSV Explorer MCP executable is missing: %s\n' "$csvx_executable" >&2
    printf 'Start the current CSV Explorer build with MCP enabled to refresh this launcher.\n' >&2
    exit 127
fi
exec "$csvx_executable" mcp
"#
    )?;
    launcher
        .as_file()
        .set_permissions(std::fs::Permissions::from_mode(0o700))?;
    launcher.persist(path)?;
    Ok(())
}

/// Installs the Codex launcher on Unix.
///
/// Windows registers the executable directly (see [`codex_add_command`]) and
/// keeps this as a no-op so the shared controller can call it everywhere.
#[cfg(windows)]
pub fn install_codex_launcher(_executable: &Path, _data_dir: &Path) -> io::Result<()> {
    Ok(())
}

pub fn claude_add_command(executable: &Path, data_dir: &Path) -> String {
    #[cfg(windows)]
    {
        let mut command = String::from("claude mcp add --transport stdio --scope user");
        if data_dir != default_data_dir() {
            command.push_str(" --env ");
            command.push_str(&powershell_quote(&format!(
                "CSVX_DATA_DIR={}",
                data_dir.display()
            )));
        }
        command.push_str(" csv-explorer -- ");
        command.push_str(&powershell_quote(&executable.to_string_lossy()));
        command.push_str(" mcp");
        command
    }
    #[cfg(not(windows))]
    {
        format!(
            "claude mcp add --transport stdio --scope user csv-explorer -- {}{} mcp",
            env_prefix(data_dir),
            shell_quote(&executable.to_string_lossy())
        )
    }
}

pub fn dsh_patch(executable: &Path, data_dir: &Path) -> String {
    let env = if data_dir == default_data_dir() {
        "        env: {}".to_string()
    } else {
        format!(
            "        env:\n          CSVX_DATA_DIR: {}",
            yaml_path(data_dir)
        )
    };
    format!(
        "# ~/.dsh/profiles/desktop/cordis.patch.yml\n\
         - insert:\n\
         \x20   - id: csv-explorer\n\
         \x20     name: '@deepseek-ai/dsh-mcp-client'\n\
         \x20     config:\n\
         \x20       serverName: csv-explorer\n\
         \x20       transport: stdio\n\
         \x20       command: {}\n\
         \x20       args: [mcp]\n\
         {}\n\
         \x20       cwd: !!js process.cwd()",
        yaml_path(executable),
        env
    )
}

fn yaml_path(path: &Path) -> String {
    // YAML accepts JSON double-quoted strings. Shell escaping is not valid YAML.
    Value::String(path.to_string_lossy().into_owned()).to_string()
}

#[cfg(not(windows))]
fn env_prefix(data_dir: &Path) -> String {
    if data_dir == default_data_dir() {
        String::new()
    } else {
        format!(
            "env CSVX_DATA_DIR={} ",
            shell_quote(&data_dir.to_string_lossy())
        )
    }
}

#[cfg(unix)]
fn path_len(path: &Path) -> usize {
    path.as_os_str().as_encoded_bytes().len()
}

pub(crate) fn stable_hash(value: &OsStr) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in value.as_encoded_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(unix)]
fn current_uid() -> u32 {
    // SAFETY: geteuid has no preconditions and does not fail.
    unsafe { libc::geteuid() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn frames_roundtrip_and_skip_blank_lines() {
        let request = Request::new(7, methods::DATASETS_LIST, serde_json::json!({"limit": 10}));
        let mut bytes = Vec::new();
        write_frame(&mut bytes, &request).expect("write");
        bytes.extend_from_slice(b"\n\n");
        let mut reader = Cursor::new(bytes);
        let frame = read_frame(&mut reader).expect("read").expect("frame");
        let parsed: Request = serde_json::from_value(frame).expect("request");
        assert_eq!(parsed.id, 7);
        assert_eq!(parsed.method, methods::DATASETS_LIST);
        assert_eq!(parsed.params["limit"], 10);
        assert!(read_frame(&mut reader).expect("eof").is_none());
    }

    #[test]
    fn oversize_frames_are_rejected() {
        let value = "x".repeat(MAX_FRAME_BYTES + 1);
        let mut bytes = Vec::new();
        let error = write_frame(&mut bytes, &value).expect_err("too large");
        assert!(matches!(error, FrameError::TooLarge));
    }

    #[test]
    fn shell_quote_handles_spaces_and_quotes() {
        assert_eq!(
            shell_quote("/Applications/CSV Explorer.app"),
            "'/Applications/CSV Explorer.app'"
        );
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn csv_and_tsv_extensions_are_case_insensitive() {
        assert!(is_csv_or_tsv(Path::new("table.csv")));
        assert!(is_csv_or_tsv(Path::new("TABLE.TSV")));
        assert!(!is_csv_or_tsv(Path::new("table.txt")));
        assert!(!is_csv_or_tsv(Path::new("csv")));
    }

    #[test]
    fn endpoint_path_is_deterministic() {
        let dir = PathBuf::from("/tmp/csvx-data");
        let endpoint = endpoint_path(&dir);
        assert_eq!(endpoint, dir.join(SOCKET_DIR).join(SOCKET_NAME));
        assert_eq!(endpoint, endpoint_path(&dir));
    }

    #[cfg(unix)]
    #[test]
    fn long_endpoint_path_falls_back_to_a_short_path() {
        let long = PathBuf::from(format!("/tmp/{}", "x".repeat(120)));
        let first = endpoint_path(&long);
        let second = endpoint_path(&long);
        assert_eq!(first, second);
        assert!(first.to_string_lossy().starts_with("/tmp/csvx-"));
        assert!(path_len(&first) <= MAX_SOCKET_PATH);
    }

    #[test]
    fn instance_lock_allows_one_app_per_workspace() {
        let dir = tempfile::tempdir().expect("tempdir");
        let first = acquire_instance_lock(dir.path())
            .expect("lock")
            .expect("first instance");
        assert!(
            acquire_instance_lock(dir.path()).expect("lock").is_none(),
            "a second instance must not acquire the same workspace"
        );
        let contents =
            std::fs::read_to_string(dir.path().join(SOCKET_DIR).join(INSTANCE_LOCK_NAME))
                .expect("lock file");
        assert_eq!(contents.trim(), std::process::id().to_string());

        let other = tempfile::tempdir().expect("other tempdir");
        assert!(
            acquire_instance_lock(other.path())
                .expect("other lock")
                .is_some(),
            "another workspace keeps its own lock"
        );

        drop(first);
        assert!(
            acquire_instance_lock(dir.path()).expect("lock").is_some(),
            "the lock is released with the previous instance"
        );
    }

    #[test]
    fn dsh_patch_contains_command_and_custom_data_dir() {
        let exe = Path::new("/Applications/Team's CSV Explorer.app/Contents/MacOS/csv-explorer");
        let patch = dsh_patch(exe, Path::new("/tmp/\"team\" data"));
        assert!(patch.contains(
            r#"command: "/Applications/Team's CSV Explorer.app/Contents/MacOS/csv-explorer""#
        ));
        assert!(patch.contains(r#"CSVX_DATA_DIR: "/tmp/\"team\" data""#));
        assert!(patch.contains("cwd: !!js process.cwd()"));
        assert!(patch.contains("name: '@deepseek-ai/dsh-mcp-client'"));
    }

    #[cfg(unix)]
    #[test]
    fn codex_command_uses_the_workspace_launcher() {
        let exe = Path::new("/Applications/CSV Explorer.app/Contents/MacOS/csv-explorer");
        let data_dir = Path::new("/tmp/csvx data");
        let expected = "codex mcp add csv-explorer -- '/tmp/csvx data/mcp/csv-explorer-mcp'";
        assert_eq!(codex_add_command(exe, data_dir), expected);
    }

    #[cfg(unix)]
    #[test]
    fn claude_uses_the_current_executable() {
        let exe = Path::new("/Applications/CSV Explorer.app/Contents/MacOS/csv-explorer");
        let custom = Path::new("/tmp/csvx data");
        let claude = claude_add_command(exe, custom);
        assert!(claude.contains("--scope user"));
        assert!(claude.contains("env CSVX_DATA_DIR='/tmp/csvx data'"));
        assert!(
            claude.ends_with("'/Applications/CSV Explorer.app/Contents/MacOS/csv-explorer' mcp")
        );
    }

    #[cfg(windows)]
    #[test]
    fn codex_command_registers_the_executable_with_the_data_dir() {
        let exe = Path::new(r"C:\build\CSV Explorer\csv-explorer.exe");
        let data_dir = Path::new(r"C:\Users\Team's data");
        let command = codex_add_command(exe, data_dir);
        assert_eq!(
            command,
            r"codex mcp add csv-explorer --env 'CSVX_DATA_DIR=C:\Users\Team''s data' -- 'C:\build\CSV Explorer\csv-explorer.exe' mcp"
        );
    }

    #[cfg(windows)]
    #[test]
    fn claude_uses_the_current_executable() {
        let exe = Path::new(r"C:\build\CSV Explorer\csv-explorer.exe");
        let custom = Path::new(r"C:\Users\Team's data");
        let claude = claude_add_command(exe, custom);
        assert!(claude.contains("--scope user"));
        assert!(claude.contains(r"--env 'CSVX_DATA_DIR=C:\Users\Team''s data'"));
        assert!(claude.ends_with(r"-- 'C:\build\CSV Explorer\csv-explorer.exe' mcp"));
    }

    #[test]
    fn transport_accepts_and_exchanges_ndjson_frames() {
        let dir = tempfile::tempdir().expect("tempdir");
        let endpoint = dir.path().join("mcp.sock");
        let mut listener = transport::Listener::bind(&endpoint).expect("bind");
        let server = std::thread::spawn(move || {
            let stream = listener.accept().expect("accept");
            let mut reader = std::io::BufReader::new(&stream);
            let frame = read_frame(&mut reader).expect("read").expect("frame");
            assert_eq!(frame["id"], 1);
            let mut writer = &stream;
            write_frame(
                &mut writer,
                &Response::ok(1, serde_json::json!({"ok": true})),
            )
            .expect("write");
        });

        let stream = transport::Stream::connect(&endpoint).expect("connect");
        let mut writer = &stream;
        write_frame(&mut writer, &Request::new(1, methods::PING, Value::Null))
            .expect("write request");
        let mut reader = std::io::BufReader::new(&stream);
        let frame = read_frame(&mut reader).expect("read").expect("frame");
        let response: Response = serde_json::from_value(frame).expect("response");
        assert_eq!(response.id, 1);
        assert_eq!(response.result.expect("result")["ok"], true);
        server.join().expect("server");
    }

    #[test]
    fn a_live_listener_owns_the_endpoint() {
        let dir = tempfile::tempdir().expect("tempdir");
        let endpoint = dir.path().join("mcp.sock");
        let _listener = transport::Listener::bind(&endpoint).expect("bind");
        let error = match transport::Listener::bind(&endpoint) {
            Ok(_) => panic!("a live listener must keep the endpoint"),
            Err(error) => error,
        };
        assert_eq!(error.kind(), std::io::ErrorKind::AddrInUse);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloParams {
    pub protocol: u32,
    pub client: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HelloResult {
    pub protocol: u32,
    pub app_version: String,
    pub capabilities: Vec<String>,
    pub limits: Limits,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Limits {
    pub preview_rows: u32,
    pub cell_chars: usize,
    pub max_sql_chars: usize,
    pub max_result_rows: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            preview_rows: 200,
            cell_chars: 2_000,
            max_sql_chars: 100_000,
            max_result_rows: 10_000_000,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListDatasetsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListDashboardsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetDashboardParams {
    pub dashboard_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DescribeDatasetParams {
    pub dataset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_stats: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProfileColumnParams {
    pub dataset_id: String,
    pub column: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunAnalysisParams<T> {
    pub dataset_id: String,
    pub query: T,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ListSavedViewsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetSavedViewParams {
    pub view_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewRowsParams {
    pub dataset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecuteSqlParams {
    pub sql: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rows: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GetResultParams {
    pub result_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenResultTabParams {
    pub result_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportCsvParams {
    pub dataset_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReleaseResultParams {
    pub result_id: String,
}

pub fn to_value<T: Serialize>(value: &T) -> Result<Value, serde_json::Error> {
    serde_json::to_value(value)
}

pub fn from_value<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, serde_json::Error> {
    serde_json::from_value(value)
}
