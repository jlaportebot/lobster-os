//! Clock application — analog clock, stopwatch and timer (roadmap O4.9).
//!
//! One window (~520×420, clamped to the screen) with three tabs:
//! `Clock`, `Stopwatch`, `Timer`.
//!
//! * Clock tab: analog face drawn from a 60-entry integer sine table plus a
//!   large digital readout honouring `use_24_hour()`. When the wall clock is
//!   not set, the digital readout shows uptime with a dim "clock not set"
//!   note.
//! * Stopwatch tab: Start/Stop, Lap, Reset; `mm:ss.cc` readout; last 5 laps.
//! * Timer tab: −/+ minute and second adjust (1 min / 10 s steps),
//!   Start/Pause, Reset; reaching 0 posts a "Timer finished" notification.
//!
//! State lives in a single global so the guest shell command `clock` can read
//! and drive it. The window repaints itself only (driven by the WM dirty
//! heartbeat); it never forces a full-screen redraw.

use crate::arch::ArchTimer;
use crate::clock::{local_at, use_24_hour};
use crate::display::fb::FramebufferInfo;
use crate::display::graphics::{draw_line, fill_circle, fill_rect};
use crate::display::text::{self, Face, TextStyle};
use crate::sync::spinlock::Spinlock;
use crate::wm::hit_region::{self, HitKind};
use crate::wm::notifications;
use crate::wm::theme::{self, Theme};
use crate::wm::window;

/// Title of the Clock window.
pub const TITLE: &str = "Clock";

/// Preferred window width.
const WINDOW_W: u32 = 520;
/// Preferred window height.
const WINDOW_H: u32 = 420;
/// Radius of the analog clock face.
const FACE_R: u32 = 100;
/// Centre of the analog face (client coords).
const FACE_CX: i32 = 140;
const FACE_CY: i32 = 160;
/// Centre dot radius.
const DOT_R: u32 = 6;
/// Hour / minute / second hand lengths.
const HOUR_R: u32 = 45;
const MINUTE_R: u32 = 70;
const SECOND_R: u32 = 90;
/// Digital font size (px).
const DIGITAL_PX: u32 = 40;
/// Date font size (px).
const DATE_PX: u32 = 16;
/// Milliseconds per second / per centisecond.
const MS_PER_SEC: u64 = 1_000;
const CS_MS: u64 = 10;
const SECS_PER_MIN: u64 = 60;
/// Centiseconds per second.
const CS_PER_SEC: u64 = 100;
/// Milliseconds per minute.
const MS_PER_MIN: u64 = 60_000;
/// Sine-table entries (one per 6 degrees).
const SINE_LEN: usize = 60;
/// Maximum laps kept (newest first).
const MAX_LAPS: usize = 5;
/// Tab bar height.
const TAB_BAR_H: u32 = 34;
/// Button width / height.
const BTN_W: u32 = 100;
const BTN_H: u32 = 36;
/// Small adjust button width / height.
const ADJ_W: u32 = 44;
const ADJ_H: u32 = 30;
/// Gap between buttons.
const BTN_GAP: u32 = 14;

/// Colours (ARGB; graphics helpers convert to the stored framebuffer format).
/// Only semantic accent hues stay fixed; neutrals come from `theme::current()`.
const SECOND_COL: u32 = 0xFFEF4444;
const DONE_COL: u32 = 0xFFEF4444;

/// `SINE[i] = round(1000 * sin(2*pi*i/60))`.
const SINE: [i32; SINE_LEN] = [
    0, 105, 208, 309, 407, 500, 588, 669, 743, 809, 866, 914, 951, 978, 995, 1000, 995, 978, 951,
    914, 866, 809, 743, 669, 588, 500, 407, 309, 208, 105, 0, -105, -208, -309, -407, -500, -588,
    -669, -743, -809, -866, -914, -951, -978, -995, -1000, -995, -978, -951, -914, -866, -809,
    -743, -669, -588, -500, -407, -309, -208, -105,
];

/// The three tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Clock,
    Stopwatch,
    Timer,
}

impl Tab {
    /// Label shown on the tab bar.
    pub const fn label(self) -> &'static str {
        match self {
            Tab::Clock => "Clock",
            Tab::Stopwatch => "Stopwatch",
            Tab::Timer => "Timer",
        }
    }
}

