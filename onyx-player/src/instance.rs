//! Single-instance hand-off.
//!
//! Opening a file from a file manager starts a new process. Without help that
//! new process would show a second window, so the first instance listens on a
//! per-user Unix socket in `$XDG_RUNTIME_DIR` and later launches hand their
//! file over instead of opening a window. The receiver is a plain channel read
//! by `OnyxApp::ui`, which keeps the UI single-threaded.
//!
//! The listener is only created when no other instance answers on the socket;
//! stale sockets left by a crash are removed first.

use std::ffi::OsString;
use std::fs;
use std::io::Read;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::Duration;

/// Path of the per-user socket. `XDG_RUNTIME_DIR` is private to the user and
/// cleaned up at logout, which is exactly the lifetime we want.
pub fn socket_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("onyx").join("instance.sock");
        }
    }
    // No runtime dir: fall back to /tmp with the uid in the name so different
    // users cannot collide (or hand each other files).
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/onyx-{uid}")).join("instance.sock")
}

/// Send `path` to a running instance. Returns true when it was accepted, in
/// which case the caller must not open a window of its own.
pub fn hand_off(path: &Path) -> bool {
    let Ok(mut stream) = UnixStream::connect(socket_path()) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    // The receiver works from its own current directory, so a relative path
    // from the launching shell must be made absolute first.
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    // One file per connection, newline terminated. Bytes (not UTF-8) so odd
    // but legal file names survive.
    let mut payload = path.as_os_str().as_bytes().to_vec();
    payload.push(b'\n');
    use std::io::Write;
    stream.write_all(&payload).is_ok()
}

/// The listening end. Dropping it removes the socket file.
pub struct Server {
    path: PathBuf,
}

impl Server {
    /// Bind the socket and start the reader thread. Returns `None` when another
    /// live instance owns the socket, or when binding fails for any reason —
    /// the player still works, it just opens its own window.
    pub fn start() -> Option<(Self, Receiver<PathBuf>)> {
        let path = socket_path();
        if let Some(dir) = path.parent() {
            if fs::create_dir_all(dir).is_err() {
                return None;
            }
            // Private directory: on the /tmp fallback other users must not be
            // able to drop files into our player.
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }

        if path.exists() {
            // Someone is listening: leave the socket alone and let the caller
            // open an ordinary new window.
            if UnixStream::connect(&path).is_ok() {
                return None;
            }
            // Nobody answers: the previous instance crashed. Reclaim the path.
            let _ = fs::remove_file(&path);
        }

        let listener = UnixListener::bind(&path).ok()?;
        let (tx, rx) = channel();
        std::thread::Builder::new()
            .name("onyx-ipc".into())
            .spawn(move || {
                for conn in listener.incoming() {
                    let Ok(mut conn) = conn else { continue };
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        match conn.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(n) => {
                                buf.extend_from_slice(&chunk[..n]);
                                if buf.contains(&b'\n') {
                                    break;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                    if let Some(end) = buf.iter().position(|b| *b == b'\n') {
                        buf.truncate(end);
                    }
                    if buf.is_empty() {
                        continue;
                    }
                    let path = PathBuf::from(OsString::from_vec(buf));
                    if tx.send(path).is_err() {
                        break;
                    }
                }
            })
            .ok()?;

        Some((Self { path }, rx))
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}
