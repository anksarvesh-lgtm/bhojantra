//! Desktop-only OpenWA (WhatsApp) pre-planned Python/Docker setup orchestrator.
//! Strictly excluded on Android (`Windows` & `macOS` only).
//!
//! Spawns `native/adapters/openwa/setup_openwa.py` (stdlib-only Python 3.9+)
//! with list arguments (zero shell-injection), streams live stdout/stderr on a
//! background thread, and requires explicit user confirmation before executing
//! any non-dry-run install or container start command.

#![cfg(not(target_os = "android"))]

use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SetupMode {
    Docker,
    #[default]
    Node,
}

impl SetupMode {
    pub fn as_arg(self) -> &'static str {
        match self {
            SetupMode::Docker => "docker",
            SetupMode::Node => "node",
        }
    }

    pub fn from_str_lossy(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "docker" | "container" => SetupMode::Docker,
            _ => SetupMode::Node,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ToolStatus {
    pub found: bool,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub version: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DockerStatus {
    pub found: bool,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub compose_found: bool,
    #[serde(default)]
    pub compose_version: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WslStatus {
    pub found: bool,
    pub ready: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EnvironmentProbe {
    pub os: String,
    pub arch: String,
    pub adapter_dir: String,
    pub openwa_repo_dir: String,
    pub openwa_repo_found: bool,
    pub openwa_dockerfile_found: bool,
    pub env_file_exists: bool,
    pub python: ToolStatus,
    pub docker: DockerStatus,
    pub brew: ToolStatus,
    pub winget: ToolStatus,
    pub wsl: WslStatus,
    pub node: ToolStatus,
    #[serde(default)]
    pub node_meets_openwa: bool,
    #[serde(default)]
    pub bundled_node_used: bool,
    #[serde(default)]
    pub bundled_python_used: bool,
    #[serde(default)]
    pub bundle_ready: bool,
    pub npm: ToolStatus,
    pub git: ToolStatus,
    pub openwa_healthy: bool,
    pub openwa_health_detail: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetupStep {
    pub id: String,
    pub title: String,
    pub command: Vec<String>,
    pub command_display: String,
    pub status: String,
    #[serde(default)]
    pub requires_elevation: bool,
    #[serde(default)]
    pub manual_only: bool,
    #[serde(default)]
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetupPlan {
    pub mode: String,
    pub os: String,
    pub steps: Vec<SetupStep>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SetupRunSnapshot {
    pub running: bool,
    pub dry_run: bool,
    pub mode: String,
    pub exit_code: Option<i32>,
    pub summary: String,
    pub logs: Vec<String>,
    pub adapter_dir: String,
}

#[derive(Debug)]
struct SharedRunner {
    snapshot: SetupRunSnapshot,
    child_pid: Option<u32>,
}

/// Thread-safe handle driving `setup_openwa.py` without blocking the UI or HTTP server.
#[derive(Debug, Clone)]
pub struct OpenWaSetupRunner {
    inner: Arc<Mutex<SharedRunner>>,
}

impl Default for OpenWaSetupRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl OpenWaSetupRunner {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SharedRunner {
                snapshot: SetupRunSnapshot::default(),
                child_pid: None,
            })),
        }
    }

    pub fn snapshot(&self) -> SetupRunSnapshot {
        self.inner
            .lock()
            .expect("openwa setup mutex")
            .snapshot
            .clone()
    }

    pub fn cancel(&self) -> bool {
        let pid_opt = self.inner.lock().expect("openwa setup mutex").child_pid;
        let Some(pid) = pid_opt else {
            return false;
        };
        #[cfg(not(target_os = "windows"))]
        let ok = Command::new("kill")
            .arg("-TERM")
            .arg(pid.to_string())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        #[cfg(target_os = "windows")]
        let ok = {
            use std::os::windows::process::CommandExt;
            Command::new("taskkill")
                .args(["/PID", &pid.to_string(), "/T", "/F"])
                .creation_flags(0x0800_0000)
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        };
        if ok {
            let mut g = self.inner.lock().expect("openwa setup mutex");
            g.snapshot.logs.push("[CANCELLED] Termination requested by user.".to_owned());
            g.snapshot.summary = "Cancelled by user".to_owned();
        }
        ok
    }

    /// Starts `setup_openwa.py run` asynchronously. Rejects non-dry-run unless `confirm == true`.
    pub fn start(&self, mode: SetupMode, dry_run: bool, confirm: bool) -> Result<(), String> {
        if !dry_run && !confirm {
            return Err("Explicit confirmation is required before installing packages or starting Docker.".to_owned());
        }
        let adapter_dir = find_openwa_adapter_dir()
            .ok_or_else(|| "Could not locate native/adapters/openwa/setup_openwa.py.".to_owned())?;
        let script = adapter_dir.join("setup_openwa.py");
        let python_bin = detect_python_binary()
            .ok_or_else(|| {
                if cfg!(target_os = "windows") {
                    "Python 3 is not installed yet. Run setup_openwa.bat or `winget install -e --id Python.Python.3.12` first.".to_owned()
                } else {
                    "Python 3 is not installed yet. Run `brew install python@3.12` or setup_openwa.sh first.".to_owned()
                }
            })?;

        {
            let mut g = self.inner.lock().expect("openwa setup mutex");
            if g.snapshot.running {
                return Err("An OpenWA setup run is already in progress.".to_owned());
            }
            g.snapshot = SetupRunSnapshot {
                running: true,
                dry_run,
                mode: mode.as_arg().to_owned(),
                exit_code: None,
                summary: if dry_run {
                    "Running dry-run preview...".to_owned()
                } else {
                    "Running OpenWA auto-setup...".to_owned()
                },
                logs: vec![format!(
                    "[START] {} {} run --mode {} {}",
                    python_bin,
                    script.display(),
                    mode.as_arg(),
                    if dry_run { "--dry-run" } else { "--yes" }
                )],
                adapter_dir: adapter_dir.display().to_string(),
            };
            g.child_pid = None;
        }

        let inner = self.inner.clone();
        thread::spawn(move || {
            let mut cmd = Command::new(&python_bin);
            if python_bin == "py" {
                cmd.arg("-3");
            }
            cmd.arg(&script)
                .arg("run")
                .arg("--mode")
                .arg(mode.as_arg())
                .arg(if dry_run { "--dry-run" } else { "--yes" })
                .env("PYTHONUTF8", "1")
                .env("PYTHONIOENCODING", "utf-8")
                .current_dir(&adapter_dir)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            configure_command_runtimes(&mut cmd);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }

            match cmd.spawn() {
                Ok(mut child) => {
                    {
                        let mut g = inner.lock().expect("openwa setup mutex");
                        g.child_pid = Some(child.id());
                    }
                    collect_stream(&mut child, &inner);
                    let status = child.wait();
                    let mut g = inner.lock().expect("openwa setup mutex");
                    g.child_pid = None;
                    g.snapshot.running = false;
                    match status {
                        Ok(s) => {
                            let code = s.code();
                            g.snapshot.exit_code = code;
                            g.snapshot.summary = match code {
                                Some(0) if dry_run => "Dry-run preview finished cleanly".to_owned(),
                                Some(0) => "OpenWA setup completed — ready on 127.0.0.1:2785".to_owned(),
                                Some(2) => "Manual step required — review log instructions".to_owned(),
                                Some(c) => format!("Setup exited with code {c}"),
                                None => "Setup terminated".to_owned(),
                            };
                        }
                        Err(e) => {
                            g.snapshot.summary = format!("Failed waiting for setup process: {e}");
                        }
                    }
                }
                Err(e) => {
                    let mut g = inner.lock().expect("openwa setup mutex");
                    g.snapshot.running = false;
                    g.snapshot.exit_code = Some(-1);
                    g.snapshot.summary = format!("Failed to launch Python setup: {e}");
                    g.snapshot.logs.push(format!("[ERR] {e}"));
                }
            }
        });

        Ok(())
    }
}

fn read_lossy_lines<R: std::io::Read>(pipe: R, mut on_line: impl FnMut(String)) {
    let mut reader = BufReader::new(pipe);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Ok(_) => {
                while buf.ends_with(b"\n") || buf.ends_with(b"\r") {
                    buf.pop();
                }
                on_line(String::from_utf8_lossy(&buf).into_owned());
            }
            Err(_) => break,
        }
    }
}

