//! System tray icon (`Shell_NotifyIconW`) and Win32 popup context menu.

use crate::config::{is_run_at_startup_enabled, Config, PetMode, PetSize};
use crate::window::{to_wide_null, WM_TRAY_ICON};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIcon, CreatePopupMenu, DestroyIcon, DestroyMenu, PostMessageW,
    SetForegroundWindow, TrackPopupMenu, HICON, HMENU, MF_CHECKED, MF_POPUP, MF_SEPARATOR,
    MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, WM_NULL,
};

pub const CMD_PAUSE_RESUME: u16 = 1001;
pub const CMD_DND: u16 = 1002;
pub const CMD_FEED: u16 = 1003;
pub const CMD_TOY_BALL: u16 = 1010;
pub const CMD_TOY_STRING: u16 = 1011;
pub const CMD_TOY_BOX: u16 = 1012;
pub const CMD_TOY_CLEAR: u16 = 1013;
pub const CMD_MODE_AUTO: u16 = 1020;
pub const CMD_MODE_TASKBAR: u16 = 1021;
pub const CMD_MODE_SLEEP: u16 = 1022;
pub const CMD_SIZE_SMALL: u16 = 1030;
pub const CMD_SIZE_MEDIUM: u16 = 1031;
pub const CMD_SIZE_LARGE: u16 = 1032;
pub const CMD_SOUND_TOGGLE: u16 = 1040;
pub const CMD_STARTUP_TOGGLE: u16 = 1041;
pub const CMD_QUIT: u16 = 1099;

pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
}

impl TrayIcon {
    pub fn new(hwnd: HWND) -> Result<Self, String> {
        let hicon = create_cat_tray_icon()?;
        let tray = Self { hwnd, hicon };
        tray.add()?;
        Ok(tray)
    }

    pub fn add(&self) -> Result<(), String> {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: self.hicon,
            ..Default::default()
        };
        let tip = "Tabby Desktop Pet";
        for (i, u) in tip.encode_utf16().take(127).enumerate() {
            nid.szTip[i] = u;
        }

        unsafe {
            if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                return Err("Shell_NotifyIconW(NIM_ADD) failed".to_string());
            }
        }
        Ok(())
    }

    pub fn show_menu(&self, x: i32, y: i32, paused: bool, cfg: &Config) {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return;
            };

            let pause_label = if paused { "Resume" } else { "Pause" };
            append_item(menu, CMD_PAUSE_RESUME, pause_label, paused);
            append_item(menu, CMD_DND, "Do Not Disturb", cfg.do_not_disturb);
            append_item(menu, CMD_FEED, "Feed (Food && Water)", false);

            if let Ok(toys) = CreatePopupMenu() {
                append_item(toys, CMD_TOY_BALL, "Ball", false);
                append_item(toys, CMD_TOY_STRING, "Feather Wand", false);
                append_item(toys, CMD_TOY_BOX, "Cardboard Box", false);
                append_item(toys, CMD_TOY_CLEAR, "Put Away Toy", false);
                append_submenu(menu, toys, "Toys");
            }

            if let Ok(mode) = CreatePopupMenu() {
                append_item(mode, CMD_MODE_AUTO, "Auto (Context-Aware)", cfg.mode == PetMode::Auto);
                append_item(mode, CMD_MODE_TASKBAR, "Always Play on Taskbar", cfg.mode == PetMode::AlwaysTaskbar);
                append_item(mode, CMD_MODE_SLEEP, "Always Sleep", cfg.mode == PetMode::AlwaysSleep);
                append_submenu(menu, mode, "Mode");
            }

            if let Ok(size) = CreatePopupMenu() {
                append_item(size, CMD_SIZE_SMALL, "Small", cfg.size == PetSize::Small);
                append_item(size, CMD_SIZE_MEDIUM, "Medium", cfg.size == PetSize::Medium);
                append_item(size, CMD_SIZE_LARGE, "Large", cfg.size == PetSize::Large);
                append_submenu(menu, size, "Size");
            }

            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            append_item(menu, CMD_SOUND_TOGGLE, "Soft Sounds", cfg.sound_enabled);
            append_item(menu, CMD_STARTUP_TOGGLE, "Run at Startup", is_run_at_startup_enabled());
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            append_item(menu, CMD_QUIT, "Quit", false);

            let _ = SetForegroundWindow(self.hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                x,
                y,
                0,
                self.hwnd,
                None,
            );
            let _ = PostMessageW(self.hwnd, WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: 1,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            let _ = DestroyIcon(self.hicon);
        }
    }
}

