//! Cross-platform Kiosk Lockdown engine implementing the exact 14-policy
//! feature configuration, backup, auto-restore, display monitoring, and
//! forbidden-process monitoring model from SafeExamBrowser (`seb-win-refactoring`,
//! MPL-2.0; isolated reference copy in `native/adapters/seb-lockdown/`).
//!
//! Security & recovery invariants:
//! - Always backs up previous system state atomically BEFORE mutating OS policies.
//! - On unlock, exit, or startup crash recovery, `AutoRestore` restores every
//!   recorded item cleanly.
//! - Exit/unlock requires verifying the SHA-256 hashed Supervisor Exit PIN
//!   (default `2580`, changeable in Settings; zero plaintext PIN stored).

use crate::security::{ct_eq, hex_encode, sha256};
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Exact 14 lockdown feature configurations mirrored from `SafeExamBrowser.Lockdown`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KioskFeatureKind {
    DisableChangePassword,
    DisableLockWorkstation,
    DisableSignout,
    DisableTaskManager,
    DisableUserPowerOptions,
    DisableChromeNotifications,
    DisableFindPrinter,
    DisableVmwareOverlay,
    DisableSwitchUser,
    DisableMachinePowerOptions,
    DisableEaseOfAccess,
    DisableNetworkOptions,
    DisableRemoteConnection,
    DisableWindowsUpdate,
}

