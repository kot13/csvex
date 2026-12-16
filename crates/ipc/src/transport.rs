//! Blocking local IPC transport shared by the GUI server and its tests.
//!
//! Unix uses a domain socket at the endpoint path. Windows uses a named pipe
//! whose name is derived from the same logical endpoint path, so callers keep
//! using a single [`std::path::PathBuf`] on every platform.

use std::io;
use std::path::Path;

/// Binds a local IPC listener at `endpoint`.
///
/// On Unix a stale socket file is replaced after a failed connect attempt.
/// An endpoint owned by a live listener is reported as
/// [`io::ErrorKind::AddrInUse`]. On Windows the pipe name is derived from the
/// endpoint and an existing pipe is reported the same way.
pub fn bind(endpoint: &Path) -> io::Result<Listener> {
    Listener::bind(endpoint)
}

#[cfg(unix)]
mod platform {
    use std::io::{self, Read, Write};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;

    pub struct Listener(UnixListener);

    pub struct Stream(UnixStream);

    impl Listener {
        pub fn bind(endpoint: &Path) -> io::Result<Self> {
            if endpoint.exists() {
                if Stream::connect(endpoint).is_ok() {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "another CSV Explorer instance owns the MCP endpoint",
                    ));
                }
                std::fs::remove_file(endpoint)?;
            }
            let listener = UnixListener::bind(endpoint)?;
            crate::restrict_socket(endpoint)?;
            Ok(Self(listener))
        }

        pub fn accept(&mut self) -> io::Result<Stream> {
            let (stream, _) = self.0.accept()?;
            Ok(Stream(stream))
        }
    }

    impl Stream {
        pub fn connect(endpoint: &Path) -> io::Result<Self> {
            Ok(Self(UnixStream::connect(endpoint)?))
        }

        /// Wakes a blocked accept loop and ends client connections.
        pub fn shutdown(&self) -> io::Result<()> {
            self.0.shutdown(std::net::Shutdown::Both)
        }
    }

    impl Read for &Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            (&self.0).read(buf)
        }
    }

    impl Write for &Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            (&self.0).write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            (&self.0).flush()
        }
    }

    impl std::os::fd::AsRawFd for Stream {
        fn as_raw_fd(&self) -> std::os::fd::RawFd {
            self.0.as_raw_fd()
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::io::{self, Read, Write};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::ptr;
    use std::time::Duration;

    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_NO_DATA, ERROR_PIPE_BUSY,
        ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::IO::CancelIoEx;
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
        PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };

    const PIPE_BUFFER_BYTES: u32 = 64 * 1024;

    /// The Windows named pipe name for a logical endpoint path.
    ///
    /// Windows paths are case-insensitive, so the hash uses the lowercased
    /// path to keep the GUI and MCP client on the same pipe even when the two
    /// processes spell `CSVX_DATA_DIR` with different casing.
    pub(crate) fn pipe_name(endpoint: &Path) -> String {
        let key = endpoint.as_os_str().to_string_lossy().to_lowercase();
        format!(
            r"\\.\pipe\csvx-ipc-{:016x}",
            crate::stable_hash(std::ffi::OsStr::new(&key))
        )
    }

    fn wide(name: &str) -> Vec<u16> {
        name.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn create_instance(name: &[u16], first: bool) -> io::Result<OwnedHandle> {
        let open_mode = PIPE_ACCESS_DUPLEX
            | if first {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            };
        let handle = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                open_mode,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                PIPE_BUFFER_BYTES,
                PIPE_BUFFER_BYTES,
                0,
                ptr::null(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `CreateNamedPipeW` returned a valid owned kernel handle.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
    }

    pub struct Listener {
        name: Vec<u16>,
        pending: Option<OwnedHandle>,
    }

    pub struct Stream {
        file: std::fs::File,
    }

    impl Listener {
        pub fn bind(endpoint: &Path) -> io::Result<Self> {
            let name = wide(&pipe_name(endpoint));
            match create_instance(&name, true) {
                Ok(pending) => Ok(Self {
                    name,
                    pending: Some(pending),
                }),
                Err(error)
                    if matches!(
                        error.raw_os_error(),
                        Some(code) if code == ERROR_ACCESS_DENIED as i32 || code == ERROR_PIPE_BUSY as i32
                    ) =>
                {
                    Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "another CSV Explorer instance owns the MCP endpoint",
                    ))
                }
                Err(error) => Err(error),
            }
        }

        pub fn accept(&mut self) -> io::Result<Stream> {
            loop {
                let handle = self
                    .pending
                    .take()
                    .ok_or_else(|| io::Error::other("named pipe listener is closed"))?;
                let connected =
                    unsafe { ConnectNamedPipe(handle.as_raw_handle(), ptr::null_mut()) };
                if connected != 0 {
                    self.pending = Some(create_instance(&self.name, false)?);
                    return Ok(Stream::from_handle(handle));
                }
                let error = io::Error::last_os_error();
                match error.raw_os_error() {
                    Some(code) if code == ERROR_PIPE_CONNECTED as i32 => {
                        self.pending = Some(create_instance(&self.name, false)?);
                        return Ok(Stream::from_handle(handle));
                    }
                    Some(code)
                        if code == ERROR_NO_DATA as i32
                            || code == ERROR_PIPE_NOT_CONNECTED as i32
                            || code == ERROR_BROKEN_PIPE as i32 =>
                    {
                        // The client vanished before the pipe connected. Replace
                        // the instance and wait for the next client.
                        self.pending = Some(create_instance(&self.name, false)?);
                    }
                    _ => return Err(error),
                }
            }
        }
    }

    impl Stream {
        fn from_handle(handle: OwnedHandle) -> Self {
            Self {
                file: std::fs::File::from(handle),
            }
        }

        pub fn connect(endpoint: &Path) -> io::Result<Self> {
            let name = pipe_name(endpoint);
            for _ in 0..100 {
                match std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&name)
                {
                    Ok(file) => return Ok(Self { file }),
                    Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => return Err(error),
                }
            }
            Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "timed out waiting for the CSV Explorer MCP pipe",
            ))
        }

        /// Cancels a blocked read and disconnects the client.
        pub fn shutdown(&self) -> io::Result<()> {
            let handle = self.file.as_raw_handle();
            unsafe {
                CancelIoEx(handle, ptr::null());
                if DisconnectNamedPipe(handle) == 0 {
                    let error = io::Error::last_os_error();
                    if error.raw_os_error() != Some(ERROR_PIPE_NOT_CONNECTED as i32) {
                        return Err(error);
                    }
                }
            }
            Ok(())
        }
    }

    fn pipe_gone(error: &io::Error) -> bool {
        matches!(
            error.raw_os_error(),
            Some(code)
                if code == ERROR_BROKEN_PIPE as i32
                    || code == ERROR_PIPE_NOT_CONNECTED as i32
                    || code == ERROR_NO_DATA as i32
        )
    }

    impl Read for &Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match (&self.file).read(buf) {
                Ok(read) => Ok(read),
                Err(error) if pipe_gone(&error) => Ok(0),
                Err(error) => Err(error),
            }
        }
    }

    impl Write for &Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            match (&self.file).write(buf) {
                Ok(written) => Ok(written),
                Err(error) if pipe_gone(&error) => Err(io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    "CSV Explorer closed the MCP pipe",
                )),
                Err(error) => Err(error),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            (&self.file).flush()
        }
    }
}