unsafe fn append_item(menu: HMENU, id: u16, label: &str, checked: bool) {
    let w = to_wide_null(label);
    let flags = MF_STRING | if checked { MF_CHECKED } else { MF_UNCHECKED };
    let _ = AppendMenuW(menu, flags, id as usize, PCWSTR(w.as_ptr()));
}

unsafe fn append_submenu(parent: HMENU, sub: HMENU, label: &str) {
    let w = to_wide_null(label);
    let _ = AppendMenuW(parent, MF_POPUP, sub.0 as usize, PCWSTR(w.as_ptr()));
}

/// Generate a crisp 16x16 orange tabby cat icon in memory (zero `.ico` asset needed).
fn create_cat_tray_icon() -> Result<HICON, String> {
    #[rustfmt::skip]
    const ICON: [[u8; 16]; 16] = [
        [0,0,1,0,0,0,0,0,0,0,0,0,0,1,0,0],
        [0,1,2,1,0,0,0,0,0,0,0,0,1,2,1,0],
        [0,1,2,2,1,0,0,0,0,0,0,1,2,2,1,0],
        [0,1,2,2,2,1,1,1,1,1,1,2,2,2,1,0],
        [0,1,2,2,2,2,2,1,1,2,2,2,2,2,1,0],
        [1,2,2,2,2,2,2,2,2,2,2,2,2,2,2,1],
        [1,2,2,3,2,2,2,2,2,2,2,2,3,2,2,1],
        [1,2,2,2,2,2,2,2,2,2,2,2,2,2,2,1],
        [1,2,2,2,2,2,2,4,4,2,2,2,2,2,2,1],
        [0,1,2,2,2,4,4,4,4,4,4,2,2,2,1,0],
        [0,0,1,2,2,4,4,4,4,4,4,2,2,1,0,0],
        [0,0,0,1,1,2,2,2,2,2,2,1,1,0,0,0],
        [0,0,0,0,0,1,1,1,1,1,1,0,0,0,0,0],
        [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
        [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
        [0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0],
    ];

    let mut color_bgra = [0u8; 16 * 16 * 4];
    let mut and_mask = [0xFFu8; 16 * 2]; // 16 rows * 2 bytes (1bpp)

    for (y, row) in ICON.iter().enumerate() {
        for (x, &cell) in row.iter().enumerate() {
            let idx = (y * 16 + x) * 4;
            let (b, g, r, a) = match cell {
                1 => (20u8, 35u8, 60u8, 255u8),    // dark outline
                2 => (60u8, 150u8, 240u8, 255u8), // orange tabby fur
                3 => (30u8, 180u8, 90u8, 255u8),  // green eyes
                4 => (230u8, 240u8, 250u8, 255u8),// cream muzzle
                _ => (0, 0, 0, 0),
            };
            color_bgra[idx] = b;
            color_bgra[idx + 1] = g;
            color_bgra[idx + 2] = r;
            color_bgra[idx + 3] = a;

            if a > 0 {
                let byte_idx = y * 2 + (x / 8);
                let bit = 7 - (x % 8);
                and_mask[byte_idx] &= !(1 << bit);
            }
        }
    }

    unsafe {
        CreateIcon(None, 16, 16, 1, 32, and_mask.as_ptr(), color_bgra.as_ptr())
            .map_err(|e| format!("CreateIcon failed: {e}"))
    }
}
