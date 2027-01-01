//! Safe transport validation for LAN TCP, USB/Bluetooth serial, and OS spoolers.
//! Blocks path traversal, invalid ports, and unsafe public/multicast targets.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PrinterTransportKind {
    LanTcp,
    UsbSerial,
    BluetoothSerial,
    OsSpooler,
}

impl PrinterTransportKind {
    pub fn label(self) -> &'static str {
        match self {
            PrinterTransportKind::LanTcp => "LAN TCP (9100)",
            PrinterTransportKind::UsbSerial => "USB Serial",
            PrinterTransportKind::BluetoothSerial => "Bluetooth Serial",
            PrinterTransportKind::OsSpooler => "OS Spooler",
        }
    }
}

/// Validates an IPv4 `ip:port` LAN thermal printer endpoint (e.g. `192.168.1.50:9100`).
/// Allows RFC1918 private LAN ranges only (blocks loopback, multicast, unspecified, public WAN)
/// unless `allow_loopback` is explicitly set for local simulator testing.
pub fn parse_safe_lan_printer_addr(raw: &str, allow_loopback: bool) -> Result<SocketAddrV4, String> {
    let trimmed = raw.trim();
    let (ip_s, port_s) = trimmed
        .rsplit_once(':')
        .ok_or_else(|| "LAN printer must be IPv4:port (e.g., 192.168.1.50:9100)".to_owned())?;
    let ip: Ipv4Addr = ip_s
        .parse()
        .map_err(|_| "LAN printer host must be a valid IPv4 address".to_owned())?;
    let port: u16 = port_s
        .parse()
        .map_err(|_| "LAN printer port must be 1..=65535".to_owned())?;
    if port == 0 {
        return Err("LAN printer port must be > 0".to_owned());
    }
    let ok_private = ip.is_private();
    let ok_loop = allow_loopback && ip.is_loopback();
    if !ok_private && !ok_loop {
        return Err("Only private LAN IPv4 addresses (10/8, 172.16/12, 192.168/16) are allowed".to_owned());
    }
    if ip.is_multicast() || ip.is_broadcast() || ip.is_unspecified() {
        return Err("Multicast, broadcast, or unspecified addresses are blocked".to_owned());
    }
    Ok(SocketAddrV4::new(ip, port))
}

/// Validates USB / Bluetooth serial port or device node (blocks path traversal).
pub fn validate_serial_or_usb_target(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 128 || t.contains("..") || t.contains('\0') || t.contains(';') {
        return Err("Invalid USB/Bluetooth device path".to_owned());
    }
    let upper = t.to_ascii_uppercase();
    if let Some(rest) = upper.strip_prefix("COM") {
        if let Ok(n) = rest.parse::<u16>() {
            if (1..=256).contains(&n) {
                return Ok(upper);
            }
        }
    }
    let posix_ok = t.starts_with("/dev/usb/lp")
        || t.starts_with("/dev/ttyUSB")
        || t.starts_with("/dev/ttyACM")
        || t.starts_with("/dev/rfcomm")
        || t.starts_with("/dev/cu.");
    if posix_ok && t.bytes().all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b)) {
        return Ok(t.to_owned());
    }
    Err("USB/Bluetooth target must be COM1..COM256 or a safe /dev serial node".to_owned())
}

/// Validates an OS spooler queue name (CUPS / Windows Spooler).
pub fn validate_os_printer_name(raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 96 {
        return Err("Printer name must be 1..=96 characters".to_owned());
    }
    if !t
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b" _-.()".contains(&b))
    {
        return Err("Printer name contains unsupported characters".to_owned());
    }
    Ok(t.to_owned())
}