impl KioskFeatureKind {
    pub const ALL: [KioskFeatureKind; 14] = [
        Self::DisableChangePassword,
        Self::DisableLockWorkstation,
        Self::DisableSignout,
        Self::DisableTaskManager,
        Self::DisableUserPowerOptions,
        Self::DisableChromeNotifications,
        Self::DisableFindPrinter,
        Self::DisableVmwareOverlay,
        Self::DisableSwitchUser,
        Self::DisableMachinePowerOptions,
        Self::DisableEaseOfAccess,
        Self::DisableNetworkOptions,
        Self::DisableRemoteConnection,
        Self::DisableWindowsUpdate,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::DisableChangePassword => "Disable Change Password",
            Self::DisableLockWorkstation => "Disable Lock Workstation (Win+L)",
            Self::DisableSignout => "Disable Sign Out / Log Off",
            Self::DisableTaskManager => "Disable Task Manager (Ctrl+Shift+Esc)",
            Self::DisableUserPowerOptions => "Disable User Power Menu",
            Self::DisableChromeNotifications => "Disable Chrome Notifications",
            Self::DisableFindPrinter => "Disable Add / Find Printer",
            Self::DisableVmwareOverlay => "Disable VMware VDM Shade Overlay",
            Self::DisableSwitchUser => "Disable Fast User Switching",
            Self::DisableMachinePowerOptions => "Disable Machine Power Options",
            Self::DisableEaseOfAccess => "Disable Ease of Access (Utilman)",
            Self::DisableNetworkOptions => "Disable Network Selection UI",
            Self::DisableRemoteConnection => "Disable Remote Desktop (RDP)",
            Self::DisableWindowsUpdate => "Pause Windows Update (wuauserv)",
        }
    }

    pub fn scope_label(self) -> &'static str {
        match self {
            Self::DisableChangePassword
            | Self::DisableLockWorkstation
            | Self::DisableSignout
            | Self::DisableTaskManager
            | Self::DisableUserPowerOptions
            | Self::DisableChromeNotifications
            | Self::DisableFindPrinter
            | Self::DisableVmwareOverlay => "User Hive (HKCU)",
            Self::DisableSwitchUser
            | Self::DisableMachinePowerOptions
            | Self::DisableEaseOfAccess
            | Self::DisableNetworkOptions
            | Self::DisableRemoteConnection => "Machine Hive (HKLM)",
            Self::DisableWindowsUpdate => "System Service",
        }
    }

    pub fn spec_hint(self) -> &'static str {
        match self {
            Self::DisableChangePassword => r"Policies\System\DisableChangePassword = 1",
            Self::DisableLockWorkstation => r"Policies\System\DisableLockWorkstation = 1",
            Self::DisableSignout => r"Policies\Explorer\NoLogoff = 1",
            Self::DisableTaskManager => r"Policies\System\DisableTaskMgr = 1",
            Self::DisableUserPowerOptions => r"Policies\Explorer\NoClose = 1",
            Self::DisableChromeNotifications => r"Policies\Google\Chrome\DefaultNotificationsSetting = 2",
            Self::DisableFindPrinter => r"Policies\Explorer\NoAddPrinter = 1",
            Self::DisableVmwareOverlay => r"VMware VDM\Client\EnableShade = 0",
            Self::DisableSwitchUser => r"HKLM\...\Policies\System\HideFastUserSwitching = 1",
            Self::DisableMachinePowerOptions => r"HKLM\...\Policies\Explorer\NoClose = 1",
            Self::DisableEaseOfAccess => r"IFEO\Utilman.exe\Debugger + EmbeddedLogon",
            Self::DisableNetworkOptions => r"Policies\Microsoft\Windows\System\DontDisplayNetworkSelectionUI = 1",
            Self::DisableRemoteConnection => r"Terminal Server\fDenyTSConnections = 1",
            Self::DisableWindowsUpdate => "Service wuauserv -> Stopped",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KioskFeatureStatus {
    Disabled,
    Enabled,
    Undefined,
    NotApplicable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KioskRegHive {
    CurrentUser,
    LocalMachine,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum KioskRegValue {
    Dword(u32),
    Sz(String),
}

/// Exact Windows registry mutation specification matching `RegistryConfigurationItem`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KioskRegistryPolicy {
    pub feature: KioskFeatureKind,
    pub hive: KioskRegHive,
    pub subkey: &'static str,
    pub value_name: &'static str,
    pub disable_value: KioskRegValue,
    pub enable_value: KioskRegValue,
    /// If true, `Reset()` deletes the registry value rather than writing `enable_value`.
    pub delete_on_reset: bool,
}

/// Returns every registry key/value defined in `SafeExamBrowser.Lockdown/FeatureConfigurations/`.
pub fn seb_registry_policies() -> Vec<KioskRegistryPolicy> {
    vec![
        // User Hive
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableChangePassword,
            hive: KioskRegHive::CurrentUser,
            subkey: r"Software\Microsoft\Windows\CurrentVersion\Policies\System",
            value_name: "DisableChangePassword",
            disable_value: KioskRegValue::Dword(1),
            enable_value: KioskRegValue::Dword(0),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableLockWorkstation,
            hive: KioskRegHive::CurrentUser,
            subkey: r"Software\Microsoft\Windows\CurrentVersion\Policies\System",
            value_name: "DisableLockWorkstation",
            disable_value: KioskRegValue::Dword(1),
            enable_value: KioskRegValue::Dword(0),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableSignout,
            hive: KioskRegHive::CurrentUser,
            subkey: r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer",
            value_name: "NoLogoff",
            disable_value: KioskRegValue::Dword(1),
            enable_value: KioskRegValue::Dword(0),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableTaskManager,
            hive: KioskRegHive::CurrentUser,
            subkey: r"Software\Microsoft\Windows\CurrentVersion\Policies\System",
            value_name: "DisableTaskMgr",
            disable_value: KioskRegValue::Dword(1),
            enable_value: KioskRegValue::Dword(0),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableUserPowerOptions,
            hive: KioskRegHive::CurrentUser,
            subkey: r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer",
            value_name: "NoClose",
            disable_value: KioskRegValue::Dword(1),
            enable_value: KioskRegValue::Dword(0),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableChromeNotifications,
            hive: KioskRegHive::CurrentUser,
            subkey: r"Software\Policies\Google\Chrome",
            value_name: "DefaultNotificationsSetting",
            disable_value: KioskRegValue::Dword(2),
            enable_value: KioskRegValue::Dword(1),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableFindPrinter,
            hive: KioskRegHive::CurrentUser,
            subkey: r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer",
            value_name: "NoAddPrinter",
            disable_value: KioskRegValue::Dword(1),
            enable_value: KioskRegValue::Dword(0),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableVmwareOverlay,
            hive: KioskRegHive::CurrentUser,
            subkey: r"Software\VMware, Inc.\VMware VDM\Client",
            value_name: "EnableShade",
            disable_value: KioskRegValue::Dword(0),
            enable_value: KioskRegValue::Dword(1),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableVmwareOverlay,
            hive: KioskRegHive::CurrentUser,
            subkey: r"Software\Policies\VMware, Inc.\VMware VDM\Client",
            value_name: "EnableShade",
            disable_value: KioskRegValue::Sz("False".into()),
            enable_value: KioskRegValue::Sz("True".into()),
            delete_on_reset: true,
        },
        // Machine Hive
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableSwitchUser,
            hive: KioskRegHive::LocalMachine,
            subkey: r"Software\Microsoft\Windows\CurrentVersion\Policies\System",
            value_name: "HideFastUserSwitching",
            disable_value: KioskRegValue::Dword(1),
            enable_value: KioskRegValue::Dword(0),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableMachinePowerOptions,
            hive: KioskRegHive::LocalMachine,
            subkey: r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer",
            value_name: "NoClose",
            disable_value: KioskRegValue::Dword(1),
            enable_value: KioskRegValue::Dword(0),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableEaseOfAccess,
            hive: KioskRegHive::LocalMachine,
            subkey: r"SOFTWARE\Microsoft\Windows Embedded\EmbeddedLogon",
            value_name: "BrandingNeutral",
            disable_value: KioskRegValue::Dword(8),
            enable_value: KioskRegValue::Dword(0),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableEaseOfAccess,
            hive: KioskRegHive::LocalMachine,
            subkey: r"Software\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\Utilman.exe",
            value_name: "Debugger",
            disable_value: KioskRegValue::Sz("BhojantraDummy.exe".into()),
            enable_value: KioskRegValue::Sz(String::new()),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableNetworkOptions,
            hive: KioskRegHive::LocalMachine,
            subkey: r"SOFTWARE\Policies\Microsoft\Windows\System",
            value_name: "DontDisplayNetworkSelectionUI",
            disable_value: KioskRegValue::Dword(1),
            enable_value: KioskRegValue::Dword(0),
            delete_on_reset: true,
        },
        KioskRegistryPolicy {
            feature: KioskFeatureKind::DisableRemoteConnection,
            hive: KioskRegHive::LocalMachine,
            subkey: r"SYSTEM\CurrentControlSet\Control\Terminal Server",
            value_name: "fDenyTSConnections",
            disable_value: KioskRegValue::Dword(1),
            enable_value: KioskRegValue::Dword(0),
            delete_on_reset: false,
        },
    ]
}