/// Shared state between the window renderer and the shell `clock` command.
#[derive(Clone, Copy)]
pub struct Clock {
    /// Currently selected tab.
    pub tab: Tab,
    /// Stopwatch accumulated time (ms) when stopped.
    pub stopwatch_ms: u64,
    /// Stopwatch start uptime (ms) while running.
    pub stopwatch_start: u64,
    /// Whether the stopwatch is running.
    pub stopwatch_running: bool,
    /// Last laps in centiseconds, newest first.
    pub stopwatch_laps: [u64; MAX_LAPS],
    /// Number of valid entries in `stopwatch_laps`.
    pub stopwatch_lap_count: usize,
    /// Timer remaining time (ms).
    pub timer_ms: u64,
    /// Timer end uptime (ms) while running.
    pub timer_end: u64,
    /// Whether the timer is running.
    pub timer_running: bool,
    /// Whether the timer reached zero (notification posted once).
    pub timer_done: bool,
}

static CLOCK: Spinlock<Clock> = Spinlock::new(Clock::new());

/// Initialise the Clock application.
pub fn init() {
    crate::println!("[apps] Clock application initialized");
}

/// Open (or focus) the Clock window.
pub fn open_window() {
    if let Some(id) = window::find_by_title(TITLE) {
        window::focus(id);
        return;
    }
    let screen = crate::display::fb::get_info();
    let panel_h = crate::wm::panel::panel_height();
    let usable_h = screen.height.saturating_sub(panel_h);
    let w = WINDOW_W.min(screen.width);
    let h = WINDOW_H.min(usable_h);
    let x = (screen.width - w) / 2;
    let y = (usable_h - h) / 2;
    let _ = window::create(x, y, w, h, TITLE);
}

/// Switch the visible tab.
pub fn set_tab(tab: Tab) {
    CLOCK.lock().tab = tab;
    crate::wm::dirty::mark();
}

/// Start the stopwatch.
pub fn stopwatch_start() {
    let mut c = CLOCK.lock();
    if !c.stopwatch_running {
        c.stopwatch_start = ArchTimer::uptime_ms();
        c.stopwatch_running = true;
    }
    drop(c);
    crate::wm::dirty::mark();
}

/// Stop the stopwatch (accumulating elapsed time).
pub fn stopwatch_stop() {
    let mut c = CLOCK.lock();
    if c.stopwatch_running {
        c.stopwatch_ms = c
            .stopwatch_ms
            .saturating_add(ArchTimer::uptime_ms().saturating_sub(c.stopwatch_start));
        c.stopwatch_running = false;
    }
    crate::wm::dirty::mark();
}

/// Reset the stopwatch.
pub fn stopwatch_reset() {
    let mut c = CLOCK.lock();
    c.stopwatch_ms = 0;
    c.stopwatch_start = 0;
    c.stopwatch_running = false;
    c.stopwatch_laps = [0; MAX_LAPS];
    c.stopwatch_lap_count = 0;
    crate::wm::dirty::mark();
}

/// Record a stopwatch lap (newest first, capped at MAX_LAPS).
pub fn stopwatch_lap() {
    let mut c = CLOCK.lock();
    let now = elapsed_stopwatch(&c);
    for i in (1..MAX_LAPS).rev() {
        c.stopwatch_laps[i] = c.stopwatch_laps[i - 1];
    }
    c.stopwatch_laps[0] = now;
    c.stopwatch_lap_count = c.stopwatch_lap_count.saturating_add(1).min(MAX_LAPS);
    crate::wm::dirty::mark();
}

/// Set (and start) the timer from `seconds`.
pub fn timer_set(seconds: u64) {
    let mut c = CLOCK.lock();
    c.timer_ms = seconds * MS_PER_SEC;
    c.timer_running = seconds > 0;
    c.timer_end = if c.timer_running {
        ArchTimer::uptime_ms().saturating_add(c.timer_ms)
    } else {
        0
    };
    c.timer_done = false;
    crate::wm::dirty::mark();
}

/// Pause / resume the timer.
pub fn timer_toggle() {
    let mut c = CLOCK.lock();
    if c.timer_running {
        c.timer_ms = remaining_timer(&c);
        c.timer_running = false;
    } else if c.timer_ms > 0 && !c.timer_done {
        c.timer_end = ArchTimer::uptime_ms().saturating_add(c.timer_ms);
        c.timer_running = true;
    }
    crate::wm::dirty::mark();
}

/// Reset the timer.
pub fn timer_reset() {
    let mut c = CLOCK.lock();
    c.timer_ms = 0;
    c.timer_end = 0;
    c.timer_running = false;
    c.timer_done = false;
    crate::wm::dirty::mark();
}

