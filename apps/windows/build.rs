//! Zero-dependency Windows resource compiler hook embedding `app.rc`,
//! `app.manifest`, and the round `bhojantra.ico` into `bhojantra-windows.exe`.

use std::path::PathBuf;

fn find_rc_exe() -> PathBuf {
    // Check default PATH first.
    if std::process::Command::new("rc.exe")
        .arg("/?")
        .output()
        .is_ok()
    {
        return PathBuf::from("rc.exe");
    }
    // Search standard Windows 10/11 SDK locations (e.g., GitHub Actions windows-latest).
    let kits_root = PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10\bin");
    if let Ok(rd) = std::fs::read_dir(&kits_root) {
        let mut versions: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path().join("x64").join("rc.exe"))
            .filter(|p| p.is_file())
            .collect();
        versions.sort();
        if let Some(latest) = versions.pop() {
            return latest;
        }
    }
    PathBuf::from("rc.exe")
}

fn main() {
    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=bhojantra.ico");

    let out_dir = std::env::var("OUT_DIR").expect("OUT_DIR set by cargo");
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let res_path = format!("{out_dir}/bhojantra_app.res");

    let ok = if target_env == "msvc" {
        let rc_bin = find_rc_exe();
        std::process::Command::new(rc_bin)
            .args(["/nologo", &format!("/fo{res_path}"), "app.rc"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    } else {
        std::process::Command::new("windres")
            .args(["app.rc", "-O", "coff", "-o", &res_path])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    };

    if ok {
        println!("cargo:rustc-link-arg-bins={res_path}");
    } else {
        println!("cargo:warning=Windows resource compiler (rc.exe/windres) not found; bhojantra.ico will be set at runtime via ViewportBuilder::with_icon.");
    }
}
