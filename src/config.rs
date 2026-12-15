//! Persistent configuration (`config.toml`) and Windows startup registry helper.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE_NAME: &str = "TabbyDesktopPet";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PetMode {
    Auto,
    AlwaysTaskbar,
    AlwaysSleep,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PetSize {
    Small,
    Medium,
    Large,
}

impl PetSize {
    pub fn scale_factor(self) -> f32 {
        match self {
            PetSize::Small => 0.75,
            PetSize::Medium => 1.0,
            PetSize::Large => 1.35,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct EnabledBehaviors {
    pub walk: bool,
    pub run: bool,
    pub jump: bool,
    pub sit: bool,
    pub sleep: bool,
    pub stretch: bool,
    pub groom: bool,
    pub eat_drink: bool,
    pub toys: bool,
    pub relax: bool,
}

impl Default for EnabledBehaviors {
    fn default() -> Self {
        Self {
            walk: true,
            run: true,
            jump: true,
            sit: true,
            sleep: true,
            stretch: true,
            groom: true,
            eat_drink: true,
            toys: true,
            relax: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub size: PetSize,
    /// Optional explicit scale override; if > 0.0, overrides `size`.
    pub scale: f32,
    pub mode: PetMode,
    /// Minutes of no keyboard/mouse input before entering Away mode.
    pub idle_away_minutes: u32,
    /// 0.2 (calm) .. 2.0 (hyper), default 1.0.
    pub activity_level: f32,
    /// 0.2 .. 2.0, how eagerly the cat chases the cursor on the desktop.
    pub chase_sensitivity: f32,
    pub do_not_disturb: bool,
    pub window_edge_walking: bool,
    pub battery_saver: bool,
    pub sound_enabled: bool,
    /// 0.0 .. 1.0
    pub sound_volume: f32,
    /// Global hotkey string, e.g. "Ctrl+Alt+C".
    pub hotkey: String,
    pub enabled_behaviors: EnabledBehaviors,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            size: PetSize::Medium,
            scale: 0.0,
            mode: PetMode::Auto,
            idle_away_minutes: 3,
            activity_level: 1.0,
            chase_sensitivity: 1.0,
            do_not_disturb: false,
            window_edge_walking: true,
            battery_saver: true,
            sound_enabled: false,
            sound_volume: 0.35,
            hotkey: "Ctrl+Alt+C".to_string(),
            enabled_behaviors: EnabledBehaviors::default(),
        }
    }
}

impl Config {
    pub fn effective_scale(&self) -> f32 {
        if self.scale > 0.1 {
            self.scale.clamp(0.4, 3.0)
        } else {
            self.size.scale_factor()
        }
    }

    pub fn config_path() -> PathBuf {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                let beside_exe = dir.join("config.toml");
                if beside_exe.exists() {
                    return beside_exe;
                }
            }
        }
        Path::new("config.toml").to_path_buf()
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = fs::read_to_string(&path) {
            if let Ok(cfg) = toml::from_str::<Config>(&text) {
                return cfg;
            }
        }
        let cfg = Config::default();
        let _ = cfg.save();
        cfg
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::config_path();
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&path, text).map_err(|e| e.to_string())
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Returns true if the `HKCU\...\Run` startup entry is currently set.
pub fn is_run_at_startup_enabled() -> bool {
    let subkey = to_wide_null(RUN_SUBKEY);
    let val_name = to_wide_null(RUN_VALUE_NAME);
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return false;
        }
        let exists = RegQueryValueExW(
            hkey,
            PCWSTR(val_name.as_ptr()),
            None,
            None,
            None,
            None,
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        exists
    }
}

/// Enables or disables running the current executable at Windows startup via `HKCU\...\Run`.
pub fn set_run_at_startup(enable: bool) -> Result<(), String> {
    let subkey = to_wide_null(RUN_SUBKEY);
    let val_name = to_wide_null(RUN_VALUE_NAME);
    unsafe {
        let mut hkey = HKEY::default();
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            0,
            KEY_WRITE,
            &mut hkey,
        )
        .ok()
        .map_err(|e| format!("RegOpenKeyExW failed: {e}"))?;

        let res = if enable {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let quoted = format!("\"{}\"", exe.display());
            let wide = to_wide_null(&quoted);
            let bytes = std::slice::from_raw_parts(
                wide.as_ptr() as *const u8,
                wide.len() * std::mem::size_of::<u16>(),
            );
            RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), 0, REG_SZ, Some(bytes))
                .ok()
                .map_err(|e| format!("RegSetValueExW failed: {e}"))
        } else {
            let _ = RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr()));
            Ok(())
        };

        let _ = RegCloseKey(hkey);
        res
    }
}