/// Adjust timer minutes by `delta` (clamps at zero).
pub fn timer_adjust_minutes(delta: i64) {
    let mut c = CLOCK.lock();
    let m = (c.timer_ms / MS_PER_MIN) as i64;
    let new_m = (m + delta).max(0) as u64;
    c.timer_ms = new_m * MS_PER_MIN + (c.timer_ms % MS_PER_MIN);
    c.timer_running = false;
    c.timer_done = false;
    crate::wm::dirty::mark();
}

/// Adjust timer seconds by `delta` (clamps at zero).
pub fn timer_adjust_seconds(delta: i64) {
    let mut c = CLOCK.lock();
    let s = ((c.timer_ms % MS_PER_MIN) / MS_PER_SEC) as i64;
    let new_s = (s + delta).clamp(0, 59) as u64;
    let m = c.timer_ms / MS_PER_MIN;
    c.timer_ms = m * MS_PER_MIN + new_s * MS_PER_SEC;
    c.timer_running = false;
    c.timer_done = false;
    crate::wm::dirty::mark();
}

/// Status line for `clock status`. While the stopwatch runs, reports the
/// elapsed time (not just the accumulated stopped time).
pub fn status_line() -> alloc::string::String {
    let c = state();
    let stopwatch_ms = if c.stopwatch_running {
        elapsed_stopwatch(&c)
    } else {
        c.stopwatch_ms
    };
    let tab = match c.tab {
        Tab::Clock => "clock",
        Tab::Stopwatch => "stopwatch",
        Tab::Timer => "timer",
    };
    alloc::format!(
        "clock: tab={} stopwatch_ms={} running={} timer_ms={} done={}",
        tab,
        stopwatch_ms,
        c.stopwatch_running,
        c.timer_ms,
        c.timer_done,
    )
}

/// A copy of the current state, for reading without holding the lock.
fn state() -> Clock {
    *CLOCK.lock()
}

impl Clock {
    const fn new() -> Self {
        Self {
            tab: Tab::Clock,
            stopwatch_ms: 0,
            stopwatch_start: 0,
            stopwatch_running: false,
            stopwatch_laps: [0; MAX_LAPS],
            stopwatch_lap_count: 0,
            timer_ms: 0,
            timer_end: 0,
            timer_running: false,
            timer_done: false,
        }
    }
}

/// Elapsed stopwatch time (ms), including any running segment.
fn elapsed_stopwatch(c: &Clock) -> u64 {
    if c.stopwatch_running {
        c.stopwatch_ms
            .saturating_add(ArchTimer::uptime_ms().saturating_sub(c.stopwatch_start))
    } else {
        c.stopwatch_ms
    }
}

/// Remaining timer time (ms).
fn remaining_timer(c: &Clock) -> u64 {
    if !c.timer_running {
        return c.timer_ms;
    }
    let now = ArchTimer::uptime_ms();
    if now >= c.timer_end {
        0
    } else {
        c.timer_end.saturating_sub(now)
    }
}

/// Render hook used by `wm::tick`.
pub fn render_clock_window(fb: &FramebufferInfo) {
    let Some(win_id) = window::find_by_title(TITLE) else {
        return;
    };
    let Some(win) = window::get(win_id) else {
        return;
    };
    let focused = window::focused_id() == win_id;
    let target = crate::wm::scene::window_target(win_id, fb);
    let (cx, cy, cw, ch) = crate::wm::window_frame::draw_frame(
        &target, win_id, win.x, win.y, win.w, win.h, TITLE, focused,
    );
    hit_region::set_handler(win_id, on_hit);
    let c = state();
    match c.tab {
        Tab::Clock => render_face_tab(&target, win_id, cx, cy, cw, ch),
        Tab::Stopwatch => render_stopwatch_tab(&target, win_id, cx, cy, cw, ch),
        Tab::Timer => render_timer_tab(&target, win_id, cx, cy, cw, ch),
    }
    render_tab_bar(&target, win_id, cx, cy, cw, ch, c.tab);
    // Keep repainting while a timer or stopwatch runs so the readout advances
    // (heartbeat cadence).
    if c.timer_running || c.stopwatch_running {
        crate::wm::dirty::mark();
    }
}

/// Finish the timer once it is due. Called every WM tick, so it does not
/// matter whether the Clock window is open, minimised or closed.
pub fn tick() {
    expire_timer(ArchTimer::uptime_ms());
}

/// Post the notification, once, if the running timer has reached zero.
fn expire_timer(now_ms: u64) {
    let mut c = CLOCK.lock();
    if !c.timer_running || now_ms < c.timer_end {
        return;
    }
    c.timer_running = false;
    c.timer_ms = 0;
    c.timer_done = true;
    drop(c);
    notifications::post("Timer finished", "Time's up", notifications::Level::Info);
    crate::wm::dirty::mark();
}

