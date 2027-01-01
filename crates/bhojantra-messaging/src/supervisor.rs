//! Pure-Rust lifecycle supervisor and loopback webhook receiver for the bundled,
//! unmodified OpenWA sidecar (macOS & Windows ONLY; excluded on Android).
//!
//! Responsibilities:
//! - Generate CSPRNG first-run secrets (`API_MASTER_KEY`, `API_KEY_PEPPER`,
//!   `OPENWA_WEBHOOK_SECRET`) into `<AppData>/openwa/secrets.env` (`0600` on Unix).
//! - Locate the bundled Node 22 runtime, built OpenWA backend + dashboard,
//!   standalone Python runtime, `openwa_client.py`, and MIT `LICENSE`.
//! - Detect port-already-in-use conflicts cleanly and support free-port fallback.
//! - Spawn OpenWA with `cwd=<AppData>/openwa` and explicit SQLite/local/Baileys
//!   env vars (no Docker, Redis, Postgres, MinIO, or system Node required).
//! - Poll `/api/health/ready`, monitor unexpected crashes, capture tail logs,
//!   and shut down cleanly via `SIGTERM` -> grace wait -> `SIGKILL`.
//! - Host a loopback-only HMAC-verified webhook listener deduplicating on
//!   verified JSON `delivery.idempotencyKey`.

#![cfg(not(target_os = "android"))]

