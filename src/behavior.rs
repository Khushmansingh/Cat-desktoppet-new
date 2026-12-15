//! Context-aware cat behavior state machine, needs, physics, and optional soft audio.

use crate::animation::AnimationPlayer;
use crate::config::{Config, PetMode};
use crate::input::{ContextMode, ContextSnapshot};
use crate::render::Overlay;
use crate::window::{
    get_foreground_window_top_edge, get_taskbar_info, get_virtual_screen_rect, monitor_work_at,
    TaskbarEdge,
};
use std::collections::VecDeque;
use windows::core::PCWSTR;
use windows::Win32::Foundation::RECT;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum CatState {
    Idle = 0,
    Walk,
    Run,
    Sit,
    Sleep,
    Jump,
    Play,
    Stretch,
    Eat,
    Drink,
    PlayBall,
    PlayString,
    PlayBox,
    SelfPlay,
    Groom,
    Relax,
    Dragged,
    Falling,
}

const STATE_COUNT: usize = 18;

impl CatState {
    pub fn anim_name(self) -> &'static str {
        match self {
            CatState::Idle => "idle_blink",
            CatState::Walk => "walk",
            CatState::Run => "run",
            CatState::Sit => "sit",
            CatState::Sleep => "sleep",
            CatState::Jump => "jump",
            CatState::Play => "play",
            CatState::Stretch => "stretch",
            CatState::Eat => "eat",
            CatState::Drink => "drink",
            CatState::PlayBall => "play_ball",
            CatState::PlayString => "play_string",
            CatState::PlayBox => "play_box",
            CatState::SelfPlay => "self_play",
            CatState::Groom => "groom",
            CatState::Relax => "relax",
            CatState::Dragged => "jump",
            CatState::Falling => "jump",
        }
    }

    pub fn is_moving(self) -> bool {
        matches!(self, CatState::Walk | CatState::Run | CatState::Jump | CatState::Falling)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToyKind {
    Ball,
    String,
    Box,
}

pub struct Needs {
    pub hunger: f32,    // 0..100
    pub thirst: f32,    // 0..100
    pub energy: f32,    // 0..100
    pub affection: f32, // 0..100
}

impl Default for Needs {
    fn default() -> Self {
        Self {
            hunger: 85.0,
            thirst: 85.0,
            energy: 90.0,
            affection: 80.0,
        }
    }
}

pub struct CatBrain {
    pub state: CatState,
    pub player: AnimationPlayer,
    pub x: f32,
    pub y: f32,
    pub vx: f32,
    pub vy: f32,
    pub flip_x: bool,
    pub overlay: Overlay,
    pub needs: Needs,
    pub active_toy: Option<ToyKind>,
    pub paused: bool,
    pub hidden_by_user: bool,

    dwell_remaining: f32,
    overlay_timer: f32,
    toy_timer: f32,
    target_x: Option<f32>,
    target_y: Option<f32>,
    chasing_cursor: bool,
    was_away_sleeping: bool,
    sleep_settled: bool,
    bounce_count: u8,
    drag_offset_x: i32,
    drag_offset_y: i32,
    cooldowns: [f32; STATE_COUNT],
    queue: VecDeque<CatState>,
    sound_buf: Vec<u8>,
}

impl CatBrain {
    pub fn new(win_size: i32) -> Self {
        let tb = get_taskbar_info();
        let work = monitor_work_at(tb.rect.left, tb.rect.top);
        let start_x = ((work.left + work.right) / 2 - win_size / 2) as f32;
        let start_y = Self::surface_y_for_rect(work, &tb.rect, tb.edge, tb.auto_hide, win_size) as f32;

        Self {
            state: CatState::Idle,
            player: AnimationPlayer::new("idle_blink"),
            x: start_x,
            y: start_y,
            vx: 0.0,
            vy: 0.0,
            flip_x: false,
            overlay: Overlay::None,
            needs: Needs::default(),
            active_toy: None,
            paused: false,
            hidden_by_user: false,
            dwell_remaining: 3.5,
            overlay_timer: 0.0,
            toy_timer: 0.0,
            target_x: None,
            target_y: None,
            chasing_cursor: false,
            was_away_sleeping: false,
            sleep_settled: false,
            bounce_count: 0,
            drag_offset_x: win_size / 2,
            drag_offset_y: win_size / 2,
            cooldowns: [0.0; STATE_COUNT],
            queue: VecDeque::new(),
            sound_buf: Vec::new(),
        }
    }

    fn surface_y_for_rect(
        work: RECT,
        tb_rect: &RECT,
        tb_edge: TaskbarEdge,
        auto_hide: bool,
        win_size: i32,
    ) -> i32 {
        // Align cat's foot baseline (~95% of frame height) with the taskbar top or work-area bottom.
        let foot_offset = (win_size as f32 * 0.95) as i32;
        if !auto_hide && tb_edge == TaskbarEdge::Bottom {
            tb_rect.top - foot_offset
        } else {
            work.bottom - foot_offset
        }
    }

    /// Nearest resting Y coordinate beneath `(cx, cy)` (either active window top edge,
    /// taskbar top, or monitor work-area bottom).
    fn nearest_floor_y(&self, win_size: i32, allow_window_edge: bool, self_hwnd: windows::Win32::Foundation::HWND) -> f32 {
        let cx = self.x as i32 + win_size / 2;
        let cy = self.y as i32 + win_size / 2;
        let work = monitor_work_at(cx, cy);
        let tb = get_taskbar_info();
        let foot_offset = (win_size as f32 * 0.95) as i32;

        if allow_window_edge {
            if let Some((wl, wt, wr)) = get_foreground_window_top_edge(self_hwnd) {
                if cx >= wl + 16 && cx <= wr - 16 {
                    let edge_y = (wt - foot_offset) as f32;
                    if (self.y - edge_y).abs() < 14.0 {
                        return edge_y;
                    }
                }
            }
        }

        Self::surface_y_for_rect(work, &tb.rect, tb.edge, tb.auto_hide, win_size) as f32
    }

    pub fn transition_to(&mut self, next: CatState, dwell: f32) {
        self.cooldowns[self.state as usize] = 6.0;
        self.state = next;
        self.dwell_remaining = dwell;
        self.sleep_settled = false;
        self.player.play(next.anim_name());
    }

    /// Transition smoothly using an intermediate pose when appropriate.
    pub fn transition_blended(&mut self, next: CatState, dwell: f32) {
        self.queue.clear();
        let mid = match (self.state, next) {
            (CatState::Sleep, s) if s != CatState::Sleep && s != CatState::Stretch => {
                Some(CatState::Stretch)
            }
            (CatState::Run, CatState::Sit) | (CatState::Run, CatState::Sleep) => {
                Some(CatState::Idle)
            }
            (CatState::Sit, CatState::Walk) | (CatState::Sit, CatState::Run) => {
                Some(CatState::Idle)
            }
            _ => None,
        };
        if let Some(m) = mid {
            self.queue.push_back(next);
            self.transition_to(m, 1.1);
        } else {
            self.transition_to(next, dwell);
        }
    }

    pub fn on_single_click(&mut self, cfg: &Config) {
        self.needs.affection = (self.needs.affection + 18.0).min(100.0);
        self.overlay = Overlay::Heart;
        self.overlay_timer = 1.8;
        self.chasing_cursor = false;
        self.target_x = None;
        self.transition_blended(CatState::Relax, 3.0);
        if cfg.sound_enabled {
            self.play_soft_sound(false, cfg.sound_volume);
        }
    }

    pub fn on_double_click(&mut self, cfg: &Config) {
        self.queue.clear();
        self.vy = -340.0;
        self.chasing_cursor = false;
        self.target_x = None;
        self.transition_to(CatState::Jump, 0.9);
        self.player.restart(CatState::Jump.anim_name());
        if cfg.sound_enabled {
            self.play_soft_sound(true, cfg.sound_volume);
        }
    }

    pub fn on_drag_start(&mut self, cursor_x: i32, cursor_y: i32) {
        self.queue.clear();
        self.drag_offset_x = cursor_x - self.x as i32;
        self.drag_offset_y = cursor_y - self.y as i32;
        self.vx = 0.0;
        self.vy = 0.0;
        self.chasing_cursor = false;
        self.target_x = None;
        self.transition_to(CatState::Dragged, 999.0);
    }

    pub fn on_drag_move(&mut self, cursor_x: i32, cursor_y: i32) {
        if self.state == CatState::Dragged {
            let new_x = (cursor_x - self.drag_offset_x) as f32;
            if (new_x - self.x).abs() > 1.0 {
                self.flip_x = new_x < self.x;
            }
            self.x = new_x;
            self.y = (cursor_y - self.drag_offset_y) as f32;
        }
    }

    pub fn on_drag_end(&mut self) {
        if self.state == CatState::Dragged {
            self.vy = 0.0;
            self.bounce_count = 0;
            self.transition_to(CatState::Falling, 10.0);
        }
    }

    pub fn feed(&mut self, cfg: &Config) {
        self.needs.hunger = 100.0;
        self.needs.thirst = 100.0;
        if cfg.enabled_behaviors.eat_drink {
            self.queue.clear();
            self.queue.push_back(CatState::Drink);
            self.transition_blended(CatState::Eat, 4.0);
        }
    }

    pub fn spawn_toy(&mut self, toy: Option<ToyKind>) {
        self.active_toy = toy;
        if let Some(t) = toy {
            self.toy_timer = 14.0;
            let s = match t {
                ToyKind::Ball => CatState::PlayBall,
                ToyKind::String => CatState::PlayString,
                ToyKind::Box => CatState::PlayBox,
            };
            self.transition_blended(s, 6.0);
        }
    }

    pub fn call_to_cursor(&mut self, cursor_x: i32, cursor_y: i32, win_size: i32) {
        self.queue.clear();
        self.hidden_by_user = false;
        self.paused = false;
        self.chasing_cursor = true;
        self.target_x = Some((cursor_x - win_size / 2) as f32);
        self.target_y = Some((cursor_y - win_size / 2) as f32);
        self.transition_to(CatState::Run, 4.0);
    }

    pub fn clamp_to_monitors(&mut self, win_size: i32) {
        let virt = get_virtual_screen_rect();
        let max_x = (virt.right - win_size).max(virt.left) as f32;
        let max_y = (virt.bottom - win_size).max(virt.top) as f32;
        self.x = self.x.clamp(virt.left as f32, max_x);
        self.y = self.y.clamp(virt.top as f32, max_y);
    }

    /// Step physics, needs, and finite state machine by `dt` seconds.
    pub fn update(
        &mut self,
        dt: f32,
        ctx: &ContextSnapshot,
        cfg: &Config,
        win_size: i32,
        self_hwnd: windows::Win32::Foundation::HWND,
    ) {
        if self.paused || self.hidden_by_user {
            return;
        }

        // Decay cooldowns & timers
        for cd in &mut self.cooldowns {
            if *cd > 0.0 {
                *cd = (*cd - dt).max(0.0);
            }
        }
        if self.overlay_timer > 0.0 {
            self.overlay_timer -= dt;
            if self.overlay_timer <= 0.0 {
                self.overlay = Overlay::None;
            }
        }
        if self.toy_timer > 0.0 {
            self.toy_timer -= dt;
            if self.toy_timer <= 0.0 {
                self.active_toy = None;
            }
        }

        // Slowly decay needs
        self.needs.hunger = (self.needs.hunger - 0.18 * dt).max(0.0);
        self.needs.thirst = (self.needs.thirst - 0.24 * dt).max(0.0);
        self.needs.affection = (self.needs.affection - 0.10 * dt).max(0.0);
        if self.state == CatState::Sleep {
            self.needs.energy = (self.needs.energy + 3.0 * dt).min(100.0);
        } else {
            self.needs.energy = (self.needs.energy - 0.12 * dt).max(0.0);
        }

        if self.state == CatState::Dragged {
            return;
        }

        let floor_y = self.nearest_floor_y(win_size, cfg.window_edge_walking, self_hwnd);

        // Gravity & falling (including upward jump impulse from floor)
        if self.state == CatState::Falling
            || (self.state == CatState::Jump && self.vy < 0.0)
            || (self.y < floor_y - 2.0 && !self.chasing_cursor)
        {
            self.vy += 1700.0 * dt;
            self.y += self.vy * dt;
            if self.y >= floor_y {
                self.y = floor_y;
                if self.state == CatState::Falling && self.bounce_count < 1 && self.vy > 220.0 {
                    self.vy = -self.vy * 0.28;
                    self.bounce_count += 1;
                } else {
                    self.vy = 0.0;
                    if self.state == CatState::Falling {
                        self.transition_to(CatState::Stretch, 1.4);
                    }
                }
            }
            self.clamp_to_monitors(win_size);
            return;
        }

        // Effective mode considering user override
        let eff_mode = match cfg.mode {
            PetMode::Auto => ctx.mode,
            PetMode::AlwaysTaskbar => ContextMode::AppActive,
            PetMode::AlwaysSleep => ContextMode::Away,
        };

        // Wake up from Away sleep when user returns
        if self.was_away_sleeping && eff_mode != ContextMode::Away {
            self.was_away_sleeping = false;
            self.sleep_settled = false;
            self.transition_to(CatState::Stretch, 1.6);
            self.queue.push_back(CatState::Idle);
            return;
        }

        // Typing awareness: stay calm and quiet while user types fast
        if ctx.typing_fast && eff_mode == ContextMode::AppActive {
            self.chasing_cursor = false;
            self.target_x = None;
            if self.state.is_moving() {
                self.transition_blended(CatState::Sit, 3.0);
            }
        }

        // Handle movement toward target with smooth velocity easing
        if let Some(tx) = self.target_x {
            let ty = self.target_y.unwrap_or(floor_y);
            let dx = tx - self.x;
            let dy = ty - self.y;
            let dist = (dx * dx + dy * dy).sqrt();

            if dist < 10.0 {
                self.target_x = None;
                self.target_y = None;
                self.vx = 0.0;
                if self.chasing_cursor {
                    self.chasing_cursor = false;
                    self.transition_to(CatState::Play, 1.8);
                } else {
                    self.transition_blended(CatState::Idle, 2.5);
                }
            } else {
                self.flip_x = dx < -1.0;
                let max_speed = if self.state == CatState::Run {
                    260.0 * cfg.chase_sensitivity.clamp(0.4, 2.0)
                } else {
                    115.0
                };
                // Ease down smoothly as the cat approaches the target
                let slow_factor = (dist / 45.0).clamp(0.35, 1.0);
                let desired_vx = (dx / dist) * max_speed * slow_factor;
                let desired_vy = if self.chasing_cursor {
                    (dy / dist) * max_speed * slow_factor
                } else {
                    0.0
                };
                let accel = (12.0 * dt).min(1.0);
                self.vx += (desired_vx - self.vx) * accel;
                self.vy = if self.chasing_cursor {
                    self.vy + (desired_vy - self.vy) * accel
                } else {
                    0.0
                };
                self.x += self.vx * dt;
                if self.chasing_cursor {
                    self.y += self.vy * dt;
                } else {
                    self.y = floor_y;
                }
                self.clamp_to_monitors(win_size);
            }
        } else {
            // Keep resting on floor and damp residual horizontal velocity
            self.vx = 0.0;
            self.y = floor_y;
        }

        // Dwell timer & state transitions
        self.dwell_remaining -= dt;
        if self.state == CatState::Sleep && eff_mode == ContextMode::Away && self.dwell_remaining <= 0.0 {
            self.sleep_settled = true;
            self.was_away_sleeping = true;
            return;
        }

        if self.dwell_remaining <= 0.0 || (self.player.finished && !matches!(self.state, CatState::Sleep)) {
            if let Some(queued) = self.queue.pop_front() {
                let dur = fastrand::f32() * 2.5 + 2.0;
                self.transition_to(queued, dur);
            } else {
                self.pick_next_state(eff_mode, ctx, cfg, win_size, self_hwnd);
            }
        }
    }

    fn pick_next_state(
        &mut self,
        mode: ContextMode,
        ctx: &ContextSnapshot,
        cfg: &Config,
        win_size: i32,
        self_hwnd: windows::Win32::Foundation::HWND,
    ) {
        if mode == ContextMode::Away {
            self.was_away_sleeping = true;
            self.transition_blended(CatState::Sleep, 4.0);
            return;
        }

        // Check needs first (subtle, never nagging)
        if cfg.enabled_behaviors.eat_drink {
            if self.needs.hunger < 25.0 && self.cooldowns[CatState::Eat as usize] <= 0.0 {
                self.needs.hunger = 95.0;
                self.transition_blended(CatState::Eat, 4.5);
                return;
            }
            if self.needs.thirst < 25.0 && self.cooldowns[CatState::Drink as usize] <= 0.0 {
                self.needs.thirst = 95.0;
                self.transition_blended(CatState::Drink, 4.5);
                return;
            }
        }

        // Desktop interactive mode: chase cursor when far/active
        if mode == ContextMode::DesktopActive && !ctx.typing_fast {
            let cx = (ctx.cursor.x - win_size / 2) as f32;
            let cy = (ctx.cursor.y - win_size / 2) as f32;
            let dist = ((cx - self.x).powi(2) + (cy - self.y).powi(2)).sqrt();
            let chase_chance = (0.45 * cfg.chase_sensitivity).clamp(0.1, 0.85);

            if dist > 60.0 && fastrand::f32() < chase_chance {
                self.chasing_cursor = true;
                self.target_x = Some(cx);
                self.target_y = Some(cy);
                let move_state = if dist > 260.0 && cfg.enabled_behaviors.run {
                    CatState::Run
                } else {
                    CatState::Walk
                };
                self.transition_to(move_state, 4.5);
                return;
            }
        }

        // Time-of-day sleepiness factor
        let is_late_night = ctx.local_hour >= 23 || ctx.local_hour <= 5;
        let act = cfg.activity_level.clamp(0.2, 2.0);

        let mut candidates: Vec<(CatState, f32)> = vec![(CatState::Idle, 2.0)];
        if cfg.enabled_behaviors.sit {
            candidates.push((CatState::Sit, 2.2));
        }
        if cfg.enabled_behaviors.walk {
            candidates.push((CatState::Walk, 2.4 * act));
        }
        if cfg.enabled_behaviors.groom {
            candidates.push((CatState::Groom, 1.6));
        }
        if cfg.enabled_behaviors.stretch {
            candidates.push((CatState::Stretch, 1.1));
        }
        if cfg.enabled_behaviors.relax {
            candidates.push((CatState::Relax, if is_late_night { 3.2 } else { 1.5 }));
        }
        if cfg.enabled_behaviors.sleep && (is_late_night || self.needs.energy < 35.0) {
            candidates.push((CatState::Sleep, if is_late_night { 4.5 } else { 2.0 }));
        }
        if cfg.enabled_behaviors.toys {
            candidates.push((CatState::SelfPlay, 1.5 * act));
            candidates.push((CatState::PlayBall, 1.1 * act));
            candidates.push((CatState::PlayString, 0.9 * act));
            candidates.push((CatState::PlayBox, 0.9 * act));
        }

        // Filter out states on cooldown
        candidates.retain(|(s, _)| self.cooldowns[*s as usize] <= 0.0 && *s != self.state);
        if candidates.is_empty() {
            candidates.push((CatState::Idle, 1.0));
        }

        let total: f32 = candidates.iter().map(|(_, w)| *w).sum();
        let mut r = fastrand::f32() * total;
        let mut chosen = candidates[0].0;
        for (s, w) in &candidates {
            r -= *w;
            if r <= 0.0 {
                chosen = *s;
                break;
            }
        }

        let dwell = 2.5 + fastrand::f32() * 4.0;
        if chosen == CatState::Walk {
            let work = monitor_work_at(self.x as i32 + win_size / 2, self.y as i32 + win_size / 2);
            let mut min_x = work.left as f32;
            let mut max_x = (work.right - win_size).max(work.left) as f32;
            let mut target_y = self.nearest_floor_y(win_size, false, self_hwnd);

            // Optionally walk along active window title bar
            if mode == ContextMode::AppActive
                && cfg.window_edge_walking
                && fastrand::f32() < 0.25
            {
                if let Some((wl, wt, wr)) = get_foreground_window_top_edge(self_hwnd) {
                    min_x = wl as f32;
                    max_x = (wr - win_size).max(wl) as f32;
                    let foot_offset = (win_size as f32 * 0.95) as i32;
                    target_y = (wt - foot_offset) as f32;
                }
            }

            let span = (max_x - min_x).max(40.0);
            let tx = min_x + fastrand::f32() * span;
            self.target_x = Some(tx);
            self.target_y = Some(target_y);
            self.chasing_cursor = false;
        }

        self.transition_blended(chosen, dwell);
    }

    /// Adaptive timer interval in milliseconds, or `None` when sleeping to suspend timer (~0% CPU).
    pub fn recommended_interval_ms(&self, on_battery: bool, battery_saver: bool) -> Option<u32> {
        if self.paused || self.hidden_by_user {
            return None;
        }
        if self.state == CatState::Sleep && self.sleep_settled {
            return None;
        }
        let base_ms = if self.state == CatState::Dragged || self.state.is_moving() {
            16 // Exact 60 FPS via high-resolution waitable timer
        } else if matches!(self.state, CatState::Idle | CatState::Sit | CatState::Sleep) {
            80 // ~12.5 FPS for calm idle/sit/sleep clips
        } else {
            25 // 40 FPS so 8-14 FPS action clips play with zero stutter
        };
        if on_battery && battery_saver && self.state != CatState::Dragged {
            Some((base_ms as f32 * 1.45) as u32)
        } else {
            Some(base_ms)
        }
    }

    /// Synthesize a tiny soft purr or meow WAV in memory and play asynchronously.
    fn play_soft_sound(&mut self, is_meow: bool, volume: f32) {
        let sample_rate = 11025u32;
        let dur_ms = if is_meow { 280 } else { 360 };
        let num_samples = (sample_rate * dur_ms / 1000) as usize;
        let data_bytes = (num_samples * 2) as u32;
        let vol = (volume.clamp(0.0, 1.0) * 4500.0) as f32;

        self.sound_buf.clear();
        self.sound_buf.reserve(44 + data_bytes as usize);
        // RIFF/WAVE PCM 16-bit mono header
        self.sound_buf.extend_from_slice(b"RIFF");
        self.sound_buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
        self.sound_buf.extend_from_slice(b"WAVEfmt ");
        self.sound_buf.extend_from_slice(&16u32.to_le_bytes());
        self.sound_buf.extend_from_slice(&1u16.to_le_bytes()); // PCM
        self.sound_buf.extend_from_slice(&1u16.to_le_bytes()); // mono
        self.sound_buf.extend_from_slice(&sample_rate.to_le_bytes());
        self.sound_buf.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        self.sound_buf.extend_from_slice(&2u16.to_le_bytes());
        self.sound_buf.extend_from_slice(&16u16.to_le_bytes());
        self.sound_buf.extend_from_slice(b"data");
        self.sound_buf.extend_from_slice(&data_bytes.to_le_bytes());

        for i in 0..num_samples {
            let t = i as f32 / sample_rate as f32;
            let env = (std::f32::consts::PI * (i as f32 / num_samples as f32)).sin();
            let sample = if is_meow {
                let freq = 520.0 + 180.0 * (t * 6.0).sin();
                (2.0 * std::f32::consts::PI * freq * t).sin() * env * vol
            } else {
                let purr = (2.0 * std::f32::consts::PI * 26.0 * t).sin().abs();
                (2.0 * std::f32::consts::PI * 110.0 * t).sin() * purr * env * vol * 0.6
            };
            self.sound_buf
                .extend_from_slice(&(sample as i16).to_le_bytes());
        }

        unsafe {
            let _ = PlaySoundW(
                PCWSTR(self.sound_buf.as_ptr() as *const u16),
                None,
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{HWND, POINT};

    fn test_ctx(mode: ContextMode) -> ContextSnapshot {
        ContextSnapshot {
            mode,
            cursor: POINT { x: 400, y: 400 },
            typing_fast: false,
            on_battery: false,
            local_hour: 14,
        }
    }

    #[test]
    fn single_click_pets_and_shows_heart() {
        let mut brain = CatBrain::new(128);
        brain.needs.affection = 50.0;
        let cfg = Config::default();
        brain.on_single_click(&cfg);
        assert_eq!(brain.overlay, Overlay::Heart);
        assert!(brain.needs.affection > 60.0);
        assert_eq!(brain.state, CatState::Relax);
    }

    #[test]
    fn double_click_jumps_above_floor_and_lands() {
        let mut brain = CatBrain::new(128);
        let cfg = Config::default();
        let ctx = test_ctx(ContextMode::AppActive);
        let start_y = brain.y;

        brain.on_double_click(&cfg);
        assert_eq!(brain.state, CatState::Jump);
        assert!(brain.vy < 0.0);

        let mut min_y = start_y;
        for _ in 0..60 {
            brain.update(0.016, &ctx, &cfg, 128, HWND::default());
            min_y = min_y.min(brain.y);
        }
        assert!(min_y < start_y - 10.0, "cat should arc upward from {start_y}, min_y={min_y}");
        assert!((brain.y - start_y).abs() < 2.0, "cat should land near {start_y}, got {}", brain.y);
    }

    #[test]
    fn drag_and_drop_applies_gravity_and_stretches() {
        let mut brain = CatBrain::new(128);
        let cfg = Config::default();
        let ctx = test_ctx(ContextMode::AppActive);
        let floor_y = brain.y;

        brain.on_drag_start(brain.x as i32 + 64, brain.y as i32 + 64);
        assert_eq!(brain.state, CatState::Dragged);
        brain.on_drag_move(brain.x as i32 + 64, (floor_y - 250.0) as i32 + 64);
        assert!(brain.y < floor_y - 200.0);

        brain.on_drag_end();
        assert_eq!(brain.state, CatState::Falling);

        for _ in 0..120 {
            brain.update(0.016, &ctx, &cfg, 128, HWND::default());
        }
        assert!((brain.y - floor_y).abs() < 2.0);
        assert_ne!(brain.state, CatState::Falling);
    }

    #[test]
    fn away_mode_sleeps_and_wakes_smoothly() {
        let mut brain = CatBrain::new(128);
        let cfg = Config::default();
        let away = test_ctx(ContextMode::Away);

        for _ in 0..40 {
            brain.update(0.25, &away, &cfg, 128, HWND::default());
        }
        assert_eq!(brain.state, CatState::Sleep);
        assert_eq!(brain.recommended_interval_ms(false, true), None);

        let active = test_ctx(ContextMode::DesktopActive);
        brain.update(0.1, &active, &cfg, 128, HWND::default());
        assert_eq!(brain.state, CatState::Stretch);
        assert!(brain.recommended_interval_ms(false, true).is_some());
    }

    #[test]
    fn feed_and_toys_trigger_expected_states() {
        let mut brain = CatBrain::new(128);
        let cfg = Config::default();
        brain.feed(&cfg);
        assert_eq!(brain.state, CatState::Eat);

        brain.spawn_toy(Some(ToyKind::Ball));
        assert_eq!(brain.state, CatState::PlayBall);
        brain.spawn_toy(Some(ToyKind::String));
        assert_eq!(brain.state, CatState::PlayString);
        brain.spawn_toy(Some(ToyKind::Box));
        assert_eq!(brain.state, CatState::PlayBox);
        brain.spawn_toy(None);
        assert_eq!(brain.active_toy, None);
    }
}