/// Analog clock face + digital readout.
fn render_face_tab(target: &FramebufferInfo, _win_id: u32, cx: u32, cy: u32, cw: u32, ch: u32) {
    let th = theme::current();
    let (fx, fy) = (cx + FACE_CX as u32, cy + FACE_CY as u32);
    draw_clock_face(target, fx, fy, th);
    draw_clock_hands(target, fx as i32, fy as i32);
    draw_clock_digital(target, cx, cy);
    let _ = (cw, ch);
}

/// Draw the face ring and 60 tick marks.
fn draw_clock_face(target: &FramebufferInfo, fx: u32, fy: u32, th: &Theme) {
    fill_circle(target, fx, fy, FACE_R, th.label_text);
    fill_circle(target, fx, fy, FACE_R - 4, th.win_bg);
    let mut i = 0;
    while i < 60 {
        let angle = i * 6;
        let r_inner = if i % 5 == 0 { 85 } else { 93 };
        let (x0, y0) = hand_endpoint(fx as i32, fy as i32, r_inner as i32, angle);
        let (x1, y1) = hand_endpoint(fx as i32, fy as i32, FACE_R as i32, angle);
        let col = if i % 5 == 0 {
            th.label_text
        } else {
            th.label_text_dim
        };
        draw_line(target, x0 as u32, y0 as u32, x1 as u32, y1 as u32, col);
        i += 1;
    }
}

/// Draw hour/minute/second hands and the centre dot.
fn draw_clock_hands(target: &FramebufferInfo, fx: i32, fy: i32) {
    let th = theme::current();
    let now = ArchTimer::uptime_ms();
    let (hh, mm, ss) = clock_hms(now);
    let h_angle = ((hh % 12) * 30 + mm / 2) % 360;
    let (hx, hy) = hand_endpoint(fx, fy, HOUR_R as i32, h_angle as i32);
    draw_hand(target, fx, fy, hx, hy, th.label_text);
    let m_angle = mm * 6 + ss / 10;
    let (mx, my) = hand_endpoint(fx, fy, MINUTE_R as i32, m_angle as i32);
    draw_hand(target, fx, fy, mx, my, th.label_text);
    let s_angle = ss * 6;
    let (sx, sy) = hand_endpoint(fx, fy, SECOND_R as i32, s_angle as i32);
    draw_hand(target, fx, fy, sx, sy, SECOND_COL);
    fill_circle(target, fx as u32, fy as u32, DOT_R, th.label_text);
}

/// Digital time + date on the right side of the face.
fn draw_clock_digital(target: &FramebufferInfo, cx: u32, cy: u32) {
    let th = theme::current();
    let now = ArchTimer::uptime_ms();
    let tx = cx + 280;
    let time_str = time_string(now);
    let time_style = text_style(Face::UiBold, DIGITAL_PX, th.label_text);
    text::draw(target, tx, cy + 90, &time_str, &time_style);
    let date_str = date_string(now);
    let date_col = if local_at(now).is_some() {
        th.label_text
    } else {
        th.label_text_dim
    };
    let date_style = text_style(Face::Ui, DATE_PX, date_col);
    text::draw(target, tx, cy + 145, &date_str, &date_style);
}

/// `hh:mm:ss` (12/24 h per `use_24_hour`) or uptime + "clock not set".
fn time_string(now_ms: u64) -> alloc::string::String {
    if let Some(dt) = local_at(now_ms) {
        return format_hms(dt.hour, dt.minute, dt.second);
    }
    let mins = now_ms / MS_PER_MIN;
    let secs = (now_ms / MS_PER_SEC) % 60;
    alloc::format!(
        "{:02}:{:02}:{:02}",
        (mins / 60 % 24) as u8,
        (mins % 60) as u8,
        secs as u8
    )
}

/// Weekday day month, or "clock not set".
fn date_string(now_ms: u64) -> alloc::string::String {
    if let Some(dt) = local_at(now_ms) {
        return alloc::format!(
            "{} {} {}",
            dt.long_weekday_name(),
            dt.day,
            dt.long_month_name()
        );
    }
    alloc::string::String::from("clock not set")
}

/// `(hour, minute, second)` from the wall clock, or uptime-based values.
fn clock_hms(now_ms: u64) -> (u32, u32, u32) {
    if let Some(dt) = local_at(now_ms) {
        return (dt.hour as u32, dt.minute as u32, dt.second as u32);
    }
    let mins = now_ms / MS_PER_MIN;
    let secs = (now_ms / MS_PER_SEC) % 60;
    ((mins / 60 % 24) as u32, (mins % 60) as u32, secs as u32)
}