/// Dispatches raw ESC/POS bytes to a validated private LAN thermal printer.
pub fn dispatch_tcp_escpos(target: &str, payload: &[u8], timeout: Duration) -> Result<usize, String> {
    let addr = parse_safe_lan_printer_addr(target, false)?;
    let mut stream = TcpStream::connect_timeout(&addr.into(), timeout)
        .map_err(|e| format!("Failed connecting to {addr}: {e}"))?;
    let _ = stream.set_write_timeout(Some(timeout));
    stream
        .write_all(payload)
        .map_err(|e| format!("Write failed to {addr}: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("Flush failed to {addr}: {e}"))?;
    Ok(payload.len())
}

/// Dispatches raw ESC/POS bytes to a validated OS spooler queue:
/// - macOS / Linux: CUPS `lp -o raw -d <queue>` (zero shell interpolation)
/// - Windows: native Win32 `winspool.drv` (`OpenPrinterW` / `StartDocPrinterW` /
///   `StartPagePrinter` / `WritePrinter` / `EndPagePrinter` / `EndDocPrinter` / `ClosePrinter`)
pub fn dispatch_os_spooler(printer_name: &str, payload: &[u8]) -> Result<usize, String> {
    let safe_name = validate_os_printer_name(printer_name)?;
    #[cfg(unix)]
    {
        use std::process::{Command, Stdio};
        let mut child = Command::new("lp")
            .arg("-d")
            .arg(&safe_name)
            .arg("-o")
            .arg("raw")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed invoking CUPS lp for {safe_name}: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(payload)
                .map_err(|e| format!("Failed piping bytes to lp: {e}"))?;
        }
        let out = child
            .wait_with_output()
            .map_err(|e| format!("CUPS lp wait failed: {e}"))?;
        if out.status.success() {
            Ok(payload.len())
        } else {
            let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
            Err(format!("CUPS lp rejected job for {safe_name}: {msg}"))
        }
    }
    #[cfg(windows)]
    {
        winspool::write_raw(&safe_name, payload)
    }
    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = (safe_name, payload);
        Err("OS print spooler is unsupported on this platform".to_owned())
    }
}

#[cfg(windows)]
mod winspool {
    use std::ffi::{c_void, OsStr};
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    type HANDLE = *mut c_void;
    type BOOL = i32;
    type DWORD = u32;

    #[repr(C)]
    struct DOC_INFO_1W {
        p_doc_name: *mut u16,
        p_output_file: *mut u16,
        p_datatype: *mut u16,
    }

    #[link(name = "winspool")]
    extern "system" {
        fn OpenPrinterW(name: *const u16, ph_printer: *mut HANDLE, defaults: *const c_void) -> BOOL;
        fn StartDocPrinterW(h_printer: HANDLE, level: DWORD, p_doc_info: *const DOC_INFO_1W) -> DWORD;
        fn EndDocPrinter(h_printer: HANDLE) -> BOOL;
        fn StartPagePrinter(h_printer: HANDLE) -> BOOL;
        fn EndPagePrinter(h_printer: HANDLE) -> BOOL;
        fn WritePrinter(h_printer: HANDLE, p_buf: *const c_void, cb_buf: DWORD, pc_written: *mut DWORD) -> BOOL;
        fn ClosePrinter(h_printer: HANDLE) -> BOOL;
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    pub fn write_raw(printer_name: &str, payload: &[u8]) -> Result<usize, String> {
        let mut p_name = wide(printer_name);
        let mut doc_name = wide("BHOJANTRA Receipt");
        let mut datatype = wide("RAW");
        unsafe {
            let mut h_printer: HANDLE = ptr::null_mut();
            if OpenPrinterW(p_name.as_mut_ptr(), &mut h_printer, ptr::null()) == 0 || h_printer.is_null() {
                return Err(format!("Win32 OpenPrinterW failed for '{printer_name}'"));
            }
            let doc_info = DOC_INFO_1W {
                p_doc_name: doc_name.as_mut_ptr(),
                p_output_file: ptr::null_mut(),
                p_datatype: datatype.as_mut_ptr(),
            };
            let job_id = StartDocPrinterW(h_printer, 1, &doc_info);
            if job_id == 0 {
                let _ = ClosePrinter(h_printer);
                return Err(format!("Win32 StartDocPrinterW failed for '{printer_name}'"));
            }
            if StartPagePrinter(h_printer) == 0 {
                let _ = EndDocPrinter(h_printer);
                let _ = ClosePrinter(h_printer);
                return Err(format!("Win32 StartPagePrinter failed for '{printer_name}'"));
            }
            let mut written: DWORD = 0;
            let len = DWORD::try_from(payload.len()).map_err(|_| "Print payload too large".to_owned())?;
            let ok = WritePrinter(h_printer, payload.as_ptr() as *const c_void, len, &mut written);
            let _ = EndPagePrinter(h_printer);
            let _ = EndDocPrinter(h_printer);
            let _ = ClosePrinter(h_printer);
            if ok == 0 {
                return Err(format!("Win32 WritePrinter failed for '{printer_name}'"));
            }
            Ok(written as usize)
        }
    }
}
