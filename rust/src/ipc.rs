//! Newline-delimited JSON over a Unix socket between the daemon and GUI/CLI.
//! Same protocol as the Python version, so either CLI talks to either daemon.

use serde_json::{json, Map, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const SYSTEM_SOCKET: &str = "/run/lconnect/lconnect.sock";

fn uid() -> u32 {
    unsafe { libc::getuid() }
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|s| !s.is_empty())
}

fn writable(p: &Path) -> bool {
    let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap();
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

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
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        if path.exists() {
            if IpcClient::new(Some(path.clone()), Duration::from_secs(1)).call("ping", Map::new()).is_ok() {
                anyhow::bail!("another lconnect daemon is already listening on {}", path.display());
            }
            let _ = std::fs::remove_file(&path);
        }
        let old = unsafe { libc::umask(0o117) }; // socket mode 0660: owner and group
        let listener = UnixListener::bind(&path);
        unsafe { libc::umask(old) };
        let listener = listener?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        std::thread::Builder::new().name("ipc".into()).spawn(move || {
            for conn in listener.incoming() {
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(conn) = conn else { continue };
                let d = dispatch.clone();
                let _ = std::thread::Builder::new().name("ipc-client".into()).spawn(move || handle(conn, d));
            }
        })?;
        Ok(IpcServer { path, stop })
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.path); // wake the accept loop
        let _ = std::fs::remove_file(&self.path);
    }
}

fn handle(conn: UnixStream, dispatch: Dispatch) {
    let Ok(mut writer) = conn.try_clone() else { return };
    let reader = BufReader::new(conn);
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

    fn connect(&mut self) -> Result<UnixStream, IpcError> {
        let paths = match &self.path {
            Some(p) => vec![p.clone()],
            None => socket_candidates(),
        };
        let mut last: Option<String> = None;
        for p in paths {
            if !p.exists() {
                continue;
            }
            match UnixStream::connect(&p) {
                Ok(s) => {
                    let _ = s.set_read_timeout(Some(self.timeout));
                    let _ = s.set_write_timeout(Some(self.timeout));
                    self.path = Some(p);
                    return Ok(s);
                }
                Err(e) => last = Some(e.to_string()),
            }
        }
        Err(IpcError::NotRunning(format!("lconnect daemon is not running ({})", last.unwrap_or_else(|| "no socket found".into()))))
    }

    pub fn call(&mut self, cmd: &str, args: Map<String, Value>) -> Result<Value, IpcError> {
        let mut s = self.connect()?;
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