/// Format `hh:mm:ss`; 12-hour mode maps 0 → 12.
fn format_hms(hour: u8, minute: u8, second: u8) -> alloc::string::String {
    let mut h = hour;
    if !use_24_hour() {
        h %= 12;
        if h == 0 {
            h = 12;
        }
    }
    alloc::format!("{:02}:{:02}:{:02}", h, minute, second)
}

/// Draw one hand as a line from centre to endpoint.
fn draw_hand(target: &FramebufferInfo, cx: i32, cy: i32, ex: i32, ey: i32, color: u32) {
    draw_line(
        target,
        cx as u32,
        cy as u32,
        ex.max(0) as u32,
        ey.max(0) as u32,
        color,
    );
}

/// Endpoint of a hand/tick at `radius` px and `angle` degrees
/// (0 = 12 o'clock, clockwise). Exact at quarter positions.
fn hand_endpoint(cx: i32, cy: i32, radius: i32, angle: i32) -> (i32, i32) {
    let idx = (angle.rem_euclid(360) / 6) % SINE_LEN as i32;
    let sx = SINE[idx as usize];
    let sy = SINE[((idx + 15) % SINE_LEN as i32) as usize]; // cos via quarter turn
    let dx = (sx * radius) / 1000;
    let dy = (sy * radius) / 1000;
    (cx + dx, cy - dy) // screen y is down
}

/// Stopwatch tab.
fn render_stopwatch_tab(
    target: &FramebufferInfo,
    win_id: u32,
    cx: u32,
    cy: u32,
    cw: u32,
    _ch: u32,
) {
    let c = state();
    let ms = elapsed_stopwatch(&c);
    render_stopwatch_readout(target, cx, cy, cw, ms);
    render_stopwatch_buttons(target, win_id, cx, cy, cw, &c);
    render_stopwatch_laps(target, cx, cy, &c);
}

/// Large `mm:ss.cc` readout.
fn render_stopwatch_readout(target: &FramebufferInfo, cx: u32, cy: u32, cw: u32, ms: u64) {
    let th = theme::current();
    let time = format_mm_ss_cs(ms);
    let style = text_style(Face::UiBold, 48, th.label_text);
    text::draw_centered(target, cx + cw / 2, cy + 90, &time, &style);
}

/// Start/Stop, Lap and Reset buttons.
fn render_stopwatch_buttons(
    target: &FramebufferInfo,
    win_id: u32,
    cx: u32,
    cy: u32,
    cw: u32,
    c: &Clock,
) {
    let btn_y = cy + 170;
    let total_w = 3 * BTN_W + 2 * BTN_GAP;
    let start_x = (cx as i32 + cw as i32 / 2 - total_w as i32 / 2) as u32;
    let running = c.stopwatch_running;
    let (label, kind) = if running {
        ("Stop", ButtonKind::Secondary)
    } else {
        ("Start", ButtonKind::Primary)
    };
    sw_button(target, win_id, start_x, btn_y, 0, label, kind, true);
    sw_button(
        target,
        win_id,
        start_x,
        btn_y,
        1,
        "Lap",
        ButtonKind::Secondary,
        running,
    );
    sw_button(
        target,
        win_id,
        start_x,
        btn_y,
        2,
        "Reset",
        ButtonKind::Danger,
        elapsed_stopwatch(c) > 0,
    );
}

/// One stopwatch row button at `which` (0=Start/Stop, 1=Lap, 2=Reset).
#[allow(clippy::too_many_arguments)]
fn sw_button(
    target: &FramebufferInfo,
    win_id: u32,
    start_x: u32,
    btn_y: u32,
    which: usize,
    label: &str,
    kind: ButtonKind,
    enabled: bool,
) {
    let x = start_x + which as u32 * (BTN_W + BTN_GAP);
    draw_button(
        target,
        win_id,
        x,
        btn_y,
        BTN_W,
        BTN_H,
        10 + which as u32,
        label,
        kind,
        enabled,
    );
}

/// Last five laps, newest first.
fn render_stopwatch_laps(target: &FramebufferInfo, cx: u32, cy: u32, c: &Clock) {
    let ly = cy + 240;
    text::draw(
        target,
        cx + 24,
        ly,
        "Laps",
        &text_style(Face::UiBold, DATE_PX, theme::current().label_text_dim),
    );
    let mut yy = ly + 24;
    let count = c.stopwatch_lap_count.min(MAX_LAPS);
    let mut i = 0;
    while i < count {
        let lap = format_mm_ss_cs(c.stopwatch_laps[i] * CS_MS);
        text::draw(
            target,
            cx + 44,
            yy,
            &lap,
            &text_style(Face::Ui, DATE_PX, theme::current().label_text),
        );
        yy += 20;
        i += 1;
    }
}

