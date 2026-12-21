//! Newline-delimited JSON over a Unix socket between the daemon and GUI/CLI.
//! Same protocol as the Python version, so either CLI talks to either daemon.
//! On Windows the same lines go over a named pipe (\\.\pipe\lconnect-<user>).

use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const SYSTEM_SOCKET: &str = "/run/lconnect/lconnect.sock";

#[cfg(unix)]
fn uid() -> u32 {
    unsafe { libc::getuid() }
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|s| !s.is_empty())
}

#[cfg(unix)]
fn writable(p: &Path) -> bool {
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

#[cfg(windows)]
fn pipe_path() -> PathBuf {
    let user: String = env("USERNAME").unwrap_or_default().chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_').collect();
    let name = if user.is_empty() { "lconnect".to_string() } else { format!("lconnect-{user}") };
    PathBuf::from(format!(r"\\.\pipe\{name}"))
}

#[cfg(windows)]
pub fn socket_candidates() -> Vec<PathBuf> {
    let mut out = vec![];
    if let Some(e) = env("LCONNECT_SOCKET") {
        out.push(PathBuf::from(e));
    }
    out.push(pipe_path());
    out
}

#[cfg(windows)]
pub fn server_socket_path() -> PathBuf {
    env("LCONNECT_SOCKET").map(PathBuf::from).unwrap_or_else(pipe_path)
}

/// The OS side of the channel: Unix sockets, or named pipes on Windows.
#[cfg(unix)]
mod sys {
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::Path;
    pub type Conn = UnixStream;
    pub type Listener = UnixListener;

    pub fn exists(p: &Path) -> bool {
        p.exists()
    }
    pub fn bind(p: &Path) -> std::io::Result<Listener> {
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let old = unsafe { libc::umask(0o117) }; // socket mode 0660: owner and group
        let listener = UnixListener::bind(p);
        unsafe { libc::umask(old) };
        listener
    }
    pub fn accept_all(l: Listener, mut each: impl FnMut(Conn) -> bool) {
        for conn in l.incoming() {
            let Ok(conn) = conn else { continue };
            if !each(conn) {
                break;
            }
        }
    }
    pub fn connect(p: &Path, timeout: std::time::Duration) -> std::io::Result<Conn> {
        let s = UnixStream::connect(p)?;
        let _ = s.set_read_timeout(Some(timeout));
        let _ = s.set_write_timeout(Some(timeout));
        Ok(s)
    }
    pub fn cleanup(p: &Path) {
        let _ = std::fs::remove_file(p);
    }
}

#[cfg(windows)]
mod sys {
    use interprocess::local_socket::{prelude::*, GenericFilePath, ListenerOptions};
    use std::path::Path;
    pub type Conn = interprocess::local_socket::Stream;
    pub type Listener = interprocess::local_socket::Listener;

    fn name(p: &Path) -> std::io::Result<interprocess::local_socket::Name<'static>> {
        p.to_string_lossy().into_owned().to_fs_name::<GenericFilePath>()
    }
    /// A pipe "exists" when something listens on it; the connect test is cheap.
    pub fn exists(p: &Path) -> bool {
        name(p).and_then(Conn::connect).is_ok()
    }
    /// The pipe is opened to SYSTEM, Administrators and this user. Without that, a
    /// daemon running as administrator (for CPU and RAM temperatures) would refuse the
    /// app and CLI started normally.
    pub fn bind(p: &Path) -> std::io::Result<Listener> {
        use interprocess::os::windows::local_socket::ListenerOptionsExt;
        use interprocess::os::windows::security_descriptor::SecurityDescriptor;
        let mut opts = ListenerOptions::new().name(name(p)?);
        if let Some(sid) = crate::platform::user_sid() {
            let sddl = format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{sid})");
            if let Ok(text) = widestring::U16CString::from_str(&sddl) {
                match SecurityDescriptor::deserialize(&text) {
                    Ok(sd) => opts = opts.security_descriptor(sd),
                    Err(e) => log::warn!("pipe permissions: {e}"),
                }
            }
        }
        opts.create_sync()
    }
    pub fn accept_all(l: Listener, mut each: impl FnMut(Conn) -> bool) {
        for conn in l.incoming() {
            let Ok(conn) = conn else { continue };
            if !each(conn) {
                break;
            }
        }
    }
    pub fn connect(p: &Path, _timeout: std::time::Duration) -> std::io::Result<Conn> {
        Conn::connect(name(p)?)
    }
    pub fn cleanup(_p: &Path) {}
}

#[cfg(unix)]
pub fn socket_candidates() -> Vec<PathBuf> {
    let mut out = vec![];
    if let Some(e) = env("LCONNECT_SOCKET") {
        out.push(PathBuf::from(e));
    }
    if let Some(x) = env("XDG_RUNTIME_DIR") {
        out.push(Path::new(&x).join("lconnect.sock"));
    }
    out.push(PathBuf::from(SYSTEM_SOCKET));
    out.push(PathBuf::from(format!("/tmp/lconnect-{}.sock", uid())));
    out
}

#[cfg(unix)]
pub fn server_socket_path() -> PathBuf {
    if let Some(e) = env("LCONNECT_SOCKET") {
        return PathBuf::from(e);
    }
    if let Some(x) = env("XDG_RUNTIME_DIR") {
        if writable(Path::new(&x)) {
            return Path::new(&x).join("lconnect.sock");
        }
    }
    if writable(Path::new(SYSTEM_SOCKET).parent().unwrap()) {
        return PathBuf::from(SYSTEM_SOCKET);
    }
    PathBuf::from(format!("/tmp/lconnect-{}.sock", uid()))
}

