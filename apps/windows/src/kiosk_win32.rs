//! Pure-Rust Windows Win32 Kiosk Lockdown binding implementing the exact
//! 14-policy `SafeExamBrowser.Lockdown` registry contract (zero C# or external crates).
//!
//! Binds:
//! - `advapi32`: backs up, writes, deletes, and restores all 14 SEB HKCU/HKLM registry policies
//! - `user32`: `GetSystemMetrics(SM_CMONITORS)` display count + `WM_SETTINGCHANGE` broadcast
//!   + `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` on active foreground window
//! - `kernel32`: `CreateToolhelp32Snapshot` read-only forbidden-process audit
//! - Atomic backup JSON in `%APPDATA%\CampusWaliCoffee\kiosk_backup.json` for `AutoRestore`.

#[cfg(windows)]
mod win32 {
    use bhojantra_core::kiosk_lockdown::{
        KioskBackupItem, KioskBackupSnapshot, KioskPlatformStatus, KioskPolicyConfig,
        KioskRegHive, KioskRegValue,
    };
    use bhojantra_ui::kiosk_bridge::KioskPlatformHooks;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::path::PathBuf;
    use std::ptr;

    type HKEY = *mut core::ffi::c_void;
    type HWND = *mut core::ffi::c_void;
    type HANDLE = *mut core::ffi::c_void;

    const HKEY_CURRENT_USER: HKEY = 0x8000_0001usize as HKEY;
    const HKEY_LOCAL_MACHINE: HKEY = 0x8000_0002usize as HKEY;
    const KEY_READ: u32 = 0x20019;
    const KEY_WRITE: u32 = 0x20006;
    const REG_SZ: u32 = 1;
    const REG_DWORD: u32 = 4;
    const ERROR_SUCCESS: i32 = 0;
    const SM_CMONITORS: i32 = 80;
    const HWND_BROADCAST: HWND = 0xffffusize as HWND;
    const WM_SETTINGCHANGE: u32 = 0x001A;
    const WDA_NONE: u32 = 0x0;
    const WDA_EXCLUDEFROMCAPTURE: u32 = 0x11;
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;

    #[repr(C)]
    struct PROCESSENTRY32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegCreateKeyExW(
            hkey: HKEY,
            subkey: *const u16,
            reserved: u32,
            class: *mut u16,
            options: u32,
            sam_desired: u32,
            sec_attr: *const core::ffi::c_void,
            result: *mut HKEY,
            disposition: *mut u32,
        ) -> i32;
        fn RegOpenKeyExW(hkey: HKEY, subkey: *const u16, options: u32, sam: u32, out: *mut HKEY) -> i32;
        fn RegQueryValueExW(
            hkey: HKEY,
            name: *const u16,
            reserved: *mut u32,
            ty: *mut u32,
            data: *mut u8,
            len: *mut u32,
        ) -> i32;
        fn RegSetValueExW(
            hkey: HKEY,
            name: *const u16,
            reserved: u32,
            ty: u32,
            data: *const u8,
            len: u32,
        ) -> i32;
        fn RegDeleteValueW(hkey: HKEY, name: *const u16) -> i32;
        fn RegCloseKey(hkey: HKEY) -> i32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetSystemMetrics(index: i32) -> i32;
        fn GetForegroundWindow() -> HWND;
        fn SetWindowDisplayAffinity(hwnd: HWND, affinity: u32) -> i32;
        fn SendNotifyMessageW(hwnd: HWND, msg: u32, wparam: usize, lparam: isize) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> HANDLE;
        fn Process32FirstW(snap: HANDLE, entry: *mut PROCESSENTRY32W) -> i32;
        fn Process32NextW(snap: HANDLE, entry: *mut PROCESSENTRY32W) -> i32;
        fn CloseHandle(h: HANDLE) -> i32;
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn hive_ptr(h: KioskRegHive) -> HKEY {
        match h {
            KioskRegHive::CurrentUser => HKEY_CURRENT_USER,
            KioskRegHive::LocalMachine => HKEY_LOCAL_MACHINE,
        }
    }

    fn backup_path() -> PathBuf {
        let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
        PathBuf::from(base).join("CampusWaliCoffee").join("kiosk_backup.json")
    }