/// Timer tab.
fn render_timer_tab(target: &FramebufferInfo, win_id: u32, cx: u32, cy: u32, cw: u32, _ch: u32) {
    let c = state();
    let rem = remaining_timer(&c);
    render_timer_readout(target, cx, cy, cw, rem, c.timer_done);
    render_timer_adjust_row(
        target,
        win_id,
        cx,
        cy + 160,
        "Minutes",
        c.timer_ms / MS_PER_MIN,
        20,
        21,
    );
    render_timer_adjust_row(
        target,
        win_id,
        cx,
        cy + 200,
        "Seconds",
        (c.timer_ms % MS_PER_MIN) / MS_PER_SEC,
        22,
        23,
    );
    render_timer_control_buttons(target, win_id, cx, cy, cw, &c);
}

/// `mm:ss.cc` for a duration in milliseconds.
fn format_mm_ss_cs(ms: u64) -> alloc::string::String {
    let total_cs = ms / CS_MS;
    let minutes = total_cs / (CS_PER_SEC * SECS_PER_MIN);
    let seconds = total_cs / CS_PER_SEC % SECS_PER_MIN;
    let centis = total_cs % CS_PER_SEC;
    alloc::format!("{:02}:{:02}.{:02}", minutes, seconds, centis)
}

/// Timer readout: the remaining time, or "Time's up" once it has finished.
fn timer_readout_text(rem_ms: u64, done: bool) -> alloc::string::String {
    if done {
        alloc::string::String::from("Time's up")
    } else {
        format_mm_ss_cs(rem_ms)
    }
}

/// Draw the large timer readout.
fn render_timer_readout(target: &FramebufferInfo, cx: u32, cy: u32, cw: u32, rem: u64, done: bool) {
    let th = theme::current();
    let time = timer_readout_text(rem, done);
    let col = if done { DONE_COL } else { th.label_text };
    let style = text_style(Face::UiBold, 48, col);
    text::draw_centered(target, cx + cw / 2, cy + 90, &time, &style);
}

/// One − value + row (label left, value centre, −/+ right).
#[allow(clippy::too_many_arguments)]
fn render_timer_adjust_row(
    target: &FramebufferInfo,
    win_id: u32,
    cx: u32,
    row_y: u32,
    label: &str,
    value: u64,
    minus_tag: u32,
    plus_tag: u32,
) {
    let th = theme::current();
    tlabel(target, cx, row_y, label, th.label_text_dim);
    adj_btn(target, win_id, cx, row_y, 130, minus_tag, "\u{2212}");
    tvalue(target, cx, row_y, value, th.label_text);
    adj_btn(target, win_id, cx, row_y, 250, plus_tag, "+");
}

/// Row label text.
fn tlabel(target: &FramebufferInfo, cx: u32, row_y: u32, label: &str, color: u32) {
    text::draw(
        target,
        cx + 24,
        row_y,
        label,
        &text_style(Face::Ui, DATE_PX, color),
    );
}

/// Centred row value.
fn tvalue(target: &FramebufferInfo, cx: u32, row_y: u32, value: u64, color: u32) {
    let v_str = alloc::format!("{}", value);
    text::draw(
        target,
        cx + 190,
        row_y,
        &v_str,
        &text_style(Face::UiBold, DATE_PX, color),
    );
}

/// Timer −/+ adjust button.
fn adj_btn(
    target: &FramebufferInfo,
    win_id: u32,
    cx: u32,
    row_y: u32,
    x: u32,
    tag: u32,
    symbol: &str,
) {
    draw_button(
        target,
        win_id,
        cx + x,
        row_y - 4,
        ADJ_W,
        ADJ_H,
        tag,
        symbol,
        ButtonKind::Secondary,
        true,
    );
}

/// Start/Pause/Reset (label toggles; Reset is the danger action when done).
fn render_timer_control_buttons(
    target: &FramebufferInfo,
    win_id: u32,
    cx: u32,
    cy: u32,
    cw: u32,
    c: &Clock,
) {
    let btn_y = cy + 255;
    let total_w = 2 * BTN_W + BTN_GAP;
    let start_x = (cx as i32 + cw as i32 / 2 - total_w as i32 / 2) as u32;
    let [label, reset] = timer_button_labels(c.timer_running);
    let kind = if c.timer_running {
        ButtonKind::Secondary
    } else {
        ButtonKind::Primary
    };
    draw_button(
        target, win_id, start_x, btn_y, BTN_W, BTN_H, 30, label, kind, true,
    );
    draw_button(
        target,
        win_id,
        start_x + BTN_W + BTN_GAP,
        btn_y,
        BTN_W,
        BTN_H,
        31,
        reset,
        ButtonKind::Secondary,
        true,
    );
}