/// Persisted snapshot of pre-lockdown values for guaranteed `AutoRestore` recovery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KioskBackupItem {
    pub hive: KioskRegHive,
    pub subkey: String,
    pub value_name: String,
    pub existed: bool,
    pub original_value: Option<KioskRegValue>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KioskBackupSnapshot {
    pub created_unix: u64,
    pub platform: String,
    pub presentation_options: u64,
    pub items: Vec<KioskBackupItem>,
}

impl KioskBackupSnapshot {
    pub fn save_atomic(&self, path: &Path) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        let tmp = path.with_extension("kiosk.tmp");
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, path).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read(path).map_err(|e| e.to_string())?;
        serde_json::from_slice(&raw).map_err(|e| e.to_string())
    }

    pub fn delete(path: &Path) {
        let _ = std::fs::remove_file(path);
    }
}

pub fn hash_kiosk_pin(pin: &str) -> String {
    hex_encode(&sha256(format!("bhojantra:kiosk:pin:v1:{}", pin.trim()).as_bytes()))
}

/// Full kiosk lockdown configuration matching `SafeExamBrowser.Lockdown` + Display/App monitors.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KioskPolicyConfig {
    pub active: bool,
    pub fullscreen_always_on_top: bool,
    pub block_screen_capture: bool,
    pub require_single_display: bool,
    pub auto_restore_on_exit: bool,
    pub disabled_features: Vec<KioskFeatureKind>,
    pub forbidden_processes: Vec<String>,
    /// SHA-256 hash of Supervisor Exit PIN (default PIN is `2580`).
    pub exit_pin_hash: String,
}

impl Default for KioskPolicyConfig {
    fn default() -> Self {
        Self {
            active: false,
            fullscreen_always_on_top: true,
            block_screen_capture: true,
            require_single_display: false,
            auto_restore_on_exit: true,
            disabled_features: vec![
                KioskFeatureKind::DisableChangePassword,
                KioskFeatureKind::DisableLockWorkstation,
                KioskFeatureKind::DisableSignout,
                KioskFeatureKind::DisableTaskManager,
                KioskFeatureKind::DisableUserPowerOptions,
                KioskFeatureKind::DisableChromeNotifications,
                KioskFeatureKind::DisableFindPrinter,
                KioskFeatureKind::DisableVmwareOverlay,
                KioskFeatureKind::DisableSwitchUser,
                KioskFeatureKind::DisableMachinePowerOptions,
                KioskFeatureKind::DisableEaseOfAccess,
                KioskFeatureKind::DisableNetworkOptions,
                KioskFeatureKind::DisableRemoteConnection,
            ],
            forbidden_processes: vec![
                "taskmgr".into(),
                "cmd".into(),
                "powershell".into(),
                "anydesk".into(),
                "teamviewer".into(),
                "obs".into(),
                "terminal".into(),
            ],
            exit_pin_hash: hash_kiosk_pin("2580"),
        }
    }
}

