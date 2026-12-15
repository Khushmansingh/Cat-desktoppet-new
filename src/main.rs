#![windows_subsystem = "windows"]

mod animation;
mod atlas;
mod behavior;
mod config;
mod input;
mod render;
mod tray;
mod window;

use animation::AnimationSet;
use atlas::Atlas;
use behavior::{CatBrain, ToyKind};
use config::{is_run_at_startup_enabled, set_run_at_startup, Config, PetMode, PetSize};
use input::ContextSensor;
use render::Renderer;
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;
use tray::{
    TrayIcon, CMD_DND, CMD_FEED, CMD_MODE_AUTO, CMD_MODE_SLEEP, CMD_MODE_TASKBAR, CMD_PAUSE_RESUME,
    CMD_QUIT, CMD_SIZE_LARGE, CMD_SIZE_MEDIUM, CMD_SIZE_SMALL, CMD_SOUND_TOGGLE,
    CMD_STARTUP_TOGGLE, CMD_TOY_BALL, CMD_TOY_BOX, CMD_TOY_CLEAR, CMD_TOY_STRING,
};
use window::{
    create_pet_window, enable_per_monitor_dpi_v2, get_window_dpi, is_fullscreen_or_dnd,
    set_window_visible, to_wide_null, WindowEvent,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HWND};
use windows::Win32::System::Threading::{
    CreateMutexW, CreateWaitableTimerExW, SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
    INFINITE, TIMER_ALL_ACCESS,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, DispatchMessageW, GetCursorPos, MsgWaitForMultipleObjects, PeekMessageW,
    TranslateMessage, MSG, PM_REMOVE, QS_ALLINPUT, WM_QUIT,
};

const HOTKEY_ID: i32 = 1;

fn parse_hotkey(spec: &str) -> (HOT_KEY_MODIFIERS, u32) {
    let mut mods = MOD_NOREPEAT;
    let mut vk = b'C' as u32;
    for part in spec.split('+') {
        match part.trim().to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" | "super" => mods |= MOD_WIN,
            k if k.len() == 1 => {
                let ch = k.as_bytes()[0].to_ascii_uppercase();
                if ch.is_ascii_alphanumeric() {
                    vk = ch as u32;
                }
            }
            _ => {}
        }
    }
    (mods, vk)
}

fn target_win_size(cfg: &Config, dpi: u32) -> u32 {
    let base = 128.0 * cfg.effective_scale() * (dpi as f32 / 96.0);
    (base.round() as u32).clamp(48, 384)
}