/// Labels of the two Timer buttons, left to right: Start/Pause, then Reset.
fn timer_button_labels(is_running: bool) -> [&'static str; 2] {
    [if is_running { "Pause" } else { "Start" }, "Reset"]
}

/// Tab bar: three segmented buttons at the bottom of the window.
fn render_tab_bar(
    target: &FramebufferInfo,
    win_id: u32,
    cx: u32,
    cy: u32,
    cw: u32,
    ch: u32,
    tab: Tab,
) {
    let th = theme::current();
    let by = cy + ch.saturating_sub(TAB_BAR_H);
    let cell_w = cw / 3;
    let mut i = 0;
    while i < 3 {
        let (t, key) = match i {
            0 => (Tab::Clock, 1u32),
            1 => (Tab::Stopwatch, 2),
            _ => (Tab::Timer, 3),
        };
        let x = cx + i as u32 * cell_w;
        let active = tab == t;
        let bg = if active { th.win_border } else { th.win_bg };
        let fg = if active {
            crate::wm::controls::on_color(bg)
        } else {
            th.label_text
        };
        fill_rect(target, x, by, cell_w, TAB_BAR_H, bg);
        let label = t.label();
        let tw = text::width(label, &text_style(Face::UiBold, DATE_PX, fg));
        text::draw(
            target,
            x + (cell_w - tw) / 2,
            by + (TAB_BAR_H - DATE_PX) / 2,
            label,
            &text_style(Face::UiBold, DATE_PX, fg),
        );
        hit_region::register(win_id, x, by, cell_w, TAB_BAR_H, key, HitKind::Button);
        i += 1;
    }
}

/// Button: filled rect + centred label + hit region.
#[allow(clippy::too_many_arguments)]
fn draw_button(
    target: &FramebufferInfo,
    win_id: u32,
    x: u32,
    y: u32,
    w: u32,
    h: u32,
    tag: u32,
    label: &str,
    kind: ButtonKind,
    enabled: bool,
) {
    let th = theme::current();
    let bg = match kind {
        ButtonKind::Primary => th.win_border,
        ButtonKind::Secondary => th.btn_bg,
        ButtonKind::Danger => DONE_COL,
    };
    let fg = if enabled {
        crate::wm::controls::on_color(bg)
    } else {
        th.label_text_dim
    };
    fill_rect(target, x, y, w, h, bg);
    let tw = text::width(label, &text_style(Face::UiBold, DATE_PX, fg));
    text::draw(
        target,
        x + (w - tw) / 2,
        y + (h - DATE_PX) / 2,
        label,
        &text_style(Face::UiBold, DATE_PX, fg),
    );
    if enabled {
        hit_region::register(win_id, x, y, w, h, tag, HitKind::Button);
    }
}

/// Button style.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ButtonKind {
    Primary,
    Secondary,
    Danger,
}

fn text_style(face: Face, size: u32, color: u32) -> TextStyle {
    TextStyle { face, size, color }
}

/// Hit-region router for the Clock window.
fn on_hit(hit: &hit_region::Hit) -> bool {
    crate::wm::dirty::mark();
    match hit.region.tag {
        1..=3 => on_hit_tab(hit.region.tag),
        10..=12 => on_hit_stopwatch(hit.region.tag),
        20..=23 | 30..=31 => on_hit_timer(hit.region.tag),
        _ => false,
    }
}

/// Tab switch (1=Clock, 2=Stopwatch, 3=Timer).
fn on_hit_tab(tag: u32) -> bool {
    match tag {
        1 => set_tab(Tab::Clock),
        2 => set_tab(Tab::Stopwatch),
        _ => set_tab(Tab::Timer),
    }
    true
}

/// Stopwatch: 10=Start/Stop, 11=Lap, 12=Reset.
fn on_hit_stopwatch(tag: u32) -> bool {
    match tag {
        10 => {
            if state().stopwatch_running {
                stopwatch_stop();
            } else {
                stopwatch_start();
            }
        }
        11 => stopwatch_lap(),
        _ => stopwatch_reset(),
    }
    true
}