fn collect_stream(child: &mut Child, inner: &Arc<Mutex<SharedRunner>>) {
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let t_err = stderr.map(|err_pipe| {
        let inner_c = inner.clone();
        thread::spawn(move || {
            read_lossy_lines(err_pipe, |line| {
                let mut g = inner_c.lock().expect("openwa setup mutex");
                if g.snapshot.logs.len() < 400 {
                    g.snapshot.logs.push(format!("[stderr] {line}"));
                }
            });
        })
    });

    if let Some(out_pipe) = stdout {
        read_lossy_lines(out_pipe, |line| {
            let mut g = inner.lock().expect("openwa setup mutex");
            if g.snapshot.logs.len() < 400 {
                g.snapshot.logs.push(line);
            }
        });
    }
    if let Some(h) = t_err {
        let _ = h.join();
    }
}

/// Locates `native/adapters/openwa/` relative to env override, cwd, or executable path.
pub fn find_openwa_adapter_dir() -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(env_dir) = std::env::var("BHOJANTRA_OPENWA_ADAPTER_DIR") {
        if !env_dir.trim().is_empty() {
            candidates.push(PathBuf::from(env_dir.trim()));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("adapters/openwa"));
        candidates.push(cwd.join("native/adapters/openwa"));
        candidates.push(cwd.join("../adapters/openwa"));
        candidates.push(cwd.join("../../adapters/openwa"));
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir_opt: Option<&Path> = exe.parent();
        for _ in 0..8 {
            if let Some(d) = dir_opt {
                candidates.push(d.join("adapters/openwa"));
                candidates.push(d.join("native/adapters/openwa"));
                candidates.push(d.join("Contents/Resources/adapters/openwa"));
                dir_opt = d.parent();
            } else {
                break;
            }
        }
    }
    // Compile-time workspace fallback for dev runs from any directory
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    candidates.push(manifest_dir.join("../../adapters/openwa"));

    for c in candidates {
        if c.join("setup_openwa.py").is_file() {
            return c.canonicalize().ok().or(Some(c));
        }
    }
    None
}