use crate::openwa::{
    parse_openwa_webhook, verify_openwa_signature, OpenWaClient, OpenWaRuntimeConfig,
    OpenWaWebhookEvent, WebhookDeduplicator, OPENWA_SIGNATURE_HEADER,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_OPENWA_PORT: u16 = 2785;
pub const DEFAULT_SESSION_ID: &str = "cwc-main";
const MAX_LOG_TAIL_LINES: usize = 60;
const MAX_WEBHOOK_EVENTS: usize = 100;
const STARTUP_TIMEOUT: Duration = Duration::from_secs(90);

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(windows)]
#[link(name = "bcrypt")]
extern "system" {
    fn BCryptGenRandom(
        h_algorithm: *mut std::ffi::c_void,
        pb_buffer: *mut u8,
        cb_buffer: u32,
        dw_flags: u32,
    ) -> i32;
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenWaBundlePaths {
    pub root: PathBuf,
    pub node_bin: PathBuf,
    pub openwa_entry: PathBuf,
    pub dashboard_index: PathBuf,
    pub python_bin: Option<PathBuf>,
    pub python_client: Option<PathBuf>,
    pub license_file: Option<PathBuf>,
}

impl OpenWaBundlePaths {
    pub fn is_complete(&self) -> bool {
        self.node_bin.is_file() && self.openwa_entry.is_file() && self.dashboard_index.is_file()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SupervisorPhase {
    Stopped,
    MissingBundle { detail: String },
    Starting { port: u16, elapsed_secs: u64 },
    Ready {
        port: u16,
        webhook_port: Option<u16>,
        pid: u32,
        started_at_unix: u64,
    },
    PortInUse {
        requested_port: u16,
        suggested_port: u16,
        detail: String,
    },
    Crashed {
        port: u16,
        exit_code: Option<i32>,
        detail: String,
    },
    Error { detail: String },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SupervisorSnapshot {
    pub phase: SupervisorPhase,
    pub data_dir: PathBuf,
    pub bundle_found: bool,
    pub active_port: u16,
    pub webhook_port: Option<u16>,
    pub session_id: String,
    pub dashboard_url: Option<String>,
    pub logs_tail: Vec<String>,
    pub recent_webhooks: Vec<OpenWaWebhookEvent>,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn set_owner_only_perms(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

fn set_owner_only_dir_perms(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// Cryptographically secure random bytes from the OS CSPRNG (zero extra crate deps).
pub fn csprng_hex(num_bytes: usize) -> Result<String, String> {
    let mut buf = vec![0u8; num_bytes];
    #[cfg(unix)]
    {
        let mut f = File::open("/dev/urandom").map_err(|e| format!("CSPRNG_OPEN_FAILED: {e}"))?;
        f.read_exact(&mut buf)
            .map_err(|e| format!("CSPRNG_READ_FAILED: {e}"))?;
    }
    #[cfg(windows)]
    {
        const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 0x0000_0002;
        let status = unsafe {
            BCryptGenRandom(
                std::ptr::null_mut(),
                buf.as_mut_ptr(),
                buf.len() as u32,
                BCRYPT_USE_SYSTEM_PREFERRED_RNG,
            )
        };
        if status != 0 {
            return Err(format!("CSPRNG_WINDOWS_FAILED: 0x{status:08X}"));
        }
    }
    Ok(bhojantra_core::security::hex_encode(&buf))
}

/// Resolves the per-user app data directory for OpenWA SQLite DB, sessions, and secrets.
pub fn resolve_data_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("BHOJANTRA_OPENWA_DATA_DIR") {
        let t = override_dir.trim();
        if !t.is_empty() {
            return PathBuf::from(t);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_owned());
        PathBuf::from(home).join("Library/Application Support/CampusWaliCoffee/openwa")
    }
    #[cfg(windows)]
    {
        let base = std::env::var("APPDATA")
            .or_else(|_| std::env::var("LOCALAPPDATA"))
            .unwrap_or_else(|_| ".".to_owned());
        PathBuf::from(base).join("CampusWaliCoffee").join("openwa")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let base = std::env::var("XDG_DATA_HOME").unwrap_or_else(|_| {
            let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_owned());
            format!("{home}/.local/share")
        });
        PathBuf::from(base).join("campus-wali-coffee").join("openwa")
    }
}

fn bundle_paths_from_root(root: PathBuf) -> OpenWaBundlePaths {
    #[cfg(windows)]
    let node_bin = root.join("node").join("node.exe");
    #[cfg(not(windows))]
    let node_bin = root.join("node").join("bin").join("node");

    #[cfg(windows)]
    let py_candidate = root.join("python").join("python.exe");
    #[cfg(not(windows))]
    let py_candidate = root.join("python").join("bin").join("python3");

    let py_client = root.join("python-client").join("openwa_client.py");
    let license = root.join("OPENWA_LICENSE_MIT.txt");
    OpenWaBundlePaths {
        openwa_entry: root.join("openwa").join("dist").join("main.js"),
        dashboard_index: root
            .join("openwa")
            .join("dashboard")
            .join("dist")
            .join("index.html"),
        node_bin,
        python_bin: py_candidate.is_file().then_some(py_candidate),
        python_client: py_client.is_file().then_some(py_client),
        license_file: license.is_file().then_some(license),
        root,
    }
}

/// Locates the bundled OpenWA + Node 22 + Python 3.12 directory.
pub fn locate_bundle() -> Option<OpenWaBundlePaths> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(env_dir) = std::env::var("BHOJANTRA_OPENWA_BUNDLE_DIR") {
        if !env_dir.trim().is_empty() {
            candidates.push(PathBuf::from(env_dir.trim()));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // macOS: Foo.app/Contents/MacOS/../Resources/openwa-bundle
            candidates.push(dir.join("../Resources/openwa-bundle"));
            // Windows / portable flat layout
            candidates.push(dir.join("openwa-bundle"));
        }
    }
    #[cfg(target_os = "macos")]
    let plat_dir = "macos-arm64";
    #[cfg(windows)]
    let plat_dir = "windows-x64";
    #[cfg(all(unix, not(target_os = "macos")))]
    let plat_dir = "linux-x64";

    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("build/openwa-bundle").join(plat_dir));
        candidates.push(cwd.join("native/build/openwa-bundle").join(plat_dir));
    }
    let manifest_guess = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../build/openwa-bundle")
        .join(plat_dir);
    candidates.push(manifest_guess);

    candidates
        .into_iter()
        .map(bundle_paths_from_root)
        .find(OpenWaBundlePaths::is_complete)
}

/// Ensures app-data subdirectories exist and generates first-run CSPRNG secrets once.
/// Never overwrites an existing `secrets.env` (preserving `API_KEY_PEPPER`).
pub fn ensure_secrets(data_dir: &Path, default_port: u16) -> Result<OpenWaRuntimeConfig, String> {
    for sub in ["data", "data/sessions", "data/baileys", "data/media", "data/plugins", "logs"] {
        let p = data_dir.join(sub);
        fs::create_dir_all(&p)
            .map_err(|e| format!("OPENWA_DIR_CREATE_FAILED ({}): {e}", p.display()))?;
    }
    set_owner_only_dir_perms(data_dir);

    let secrets_path = data_dir.join("secrets.env");
    if !secrets_path.is_file() {
        let api_key = csprng_hex(32)?;
        let api_pepper = csprng_hex(32)?;
        let wh_secret = csprng_hex(32)?;
        let contents = format!(
            "# Auto-generated by Campus wali coffee / BHOJANTRA on first run.\n\
             # Keep this file private. Changing API_KEY_PEPPER invalidates stored keys.\n\
             API_MASTER_KEY={api_key}\n\
             API_KEY_PEPPER={api_pepper}\n\
             OPENWA_WEBHOOK_SECRET={wh_secret}\n\
             OPENWA_PORT={default_port}\n\
             OPENWA_SESSION_ID={DEFAULT_SESSION_ID}\n"
        );
        let tmp = data_dir.join("secrets.env.tmp");
        let mut f = File::create(&tmp).map_err(|e| format!("OPENWA_SECRETS_WRITE_FAILED: {e}"))?;
        f.write_all(contents.as_bytes())
            .map_err(|e| format!("OPENWA_SECRETS_WRITE_FAILED: {e}"))?;
        let _ = f.sync_all();
        drop(f);
        set_owner_only_perms(&tmp);
        fs::rename(&tmp, &secrets_path)
            .map_err(|e| format!("OPENWA_SECRETS_RENAME_FAILED: {e}"))?;
        set_owner_only_perms(&secrets_path);
    } else {
        set_owner_only_perms(&secrets_path);
    }
    OpenWaRuntimeConfig::load_from_data_dir(data_dir)
}

pub fn is_loopback_port_free(port: u16) -> bool {
    TcpListener::bind(("127.0.0.1", port)).is_ok()
}

pub fn find_free_loopback_port(preferred: u16) -> u16 {
    for offset in 1..=40u16 {
        let candidate = preferred.saturating_add(offset);
        if candidate > 1024 && is_loopback_port_free(candidate) {
            return candidate;
        }
    }
    TcpListener::bind(("127.0.0.1", 0))
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(preferred.saturating_add(1))
}

fn write_runtime_json(
    data_dir: &Path,
    active_port: u16,
    webhook_port: Option<u16>,
    pid: u32,
    started_at_unix: u64,
) {
    let path = data_dir.join("runtime.json");
    let body = json!({
        "active_port": active_port,
        "webhook_port": webhook_port,
        "pid": pid,
        "started_at_unix": started_at_unix,
    })
    .to_string();
    if fs::write(&path, body).is_ok() {
        set_owner_only_perms(&path);
    }
}

fn clear_runtime_json(data_dir: &Path) {
    let _ = fs::remove_file(data_dir.join("runtime.json"));
}

fn push_tail(logs: &Arc<Mutex<VecDeque<String>>>, log_file: Option<&mut File>, line: String) {
    if let Some(f) = log_file {
        let _ = writeln!(f, "{line}");
    }
    let mut g = logs.lock().unwrap_or_else(|e| e.into_inner());
    if g.len() >= MAX_LOG_TAIL_LINES {
        g.pop_front();
    }
    g.push_back(line);
}

fn read_http_request(stream: &mut TcpStream) -> Option<(String, String, Vec<(String, String)>, Vec<u8>)> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_len: usize = 0;

    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if header_end.is_none() {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let head_str = String::from_utf8_lossy(&buf[..pos]);
                        for l in head_str.lines().skip(1) {
                            if let Some((k, v)) = l.split_once(':') {
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse::<usize>().unwrap_or(0).min(2 * 1024 * 1024);
                                }
                            }
                        }
                    }
                }
                if let Some(end) = header_end {
                    if buf.len() >= end + content_len {
                        break;
                    }
                }
                if buf.len() > 2 * 1024 * 1024 + 65_536 {
                    return None;
                }
            }
            Err(_) => break,
        }
    }

    let end = header_end?;
    let head_str = String::from_utf8_lossy(&buf[..end - 4]);
    let mut lines = head_str.lines();
    let req_line = lines.next()?;
    let mut parts = req_line.split_whitespace();
    let method = parts.next()?.to_owned();
    let path = parts.next()?.split('?').next().unwrap_or("/").to_owned();
    let mut headers = Vec::new();
    for l in lines {
        if let Some((k, v)) = l.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
        }
    }
    let body_end = (end + content_len).min(buf.len());
    let body = buf[end..body_end].to_vec();
    Some((method, path, headers, body))
}