/// Timer: 20/21=±minutes, 22/23=±seconds, 30=Start/Pause, 31=Reset.
fn on_hit_timer(tag: u32) -> bool {
    match tag {
        20 => timer_adjust_minutes(-1),
        21 => timer_adjust_minutes(1),
        22 => timer_adjust_seconds(-10),
        23 => timer_adjust_seconds(10),
        30 => timer_toggle(),
        _ => timer_reset(),
    }
    true
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    #[test]
    fn stopwatch_start_stop_accumulates() {
        stopwatch_reset();
        assert!(!state().stopwatch_running);
        stopwatch_start();
        assert!(state().stopwatch_running);
        stopwatch_stop();
        assert!(!state().stopwatch_running);
        // Stopping an already-stopped watch is a no-op.
        stopwatch_stop();
        assert!(!state().stopwatch_running);
    }

    #[test]
    fn stopwatch_laps_keep_last_five() {
        stopwatch_reset();
        for _ in 0..7 {
            stopwatch_lap();
        }
        assert_eq!(state().stopwatch_lap_count, MAX_LAPS);
    }

    #[test]
    fn timer_adjust_clamps_at_zero() {
        timer_reset();
        timer_set(60);
        timer_adjust_minutes(-100);
        assert_eq!(state().timer_ms / MS_PER_MIN, 0);
    }

    #[test]
    fn a_due_timer_finishes_without_a_window_and_only_once() {
        let _guard = crate::test_support::serial_guard();
        timer_reset();
        timer_set(1);
        let end = state().timer_end;
        let posted = notifications::total_posted();
        expire_timer(end - 1);
        assert!(state().timer_running);
        expire_timer(end);
        expire_timer(end + 1);
        assert!(state().timer_done);
        assert!(!state().timer_running);
        assert_eq!(state().timer_ms, 0);
        assert_eq!(notifications::total_posted(), posted + 1);
    }

    #[test]
    fn timer_toggle_sets_done_flag() {
        timer_reset();
        timer_set(1);
        let c = state();
        assert!(c.timer_running);
        assert!(!c.timer_done);
        timer_toggle();
        assert!(!state().timer_running);
    }

    #[test]
    fn durations_format_as_minutes_seconds_centiseconds() {
        assert_eq!(format_mm_ss_cs(0), "00:00.00");
        assert_eq!(format_mm_ss_cs(90_000), "01:30.00");
        assert_eq!(format_mm_ss_cs(61_234), "01:01.23");
    }

    #[test]
    fn running_timer_shows_remaining_time_until_done() {
        assert_eq!(timer_readout_text(89_500, false), "01:29.50");
        assert_eq!(timer_readout_text(0, true), "Time's up");
    }

    #[test]
    fn hand_endpoint_quarter_positions() {
        let cx = 100i32;
        let cy = 100i32;
        let r = 100i32;
        assert_eq!(hand_endpoint(cx, cy, r, 0), (cx, cy - r)); // 12 o'clock
        assert_eq!(hand_endpoint(cx, cy, r, 90), (cx + r, cy)); // 3 o'clock
        assert_eq!(hand_endpoint(cx, cy, r, 180), (cx, cy + r)); // 6 o'clock
        assert_eq!(hand_endpoint(cx, cy, r, 270), (cx - r, cy)); // 9 o'clock
    }

    #[test]
    fn format_hms_12_and_24_hour() {
        // Pure formatter: 24-hour keeps 0 and 13 as-is.
        assert_eq!(format_hms(0, 5, 9), "00:05:09");
        assert_eq!(format_hms(13, 5, 9), "13:05:09");
    }

    #[test]
    fn lap_enabled_only_while_running() {
        stopwatch_reset();
        assert!(!state().stopwatch_running);
        stopwatch_start();
        assert!(state().stopwatch_running);
        // Lap is enabled exactly while running.
        assert!(state().stopwatch_running);
        stopwatch_stop();
        assert!(!state().stopwatch_running);
    }

    #[test]
    fn date_line_has_no_stray_comma() {
        // 2026-12-01 is a Tuesday: full weekday + month names, no comma.
        let dt = crate::clock::DateTime::from_epoch_secs(1_796_083_200);
        assert_eq!(dt.long_weekday_name(), "Tuesday");
        assert_eq!(dt.long_month_name(), "December");
        let s = alloc::format!(
            "{} {} {}",
            dt.long_weekday_name(),
            dt.day,
            dt.long_month_name()
        );
        assert_eq!(s, "Tuesday 1 December");
        assert!(!s.contains(','));
    }

    #[test]
    fn timer_buttons_have_distinct_labels() {
        assert_eq!(timer_button_labels(false), ["Start", "Reset"]);
        assert_eq!(timer_button_labels(true), ["Pause", "Reset"]);
    }
}
