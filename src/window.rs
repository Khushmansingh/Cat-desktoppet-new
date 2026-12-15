//! Win32 layered window, DPI/multi-monitor geometry, taskbar detection,
//! fullscreen/DND detection, and message dispatch.

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, ScreenToClient, MONITORINFO,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::{
    SHAppBarMessage, SHQueryUserNotificationState, ABM_GETSTATE, ABM_GETTASKBARPOS, ABS_AUTOHIDE,
    APPBARDATA, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_QUIET_TIME,
    QUNS_RUNNING_D3D_FULL_SCREEN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindowVisible,
    PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetWindowLongPtrW, ShowWindow,
    CS_DBLCLKS, GWLP_USERDATA, HTCLIENT, HTTRANSPARENT, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND,
    SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_COMMAND, WM_DESTROY, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_HOTKEY,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCHITTEST,
    WM_POWERBROADCAST, WM_RBUTTONUP, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

pub const WM_TRAY_ICON: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskbarEdge {
    Left,
    Top,
    Right,
    Bottom,
}

#[derive(Clone, Copy, Debug)]
pub struct TaskbarInfo {
    pub rect: RECT,
    pub edge: TaskbarEdge,
    pub auto_hide: bool,
}

/// Events emitted by the window procedure to the main loop / behavior engine.
#[derive(Clone, Debug)]
pub enum WindowEvent {
    SingleClick,
    DoubleClick,
    DragStart(i32, i32),
    DragMove(i32, i32),
    DragEnd,
    ContextMenu(i32, i32),
    TrayCommand(u16),
    TrayLeftClick,
    HotkeyPressed,
    DisplayChanged,
    DpiChanged(u32),
    PowerSuspend,
    PowerResume,
    TaskbarRestarted,
}

pub struct WindowState {
    pub events: Vec<WindowEvent>,
    pub taskbar_created_msg: u32,
    pub alpha_hit_fn: Box<dyn Fn(i32, i32) -> u8>,
    dragging: bool,
    drag_moved: bool,
    down_screen: POINT,
}

pub fn enable_per_monitor_dpi_v2() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Create the single transparent, always-on-top, non-activating layered window.
pub fn create_pet_window(
    initial_size: i32,
    alpha_hit_fn: Box<dyn Fn(i32, i32) -> u8>,
) -> Result<(HWND, Box<WindowState>), String> {
    let class_name = to_wide_null("TabbyDesktopPetWindowClass");
    let title = to_wide_null("TabbyPet");
    let taskbar_msg_name = to_wide_null("TaskbarCreated");

    unsafe {
        let taskbar_created_msg = RegisterWindowMessageW(PCWSTR(taskbar_msg_name.as_ptr()));

        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err("RegisterClassExW failed".to_string());
        }

        let state = Box::new(WindowState {
            events: Vec::new(),
            taskbar_created_msg,
            alpha_hit_fn,
            dragging: false,
            drag_moved: false,
            down_screen: POINT::default(),
        });

        let ex_style = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(
            ex_style,
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            100,
            100,
            initial_size,
            initial_size,
            HWND::default(),
            None,
            None,
            None,
        )
        .map_err(|e| format!("CreateWindowExW failed: {e}"))?;

        let state_ptr = &*state as *const WindowState as isize;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr);
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);

        Ok((hwnd, state))
    }
}

pub fn set_window_visible(hwnd: HWND, visible: bool) {
    unsafe {
        let _ = ShowWindow(hwnd, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

pub fn get_window_dpi(hwnd: HWND) -> u32 {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        if dpi == 0 { 96 } else { dpi }
    }
}

pub fn get_virtual_screen_rect() -> RECT {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
        RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        }
    }
}

/// Return the work area of the monitor containing `(x, y)`.
pub fn monitor_work_at(x: i32, y: i32) -> RECT {
    unsafe {
        let hmon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(hmon, &mut info).as_bool() {
            info.rcWork
        } else {
            get_virtual_screen_rect()
        }
    }
}

/// Query Windows taskbar position, edge, and auto-hide flag.
pub fn get_taskbar_info() -> TaskbarInfo {
    unsafe {
        let mut abd = APPBARDATA {
            cbSize: std::mem::size_of::<APPBARDATA>() as u32,
            ..Default::default()
        };
        let ok = SHAppBarMessage(ABM_GETTASKBARPOS, &mut abd);
        let state = SHAppBarMessage(ABM_GETSTATE, &mut abd);
        let auto_hide = (state & ABS_AUTOHIDE as usize) != 0;

        let edge = match abd.uEdge {
            0 => TaskbarEdge::Left,
            1 => TaskbarEdge::Top,
            2 => TaskbarEdge::Right,
            _ => TaskbarEdge::Bottom,
        };

        if ok != 0 {
            TaskbarInfo {
                rect: abd.rc,
                edge,
                auto_hide,
            }
        } else {
            let work = monitor_work_at(0, 0);
            TaskbarInfo {
                rect: RECT {
                    left: work.left,
                    top: work.bottom,
                    right: work.right,
                    bottom: work.bottom + 40,
                },
                edge: TaskbarEdge::Bottom,
                auto_hide: false,
            }
        }
    }
}

