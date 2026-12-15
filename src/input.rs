//! Context sensing: active desktop vs app, user idle time, fast-typing
//! detection (privacy-safe, via input timestamps), cursor position, battery
//! status, and local time of day.

use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{GetLocalTime, GetTickCount};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetCursorPos, GetForegroundWindow};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextMode {
    DesktopActive,
    AppActive,
    Away,
}

#[derive(Clone, Debug)]
pub struct ContextSnapshot {
    pub mode: ContextMode,
    pub cursor: POINT,
    pub typing_fast: bool,
    pub on_battery: bool,
    pub local_hour: u16,
}

pub struct ContextSensor {
    last_input_tick: u32,
    last_cursor: POINT,
    typing_burst_count: u32,
    typing_burst_timer: f32,
    typing_active_timer: f32,
}

impl ContextSensor {
    pub fn new() -> Self {
        Self {
            last_input_tick: 0,
            last_cursor: POINT::default(),
            typing_burst_count: 0,
            typing_burst_timer: 0.0,
            typing_active_timer: 0.0,
        }
    }

    pub fn sample(
        &mut self,
        self_hwnd: HWND,
        dt: f32,
        away_minutes: u32,
    ) -> ContextSnapshot {
        let mut cursor = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut cursor);
        }

        let (idle_secs, input_tick) = unsafe {
            let mut lii = LASTINPUTINFO {
                cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
                dwTime: 0,
            };
            if GetLastInputInfo(&mut lii).as_bool() {
                let now = GetTickCount();
                let diff_ms = now.wrapping_sub(lii.dwTime);
                (diff_ms as f32 / 1000.0, lii.dwTime)
            } else {
                (0.0, 0)
            }
        };

        // Detect fast typing without any keyboard hook: input timestamp advances
        // repeatedly while the mouse cursor stays stationary.
        self.typing_burst_timer += dt;
        if self.typing_burst_timer > 1.5 {
            self.typing_burst_timer = 0.0;
            self.typing_burst_count = 0;
        }
        if input_tick != self.last_input_tick {
            let dx = (cursor.x - self.last_cursor.x).abs();
            let dy = (cursor.y - self.last_cursor.y).abs();
            if dx <= 2 && dy <= 2 {
                self.typing_burst_count += 1;
                if self.typing_burst_count >= 4 {
                    self.typing_active_timer = 2.5;
                }
            }
            self.last_input_tick = input_tick;
        }
        self.last_cursor = cursor;
        if self.typing_active_timer > 0.0 {
            self.typing_active_timer = (self.typing_active_timer - dt).max(0.0);
        }

        let desktop_focused = is_desktop_foreground(self_hwnd);
        let away_secs = (away_minutes.max(1) as f32) * 60.0;
        let mode = if idle_secs >= away_secs {
            ContextMode::Away
        } else if desktop_focused {
            ContextMode::DesktopActive
        } else {
            ContextMode::AppActive
        };

        let on_battery = unsafe {
            let mut sps = SYSTEM_POWER_STATUS::default();
            if GetSystemPowerStatus(&mut sps).is_ok() {
                sps.ACLineStatus == 0
            } else {
                false
            }
        };

        let local_hour = unsafe {
            let st = GetLocalTime();
            st.wHour
        };

        ContextSnapshot {
            mode,
            cursor,
            typing_fast: self.typing_active_timer > 0.0,
            on_battery,
            local_hour,
        }
    }
}

fn is_desktop_foreground(self_hwnd: HWND) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || fg == self_hwnd {
            return true;
        }
        let mut buf = [0u16; 64];
        let len = GetClassNameW(fg, &mut buf);
        let cls = String::from_utf16_lossy(&buf[..len as usize]);
        matches!(cls.as_str(), "Progman" | "WorkerW")
    }
}