pub type WebhookEventHook = Arc<dyn Fn(&OpenWaWebhookEvent) + Send + Sync>;

fn start_webhook_listener(
    secret: String,
    stop_flag: Arc<AtomicBool>,
    events_store: Arc<Mutex<VecDeque<OpenWaWebhookEvent>>>,
    hook: Option<WebhookEventHook>,
) -> Option<(u16, JoinHandle<()>)> {
    if secret.len() < 16 {
        return None;
    }
    let listener = TcpListener::bind(("127.0.0.1", 2790))
        .or_else(|_| TcpListener::bind(("127.0.0.1", 0)))
        .ok()?;
    let port = listener.local_addr().ok()?.port();
    let _ = listener.set_nonblocking(true);

    let handle = thread::spawn(move || {
        let mut dedup = WebhookDeduplicator::new(2_048);
        while !stop_flag.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let Some((method, path, headers, raw_body)) = read_http_request(&mut stream) else {
                        continue;
                    };
                    if method != "POST" || path != "/webhook" {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        continue;
                    }
                    let sig = headers
                        .iter()
                        .find(|(k, _)| k == OPENWA_SIGNATURE_HEADER)
                        .map(|(_, v)| v.as_str())
                        .unwrap_or("");
                    if !verify_openwa_signature(&secret, &raw_body, sig) {
                        let body = r#"{"error":"invalid signature"}"#;
                        let resp = format!(
                            "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        continue;
                    }
                    match parse_openwa_webhook(&raw_body) {
                        Ok(ev) => {
                            let accepted = ev
                                .idempotency_key
                                .as_deref()
                                .map(|k| dedup.check_and_insert(k))
                                .unwrap_or(true);
                            if accepted {
                                if let Some(ref cb) = hook {
                                    cb(&ev);
                                }
                                let mut g = events_store.lock().unwrap_or_else(|e| e.into_inner());
                                if g.len() >= MAX_WEBHOOK_EVENTS {
                                    g.pop_front();
                                }
                                g.push_back(ev);
                            }
                            let body = format!(r#"{{"ok":true,"duplicate":{}}}"#, !accepted);
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes());
                        }
                        Err(code) => {
                            let body = format!(r#"{{"error":"{code}"}}"#);
                            let resp = format!(
                                "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = stream.write_all(resp.as_bytes());
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(80));
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(150));
                }
            }
        }
    });

    Some((port, handle))
}