/// Returns true if a fullscreen app/game or Windows Do Not Disturb / Quiet Time is active.
pub fn is_fullscreen_or_dnd() -> bool {
    unsafe {
        let Ok(state) = SHQueryUserNotificationState() else {
            return false;
        };
        if matches!(
            state,
            QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE | QUNS_QUIET_TIME
        ) {
            return true;
        }
        if state == QUNS_BUSY {
            // Confirm a non-shell foreground window actually covers the full monitor.
            let fg = GetForegroundWindow();
            if fg.0.is_null() || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
                return false;
            }
            let mut cls = [0u16; 64];
            let len = GetClassNameW(fg, &mut cls);
            let name = String::from_utf16_lossy(&cls[..len as usize]);
            if matches!(
                name.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ) {
                return false;
            }
            let mut rc = RECT::default();
            if GetWindowRect(fg, &mut rc).is_err() {
                return false;
            }
            let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTOPRIMARY);
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                let m = mi.rcMonitor;
                return rc.left <= m.left
                    && rc.top <= m.top
                    && rc.right >= m.right
                    && rc.bottom >= m.bottom;
            }
        }
        false
    }
}

/// Returns the `(left, top, right)` of the active window's top edge if it is a
/// normal visible non-maximized app window suitable for title-bar walking.
pub fn get_foreground_window_top_edge(self_hwnd: HWND) -> Option<(i32, i32, i32)> {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() || fg == self_hwnd || !IsWindowVisible(fg).as_bool() || IsIconic(fg).as_bool() {
            return None;
        }
        let mut cls = [0u16; 64];
        let len = GetClassNameW(fg, &mut cls);
        let name = String::from_utf16_lossy(&cls[..len as usize]);
        if matches!(
            name.as_str(),
            "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
        ) {
            return None;
        }
        let mut rc = RECT::default();
        if GetWindowRect(fg, &mut rc).is_err() {
            return None;
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w < 220 || h < 120 || rc.top < 20 {
            return None;
        }
        Some((rc.left, rc.top, rc.right))
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *ptr;

    if msg == state.taskbar_created_msg && state.taskbar_created_msg != 0 {
        state.events.push(WindowEvent::TaskbarRestarted);
        return LRESULT(0);
    }

    match msg {
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut pt = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut pt);
            if (state.alpha_hit_fn)(pt.x, pt.y) > 16 {
                LRESULT(HTCLIENT as isize)
            } else {
                LRESULT(HTTRANSPARENT as isize)
            }
        }
        WM_LBUTTONDOWN => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            state.dragging = true;
            state.drag_moved = false;
            state.down_screen = pt;
            SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            if state.dragging {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let dx = pt.x - state.down_screen.x;
                let dy = pt.y - state.down_screen.y;
                if !state.drag_moved && (dx * dx + dy * dy) > 16 {
                    state.drag_moved = true;
                    state.events.push(WindowEvent::DragStart(pt.x, pt.y));
                } else if state.drag_moved {
                    state.events.push(WindowEvent::DragMove(pt.x, pt.y));
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            if state.dragging {
                state.dragging = false;
                let _ = ReleaseCapture();
                if state.drag_moved {
                    state.events.push(WindowEvent::DragEnd);
                } else {
                    state.events.push(WindowEvent::SingleClick);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            state.dragging = false;
            let _ = ReleaseCapture();
            state.events.push(WindowEvent::DoubleClick);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            state.events.push(WindowEvent::ContextMenu(pt.x, pt.y));
            LRESULT(0)
        }
        WM_TRAY_ICON => {
            let notif = (lparam.0 & 0xFFFF) as u32;
            if notif == WM_RBUTTONUP {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                state.events.push(WindowEvent::ContextMenu(pt.x, pt.y));
            } else if notif == WM_LBUTTONUP || notif == WM_LBUTTONDBLCLK {
                state.events.push(WindowEvent::TrayLeftClick);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let cmd_id = (wparam.0 & 0xFFFF) as u16;
            state.events.push(WindowEvent::TrayCommand(cmd_id));
            LRESULT(0)
        }
        WM_HOTKEY => {
            state.events.push(WindowEvent::HotkeyPressed);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            state.events.push(WindowEvent::DisplayChanged);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as u32;
            state.events.push(WindowEvent::DpiChanged(dpi));
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            match wparam.0 as u32 {
                PBT_APMSUSPEND => state.events.push(WindowEvent::PowerSuspend),
                PBT_APMRESUMEAUTOMATIC => state.events.push(WindowEvent::PowerResume),
                _ => {}
            }
            LRESULT(1)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