/// Instant, zero-subprocess snapshot of bundled OpenWA, Node.js, Python, and adapter discovery.
#[derive(Debug, Clone, Default)]
pub struct BundledRuntimeStatus {
    pub bundle_found: bool,
    pub node_found: bool,
    pub python_found: bool,
    pub adapter_found: bool,
    pub node_dir: Option<PathBuf>,
    pub python_dir: Option<PathBuf>,
}

pub fn quick_runtime_status() -> BundledRuntimeStatus {
    let bundle = crate::supervisor::locate_bundle();
    let (bundle_found, node_dir, python_dir) = match bundle {
        Some(b) => {
            let nd = b.node_bin.is_file().then(|| b.node_bin.parent().map(Path::to_path_buf)).flatten();
            let pd = b.python_bin.as_ref().and_then(|p| p.parent().map(Path::to_path_buf));
            (b.is_complete(), nd, pd)
        }
        None => (false, None, None),
    };
    BundledRuntimeStatus {
        bundle_found,
        node_found: node_dir.is_some(),
        python_found: python_dir.is_some(),
        adapter_found: find_openwa_adapter_dir().is_some(),
        node_dir,
        python_dir,
    }
}

/// Prepends bundled OpenWA Node.js and Python directories to `PATH` (preserving OS paths)
/// and exports `BHOJANTRA_BUNDLED_*` hints so `setup_openwa.py` auto-detects them without
/// requiring any manual installation or PATH edit.
pub fn configure_command_runtimes(cmd: &mut Command) {
    let Some(bundle) = crate::supervisor::locate_bundle() else {
        return;
    };
    cmd.env("BHOJANTRA_OPENWA_BUNDLE_DIR", &bundle.root);
    let mut prepend: Vec<PathBuf> = Vec::new();
    if bundle.node_bin.is_file() {
        if let Some(nd) = bundle.node_bin.parent() {
            cmd.env("BHOJANTRA_BUNDLED_NODE_DIR", nd);
            prepend.push(nd.to_path_buf());
        }
    }
    if let Some(ref py_bin) = bundle.python_bin {
        if let Some(pd) = py_bin.parent() {
            cmd.env("BHOJANTRA_BUNDLED_PYTHON_DIR", pd);
            prepend.push(pd.to_path_buf());
        }
    }
    if !prepend.is_empty() {
        let mut all_paths = prepend;
        if let Some(existing) = std::env::var_os("PATH") {
            all_paths.extend(std::env::split_paths(&existing));
        }
        #[cfg(windows)]
        {
            let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
            all_paths.push(PathBuf::from(&sys_root).join("System32"));
            all_paths.push(PathBuf::from(sys_root));
        }
        if let Ok(joined) = std::env::join_paths(all_paths) {
            cmd.env("PATH", joined);
        }
    }
}

/// Detects the bundled Python 3 runtime first, then system `PATH` (`python3`, `python`, `py -3`),
/// then standard macOS/Windows installation locations.
pub fn detect_python_binary() -> Option<String> {
    if let Some(bundle) = crate::supervisor::locate_bundle() {
        if let Some(py_bin) = bundle.python_bin {
            if py_bin.is_file() {
                return Some(py_bin.to_string_lossy().into_owned());
            }
        }
    }
    let mut candidates: Vec<String> = if cfg!(target_os = "windows") {
        vec!["python".to_owned(), "py".to_owned()]
    } else {
        vec!["python3".to_owned(), "python".to_owned()]
    };
    #[cfg(not(target_os = "windows"))]
    {
        for abs in ["/opt/homebrew/bin/python3", "/usr/local/bin/python3", "/usr/bin/python3"] {
            if Path::new(abs).is_file() {
                candidates.push(abs.to_owned());
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(la) = std::env::var("LOCALAPPDATA") {
            for rel in [
                r"Programs\Python\Python312\python.exe",
                r"Programs\Python\Python313\python.exe",
                r"Programs\Python\Python311\python.exe",
            ] {
                let p = PathBuf::from(&la).join(rel);
                if p.is_file() {
                    candidates.push(p.to_string_lossy().into_owned());
                }
            }
        }
        for abs in [r"C:\Python312\python.exe", r"C:\Python313\python.exe"] {
            if Path::new(abs).is_file() {
                candidates.push(abs.to_owned());
            }
        }
    }
    for bin in candidates {
        let mut cmd = Command::new(&bin);
        if bin == "py" {
            cmd.arg("-3");
        }
        cmd.arg("--version");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).to_string()
                    + &String::from_utf8_lossy(&out.stderr);
                if s.contains("Python 3.") {
                    return Some(bin);
                }
            }
        }
    }
    None
}