pub type Dispatch = Arc<dyn Fn(&Value) -> anyhow::Result<Value> + Send + Sync>;

pub struct IpcServer {
    pub path: PathBuf,
    stop: Arc<AtomicBool>,
}

impl IpcServer {
    pub fn start(dispatch: Dispatch) -> anyhow::Result<Self> {
        let path = server_socket_path();
        if sys::exists(&path) {
            if IpcClient::new(Some(path.clone()), Duration::from_secs(1)).call("ping", Map::new()).is_ok() {
                anyhow::bail!("another lconnect daemon is already listening on {}", path.display());
            }
            sys::cleanup(&path);
        }
        let listener = sys::bind(&path)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        std::thread::Builder::new().name("ipc".into()).spawn(move || {
            sys::accept_all(listener, |conn| {
                if stop2.load(Ordering::SeqCst) {
                    return false;
                }
                let d = dispatch.clone();
                let _ = std::thread::Builder::new().name("ipc-client".into()).spawn(move || handle(conn, d));
                true
            });
        })?;
        Ok(IpcServer { path, stop })
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = sys::connect(&self.path, Duration::from_millis(200)); // wake the accept loop
        sys::cleanup(&self.path);
    }
}

fn handle(conn: sys::Conn, dispatch: Dispatch)
where
    for<'a> &'a sys::Conn: Read + Write,
{
    let mut writer = &conn;
    let reader = BufReader::new(&conn);
    for line in reader.lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let resp = match serde_json::from_str::<Value>(line) {
            Ok(req) => match dispatch(&req) {
                Ok(v) => v,
                Err(e) => {
                    log::warn!("IPC request failed: {e:#}");
                    json!({"ok": false, "error": format!("{e:#}")})
                }
            },
            Err(e) => json!({"ok": false, "error": e.to_string()}),
        };
        let mut text = serde_json::to_string(&resp).unwrap_or_else(|_| "{\"ok\":false}".into());
        text.push('\n');
        if writer.write_all(text.as_bytes()).is_err() {
            break;
        }
    }
}

#[derive(Debug)]
pub enum IpcError {
    NotRunning(String),
    Daemon(String),
    Io(String),
}

impl std::fmt::Display for IpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IpcError::NotRunning(m) | IpcError::Daemon(m) | IpcError::Io(m) => f.write_str(m),
        }
    }
}
impl std::error::Error for IpcError {}

pub struct IpcClient {
    pub path: Option<PathBuf>,
    pub timeout: Duration,
}

impl IpcClient {
    pub fn new(path: Option<PathBuf>, timeout: Duration) -> Self {
        IpcClient { path, timeout }
    }

    fn connect(&mut self) -> Result<sys::Conn, IpcError> {
        let paths = match &self.path {
            Some(p) => vec![p.clone()],
            None => socket_candidates(),
        };
        let mut last: Option<String> = None;
        for p in paths {
            if cfg!(unix) && !p.exists() {
                continue;
            }
            match sys::connect(&p, self.timeout) {
                Ok(s) => {
                    self.path = Some(p);
                    return Ok(s);
                }
                Err(e) => last = Some(e.to_string()),
            }
        }
        Err(IpcError::NotRunning(format!("lconnect daemon is not running ({})", last.unwrap_or_else(|| "no socket found".into()))))
    }

    pub fn call(&mut self, cmd: &str, args: Map<String, Value>) -> Result<Value, IpcError> {
        let s = self.connect()?;
        let mut s = &s;
        let mut req = args;
        req.insert("cmd".into(), Value::String(cmd.into()));
        let mut text = serde_json::to_string(&Value::Object(req)).unwrap();
        text.push('\n');
        s.write_all(text.as_bytes()).map_err(|e| IpcError::Io(e.to_string()))?;
        let mut line = String::new();
        BufReader::new(s).read_line(&mut line).map_err(|e| IpcError::Io(e.to_string()))?;
        let resp: Value = serde_json::from_str(&line).map_err(|e| IpcError::Io(format!("bad reply from daemon: {e}")))?;
        if resp.get("ok").and_then(|v| v.as_bool()) != Some(true) {
            return Err(IpcError::Daemon(resp.get("error").and_then(|e| e.as_str()).unwrap_or("daemon error").to_string()));
        }
        Ok(resp)
    }
}

/// Build call arguments from a json!({...}) object.
pub fn args(v: Value) -> Map<String, Value> {
    match v {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let dir = std::env::temp_dir().join(format!("lconnect-ipc-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("t.sock");
        std::env::set_var("LCONNECT_SOCKET", &sock);
        let server = IpcServer::start(Arc::new(|req: &Value| {
            if req["cmd"] == "ping" {
                Ok(json!({"ok": true, "pong": true}))
            } else {
                anyhow::bail!("unknown command")
            }
        }))
        .unwrap();
        let mut c = IpcClient::new(Some(sock.clone()), Duration::from_secs(2));
        assert_eq!(c.call("ping", Map::new()).unwrap()["pong"], true);
        assert!(matches!(c.call("nope", Map::new()), Err(IpcError::Daemon(_))));
        server.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