    fn read_reg_value(hive: KioskRegHive, subkey: &str, name: &str) -> Option<KioskRegValue> {
        unsafe {
            let mut key: HKEY = ptr::null_mut();
            let sk = wide(subkey);
            if RegOpenKeyExW(hive_ptr(hive), sk.as_ptr(), 0, KEY_READ, &mut key) != ERROR_SUCCESS {
                return None;
            }
            let vn = wide(name);
            let mut ty: u32 = 0;
            let mut buf = [0u8; 512];
            let mut len: u32 = buf.len() as u32;
            let rc = RegQueryValueExW(key, vn.as_ptr(), ptr::null_mut(), &mut ty, buf.as_mut_ptr(), &mut len);
            RegCloseKey(key);
            if rc != ERROR_SUCCESS {
                return None;
            }
            match ty {
                REG_DWORD if len >= 4 => Some(KioskRegValue::Dword(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]))),
                REG_SZ => {
                    let units: Vec<u16> = buf[..len as usize]
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .take_while(|&u| u != 0)
                        .collect();
                    Some(KioskRegValue::Sz(String::from_utf16_lossy(&units)))
                }
                _ => None,
            }
        }
    }

    fn write_reg_value(hive: KioskRegHive, subkey: &str, name: &str, val: &KioskRegValue) -> bool {
        unsafe {
            let mut key: HKEY = ptr::null_mut();
            let sk = wide(subkey);
            let mut disp = 0u32;
            if RegCreateKeyExW(hive_ptr(hive), sk.as_ptr(), 0, ptr::null_mut(), 0, KEY_WRITE, ptr::null(), &mut key, &mut disp) != ERROR_SUCCESS {
                return false;
            }
            let vn = wide(name);
            let rc = match val {
                KioskRegValue::Dword(d) => {
                    let bytes = d.to_le_bytes();
                    RegSetValueExW(key, vn.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4)
                }
                KioskRegValue::Sz(s) => {
                    let w = wide(s);
                    RegSetValueExW(key, vn.as_ptr(), 0, REG_SZ, w.as_ptr() as *const u8, (w.len() * 2) as u32)
                }
            };
            RegCloseKey(key);
            rc == ERROR_SUCCESS
        }
    }

    fn delete_reg_value(hive: KioskRegHive, subkey: &str, name: &str) -> bool {
        unsafe {
            let mut key: HKEY = ptr::null_mut();
            let sk = wide(subkey);
            if RegOpenKeyExW(hive_ptr(hive), sk.as_ptr(), 0, KEY_WRITE, &mut key) != ERROR_SUCCESS {
                return true; // Key missing means already clean.
            }
            let vn = wide(name);
            let rc = RegDeleteValueW(key, vn.as_ptr());
            RegCloseKey(key);
            rc == ERROR_SUCCESS || rc == 2 // ERROR_FILE_NOT_FOUND
        }
    }

    fn broadcast_setting_change() {
        unsafe {
            let msg = wide("Policy");
            let _ = SendNotifyMessageW(HWND_BROADCAST, WM_SETTINGCHANGE, 0, msg.as_ptr() as isize);
        }
    }

    fn list_running_processes() -> Vec<String> {
        let mut out = Vec::new();
        unsafe {
            let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if snap.is_null() || snap as isize == -1 {
                return out;
            }
            let mut entry: PROCESSENTRY32W = core::mem::zeroed();
            entry.dw_size = core::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(snap, &mut entry) != 0 {
                loop {
                    let end = entry.sz_exe_file.iter().position(|&c| c == 0).unwrap_or(entry.sz_exe_file.len());
                    out.push(String::from_utf16_lossy(&entry.sz_exe_file[..end]));
                    if Process32NextW(snap, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snap);
        }
        out
    }

    pub fn apply(cfg: &KioskPolicyConfig) -> Result<KioskPlatformStatus, String> {
        let pols = cfg.active_registry_policies();
        let bp = backup_path();
        let mut backup_items = Vec::with_capacity(pols.len());
        let mut applied = 0usize;
        let mut failed = 0usize;

        for p in &pols {
            let orig = read_reg_value(p.hive, p.subkey, p.value_name);
            backup_items.push(KioskBackupItem {
                hive: p.hive,
                subkey: p.subkey.to_owned(),
                value_name: p.value_name.to_owned(),
                existed: orig.is_some(),
                original_value: orig,
            });
        }
        let snap = KioskBackupSnapshot {
            created_unix: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            platform: "windows".into(),
            presentation_options: 0,
            items: backup_items,
        };
        if !bp.exists() {
            snap.save_atomic(&bp)?;
        }

        for p in &pols {
            if write_reg_value(p.hive, p.subkey, p.value_name, &p.disable_value) {
                applied += 1;
            } else {
                failed += 1;
            }
        }
        broadcast_setting_change();

        unsafe {
            let saved = crate::openwa_windows::main_hwnd();
            let target = if !saved.is_null() { saved } else { GetForegroundWindow() };
            if !target.is_null() {
                let _ = SetWindowDisplayAffinity(target, if cfg.block_screen_capture { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE });
            }
        }

        let displays = unsafe { GetSystemMetrics(SM_CMONITORS).max(1) as usize };
        let running = cfg.detect_forbidden_running(&list_running_processes());
        Ok(KioskPlatformStatus {
            platform: "windows".into(),
            hook_bound: true,
            lockdown_active: true,
            display_count: displays,
            running_forbidden: running,
            applied_items: applied,
            failed_items: failed,
            backup_present: bp.exists(),
            last_message: format!("SEB Win32 registry policies applied ({applied} ok, {failed} need admin/HKLM)"),
        })
    }

    pub fn restore(cfg: &KioskPolicyConfig) -> Result<KioskPlatformStatus, String> {
        let bp = backup_path();
        let mut restored = 0usize;
        let mut failed = 0usize;
        if let Ok(snap) = KioskBackupSnapshot::load(&bp) {
            for item in &snap.items {
                let ok = match (item.existed, &item.original_value) {
                    (true, Some(val)) => write_reg_value(item.hive, &item.subkey, &item.value_name, val),
                    _ => delete_reg_value(item.hive, &item.subkey, &item.value_name),
                };
                if ok {
                    restored += 1;
                } else {
                    failed += 1;
                }
            }
        }
        broadcast_setting_change();
        unsafe {
            let saved = crate::openwa_windows::main_hwnd();
            let target = if !saved.is_null() { saved } else { GetForegroundWindow() };
            if !target.is_null() {
                let _ = SetWindowDisplayAffinity(target, WDA_NONE);
            }
        }
        if failed == 0 {
            KioskBackupSnapshot::delete(&bp);
        }
        let displays = unsafe { GetSystemMetrics(SM_CMONITORS).max(1) as usize };
        let running = cfg.detect_forbidden_running(&list_running_processes());
        Ok(KioskPlatformStatus {
            platform: "windows".into(),
            hook_bound: true,
            lockdown_active: false,
            display_count: displays,
            running_forbidden: running,
            applied_items: restored,
            failed_items: failed,
            backup_present: bp.exists(),
            last_message: format!("Restored {restored} registry policies ({failed} failed)"),
        })
    }

    pub fn probe(cfg: &KioskPolicyConfig) -> KioskPlatformStatus {
        let displays = unsafe { GetSystemMetrics(SM_CMONITORS).max(1) as usize };
        let running = cfg.detect_forbidden_running(&list_running_processes());
        KioskPlatformStatus {
            platform: "windows".into(),
            hook_bound: true,
            lockdown_active: cfg.active,
            display_count: displays,
            running_forbidden: running,
            applied_items: 0,
            failed_items: 0,
            backup_present: backup_path().exists(),
            last_message: "Win32 Registry + DisplayAffinity + Toolhelp32 ready".into(),
        }
    }

    pub fn auto_restore_if_leftover() {
        if backup_path().exists() {
            let _ = restore(&KioskPolicyConfig::default());
        }
    }

    pub fn hooks() -> KioskPlatformHooks {
        KioskPlatformHooks { apply, restore, probe }
    }
}

#[cfg(windows)]
pub use win32::{auto_restore_if_leftover, hooks, restore};