/// Runs `setup_openwa.py probe` and parses the JSON environment report.
pub fn probe_whatsapp_environment() -> Result<EnvironmentProbe, String> {
    let adapter_dir = find_openwa_adapter_dir()
        .ok_or_else(|| "OpenWA adapter directory (setup_openwa.py) not found.".to_owned())?;
    let script = adapter_dir.join("setup_openwa.py");
    let py = detect_python_binary()
        .ok_or_else(|| "Python 3 not found. Install Python 3.12 (macOS: brew install python@3.12, Windows: winget install Python.Python.3.12).".to_owned())?;
    let mut cmd = Command::new(&py);
    if py == "py" {
        cmd.arg("-3");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = {
        let cmd_ref = cmd
            .arg(&script)
            .arg("probe")
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .current_dir(&adapter_dir);
        configure_command_runtimes(cmd_ref);
        cmd_ref
            .output()
            .map_err(|e| format!("Failed to invoke Python probe: {e}"))?
    };
    if !out.status.success() {
        return Err(format!(
            "Python probe exited {:?}: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("Invalid JSON from setup_openwa.py probe: {e}"))
}

/// Runs `setup_openwa.py plan --mode <docker|node>` and parses the ordered steps.
pub fn build_whatsapp_setup_plan(mode: SetupMode) -> Result<SetupPlan, String> {
    let adapter_dir = find_openwa_adapter_dir()
        .ok_or_else(|| "OpenWA adapter directory (setup_openwa.py) not found.".to_owned())?;
    let script = adapter_dir.join("setup_openwa.py");
    let py = detect_python_binary()
        .ok_or_else(|| "Python 3 not found; cannot build Python setup plan.".to_owned())?;
    let mut cmd = Command::new(&py);
    if py == "py" {
        cmd.arg("-3");
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = {
        let cmd_ref = cmd
            .arg(&script)
            .arg("plan")
            .arg("--mode")
            .arg(mode.as_arg())
            .env("PYTHONUTF8", "1")
            .env("PYTHONIOENCODING", "utf-8")
            .current_dir(&adapter_dir);
        configure_command_runtimes(cmd_ref);
        cmd_ref
            .output()
            .map_err(|e| format!("Failed to invoke Python planner: {e}"))?
    };
    if !out.status.success() {
        return Err(format!(
            "Python planner exited {:?}: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("Invalid JSON from setup_openwa.py plan: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_adapter_and_runs_probe_plan_and_dry_run() {
        let dir = find_openwa_adapter_dir().expect("adapter dir present in workspace");
        assert!(dir.join("setup_openwa.py").is_file());
        assert!(dir.join("LICENSE").is_file());

        let probe = probe_whatsapp_environment().expect("probe succeeds");
        assert!(!probe.os.is_empty());

        let node_plan = build_whatsapp_setup_plan(SetupMode::Node).expect("node plan succeeds");
        assert_eq!(node_plan.mode, "node");
        assert!(!node_plan.steps.is_empty());
        assert_eq!(SetupMode::default(), SetupMode::Node);
        assert_eq!(SetupMode::from_str_lossy(""), SetupMode::Node);

        let plan = build_whatsapp_setup_plan(SetupMode::Docker).expect("docker plan succeeds");
        assert_eq!(plan.mode, "docker");
        assert!(!plan.steps.is_empty());

        let runner = OpenWaSetupRunner::new();
        assert!(runner.start(SetupMode::Node, false, false).is_err());
        runner.start(SetupMode::Node, true, false).expect("dry-run starts");
        for _ in 0..400 {
            let snap = runner.snapshot();
            if !snap.running {
                assert_eq!(snap.exit_code, Some(0), "logs: {:?}", snap.logs);
                assert!(!snap.logs.is_empty());
                return;
            }
            thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("dry-run setup did not finish within 20s");
    }
}