fn main() {
    // 1. Single-instance guard
    let mutex_name = to_wide_null("Local\\TabbyDesktopPetSingleInstanceMutex");
    let mutex = unsafe { CreateMutexW(None, true, PCWSTR(mutex_name.as_ptr())) };
    if let Ok(handle) = mutex {
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                let _ = CloseHandle(handle);
            }
            return;
        }
    }

    // 2. Per-Monitor V2 DPI awareness
    enable_per_monitor_dpi_v2();

    // 3. Load config, pre-baked atlas, and animations.toml
    let mut cfg = Config::load();
    let atlas = match Atlas::load() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("Failed to load sprite atlas: {e}");
            return;
        }
    };
    let anims = AnimationSet::load();

    // 4. Create single layered window & reusable DIB renderer
    let initial_size = target_win_size(&cfg, 96);
    let renderer = Rc::new(RefCell::new(match Renderer::new(initial_size) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("Renderer init failed: {e}");
            return;
        }
    }));

    let hit_renderer = Rc::clone(&renderer);
    let (hwnd, mut win_state) = match create_pet_window(
        initial_size as i32,
        Box::new(move |lx, ly| hit_renderer.borrow().alpha_at(lx, ly)),
    ) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("Window init failed: {e}");
            return;
        }
    };

    let mut current_dpi = get_window_dpi(hwnd);
    let mut tray = TrayIcon::new(hwnd).ok();

    // 5. Register global hotkey (default Ctrl+Alt+C)
    let (hk_mods, hk_vk) = parse_hotkey(&cfg.hotkey);
    unsafe {
        let _ = RegisterHotKey(hwnd, HOTKEY_ID, hk_mods, hk_vk);
    }

    // 6. Initialize sensor, brain & high-resolution waitable timer (1ms precision on Win10/11)
    let mut sensor = ContextSensor::new();
    let mut brain = CatBrain::new(initial_size as i32);
    let mut last_tick = Instant::now();
    let mut was_visible = true;
    let mut system_suspended = false;
    let hi_res_timer = unsafe {
        CreateWaitableTimerExW(
            None,
            None,
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
        .ok()
    };

    // 7. Adaptive event-driven message loop (no busy loop)
    'main_loop: loop {
        let now = Instant::now();
        let dt = (now - last_tick).as_secs_f32().clamp(0.001, 0.05);
        last_tick = now;

        // Drain Win32 messages
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    break 'main_loop;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        let win_size = target_win_size(&cfg, current_dpi);

        // Process high-level window & tray events
        for ev in win_state.events.drain(..) {
            match ev {
                WindowEvent::SingleClick => brain.on_single_click(&cfg),
                WindowEvent::DoubleClick => brain.on_double_click(&cfg),
                WindowEvent::DragStart(cx, cy) => brain.on_drag_start(cx, cy),
                WindowEvent::DragMove(cx, cy) => brain.on_drag_move(cx, cy),
                WindowEvent::DragEnd => brain.on_drag_end(),
                WindowEvent::ContextMenu(mx, my) => {
                    if let Some(t) = &tray {
                        t.show_menu(mx, my, brain.paused, &cfg);
                    }
                }
                WindowEvent::TrayLeftClick => {
                    brain.hidden_by_user = !brain.hidden_by_user;
                    renderer.borrow_mut().invalidate_cache();
                }
                WindowEvent::HotkeyPressed => {
                    let mut pt = windows::Win32::Foundation::POINT::default();
                    unsafe {
                        let _ = GetCursorPos(&mut pt);
                    }
                    brain.call_to_cursor(pt.x, pt.y, win_size as i32);
                    renderer.borrow_mut().invalidate_cache();
                }
                WindowEvent::DisplayChanged => {
                    brain.clamp_to_monitors(win_size as i32);
                    renderer.borrow_mut().invalidate_cache();
                }
                WindowEvent::DpiChanged(dpi) => {
                    current_dpi = dpi;
                    renderer.borrow_mut().invalidate_cache();
                }
                WindowEvent::PowerSuspend => {
                    system_suspended = true;
                }
                WindowEvent::PowerResume => {
                    system_suspended = false;
                    last_tick = Instant::now();
                    renderer.borrow_mut().invalidate_cache();
                }
                WindowEvent::TaskbarRestarted => {
                    if let Some(t) = &tray {
                        let _ = t.add();
                    }
                }
                WindowEvent::TrayCommand(cmd) => match cmd {
                    CMD_PAUSE_RESUME => brain.paused = !brain.paused,
                    CMD_DND => {
                        cfg.do_not_disturb = !cfg.do_not_disturb;
                        let _ = cfg.save();
                    }
                    CMD_FEED => brain.feed(&cfg),
                    CMD_TOY_BALL => brain.spawn_toy(Some(ToyKind::Ball)),
                    CMD_TOY_STRING => brain.spawn_toy(Some(ToyKind::String)),
                    CMD_TOY_BOX => brain.spawn_toy(Some(ToyKind::Box)),
                    CMD_TOY_CLEAR => brain.spawn_toy(None),
                    CMD_MODE_AUTO => {
                        cfg.mode = PetMode::Auto;
                        let _ = cfg.save();
                    }
                    CMD_MODE_TASKBAR => {
                        cfg.mode = PetMode::AlwaysTaskbar;
                        let _ = cfg.save();
                    }
                    CMD_MODE_SLEEP => {
                        cfg.mode = PetMode::AlwaysSleep;
                        let _ = cfg.save();
                    }
                    CMD_SIZE_SMALL => {
                        cfg.size = PetSize::Small;
                        cfg.scale = 0.0;
                        let _ = cfg.save();
                        renderer.borrow_mut().invalidate_cache();
                    }
                    CMD_SIZE_MEDIUM => {
                        cfg.size = PetSize::Medium;
                        cfg.scale = 0.0;
                        let _ = cfg.save();
                        renderer.borrow_mut().invalidate_cache();
                    }
                    CMD_SIZE_LARGE => {
                        cfg.size = PetSize::Large;
                        cfg.scale = 0.0;
                        let _ = cfg.save();
                        renderer.borrow_mut().invalidate_cache();
                    }
                    CMD_SOUND_TOGGLE => {
                        cfg.sound_enabled = !cfg.sound_enabled;
                        let _ = cfg.save();
                    }
                    CMD_STARTUP_TOGGLE => {
                        let enabled = is_run_at_startup_enabled();
                        let _ = set_run_at_startup(!enabled);
                    }
                    CMD_QUIT => break 'main_loop,
                    _ => {}
                },
            }
        }

        // Check fullscreen / DND / user-hide visibility
        let dnd_or_fullscreen = cfg.do_not_disturb || is_fullscreen_or_dnd();
        let should_show = !brain.hidden_by_user && !dnd_or_fullscreen && !system_suspended;
        if should_show != was_visible {
            set_window_visible(hwnd, should_show);
            was_visible = should_show;
            if should_show {
                renderer.borrow_mut().invalidate_cache();
            }
        }

        // Sample context & step behavior + animation
        let ctx = sensor.sample(hwnd, dt, cfg.idle_away_minutes);
        if should_show {
            brain.update(dt, &ctx, &cfg, win_size as i32, hwnd);
            let speed_mult = if ctx.on_battery && cfg.battery_saver {
                0.8
            } else {
                1.0
            };
            let (frame_idx, _fps) = brain.player.update(&anims, dt, speed_mult);
            renderer.borrow_mut().draw(
                hwnd,
                &atlas,
                frame_idx,
                brain.flip_x,
                brain.overlay,
                brain.x.round() as i32,
                brain.y.round() as i32,
                win_size,
                true,
            );
        }

        // Adaptive sleep/wait using high-res waitable timer for exact frame pacing:
        // - INFINITE when manually paused/hidden/DND/suspended (wakes on tray/hotkey/OS event)
        // - 1000 ms when auto-hidden for fullscreen or deeply asleep (~0% CPU)
        // - 16-80 ms when actively animating
        let wait_ms =
            if brain.hidden_by_user || brain.paused || cfg.do_not_disturb || system_suspended {
                INFINITE
            } else if !should_show {
                1000
            } else {
                brain
                    .recommended_interval_ms(ctx.on_battery, cfg.battery_saver)
                    .unwrap_or(1000)
            };

        unsafe {
            if wait_ms == INFINITE {
                let _ = MsgWaitForMultipleObjects(None, false, INFINITE, QS_ALLINPUT);
            } else if let Some(timer) = hi_res_timer {
                let due_100ns = -(wait_ms as i64 * 10_000);
                let _ = SetWaitableTimer(timer, &due_100ns, 0, None, None, false);
                let handles = [timer];
                let _ = MsgWaitForMultipleObjects(Some(&handles), false, INFINITE, QS_ALLINPUT);
            } else {
                let _ = MsgWaitForMultipleObjects(None, false, wait_ms, QS_ALLINPUT);
            }
        }
    }

    // Cleanup
    drop(tray.take());
    if let Some(timer) = hi_res_timer {
        unsafe {
            let _ = CloseHandle(timer);
        }
    }
    unsafe {
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
        let _ = DestroyWindow(hwnd);
    }
    if let Ok(handle) = mutex {
        unsafe {
            let _ = CloseHandle(handle);
        }
    }
}