struct ActiveRun {
    child: Arc<Mutex<Option<Child>>>,
    stop_flag: Arc<AtomicBool>,
    webhook_handle: Option<JoinHandle<()>>,
    monitor_handle: Option<JoinHandle<()>>,
}

/// Manages the bundled OpenWA background process inside the main Rust app.
pub struct OpenWaSupervisor {
    data_dir: PathBuf,
    bundle: Option<OpenWaBundlePaths>,
    phase: Arc<Mutex<SupervisorPhase>>,
    logs_tail: Arc<Mutex<VecDeque<String>>>,
    recent_webhooks: Arc<Mutex<VecDeque<OpenWaWebhookEvent>>>,
    active_port: u16,
    webhook_port: Option<u16>,
    session_id: String,
    webhook_hook: Option<WebhookEventHook>,
    active: Option<ActiveRun>,
}

impl OpenWaSupervisor {
    pub fn new() -> Self {
        let data_dir = resolve_data_dir();
        let bundle = locate_bundle();
        let phase = if bundle.is_some() {
            SupervisorPhase::Stopped
        } else {
            SupervisorPhase::MissingBundle {
                detail: "Bundled OpenWA runtime was not found inside the app package.".to_owned(),
            }
        };
        Self {
            data_dir,
            bundle,
            phase: Arc::new(Mutex::new(phase)),
            logs_tail: Arc::new(Mutex::new(VecDeque::new())),
            recent_webhooks: Arc::new(Mutex::new(VecDeque::new())),
            active_port: DEFAULT_OPENWA_PORT,
            webhook_port: None,
            session_id: DEFAULT_SESSION_ID.to_owned(),
            webhook_hook: None,
            active: None,
        }
    }

    pub fn set_webhook_hook(&mut self, hook: WebhookEventHook) {
        self.webhook_hook = Some(hook);
    }