impl KioskPolicyConfig {
    pub fn is_feature_disabled(&self, f: KioskFeatureKind) -> bool {
        self.disabled_features.contains(&f)
    }

    pub fn set_feature_disabled(&mut self, f: KioskFeatureKind, disable: bool) {
        self.disabled_features.retain(|&x| x != f);
        if disable {
            self.disabled_features.push(f);
        }
    }

    pub fn verify_exit_pin(&self, pin: &str) -> bool {
        let candidate = hash_kiosk_pin(pin);
        ct_eq(candidate.as_bytes(), self.exit_pin_hash.as_bytes())
    }

    pub fn set_exit_pin(&mut self, new_pin: &str) -> Result<(), &'static str> {
        let trimmed = new_pin.trim();
        if trimmed.len() < 4 || trimmed.len() > 12 || !trimmed.chars().all(|c| c.is_ascii_digit()) {
            return Err("Exit PIN must be 4–12 digits");
        }
        self.exit_pin_hash = hash_kiosk_pin(trimmed);
        Ok(())
    }

    pub fn active_registry_policies(&self) -> Vec<KioskRegistryPolicy> {
        seb_registry_policies()
            .into_iter()
            .filter(|pol| self.is_feature_disabled(pol.feature))
            .collect()
    }

    /// Matches running process names against `forbidden_processes` (case-insensitive substring).
    pub fn detect_forbidden_running(&self, running_names: &[String]) -> Vec<String> {
        let mut hits = Vec::new();
        for rule in &self.forbidden_processes {
            let needle = rule.trim().to_ascii_lowercase();
            if needle.is_empty() {
                continue;
            }
            for proc_name in running_names {
                let hay = proc_name.to_ascii_lowercase();
                if hay == needle || hay.ends_with(&format!("/{needle}")) || hay.ends_with(&format!("\\{needle}.exe")) || hay == format!("{needle}.exe") {
                    if !hits.contains(proc_name) {
                        hits.push(proc_name.clone());
                    }
                }
            }
        }
        hits
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct KioskPlatformStatus {
    pub platform: String,
    pub hook_bound: bool,
    pub lockdown_active: bool,
    pub display_count: usize,
    pub running_forbidden: Vec<String>,
    pub applied_items: usize,
    pub failed_items: usize,
    pub backup_present: bool,
    pub last_message: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_14_seb_features_and_pin_hash_work() {
        assert_eq!(KioskFeatureKind::ALL.len(), 14);
        let pols = seb_registry_policies();
        assert!(pols.len() >= 15);
        assert!(pols.iter().any(|p| p.value_name == "DisableTaskMgr"));
        assert!(pols.iter().any(|p| p.value_name == "fDenyTSConnections"));

        let mut cfg = KioskPolicyConfig::default();
        assert!(cfg.verify_exit_pin("2580"));
        assert!(!cfg.verify_exit_pin("0000"));
        assert!(cfg.set_exit_pin("12").is_err());
        assert!(cfg.set_exit_pin("9042").is_ok());
        assert!(cfg.verify_exit_pin("9042"));

        cfg.set_feature_disabled(KioskFeatureKind::DisableTaskManager, false);
        assert!(!cfg.active_registry_policies().iter().any(|p| p.value_name == "DisableTaskMgr"));
    }

    #[test]
    fn forbidden_process_detection_and_backup_roundtrip() {
        let cfg = KioskPolicyConfig::default();
        let running = vec![
            "bhojantra-macos".to_owned(),
            "Finder".to_owned(),
            "AnyDesk".to_owned(),
            r"C:\Windows\System32\taskmgr.exe".to_owned(),
        ];
        let hits = cfg.detect_forbidden_running(&running);
        assert_eq!(hits.len(), 2);

        let snap = KioskBackupSnapshot {
            created_unix: 1_798_700_000,
            platform: "windows".into(),
            presentation_options: 0,
            items: vec![KioskBackupItem {
                hive: KioskRegHive::CurrentUser,
                subkey: r"Software\Microsoft\Windows\CurrentVersion\Policies\System".into(),
                value_name: "DisableTaskMgr".into(),
                existed: false,
                original_value: None,
            }],
        };
        let p = std::env::temp_dir().join("bhojantra_kiosk_test_backup.json");
        snap.save_atomic(&p).unwrap();
        let loaded = KioskBackupSnapshot::load(&p).unwrap();
        assert_eq!(loaded.items.len(), 1);
        assert_eq!(loaded.items[0].value_name, "DisableTaskMgr");
        KioskBackupSnapshot::delete(&p);
    }
}
