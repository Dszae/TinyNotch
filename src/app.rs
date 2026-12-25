// The notch itself: what it shows, animation, hovering, the shelf, the timer and messages from scripts.
use crate::draw::*;
use crate::media::{self, Msg};
use crate::native::{self, Audio, Image, Watcher, SETTINGS};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant, SystemTime};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};
use windows::Win32::Storage::FileSystem::*;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const W: f64 = 600.0;
pub const H: f64 = 304.0;
const MID: f32 = 300.0;

pub const HOVER_IN: usize = 1;
pub const HOVER_OUT: usize = 2;
pub const EDGE: usize = 3;
pub const HUD_OFF: usize = 4;
pub const METER: usize = 5;
pub const TICK: usize = 6;
pub const FRAME: usize = 7;

const MAX_CAUGHT: usize = 5;
const UNFINISHED: [&str; 6] = ["crdownload", "part", "partial", "opdownload", "download", "tmp"];

// ---- Animation ----

#[derive(Clone, Copy, PartialEq)]
enum Ease { Linear, Out, Back }

#[derive(Clone, Copy)]
struct Anim { from: f64, to: f64, start: Instant, length: f64, ease: Ease }

impl Anim {
    fn still(at: f64) -> Anim { Anim { from: at, to: at, start: Instant::now(), length: 0.0, ease: Ease::Linear } }

    fn go(&mut self, to: f64, delay: u64, length: f64, ease: Ease) {
        let now = Instant::now();
        *self = Anim { from: self.at(now), to, start: now + Duration::from_millis(delay), length, ease };
    }

    fn done(&self, now: Instant) -> bool { now.saturating_duration_since(self.start).as_secs_f64() * 1000.0 >= self.length && now >= self.start }

    fn at(&self, now: Instant) -> f64 {
        if self.done(now) { return self.to }
        let left = 1.0 - now.saturating_duration_since(self.start).as_secs_f64() * 1000.0 / self.length;
        let t = match self.ease {
            Ease::Linear => 1.0 - left,
            Ease::Out => 1.0 - left.powi(3),
            Ease::Back => 1.0 - (left.powi(3) - left * 0.35 * (left * std::f64::consts::PI).sin()), // overshoots a little
        };
        self.from + (self.to - self.from) * t
    }
}

// ---- Small rules, checked by the self-test ----