    pub fn with_paths(data_dir: PathBuf, bundle: Option<OpenWaBundlePaths>) -> Self {
        let phase = if bundle.is_some() {
            SupervisorPhase::Stopped
        } else {
            SupervisorPhase::MissingBundle {
                detail: "Bundled OpenWA runtime not found.".to_owned(),
            }
        };
        Self {
            data_dir,
            bundle,
            phase: Arc::new(Mutex::new(phase)),
            logs_tail: Arc::new(Mutex::new(VecDeque::new())),
            recent_webhooks: Arc::new(Mutex::new(VecDeque::new())),
            active_port: DEFAULT_OPENWA_PORT,
            webhook_port: None,
            session_id: DEFAULT_SESSION_ID.to_owned(),
            webhook_hook: None,
            active: None,
        }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn active_port(&self) -> u16 {
        self.active_port
    }

    pub fn snapshot(&self) -> SupervisorSnapshot {
        let phase = self.phase.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let dashboard_url = match &phase {
            SupervisorPhase::Ready { port, .. } => Some(format!("http://127.0.0.1:{port}/")),
            _ => None,
        };
        let logs_tail = self
            .logs_tail
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        let recent_webhooks = self
            .recent_webhooks
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect();
        SupervisorSnapshot {
            phase,
            data_dir: self.data_dir.clone(),
            bundle_found: self.bundle.is_some(),
            active_port: self.active_port,
            webhook_port: self.webhook_port,
            session_id: self.session_id.clone(),
            dashboard_url,
            logs_tail,
            recent_webhooks,
        }
    }

    pub fn client(&self) -> Result<OpenWaClient, String> {
        let rt = OpenWaRuntimeConfig::load_from_data_dir(&self.data_dir)?;
        let mut adjusted = rt;
        adjusted.port = self.active_port;
        adjusted.base_url = format!("http://127.0.0.1:{}", self.active_port);
        OpenWaClient::from_runtime_config(&adjusted)
    }

    /// Exchanges `API_MASTER_KEY` for OpenWA's `HttpOnly` `openwa_session` cookie token.
    pub fn exchange_dashboard_cookie(&self) -> Result<String, String> {
        let c = self.client()?;
        c.exchange_browser_session()
    }

    pub fn start(&mut self, auto_pick_free_port: bool) {
        self.stop();
        let Some(bundle) = self.bundle.clone() else {
            *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = SupervisorPhase::MissingBundle {
                detail: "Bundled OpenWA runtime was not found inside this app.".to_owned(),
            };
            return;
        };

        let cfg = match ensure_secrets(&self.data_dir, DEFAULT_OPENWA_PORT) {
            Ok(c) => c,
            Err(e) => {
                *self.phase.lock().unwrap_or_else(|e| e.into_inner()) =
                    SupervisorPhase::Error { detail: e };
                return;
            }
        };
        self.session_id = cfg.session_id.clone();

        let requested_port = if cfg.port > 0 { cfg.port } else { DEFAULT_OPENWA_PORT };
        let chosen_port = if is_loopback_port_free(requested_port) {
            requested_port
        } else if auto_pick_free_port {
            find_free_loopback_port(requested_port)
        } else {
            let suggested = find_free_loopback_port(requested_port);
            self.active_port = requested_port;
            *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = SupervisorPhase::PortInUse {
                requested_port,
                suggested_port: suggested,
                detail: format!(
                    "Port {requested_port} is already used by another app. Retry after closing it, or switch to free port {suggested}."
                ),
            };
            return;
        };
        self.active_port = chosen_port;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let wh_res = start_webhook_listener(
            cfg.webhook_secret.clone(),
            stop_flag.clone(),
            self.recent_webhooks.clone(),
            self.webhook_hook.clone(),
        );
        let (webhook_port, webhook_handle) = match wh_res {
            Some((p, h)) => (Some(p), Some(h)),
            None => (None, None),
        };
        self.webhook_port = webhook_port;

        let data_sub = self.data_dir.join("data");
        let log_path = self.data_dir.join("logs").join("openwa.log");
        let mut cmd = Command::new(&bundle.node_bin);
        #[cfg(windows)]
        let path_env: std::ffi::OsString = {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
            let node_dir = bundle.node_bin.parent().unwrap_or(Path::new("."));
            let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
            format!("{};{sys_root}\\System32;{sys_root}", node_dir.display()).into()
        };
        #[cfg(not(windows))]
        let path_env: std::ffi::OsString = bundle
            .node_bin
            .parent()
            .unwrap_or(Path::new("/usr/bin"))
            .as_os_str()
            .to_owned();
        cmd.arg(&bundle.openwa_entry)
            .current_dir(&self.data_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            // Keep bundled Node first; on Windows retain System32 for native DLL/TLS helpers.
            .env("PATH", path_env)
            .env("NODE_ENV", "production")
            .env("BIND_HOST", "127.0.0.1")
            .env("PORT", chosen_port.to_string())
            .env("SERVE_DASHBOARD", "true")
            .env("CSP_UPGRADE_INSECURE_REQUESTS", "false")
            .env("ENGINE_TYPE", "baileys")
            .env("DATABASE_TYPE", "sqlite")
            .env("MAIN_DATABASE_TYPE", "sqlite")
            .env("MAIN_DATABASE_NAME", data_sub.join("main.sqlite"))
            .env("DATABASE_NAME", data_sub.join("openwa.sqlite"))
            .env("SESSION_DATA_PATH", data_sub.join("sessions"))
            .env("BAILEYS_AUTH_DIR", data_sub.join("baileys"))
            .env("STORAGE_TYPE", "local")
            .env("STORAGE_LOCAL_PATH", data_sub.join("media"))
            .env("PLUGINS_DIR", data_sub.join("plugins"))
            .env("PLUGIN_STATE_DIR", &data_sub)
            .env("BOOTSTRAP_KEY_FILE", data_sub.join(".api-key"))
            .env("REDIS_ENABLED", "false")
            .env("QUEUE_ENABLED", "false")
            .env("CACHE_ENABLED", "false")
            .env("POSTGRES_BUILTIN", "false")
            .env("REDIS_BUILTIN", "false")
            .env("MINIO_BUILTIN", "false")
            .env("AUTO_START_SESSIONS", "true")
            .env("ENABLE_SWAGGER", "false")
            .env("UPDATE_CHECK_ENABLED", "false")
            .env("MEDIA_DOWNLOAD_ENABLED", "false")
            .env("MESSAGE_RETENTION_DAYS", "30")
            .env("SEND_PACING_ENABLED", "true")
            .env("WEBHOOK_SSRF_PROTECT", "false")
            .env("WEBHOOK_SSRF_REDIRECTS", "false")
            .env("API_MASTER_KEY", &cfg.api_key);
        if let Some(pepper) = &cfg.api_key_pepper {
            cmd.env("API_KEY_PEPPER", pepper);
        }

        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                stop_flag.store(true, Ordering::Relaxed);
                if let Some(h) = webhook_handle {
                    let _ = h.join();
                }
                *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = SupervisorPhase::Error {
                    detail: format!("Failed to start bundled OpenWA Node process: {e}"),
                };
                return;
            }
        };
        let pid = child.id();
        let started_at_unix = unix_now();
        write_runtime_json(&self.data_dir, chosen_port, webhook_port, pid, started_at_unix);

        let logs_out = self.logs_tail.clone();
        let log_path_out = log_path.clone();
        if let Some(stdout) = child.stdout.take() {
            thread::spawn(move || {
                let mut f = OpenOptions::new().create(true).append(true).open(&log_path_out).ok();
                let mut reader = BufReader::new(stdout);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            while buf.ends_with(b"\n") || buf.ends_with(b"\r") {
                                buf.pop();
                            }
                            push_tail(&logs_out, f.as_mut(), String::from_utf8_lossy(&buf).into_owned());
                        }
                    }
                }
            });
        }
        let logs_err = self.logs_tail.clone();
        if let Some(stderr) = child.stderr.take() {
            thread::spawn(move || {
                let mut f = OpenOptions::new().create(true).append(true).open(&log_path).ok();
                let mut reader = BufReader::new(stderr);
                let mut buf = Vec::new();
                loop {
                    buf.clear();
                    match reader.read_until(b'\n', &mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            while buf.ends_with(b"\n") || buf.ends_with(b"\r") {
                                buf.pop();
                            }
                            push_tail(
                                &logs_err,
                                f.as_mut(),
                                format!("[err] {}", String::from_utf8_lossy(&buf)),
                            );
                        }
                    }
                }
            });
        }

        *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = SupervisorPhase::Starting {
            port: chosen_port,
            elapsed_secs: 0,
        };

        let child_arc = Arc::new(Mutex::new(Some(child)));
        let child_mon = child_arc.clone();
        let phase_mon = self.phase.clone();
        let stop_mon = stop_flag.clone();
        let data_dir_mon = self.data_dir.clone();
        let api_key_mon = cfg.api_key.clone();
        let wh_secret_mon = cfg.webhook_secret.clone();
        let session_mon = cfg.session_id.clone();

        let monitor_handle = thread::spawn(move || {
            let start = Instant::now();
            let health_client = OpenWaClient::new(
                &format!("http://127.0.0.1:{chosen_port}"),
                &session_mon,
                &api_key_mon,
            )
            .ok()
            .map(|c| c.with_timeout_ms(1_500));

            let mut ready = false;
            let mut webhook_registered = false;
            while !stop_mon.load(Ordering::Relaxed) {
                if let Some(status) = child_mon
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_mut()
                    .and_then(|c| c.try_wait().ok().flatten())
                {
                    clear_runtime_json(&data_dir_mon);
                    *phase_mon.lock().unwrap_or_else(|e| e.into_inner()) = SupervisorPhase::Crashed {
                        port: chosen_port,
                        exit_code: status.code(),
                        detail: if ready {
                            "WhatsApp engine stopped unexpectedly.".to_owned()
                        } else {
                            "WhatsApp engine exited during startup.".to_owned()
                        },
                    };
                    return;
                }

                if !ready {
                    let elapsed = start.elapsed();
                    *phase_mon.lock().unwrap_or_else(|e| e.into_inner()) = SupervisorPhase::Starting {
                        port: chosen_port,
                        elapsed_secs: elapsed.as_secs(),
                    };
                    if let Some(hc) = &health_client {
                        if hc.health_ready().is_ok() {
                            ready = true;
                            *phase_mon.lock().unwrap_or_else(|e| e.into_inner()) =
                                SupervisorPhase::Ready {
                                    port: chosen_port,
                                    webhook_port,
                                    pid,
                                    started_at_unix,
                                };
                        }
                    }
                    if !ready && elapsed > STARTUP_TIMEOUT {
                        *phase_mon.lock().unwrap_or_else(|e| e.into_inner()) = SupervisorPhase::Error {
                            detail: format!(
                                "OpenWA did not become ready on port {chosen_port} within {}s. Check logs or click Restart.",
                                STARTUP_TIMEOUT.as_secs()
                            ),
                        };
                        return;
                    }
                    thread::sleep(Duration::from_millis(500));
                } else {
                    if !webhook_registered && wh_secret_mon.len() >= 16 {
                        if let Some(whp) = webhook_port {
                            if let Ok(mut wc) = OpenWaClient::new(
                                &format!("http://127.0.0.1:{chosen_port}"),
                                &session_mon,
                                &api_key_mon,
                            ) {
                                wc = wc.with_timeout_ms(3_000);
                                if let Ok(Some(resolved)) = wc.resolve_session_id_by_name(&session_mon) {
                                    wc.cfg.session_id = resolved;
                                    let target_url = format!("http://127.0.0.1:{whp}/webhook");
                                    let mut found_current = false;
                                    if let Ok(list) = wc.list_webhooks() {
                                        let arr = list.as_array().or_else(|| list.get("data").and_then(|d| d.as_array()));
                                        if let Some(items) = arr {
                                            for item in items {
                                                let u = item.get("url").and_then(|v| v.as_str()).unwrap_or("");
                                                if u == target_url {
                                                    found_current = true;
                                                } else if u.starts_with("http://127.0.0.1:") && u.ends_with("/webhook") {
                                                    if let Some(id) = item.get("id").and_then(|v| v.as_str()) {
                                                        let _ = wc.delete_webhook(id);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    if found_current
                                        || wc
                                            .register_webhook(
                                                &target_url,
                                                &["message.received"],
                                                &wh_secret_mon,
                                                Some(3),
                                            )
                                            .is_ok()
                                    {
                                        webhook_registered = true;
                                    }
                                }
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(1_500));
                }
            }
        });

        self.active = Some(ActiveRun {
            child: child_arc,
            stop_flag,
            webhook_handle,
            monitor_handle: Some(monitor_handle),
        });
    }

    pub fn stop(&mut self) {
        if let Some(mut run) = self.active.take() {
            run.stop_flag.store(true, Ordering::Relaxed);
            if let Some(mut child) = run.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
                #[cfg(unix)]
                {
                    unsafe {
                        let _ = kill(child.id() as i32, 15);
                    }
                    let deadline = Instant::now() + Duration::from_secs(5);
                    loop {
                        match child.try_wait() {
                            Ok(Some(_)) => break,
                            Ok(None) if Instant::now() < deadline => {
                                thread::sleep(Duration::from_millis(100));
                            }
                            _ => {
                                let _ = child.kill();
                                let _ = child.wait();
                                break;
                            }
                        }
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            if let Some(h) = run.webhook_handle.take() {
                let _ = h.join();
            }
            if let Some(h) = run.monitor_handle.take() {
                let _ = h.join();
            }
        }
        clear_runtime_json(&self.data_dir);
        self.webhook_port = None;
        *self.phase.lock().unwrap_or_else(|e| e.into_inner()) = SupervisorPhase::Stopped;
    }
}

impl Default for OpenWaSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for OpenWaSupervisor {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secrets_first_run_idempotence_and_port_conflict_detection() {
        let tmp = std::env::temp_dir().join(format!("bhojantra-sup-test-{}", unix_now()));
        let _ = fs::remove_dir_all(&tmp);
        let c1 = ensure_secrets(&tmp, 2785).unwrap();
        assert_eq!(c1.api_key.len(), 64);
        assert_eq!(c1.webhook_secret.len(), 64);
        assert_eq!(c1.api_key_pepper.as_deref().unwrap().len(), 64);
        assert_eq!(c1.port, 2785);

        // Calling again never rotates existing secrets
        let c2 = ensure_secrets(&tmp, 2790).unwrap();
        assert_eq!(c1.api_key, c2.api_key);
        assert_eq!(c1.api_key_pepper, c2.api_key_pepper);
        assert_eq!(c2.port, 2785);

        // Port conflict detection
        let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
        let occ_port = occupied.local_addr().unwrap().port();
        assert!(!is_loopback_port_free(occ_port));
        let alt = find_free_loopback_port(occ_port);
        assert_ne!(alt, occ_port);
        assert!(is_loopback_port_free(alt));
        drop(occupied);

        // Missing bundle state
        let sup = OpenWaSupervisor::with_paths(tmp.clone(), None);
        assert!(matches!(sup.snapshot().phase, SupervisorPhase::MissingBundle { .. }));

        // Webhook listener verifies signature & deduplicates
        let stop = Arc::new(AtomicBool::new(false));
        let events = Arc::new(Mutex::new(VecDeque::new()));
        let secret = c1.webhook_secret.clone();
        let (wh_port, wh_handle) = start_webhook_listener(secret.clone(), stop.clone(), events.clone(), None).unwrap();
        let raw = br#"{"event":"message.received","sessionId":"cwc-main","idempotencyKey":"sup-evt-1","data":{"from":"919876543210@c.us","body":"HI"}}"#;
        let sig = format!(
            "sha256={}",
            bhojantra_core::security::hex_encode(&bhojantra_core::security::hmac_sha256(secret.as_bytes(), raw))
        );

        let send_wh = |sig_hdr: &str| -> u16 {
            let mut s = TcpStream::connect(("127.0.0.1", wh_port)).unwrap();
            let req = format!(
                "POST /webhook HTTP/1.1\r\nHost: 127.0.0.1:{wh_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nX-OpenWA-Signature: {sig_hdr}\r\nConnection: close\r\n\r\n",
                raw.len()
            );
            s.write_all(req.as_bytes()).unwrap();
            s.write_all(raw).unwrap();
            let mut resp = String::new();
            let _ = s.read_to_string(&mut resp);
            resp.lines()
                .next()
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|c| c.parse().ok())
                .unwrap_or(0)
        };
        assert_eq!(send_wh("sha256=deadbeef"), 401);
        assert_eq!(send_wh(&sig), 200);
        assert_eq!(send_wh(&sig), 200);
        assert_eq!(events.lock().unwrap().len(), 1);

        stop.store(true, Ordering::Relaxed);
        let _ = wh_handle.join();
        let _ = fs::remove_dir_all(&tmp);
    }
}
