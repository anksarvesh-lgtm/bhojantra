//! Desktop-only ESP32-S3 hardware bridge metadata & serial port discovery.
//! Strictly returns empty results on Android where USB-Serial-JTAG host tools
//! are disabled by platform design.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McuBudgetSpec {
    pub board: &'static str,
    pub psram_mb: u32,
    pub flash_mb: u32,
    pub recommended_format: &'static str,
    pub max_model_mb: &'static str,
    pub measured_tok_s: &'static str,
}

pub const MCU_BUDGET_SPECS: [McuBudgetSpec; 2] = [
    McuBudgetSpec {
        board: "ESP32-S3FH4R2 (Waveshare)",
        psram_mb: 2,
        flash_mb: 4,
        recommended_format: "v0 FP32 (stories260K, ~1.05 MB)",
        max_model_mb: "1.2 MB PSRAM/SPIFFS",
        measured_tok_s: "~20 tok/s @ 240 MHz",
    },
    McuBudgetSpec {
        board: "ESP32-S3 N16R8",
        psram_mb: 8,
        flash_mb: 16,
        recommended_format: "v2 Q8_0 int8 (vocab 512–4096)",
        max_model_mb: "6 MB PSRAM / 14 MB mmap",
        measured_tok_s: "2.5–10+ tok/s (Q8/Q4)",
    },
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SerialPortInfo {
    pub device_path: String,
    pub kind: String,
}

/// Scans desktop USB serial devices for attached ESP32-S3 boards.
/// Returns an empty list on Android or when no USB-Serial-JTAG port is plugged in.
#[cfg(not(target_os = "android"))]
pub fn scan_serial_ports() -> Vec<SerialPortInfo> {
    let mut ports: Vec<SerialPortInfo> = Vec::new();
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        if let Ok(rd) = std::fs::read_dir("/dev") {
            for entry in rd.flatten() {
                let name = entry.file_name();
                let s = name.to_string_lossy();
                let is_esp = s.starts_with("cu.usbmodem")
                    || s.starts_with("cu.usbserial")
                    || s.starts_with("cu.SLAB_USBtoUART")
                    || s.starts_with("ttyACM")
                    || s.starts_with("ttyUSB");
                if is_esp {
                    ports.push(SerialPortInfo {
                        device_path: format!("/dev/{s}"),
                        kind: "usb-serial".to_owned(),
                    });
                }
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        if let Ok(out) = std::process::Command::new("reg")
            .args(["query", r"HKLM\HARDWARE\DEVICEMAP\SERIALCOMM"])
            .creation_flags(0x0800_0000)
            .output()
        {
            if out.status.success() {
                for line in String::from_utf8_lossy(&out.stdout).lines() {
                    let parts: Vec<&str> = line.split_whitespace().collect();
                    if let Some(&com) = parts.last() {
                        if com.to_ascii_uppercase().starts_with("COM") {
                            ports.push(SerialPortInfo {
                                device_path: com.to_owned(),
                                kind: "usb-serial".to_owned(),
                            });
                        }
                    }
                }
            }
        }
    }
    ports.sort_by(|a, b| a.device_path.cmp(&b.device_path));
    ports
}

#[cfg(target_os = "android")]
pub fn scan_serial_ports() -> Vec<SerialPortInfo> {
    Vec::new()
}