pub fn clock(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

// One minute at a time up to 5, then in fives.
pub fn step(minutes: i32, up: bool) -> i32 {
    (if up { minutes + if minutes < 5 { 1 } else { 5 } } else { minutes - if minutes <= 5 { 1 } else { 5 } }).clamp(1, 180)
}

pub fn crossed_low(before: i32, now: i32) -> bool { [20, 10, 5].iter().any(|mark| before > *mark && now <= *mark) }

// With an auto-hidden taskbar a maximized window also covers the monitor, but it keeps its title bar.
pub fn covers_screen(w: RECT, m: RECT, title_bar: bool, maximized: bool) -> bool {
    w.left <= m.left && w.top <= m.top && w.right >= m.right && w.bottom >= m.bottom && !(title_bar && maximized)
}

pub fn percent(level: f64) -> String { format!("{}%", (level * 100.0).round()) }

pub fn same(a: &Path, b: &Path) -> bool { a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase() }

fn listed(list: &[PathBuf], p: &Path) -> bool { list.iter().any(|x| same(x, p)) }

fn unfinished(p: &Path) -> bool { p.extension().is_some_and(|e| UNFINISHED.contains(&e.to_string_lossy().to_lowercase().as_str())) }

fn file_name(p: &Path) -> String { p.file_name().unwrap_or(p.as_os_str()).to_string_lossy().into_owned() }

pub fn catching() -> bool { native::reg_number(SETTINGS, "CatchFiles") != Some(0) }

pub fn current_screen() -> Option<native::Screen> {
    let name = native::reg_text(SETTINGS, "Monitor");
    let mut all = native::screens();
    let i = all.iter().position(|s| Some(&s.name) == name.as_ref()).or(all.iter().position(|s| s.primary))?;
    Some(all.swap_remove(i))
}

// ---- State ----

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum View { Compact, Hud, Expanded, Tucked }

struct Hud { icon: &'static str, color: u32, level: Option<f64>, text: String }

struct Chip { paths: Vec<PathBuf>, label: String, tip: String, icon: Option<Rc<Image>> }

pub struct App {
    pub hwnd: HWND,
    canvas: Option<Canvas>,
    tooltip: HWND,
    pub at: (i32, i32),
    pub scale: f64,
    dirty: bool,
    pub visible: bool,
    pub items: Vec<Item>,
    pub after: Option<Box<dyn FnOnce()>>, // runs once nothing here is borrowed, for calls that handle messages while they wait

    width: Anim,
    height: Anim,
    opacity: [Anim; 4],
    shown: Option<View>,
    shown_size: (f64, f64),
    view_width: f32,

    pub pinned: bool, // for the self-test: ignore the real mouse and windows
    pub expanded: bool,
    tucked: bool,
    line: bool,
    hud: Hud,
    pub hud_on: bool,
    over_pill: bool,
    edge_ticks: u32,
    outside_ticks: u32,

    mouse: Option<(f32, f32)>,
    hot: Option<Id>,
    pressed: Option<Id>,
    sliding: Option<Id>,
    grabbed: Option<(Vec<PathBuf>, f32, f32)>,

    pub media: media::State,
    media_tx: Sender<Msg>,
    seek_to: f64,
    levels: [f64; 4],

    pub audio: Audio,
    volume: Option<f64>, // None without speakers
    pub brightness: Option<f64>,
    brightness_tx: Sender<Option<f64>>,
    plugged: Option<bool>,
    battery: i32,

    pub files: Vec<PathBuf>,
    caught: Vec<PathBuf>, // files the shelf added by itself, oldest first
    arriving: HashMap<PathBuf, Option<u64>>, // last seen size
    watchers: Vec<Watcher>,
    watch_round: u32,
    chips: Vec<Chip>,
    scroll: f32,
    dragging_out: bool,
    dragged: Vec<String>,
    dragged_at: Option<Instant>,

    timer_minutes: i32,
    pub timer_end: Option<SystemTime>,
    activity: Option<(String, i32)>,
}

thread_local!(pub static APP: RefCell<Option<App>> = const { RefCell::new(None) });

// None if the window is gone, or if Windows sent a message in the middle of another one.
pub fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    let (r, after) = APP.with(|cell| {
        let mut app = cell.try_borrow_mut().ok()?;
        let a = app.as_mut()?;
        let r = f(a);
        a.paint();
        Some((r, a.after.take()))
    })?;
    if let Some(after) = after { after() }
    Some(r)
}

impl App {
    pub fn new(hwnd: HWND, pinned: bool) -> Result<App> {
        let mut a = App {
            hwnd, canvas: Some(Canvas::new()?), tooltip: unsafe { make_tooltip(hwnd)? }, at: (0, 0), scale: 1.0, dirty: true, visible: true, items: vec![], after: None,
            width: Anim::still(150.0), height: Anim::still(20.0), opacity: [Anim::still(0.0); 4], shown: None, shown_size: (150.0, 20.0), view_width: 220.0,
            pinned, expanded: false, tucked: false, line: false, hud: Hud { icon: "", color: WHITE, level: None, text: String::new() }, hud_on: false,
            over_pill: false, edge_ticks: 0, outside_ticks: 0, mouse: None, hot: None, pressed: None, sliding: None, grabbed: None,
            media: Default::default(), media_tx: media::start(), seek_to: 0.0, levels: [0.0; 4],
            audio: Audio::new()?, volume: None, brightness: None, brightness_tx: native::start_brightness(), plugged: None, battery: -1,
            files: vec![], caught: vec![], arriving: HashMap::new(), watchers: vec![], watch_round: 0, chips: vec![], scroll: 0.0,
            dragging_out: false, dragged: vec![], dragged_at: None, timer_minutes: 10, timer_end: None, activity: None,
        };
        a.place();
        a.read_volume();
        _ = a.brightness_tx.send(None);
        a.check_battery();
        if !pinned && catching() { a.watch(native::catch_folders()) }
        a.timer(TICK, 500);
        a.refresh();
        Ok(a)
    }

    fn timer(&self, id: usize, ms: u32) { unsafe { SetTimer(Some(self.hwnd), id, ms, None); } }
    fn stop(&self, id: usize) { unsafe { _ = KillTimer(Some(self.hwnd), id) } }

    // ---- Position ----

    pub fn place(&mut self) {
        let Some(b) = current_screen().map(|s| s.rect) else { return };
        let (w, h) = (b.right - b.left, b.bottom - b.top);
        self.scale = native::scale_at(b.left + w / 2, b.top + h / 2);
        self.at = (b.left + ((w as f64 - W * self.scale) / 2.0).round() as i32, b.top);
        unsafe { _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), self.at.0, self.at.1, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE) };
        self.dirty = true;
    }

    fn fullscreen_app_in_front(&self) -> bool {
        const SHELL: [&str; 7] = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "Windows.UI.Core.CoreWindow", "XamlExplorerHostIslandWindow", "ForegroundStaging"];
        unsafe {
            let w = GetForegroundWindow();
            let mut r = RECT::default();
            if w.is_invalid() || w == self.hwnd || GetWindowRect(w, &mut r).is_err() { return false }
            let title_bar = GetWindowLongW(w, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0;
            let Some(screen) = current_screen() else { return false };
            covers_screen(r, screen.rect, title_bar, IsZoomed(w).as_bool()) && !SHELL.contains(&native::class_name(w).as_str())
        }
    }

    // Looks just beside the notch's own window, so it sees what the notch sits on even when another app has focus.
    fn over_maximized_window(&self) -> bool {
        let Some(b) = current_screen().map(|s| s.rect) else { return false };
        let x = b.left + (b.right - b.left) / 2;
        let gap = ((W / 2.0 + 10.0) * self.scale) as i32;
        unsafe { IsZoomed(GetAncestor(WindowFromPoint(POINT { x: x - gap, y: b.top + 2 }), GA_ROOT)).as_bool() }
    }

    pub fn tuck(&mut self, on: bool) {
        if on == self.tucked { return }
        self.tucked = on;
        self.refresh();
    }

    // As a thin line or a small countdown the notch lets clicks through to the window below, so hovering goes by the edge timer.
    fn set_line(&mut self, on: bool) {
        if on == self.line { return }
        self.line = on;
        unsafe {
            let (style, through) = (GetWindowLongW(self.hwnd, GWL_EXSTYLE), WS_EX_TRANSPARENT.0 as i32);
            SetWindowLongW(self.hwnd, GWL_EXSTYLE, if on { style | through } else { style & !through });
        }
        self.edge_ticks = 0;
        if on { self.timer(EDGE, 100) } else { self.stop(EDGE) }
    }

    // ---- What the pill shows ----

    fn music(&self) -> bool { self.media.playing && self.media.has_track() }

    fn refresh(&mut self) {
        self.dirty = true;
        let (timer, active) = (self.timer_end.is_some(), self.activity.is_some());
        self.view_width = if active { 320.0 } else { 220.0 };
        self.set_line(self.tucked && !self.expanded && !self.hud_on);
        if self.expanded { self.morph(Some(View::Expanded), 520.0, if active { 272.0 } else { 238.0 }) }
        else if self.hud_on { self.morph(Some(View::Hud), 300.0, 38.0) }
        else if self.tucked && (timer || active) { self.morph(Some(View::Tucked), if timer && active { 110.0 } else { 64.0 }, 18.0) }
        else if self.tucked { self.morph(None, 150.0, 3.0) }
        else if timer || active || self.music() || !self.files.is_empty() { self.morph(Some(View::Compact), self.view_width as f64, 32.0) }
        else { self.morph(None, 150.0, 20.0) }

        if self.music() && self.shown == Some(View::Compact) && self.visible { self.timer(METER, 66) } else { self.stop(METER) }
    }

    fn morph(&mut self, view: Option<View>, width: f64, height: f64) {
        if view == self.shown && (width, height) == self.shown_size { return }
        self.shown = view;
        self.shown_size = (width, height);

        // Follows the Windows "Animation effects" accessibility setting.
        let mut animate = BOOL(1);
        unsafe { _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut animate as *mut _ as _), Default::default()) };
        let time = if !animate.as_bool() { 0.0 } else if view == Some(View::Expanded) { 420.0 } else { 300.0 };
        let ease = if view.is_none() { Ease::Out } else { Ease::Back };
        self.width.go(width, 0, time, ease);
        self.height.go(height, 0, time, ease);
        for v in [View::Compact, View::Hud, View::Expanded, View::Tucked] {
            let o = &mut self.opacity[v as usize];
            if Some(v) == view { o.go(1.0, 80, 220.0, Ease::Linear) } else { o.go(0.0, 0, 90.0, Ease::Linear) }
        }
    }

    fn show_hud(&mut self, icon: &'static str, color: u32, level: Option<f64>, text: String, seconds: f64) {
        self.hud = Hud { icon, color, level, text };
        self.hud_on = true;
        self.timer(HUD_OFF, (seconds * 1000.0) as u32);
        self.refresh();
    }

    // ---- Drawing ----

    pub fn size(&self) -> (f64, f64) { let now = Instant::now(); (self.width.at(now), self.height.at(now)) }

    pub fn paint(&mut self) {
        if !self.dirty { return }
        self.dirty = false;
        let Some(mut canvas) = self.canvas.take() else { return };
        let now = Instant::now();
        let (w, h) = ((W * self.scale).round() as i32, (H * self.scale).round() as i32);
        // What the mouse is on can change with the picture, so it may take a second pass.
        for _ in 0..2 {
            match canvas.frame(w, h, self.scale as f32, self.hot, self.pressed.is_some() && self.pressed == self.hot, |ui| self.draw(ui, now)) {
                Ok(items) => self.items = items,
                Err(_) => break,
            }
            if !self.find_hot() { break }
        }
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let (at, size, zero) = (POINT { x: self.at.0, y: self.at.1 }, SIZE { cx: w, cy: h }, POINT::default());
        unsafe { _ = UpdateLayeredWindow(self.hwnd, None, Some(&at), Some(&size), Some(canvas.dc), Some(&zero), COLORREF(0), Some(&blend), ULW_ALPHA) };
        self.canvas = Some(canvas);
        if self.width.done(now) && self.opacity.iter().all(|o| o.done(now)) { self.stop(FRAME) } else { self.timer(FRAME, 10) }
    }

    // A picture at double size over a plain background, for the self-test.
    pub fn snapshot(&self) -> Result<Image> {
        let mut canvas = Canvas::new()?;
        canvas.frame(W as i32 * 2, H as i32 * 2, 2.0, None, false, |ui| self.draw(ui, Instant::now()))?;
        Ok(canvas.picture([0xC6, 0x9C, 0x7A]))
    }

    fn draw(&self, ui: &mut Ui, now: Instant) {
        if !self.visible { return }
        let s = self.scale;
        let snap = |x: f64| ((x * s).round() / s) as f32;
        let (w, h) = (self.width.at(now), snap(self.height.at(now)));
        let (left, right) = (snap((W - w) / 2.0), snap((W + w) / 2.0));
        if !self.line {
            ui.ear(left, -1.0);
            ui.ear(right, 1.0);
        }
        let r = (h / 2.0).min(26.0);
        ui.fill(rect(left, -r, right - left, h + r), r, 0); // the top corners are off the screen
        ui.clipped(rect(left, 0.0, right - left, h), |ui| {
            for v in [View::Compact, View::Tucked, View::Hud, View::Expanded] {
                ui.live = Some(v) == self.shown;
                ui.layer(self.opacity[v as usize].at(now) as f32, |ui| match v {
                    View::Compact => self.draw_compact(ui),
                    View::Tucked => self.draw_tucked(ui, h),
                    View::Hud => self.draw_hud(ui),
                    View::Expanded => self.draw_expanded(ui),
                });
            }
        });
    }

    fn timer_left(&self) -> Option<String> {
        let left = self.timer_end?.duration_since(SystemTime::now()).unwrap_or_default();
        Some(clock(left.as_secs_f64().ceil()))
    }

    // Collapsed, with something going on.
    fn draw_compact(&self, ui: &mut Ui) {
        let line = |x: f32, w: f32| rect(x, 0.0, w, 32.0);
        let mut x = MID - self.view_width / 2.0 + 12.0;
        let timer = self.timer_left();
        if self.music() {
            let r = rect(x, 6.0, 20.0, 20.0);
            ui.fill(r, 5.0, TRACK);
            if let Some(art) = &self.media.art { ui.image(art, r, 5.0, true) }
            x += 28.0;
        } else if timer.is_some() {
            x += ui.text("\u{E916}", icon(15.0, ORANGE), line(x, 30.0), Align::Left) + 10.0;
        }
        if let Some((text, _)) = &self.activity { x += ui.text(text, font(12.0, WHITE), line(x, 90.0), Align::Left) + 10.0 }
        if !self.files.is_empty() {
            x += ui.text("\u{E8B7}", icon(14.0, WHITE), line(x, 30.0), Align::Left) + 6.0;
            ui.text(&self.files.len().to_string(), font(12.0, WHITE), line(x, 60.0), Align::Left);
        }

        let mut x = MID + self.view_width / 2.0 - 14.0;
        if self.music() {
            x -= 20.0;
            for (i, level) in self.levels.iter().enumerate() {
                let h = 3.0 + 13.0 * level.min(1.0) as f32;
                ui.fill(rect(x + 2.0 + 5.0 * i as f32, 16.0 - h / 2.0, 3.0, h), 1.5, WHITE);
            }
            x -= 10.0;
        }
        if let Some(t) = &timer { x -= ui.text(t, font(13.0, ORANGE).bold().digits(), line(x - 90.0, 90.0), Align::Right) + 10.0 }
        if let Some((_, p)) = &self.activity { ui.text(&format!("{p}%"), font(13.0, BLUE).bold().digits(), line(x - 60.0, 60.0), Align::Right); }
    }

    // Over a maximized window, with a timer or an activity running.
    fn draw_tucked(&self, ui: &mut Ui, h: f32) {
        let mut parts = vec![];
        if let Some((_, p)) = &self.activity { parts.push((format!("{p}%"), font(12.0, BLUE).bold().digits())) }
        if let Some(t) = self.timer_left() { parts.push((t, font(12.0, ORANGE).bold().digits())) }
        let widths: Vec<f32> = parts.iter().map(|(s, f)| ui.width(s, *f) + 10.0).collect();
        let mut x = MID - widths.iter().sum::<f32>() / 2.0;
        for ((s, f), w) in parts.iter().zip(widths) {
            ui.text(s, *f, rect(x, 0.0, w, h), Align::Center);
            x += w;
        }
    }

    // Volume, brightness, battery, timer finished, messages from scripts.
    fn draw_hud(&self, ui: &mut Ui) {
        let left = 166.0 + ui.text(self.hud.icon, icon(17.0, self.hud.color), rect(166.0, 0.0, 30.0, 38.0), Align::Left);
        let right = 434.0 - ui.text(&self.hud.text, font(13.0, WHITE).bold(), rect(199.0, 0.0, 235.0, 38.0), Align::Right);
        if let Some(level) = self.hud.level { ui.bar(rect((left + right) / 2.0 - 94.0, 16.5, 188.0, 5.0), level, self.hud.color) }
    }

    // Hovered.
    fn draw_expanded(&self, ui: &mut Ui) {
        let m = &self.media;
        let has = m.has_track();
        let art = rect(60.0, 18.0, 88.0, 88.0);
        ui.fill(art, 14.0, CARD);
        match &m.art {
            Some(a) => ui.image(a, art, 14.0, true),
            None => { ui.text("\u{E8D6}", icon(26.0, 0x8E8E93), art, Align::Center); }
        }
        let (title, artist) = if has { (m.title.as_str(), m.artist.as_str()) } else { ("Nothing playing", "Play something and it shows up here") };
        ui.text(title, font(15.0, WHITE).bold(), rect(164.0, 34.0, 260.0, 20.0), Align::Left);
        ui.text(artist, font(13.0, GRAY), rect(164.0, 54.0, 260.0, 18.0), Align::Left);
        ui.button(Id::Prev, "Previous track", "\u{E892}", icon(15.0, WHITE), rect(436.0, 37.0, 32.0, 32.0), has && m.can_prev);
        ui.button(Id::Play, "Play or pause", if m.playing { "\u{E769}" } else { "\u{E768}" }, icon(20.0, WHITE), rect(468.0, 33.0, 40.0, 40.0), has && m.can_toggle);
        ui.button(Id::Next, "Next track", "\u{E893}", icon(15.0, WHITE), rect(508.0, 37.0, 32.0, 32.0), has && m.can_next);
        // Live streams and some players report no length.
        if has && m.length > 0.0 {
            let (small, row) = (font(11.0, GRAY).digits(), rect(164.0, 88.0, 376.0, 18.0));
            let at = if self.sliding == Some(Id::Seek) { self.seek_to } else { m.position() };
            let l = ui.text(&clock(at), small, row, Align::Left);
            let r = ui.text(&clock(m.length), small, row, Align::Right);
            ui.slider(Id::Seek, "Track position", rect(174.0 + l, 88.0, 356.0 - l - r, 18.0), at, m.length.max(1.0), m.can_seek);
        }

        ui.fill(rect(60.0, 120.0, 308.0, 64.0), 14.0, CARD);
        if self.chips.is_empty() { ui.text("Drop files here to hold them", font(13.0, GRAY), rect(60.0, 120.0, 308.0, 64.0), Align::Center); }
        ui.clipped(rect(66.0, 120.0, 296.0, 64.0), |ui| for (i, c) in self.chips.iter().enumerate() {
            let x = 66.0 + 62.0 * i as f32 - self.scroll;
            if !(5.0..362.0).contains(&x) { continue }
            let hot = ui.chip(i, &c.tip, rect(x, 124.0, 62.0, 56.0));
            if let Some(p) = &c.icon { ui.image(p, rect(x + 18.0, 130.0, 26.0, 26.0), 0.0, false) }
            ui.text(&c.label, font(11.0, WHITE), rect(x + 4.0, 159.0, 54.0, 15.0), Align::Center);
            if hot { ui.button(Id::Remove(i), "Remove from shelf", "\u{E711}", icon(9.0, WHITE), rect(x + 42.0, 124.0, 20.0, 20.0), true) }
        });

        ui.fill(rect(380.0, 120.0, 160.0, 64.0), 14.0, CARD);
        if let Some(t) = self.timer_left() {
            ui.text(&t, font(24.0, ORANGE).bold().digits(), rect(396.0, 120.0, 104.0, 64.0), Align::Left);
            ui.button(Id::TimerCancel, "Cancel timer", "\u{E711}", icon(12.0, WHITE), rect(500.0, 136.0, 32.0, 32.0), true);
        } else {
            ui.button(Id::TimerLess, "Less time", "\u{E738}", icon(12.0, WHITE), rect(388.0, 138.0, 28.0, 28.0), true);
            ui.text(&format!("{} min", self.timer_minutes), font(13.0, WHITE), rect(416.0, 120.0, 56.0, 64.0), Align::Center);
            ui.button(Id::TimerMore, "More time", "\u{E710}", icon(12.0, WHITE), rect(472.0, 138.0, 28.0, 28.0), true);
            ui.button(Id::TimerStart, "Start timer", "\u{E768}", icon(15.0, ORANGE), rect(500.0, 136.0, 32.0, 32.0), true);
        }

        let level = self.volume.unwrap_or(0.0);
        let end = if self.brightness.is_some() { 290.0 } else { 530.0 };
        ui.faded(if self.volume.is_some() { 1.0 } else { 0.35 }, |ui| {
            self.draw_level(ui, Id::Volume, "Volume", if level < 0.005 { "\u{E74F}" } else { "\u{E767}" }, 64.0, end, level, self.volume.is_some());
        });
        if let Some(level) = self.brightness { self.draw_level(ui, Id::Brightness, "Brightness", "\u{E706}", 310.0, 536.0, level, true) }

        if let Some((text, p)) = &self.activity {
            ui.text(text, font(13.0, WHITE), rect(64.0, 228.0, 214.0, 24.0), Align::Left);
            ui.bar(rect(290.0, 237.5, 180.0, 5.0), *p as f64 / 100.0, BLUE);
            ui.text(&format!("{p}%"), font(13.0, BLUE).bold().digits(), rect(470.0, 228.0, 40.0, 24.0), Align::Right);
            ui.button(Id::ActivityClose, "Dismiss activity", "\u{E711}", icon(9.0, WHITE), rect(516.0, 228.0, 24.0, 24.0), true);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_level(&self, ui: &mut Ui, id: Id, name: &str, glyph: &str, x: f32, end: f32, level: f64, enabled: bool) {
        ui.text(glyph, icon(15.0, WHITE), rect(x, 194.0, 15.0, 24.0), Align::Left);
        ui.slider(id, name, rect(x + 25.0, 194.0, end - x - 63.0, 24.0), level, 1.0, enabled);
        ui.text(&percent(level), font(11.0, GRAY).digits(), rect(end - 34.0, 194.0, 34.0, 24.0), Align::Right);
    }

    // ---- Mouse ----

    fn hit(&self, x: f32, y: f32) -> Option<&Item> { self.items.iter().rev().find(|i| !matches!(i.id, Id::Text(_)) && i.rect.has(x, y)) }

    // Updates what the mouse is on, and says whether that changed.
    fn find_hot(&mut self) -> bool {
        let hot = self.mouse.and_then(|(x, y)| self.hit(x, y)).map(|i| i.id);
        if hot == self.hot { return false }
        let chip = |id| match id { Some(Id::Chip(i)) => Some(i), _ => None };
        if chip(hot) != chip(self.hot) { self.set_tooltip(chip(hot).and_then(|i| self.chips.get(i)).map(|c| c.tip.as_str())) }
        self.hot = hot;
        true
    }

    fn set_tooltip(&self, text: Option<&str>) {
        let text = HSTRING::from(text.unwrap_or(""));
        let info = tool(self.hwnd, PWSTR(text.as_ptr() as _));
        unsafe {
            SendMessageW(self.tooltip, TTM_POP, None, None);
            SendMessageW(self.tooltip, TTM_ACTIVATE, Some(WPARAM(!text.is_empty() as usize)), None);
            SendMessageW(self.tooltip, TTM_UPDATETIPTEXTW, None, Some(LPARAM(&info as *const _ as isize)));
        }
    }

    pub fn mouse_move(&mut self, x: f32, y: f32, button: bool) {
        self.mouse = Some((x, y));
        let (w, h) = self.size();
        let over = (x as f64 - W / 2.0).abs() <= w / 2.0 && (y as f64) < h;
        if over && !self.over_pill && !self.expanded { self.timer(HOVER_IN, 120) }
        if !over { self.stop(HOVER_IN) }
        self.over_pill = over;
        if self.sliding.is_some() { return self.slide(x) }
        match &self.grabbed {
            Some(_) if !button => self.grabbed = None,
            Some((_, fx, fy)) if (x - fx).abs() >= 4.0 || (y - fy).abs() >= 4.0 => { // the Windows default drag distance
                let (paths, ..) = self.grabbed.take().unwrap();
                self.drag_out(paths);
            }
            _ => {}
        }
        if self.find_hot() { self.dirty = true }
    }

    pub fn mouse_leave(&mut self) {
        self.stop(HOVER_IN);
        self.over_pill = false;
        self.mouse = None;
        if self.find_hot() { self.dirty = true }
    }

    pub fn mouse_down(&mut self, x: f32, y: f32) {
        self.mouse = Some((x, y));
        self.find_hot();
        let Some(Item { id, enabled: true, .. }) = self.hit(x, y).cloned() else { return };
        self.dirty = true;
        match id {
            Id::Seek | Id::Volume | Id::Brightness => { self.sliding = Some(id); self.slide(x) }
            Id::Chip(i) => if let Some(c) = self.chips.get(i) { self.grabbed = Some((c.paths.clone(), x, y)) },
            _ => self.pressed = Some(id),
        }
        if self.grabbed.is_none() { unsafe { SetCapture(self.hwnd); } }
    }

    pub fn mouse_up(&mut self, x: f32, y: f32) {
        self.grabbed = None;
        if self.sliding == Some(Id::Seek) { self.seek(self.seek_to) }
        let clicked = self.pressed.filter(|id| self.hit(x, y).is_some_and(|i| i.id == *id));
        self.release();
        if let Some(id) = clicked { self.click(id) }
        unsafe { _ = ReleaseCapture() };
    }

    pub fn release(&mut self) {
        self.sliding = None;
        self.pressed = None;
        self.dirty = true;
    }

    pub fn wheel(&mut self, x: f32, y: f32, delta: f32) {
        if !self.expanded || !rect(66.0, 120.0, 296.0, 64.0).has(x, y) { return }
        self.scroll -= delta;
        self.keep_scroll();
        self.dirty = true;
    }

    fn keep_scroll(&mut self) { self.scroll = self.scroll.min(62.0 * self.chips.len() as f32 - 296.0).max(0.0) }

    fn slide(&mut self, x: f32) {
        let Some((id, r, max)) = self.items.iter().find(|i| Some(i.id) == self.sliding).and_then(|i| Some((i.id, i.rect, i.value?.1))) else { return };
        self.set_value(id, max * ((x - r.x) / r.w).clamp(0.0, 1.0) as f64);
    }

    pub fn set_value(&mut self, id: Id, value: f64) {
        self.dirty = true;
        match id {
            Id::Volume => self.set_volume(value),
            Id::Brightness => self.set_brightness(value),
            _ => self.seek_to = value,
        }
    }

    pub fn click(&mut self, id: Id) {
        match id {
            Id::Play => _ = self.media_tx.send(Msg::Toggle),
            Id::Next => _ = self.media_tx.send(Msg::Next),
            Id::Prev => _ = self.media_tx.send(Msg::Prev),
            Id::TimerLess => self.timer_minutes = step(self.timer_minutes, false),
            Id::TimerMore => self.timer_minutes = step(self.timer_minutes, true),
            Id::TimerStart => self.start_timer(Duration::from_secs(self.timer_minutes as u64 * 60)),
            Id::TimerCancel => self.timer_end = None,
            Id::ActivityClose => self.activity = None,
            Id::Remove(i) => if let Some(c) = self.chips.get(i) { let paths = c.paths.clone(); self.remove_files(&paths) },
            _ => {}
        }
        self.refresh();
    }

    fn cursor_on_pill(&self, depth: f64) -> bool {
        let mut p = POINT::default();
        if !self.visible || unsafe { GetCursorPos(&mut p) }.is_err() { return false }
        let (x, y) = ((p.x - self.at.0) as f64 / self.scale, (p.y - self.at.1) as f64 / self.scale);
        let (w, h) = self.size();
        (x - W / 2.0).abs() <= w / 2.0 && y >= 0.0 && y <= h.min(depth)
    }

    pub fn expand(&mut self) {
        if self.expanded { return }
        self.expanded = true;
        self.outside_ticks = 0;
        self.timer(HOVER_OUT, 150);
        _ = self.media_tx.send(Msg::Recheck);
        self.read_volume();
        _ = self.brightness_tx.send(None);
        self.refresh();
    }

    pub fn collapse(&mut self) {
        self.stop(HOVER_OUT);
        self.expanded = false;
        self.refresh();
    }

    pub fn on_timer(&mut self, id: usize) {
        match id {
            HOVER_IN => { self.stop(HOVER_IN); if !self.pinned && self.cursor_on_pill(H) { self.expand() } }
            EDGE => {
                self.edge_ticks = if !self.pinned && self.cursor_on_pill(4.0) { self.edge_ticks + 1 } else { 0 };
                if self.edge_ticks >= 4 { self.expand() }
            }
            // Mouse events don't arrive during a file drag, so closing goes by the real cursor position.
            HOVER_OUT => {
                let stay = self.pinned || self.dragging_out || self.sliding.is_some() || self.cursor_on_pill(H);
                self.outside_ticks = if stay { 0 } else { self.outside_ticks + 1 };
                if self.outside_ticks >= 2 { self.collapse() }
            }
            HUD_OFF => { self.stop(HUD_OFF); self.hud_on = false; self.refresh() }
            METER => {
                self.levels.rotate_left(1);
                self.levels[3] = self.audio.peak().sqrt();
                self.dirty = true;
            }
            TICK => self.tick(),
            FRAME => self.dirty = true,
            _ => {}
        }
    }

    fn tick(&mut self) {
        let hide = self.fullscreen_app_in_front();
        if hide == self.visible {
            self.visible = !hide;
            if hide { self.collapse() } else { self.place(); self.refresh() }
        }
        if !hide && !self.pinned { self.tuck(self.over_maximized_window()) }
        if let Some(end) = self.timer_end {
            self.dirty = true;
            if SystemTime::now() >= end { self.finish_timer() }
        }
        if self.expanded { self.dirty = true; self.read_volume() }
        self.check_arrivals();
        self.check_battery();
    }

    // ---- Media ----

    pub fn media_changed(&mut self, state: media::State) {
        self.media = state;
        self.refresh();
    }

    pub fn seek(&mut self, to: f64) {
        self.media.set_position(to);
        _ = self.media_tx.send(Msg::Seek(to));
    }

    // ---- Shelf ----

    pub fn drag_over(&mut self) -> bool {
        if self.dragging_out { return false }
        self.expand();
        true
    }

    // Replaces whatever was watched before; no folders turns it off.
    pub fn watch(&mut self, folders: Vec<PathBuf>) {
        self.watchers.clear();
        self.arriving.clear();
        self.watch_round += 1;
        let round = self.watch_round;
        self.watchers = folders.iter().filter_map(|folder| Watcher::new(folder, move |old, path| {
            // Browsers rename a finished download. Any other rename is the user tidying up.
            if unfinished(&path) || old.is_some_and(|o| !unfinished(&o)) { return }
            native::post(move |a| if a.watch_round == round { a.arriving.insert(path, None); });
        })).collect();
    }

    fn check_arrivals(&mut self) {
        for path in self.arriving.keys().cloned().collect::<Vec<_>>() {
            let skip = FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM | FILE_ATTRIBUTE_TEMPORARY;
            let info = match fs::metadata(&path) {
                Ok(i) if i.is_file() && i.file_attributes() & skip.0 == 0 => i,
                _ => { self.arriving.remove(&path); continue }
            };
            // Fails while something is still writing.
            if let Err(e) = OpenOptions::new().read(true).share_mode((FILE_SHARE_READ | FILE_SHARE_DELETE).0).open(&path) {
                if e.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32) { self.arriving.remove(&path); }
                continue;
            }
            if info.len() == 0 {
                // Firefox holds the name with an empty file, then renames the real one over it.
                if info.created().ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > Duration::from_secs(60)) { self.arriving.remove(&path); }
            } else if self.arriving[&path] != Some(info.len()) {
                self.arriving.insert(path, Some(info.len()));
            } else {
                self.arriving.remove(&path);
                self.catch(path);
            }
        }
        let gone: Vec<_> = self.caught.iter().filter(|f| !f.exists()).cloned().collect();
        if !gone.is_empty() && !self.dragging_out { self.remove_files(&gone) }
    }

    fn catch(&mut self, path: PathBuf) {
        // Dragging a file from the shelf into Downloads shouldn't bring it straight back.
        let just_dragged = self.dragging_out || self.dragged_at.is_some_and(|t| t.elapsed() < Duration::from_secs(10));
        let name = file_name(&path);
        if listed(&self.files, &path) || just_dragged && self.dragged.iter().any(|d| d.to_lowercase() == name.to_lowercase()) { return }
        self.files.insert(0, path.clone());
        self.caught.push(path);
        if self.caught.len() > MAX_CAUGHT { self.remove_files(&[self.caught[0].clone()]) } else { self.fill_shelf() }
        if !self.hud_on { self.show_hud("\u{E8B7}", WHITE, None, name, 2.5) }
    }

    pub fn add_files(&mut self, paths: Vec<PathBuf>) {
        self.caught.retain(|f| !listed(&paths, f)); // dropped by hand, so it stays
        for p in paths { if p.exists() && !listed(&self.files, &p) { self.files.push(p) } }
        self.fill_shelf();
    }

    pub fn remove_files(&mut self, gone: &[PathBuf]) {
        self.files.retain(|f| !gone.contains(f));
        self.caught.retain(|f| !gone.contains(f));
        self.fill_shelf();
    }

    fn drag_out(&mut self, paths: Vec<PathBuf>) {
        let present: Vec<_> = paths.iter().filter(|p| p.exists()).cloned().collect();
        if present.is_empty() { return self.remove_files(&paths) }
        self.dragging_out = true;
        self.dragged = present.iter().map(|p| file_name(p)).collect();
        let hwnd = self.hwnd;
        self.after = Some(Box::new(move || {
            let taken = crate::shell::drag(hwnd, &present);
            with_app(|a| {
                a.dragging_out = false;
                a.dragged_at = Some(Instant::now());
                // Explorer reports nothing after a move it did itself, so also drop files that left their old place.
                let gone: Vec<_> = paths.into_iter().filter(|p| taken || !p.exists()).collect();
                a.remove_files(&gone);
            });
        }));
    }

    fn fill_shelf(&mut self) {
        let mut old: HashMap<PathBuf, _> = self.chips.drain(..).filter(|c| c.paths.len() == 1).map(|mut c| (c.paths.remove(0), c.icon)).collect();
        if self.files.len() > 1 {
            let icon = native::file_icon(&std::env::temp_dir()).map(Rc::new);
            self.chips.push(Chip { paths: self.files.clone(), label: format!("All {}", self.files.len()), tip: "Drag every file at once".into(), icon });
        }
        for f in &self.files {
            let icon = old.remove(f).unwrap_or_else(|| native::preview(f).or_else(|| native::file_icon(f)).map(Rc::new));
            self.chips.push(Chip { paths: vec![f.clone()], label: file_name(f), tip: f.to_string_lossy().into_owned(), icon });
        }
        self.keep_scroll();
        self.refresh();
    }

    // ---- Timer ----

    pub fn start_timer(&mut self, length: Duration) {
        self.timer_end = Some(SystemTime::now() + length);
        self.refresh();
    }

    fn finish_timer(&mut self) {
        self.timer_end = None;
        self.show_hud("\u{E916}", ORANGE, None, "Time's up".into(), 10.0);
        let alarm = PathBuf::from(std::env::var_os("WINDIR").unwrap_or_default()).join(r"Media\Alarm01.wav");
        unsafe { if !PlaySoundW(&HSTRING::from(alarm.as_path()), None, SND_FILENAME | SND_ASYNC | SND_NODEFAULT).as_bool() { _ = MessageBeep(MB_ICONEXCLAMATION) } }
    }

    // ---- Live activities: TinyNotch.exe --show "Rendering" --progress 60 ----

    // The message is the progress (or nothing), a line break, then the text. No text clears the activity.
    pub fn receive(&mut self, message: &str) {
        let Some((progress, text)) = message.split_once('\n') else { return };
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        match progress.trim().parse::<i32>() {
            _ if text.is_empty() => self.activity = None,
            Err(_) => return self.show_hud("\u{EA8F}", BLUE, None, text, 6.0),
            Ok(p) if p < 100 => self.activity = Some((text, p.max(0))),
            Ok(_) => {
                self.activity = None;
                return self.show_hud("\u{E73E}", GREEN, None, text, 4.0);
            }
        }
        self.refresh();
    }

    // ---- Volume, brightness, battery ----

    pub fn volume_changed(&mut self, level: f64, muted: bool) {
        if self.expanded { self.read_volume(); self.dirty = true; return }
        let level = if muted { 0.0 } else { level };
        self.show_hud(if level < 0.005 { "\u{E74F}" } else { "\u{E767}" }, WHITE, Some(level), percent(level), 1.6);
    }

    pub fn set_volume(&mut self, level: f64) {
        self.audio.set(level);
        self.volume = Some(level);
    }

    fn read_volume(&mut self) {
        if self.sliding == Some(Id::Volume) { return }
        self.volume = self.audio.read().map(|(level, muted)| if muted { 0.0 } else { level });
    }

    pub fn set_brightness(&mut self, level: f64) {
        self.brightness = Some(level);
        _ = self.brightness_tx.send(Some(level));
    }

    pub fn show_brightness(&mut self, level: Option<f64>) {
        if self.sliding == Some(Id::Brightness) { return }
        self.brightness = level;
        self.dirty = true;
    }

    pub fn brightness_changed(&mut self, level: f64) {
        if self.expanded { self.show_brightness(Some(level)) } else { self.show_hud("\u{E706}", WHITE, Some(level), percent(level), 1.6) }
    }

    pub fn check_battery(&mut self) {
        let mut p = SYSTEM_POWER_STATUS::default();
        // 128: no battery. 255: unknown.
        if unsafe { GetSystemPowerStatus(&mut p) }.is_err() || p.BatteryFlag & 128 != 0 || p.BatteryLifePercent > 100 { return }
        let (plugged, now) = (p.ACLineStatus == 1, p.BatteryLifePercent as i32);
        let level = Some(now as f64 / 100.0);
        if self.plugged.is_some_and(|was| was != plugged) {
            self.show_hud(if plugged { "\u{EA93}" } else { "\u{E83F}" }, if plugged { GREEN } else { WHITE }, level, format!("{now}%"), 2.5);
        } else if !plugged && crossed_low(self.battery, now) {
            self.show_hud("\u{E851}", RED, level, format!("{now}%"), 5.0);
        }
        (self.plugged, self.battery) = (Some(plugged), now);
    }
}

// ---- Tooltip with a file's full path ----

fn tool(hwnd: HWND, text: PWSTR) -> TTTOOLINFOW {
    TTTOOLINFOW { cbSize: size_of::<TTTOOLINFOW>() as u32, uFlags: TTF_IDISHWND | TTF_SUBCLASS, hwnd, uId: hwnd.0 as usize, lpszText: text, ..Default::default() }
}

unsafe fn make_tooltip(hwnd: HWND) -> Result<HWND> {
    let tip = CreateWindowExW(WS_EX_TOPMOST, TOOLTIPS_CLASSW, None, WS_POPUP | WINDOW_STYLE(TTS_NOPREFIX | TTS_ALWAYSTIP), 0, 0, 0, 0, Some(hwnd), None, None, None)?;
    let mut empty = [0u16];
    SendMessageW(tip, TTM_ADDTOOLW, None, Some(LPARAM(&tool(hwnd, PWSTR(empty.as_mut_ptr())) as *const _ as isize)));
    SendMessageW(tip, TTM_ACTIVATE, Some(WPARAM(0)), None);
    Ok(tip)
}