pub use platform::{Listener, Stream};

#[cfg(feature = "tokio")]
pub use asynchronous::{AsyncStream, connect_async};

#[cfg(all(feature = "tokio", unix))]
mod asynchronous {
    use std::io;
    use std::path::Path;

    pub type AsyncStream = tokio::net::UnixStream;

    pub async fn connect_async(endpoint: &Path) -> io::Result<AsyncStream> {
        AsyncStream::connect(endpoint).await
    }
}

#[cfg(all(feature = "tokio", windows))]
mod asynchronous {
    use std::io;
    use std::path::Path;
    use std::time::Duration;

    use tokio::net::windows::named_pipe::ClientOptions;

    pub type AsyncStream = tokio::net::windows::named_pipe::NamedPipeClient;

    pub async fn connect_async(endpoint: &Path) -> io::Result<AsyncStream> {
        let name = super::platform::pipe_name(endpoint);
        loop {
            match ClientOptions::new().open(&name) {
                Ok(client) => return Ok(client),
                // All pipe instances are busy until the server loops back to
                // accept; wait briefly for the next instance.
                Err(error)
                    if error.raw_os_error()
                        == Some(windows_sys::Win32::Foundation::ERROR_PIPE_BUSY as i32) =>
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => return Err(error),
            }
        }
    }
}
