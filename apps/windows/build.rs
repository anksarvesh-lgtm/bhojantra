//! Zero-dependency Windows resource compiler hook embedding `app.rc`,
//! `app.manifest`, and the round `bhojantra.ico` into `bhojantra-windows.exe`.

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
        std::process::Command::new("rc.exe")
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
