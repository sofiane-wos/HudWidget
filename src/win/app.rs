//! Windows, tray, hotkeys and the three polling threads.
use super::{dialog, fps, install, net, sensors, sys::*};
use crate::gfx::Fonts;
use crate::model::*;
use crate::ui::{self, Action, Flag, Frame, Value};
use std::cell::RefCell;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use std::{ffi::c_void, mem, ptr};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::*;
use windows_sys::Win32::System::RemoteDesktop::WTSRegisterSessionNotification;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::*;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_DATA: u32 = WM_APP + 1;
const WM_TRAY: u32 = WM_APP + 2;
const WM_SHOW_APP: u32 = WM_APP + 3;
const WM_QUIT_APP: u32 = WM_APP + 9;
const OVERLAY_CLASS: &str = "HudOverlayRs";

/// What the worker threads are allowed to do, and what they found.
#[derive(Default)]
struct Shared {
    consent: Consent,
    settings: Settings,
    visible: bool,
    session_locked: bool,
    drawer: bool,
    /// Bumped when consent or region changes: older results are dropped.
    epoch: u64,
    test: [u64; 4],
    data: Data,
    quit: bool,
}

type Link = Arc<(Mutex<Shared>, Condvar)>;

#[derive(Clone, Copy, PartialEq)]
enum Job { Hardware, Network, Gaming, Fps }

impl Shared {
    fn allowed(&self, job: Job) -> bool {
        !self.settings.demo && match job {
            Job::Hardware => self.consent.hardware_ok(),
            Job::Network => self.consent.network_ok(),
            Job::Gaming => self.consent.gaming_ok(),
            // Only while the number is actually on screen.
            Job::Fps => self.consent.fps_ok() && self.settings.overlay && self.settings.shows(0) && !self.session_locked,
        }
    }

    /// None = wait until something changes.
    fn interval(&self, job: Job) -> Option<Duration> {
        let secs = match job {
            Job::Hardware => self.settings.hardware_secs,
            Job::Network => self.settings.network_secs,
            Job::Gaming => self.settings.gaming_secs,
            Job::Fps => return Some(Duration::from_secs(1)),
        };
        let active = self.visible && !self.session_locked;
        if secs == 0 || (!active && self.settings.pause_hidden) { return None; }
        Some(Duration::from_secs(secs as u64 * if active { 1 } else { 5 }))
    }
}

/// Blocks until the job should run. Returns (epoch, settings, consent, drawer), or None to quit.
fn wait(link: &Link, job: Job, last: &mut Option<Instant>, seen: &mut u64, mut release: impl FnMut()) -> Option<(u64, Settings, Consent, bool)> {
    let (lock, cv) = &**link;
    let mut s = lock.lock().unwrap();
    loop {
        if s.quit { return None; }
        if !s.allowed(job) { release(); }
        let test = s.test[job as usize];
        let interval = s.interval(job);
        let forced = test != *seen;
        let due = forced || interval.is_some_and(|i| last.is_none_or(|t| t.elapsed() >= i));
        if due && s.allowed(job) {
            *seen = test;
            *last = Some(Instant::now());
            return Some((s.epoch, s.settings.clone(), s.consent, s.drawer));
        }
        let pause = match (interval, *last) {
            (Some(i), Some(t)) if s.allowed(job) => i.saturating_sub(t.elapsed()).max(Duration::from_millis(50)),
            _ => Duration::from_secs(3600),
        };
        s = cv.wait_timeout(s, pause).unwrap().0;
    }
}

/// Stores a result unless consent or settings changed while it was measured.
fn publish(link: &Link, hwnd: usize, job: Job, epoch: u64, store: impl FnOnce(&mut Data)) {
    let mut s = link.0.lock().unwrap();
    if s.epoch != epoch || !s.allowed(job) { return; }
    let before = s.data.clone();
    store(&mut s.data);
    if s.data == before { return; } // nothing new to draw
    drop(s);
    unsafe { PostMessageW(hwnd as HWND, WM_DATA, 0, 0); }
}

fn hardware_worker(link: Link, hwnd: usize) {
    let (mut last, mut seen) = (None, 0);
    let mut sensors: Option<(u64, sensors::Sensors)> = None;
    while let Some((epoch, _, _, drawer)) = wait(&link, Job::Hardware, &mut last, &mut seen, || sensors = None) {
        if sensors.as_ref().is_none_or(|(e, _)| *e != epoch) {
            drop(sensors.take()); // close the old libraries before reopening
            sensors = Some((epoch, sensors::Sensors::new()));
            std::thread::sleep(Duration::from_millis(500)); // counters need two samples
        }
        let Some((_, source)) = sensors.as_mut() else { continue };
        let reading = source.read(drawer);
        publish(&link, hwnd, Job::Hardware, epoch, |d| { d.peaks.update(&reading); d.hw = reading; });
    }
}

fn network_worker(link: Link, hwnd: usize) {
    let (mut last, mut seen) = (None, 0);
    let mut stats: [PingStats; 3] = Default::default();
    let mut previous: Option<(u64, u32, (u64, u64), Instant)> = None;
    let mut public: (Option<Instant>, String) = (None, String::new());
    while let Some((epoch, _, consent, _)) = wait(&link, Job::Network, &mut last, &mut seen, || ()) {
        let Some(a) = net::adapter() else {
            previous = None;
            publish(&link, hwnd, Job::Network, epoch, |d| d.net = Network { adapter: "No active network adapter".into(), ..Default::default() });
            continue;
        };
        if previous.is_some_and(|p| p.0 != epoch || p.1 != a.index) { stats = Default::default(); previous = None; }
        let now = Instant::now();
        let bytes = net::traffic(a.index);
        let throughput = match (previous, bytes) {
            (Some((_, _, old, at)), Some(new)) => {
                let secs = now.duration_since(at).as_secs_f64().max(0.1);
                let rate = |n: u64, o: u64| n.saturating_sub(o) as f64 * 8.0 / secs / 1e6;
                format!("down {:.2}  up {:.2} Mbit/s", rate(new.0, old.0), rate(new.1, old.1))
            }
            _ => "down/up: needs two samples".into(),
        };
        previous = bytes.map(|b| (epoch, a.index, b, now));
        let gateway = a.gateway;
        let dns = a.dns;
        let (g, i, d) = std::thread::scope(|scope| {
            let g = scope.spawn(move || gateway.and_then(net::ping));
            let d = scope.spawn(move || dns.and_then(net::dns));
            let i = net::ping([1, 1, 1, 1].into());
            (g.join().unwrap_or(None), i, d.join().unwrap_or(None))
        });
        for (s, v) in stats.iter_mut().zip([g, i, d]) { s.add(v); }
        let [g, i, d] = [stats[0].summary(), stats[1].summary(), stats[2].summary()];
        let ms = |v: Option<f64>| v.map_or("N/A".into(), |v| format!("{v:.0}"));
        if consent.public_ip_ok() && public.0.is_none_or(|t| t.elapsed() > Duration::from_secs(3600)) {
            // Check again: the choice may have just changed.
            if link.0.lock().unwrap().consent.public_ip_ok() {
                public = (Some(Instant::now()), format!("Public: {}", net::public_ip().unwrap_or("N/A".into())));
            }
        }
        let network = Network {
            adapter: format!("{} · {} · {}", a.kind, a.name, if a.link_mbps > 0.0 { format!("{:.0} Mbit/s", a.link_mbps) } else { "speed N/A".into() }),
            ping: i.last,
            lines: vec![
                format!("router {} ms · internet {} ms · DNS {} ms", ms(g.last), ms(i.last), ms(d.last)),
                format!("min/avg/max {}/{}/{} ms", ms(i.min), ms(i.avg), ms(i.max)),
                format!("jitter {} ms · loss {:.0}%", i.jitter.map_or("N/A".into(), |v| format!("{v:.1}")), i.loss),
                throughput,
            ],
            public_ip: if consent.public_ip_ok() { public.1.clone() } else { String::new() },
        };
        publish(&link, hwnd, Job::Network, epoch, |data| data.net = network);
    }
}

fn gaming_worker(link: Link, hwnd: usize) {
    let (mut last, mut seen) = (None, 0);
    let mut stats: Vec<PingStats> = Vec::new();
    let mut key = (u64::MAX, 0);
    while let Some((epoch, settings, _, _)) = wait(&link, Job::Gaming, &mut last, &mut seen, || ()) {
        let hosts = REGIONS[settings.region].1;
        if key != (epoch, settings.region) {
            key = (epoch, settings.region);
            stats = hosts.iter().map(|_| PingStats::default()).collect();
        }
        let results: Vec<Option<f64>> = std::thread::scope(|scope| {
            let jobs: Vec<_> = hosts.iter().map(|(_, host)| scope.spawn(move || net::tcp(host, 443))).collect();
            jobs.into_iter().map(|j| j.join().unwrap_or(None)).collect()
        });
        let lines = hosts.iter().zip(&mut stats).zip(results).map(|(((name, _), s), r)| {
            s.add(r);
            let sum = s.summary();
            match (sum.avg, estimate(&sum, settings.offset_min, settings.offset_max)) {
                (Some(rtt), Some((lo, hi, grade))) => format!("{name:<11} {rtt:>3.0} ms → {lo:.0}-{hi:.0}  {grade}"),
                _ => format!("{name:<11} unreachable"),
            }
        }).collect();
        publish(&link, hwnd, Job::Gaming, epoch, |d| d.game = lines);
    }
}

fn fps_worker(link: Link, hwnd: usize) {
    let (mut last, mut seen) = (None, 0);
    let mut tracer: Option<Result<fps::Tracer, &'static str>> = None;
    while let Some((epoch, ..)) = wait(&link, Job::Fps, &mut last, &mut seen, || tracer = None) {
        // Dropping the tracer stops the Windows trace session.
        if matches!(&tracer, Some(Ok(t)) if t.is_dead()) { tracer = None; }
        let (value, note) = match tracer.get_or_insert_with(fps::Tracer::new) {
            Ok(t) => (t.sample(), ""),
            Err(e) => (None, *e),
        };
        publish(&link, hwnd, Job::Fps, epoch, |d| { d.fps = value; d.fps_note = note; });
    }
}

// ---- windows ----

struct View { hwnd: HWND, frame: Option<Frame>, scroll: f32 }

/// A corner drag in progress.
#[derive(Clone, Copy)]
struct Resizing { hwnd: HWND, cursor: (i32, i32), size: (f32, f32), scale: f32 }

#[derive(Clone, Copy, PartialEq)]
enum Screen { Consent, Widget, Settings }

struct App {
    link: Link,
    fonts: Fonts,
    main: View,
    overlay: View,
    screen: Screen,
    choices: [Option<bool>; 3],
    public_ip: bool,
    consent: Consent,
    settings: Settings,
    autostart: bool,
    demo_tick: u32,
    resizing: Option<Resizing>,
}

thread_local! { static APP: RefCell<Option<App>> = const { RefCell::new(None) }; }

/// Runs `f` on the app. Re-entrant calls (Windows sends messages inside calls) are skipped.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| a.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

fn load<T: serde::de::DeserializeOwned + Default>(file: &str) -> T {
    std::fs::read(install::data_dir().join(file)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn save(file: &str, value: &impl serde::Serialize) -> bool {
    let path = install::data_dir().join(file);
    let temp = path.with_extension("tmp");
    let _ = std::fs::create_dir_all(install::data_dir());
    serde_json::to_vec_pretty(value).ok()
        .is_some_and(|b| std::fs::write(&temp, b).and_then(|_| std::fs::rename(&temp, &path)).is_ok())
}

// Monitor work areas as (name, left, top, width, height, primary).
unsafe extern "system" fn monitor_proc(m: HMONITOR, _: HDC, _: *mut RECT, list: LPARAM) -> BOOL {
    let list = &mut *(list as *mut Vec<(String, (i32, i32, i32, i32), bool)>);
    if let Some(info) = monitor_info(m) { list.push(info); }
    1
}

unsafe fn monitor_info(m: HMONITOR) -> Option<(String, (i32, i32, i32, i32), bool)> {
    let mut i: MONITORINFOEXW = mem::zeroed();
    i.monitorInfo.cbSize = mem::size_of::<MONITORINFOEXW>() as u32;
    if GetMonitorInfoW(m, &mut i.monitorInfo) == 0 { return None; }
    let r = i.monitorInfo.rcWork;
    Some((from_wide(&i.szDevice), (r.left, r.top, r.right - r.left, r.bottom - r.top), i.monitorInfo.dwFlags & 1 != 0))
}

fn monitors() -> Vec<(String, (i32, i32, i32, i32), bool)> {
    let mut list = Vec::new();
    unsafe { EnumDisplayMonitors(ptr::null_mut(), ptr::null(), Some(monitor_proc), &mut list as *mut _ as LPARAM); }
    list
}

unsafe fn current_monitor(hwnd: HWND) -> Option<(String, (i32, i32, i32, i32), bool)> {
    monitor_info(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST))
}

unsafe fn rect(hwnd: HWND) -> RECT {
    let mut r: RECT = mem::zeroed();
    GetWindowRect(hwnd, &mut r);
    r
}

unsafe fn move_to(hwnd: HWND, x: i32, y: i32) {
    SetWindowPos(hwnd, ptr::null_mut(), x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
}

/// Puts the frame on a layered window (per-pixel transparency).
pub(super) unsafe fn present(hwnd: HWND, frame: &Frame) {
    let c = &frame.canvas;
    let screen = GetDC(ptr::null_mut());
    let dc = CreateCompatibleDC(screen);
    let mut info: BITMAPINFO = mem::zeroed();
    info.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = c.w as i32;
    info.bmiHeader.biHeight = -(c.h as i32);
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    let mut bits: *mut c_void = ptr::null_mut();
    let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0);
    if !bitmap.is_null() {
        ptr::copy_nonoverlapping(c.px.as_ptr(), bits as *mut u32, c.px.len());
        let old = SelectObject(dc, bitmap);
        let size = SIZE { cx: c.w as i32, cy: c.h as i32 };
        let origin = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION { BlendOp: 0, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: 1 };
        UpdateLayeredWindow(hwnd, screen, ptr::null(), &size, dc, &origin, 0, &blend, ULW_ALPHA);
        SelectObject(dc, old);
        DeleteObject(bitmap);
    }
    DeleteDC(dc);
    ReleaseDC(ptr::null_mut(), screen);
}

fn discard_pixels(mut frame: Frame) -> Frame {
    frame.canvas.px = Vec::new();
    frame
}

impl App {
    fn dpi(hwnd: HWND) -> f32 { unsafe { GetDpiForWindow(hwnd).max(96) as f32 / 96.0 } }

    fn render(&mut self) {
        let data = self.link.0.lock().unwrap().data.clone();
        let drawer = self.link.0.lock().unwrap().drawer;
        let state = ui::WidgetState { data: &data, consent: self.consent, settings: &self.settings, drawer };
        unsafe {
            if IsWindowVisible(self.main.hwnd) != 0 {
                let view = current_monitor(self.main.hwnd).map_or(900.0, |m| m.1 .3 as f32);
                let scale = Self::dpi(self.main.hwnd) * self.settings.scale;
                let scroll = self.main.scroll;
                let frame = match self.screen {
                    Screen::Consent => ui::consent(&mut self.fonts, scale, view, scroll, self.choices, self.public_ip),
                    Screen::Widget => ui::widget(&mut self.fonts, scale, view, scroll, &state),
                    Screen::Settings => ui::settings(&mut self.fonts, scale, view, scroll, &ui::SettingsState {
                        settings: &self.settings, consent: self.consent, autostart: self.autostart,
                        elevated: is_elevated(), driver: sensors::driver_installed(),
                    }),
                };
                present(self.main.hwnd, &frame);
                self.main.frame = Some(discard_pixels(frame));
                // Keep it on screen as it grows.
                if let Some(m) = current_monitor(self.main.hwnd).filter(|_| self.resizing.is_none()) {
                    let r = rect(self.main.hwnd);
                    let (x, y) = clamp_to(m.1, r.left, r.top, r.right - r.left, r.bottom - r.top);
                    if (x, y) != (r.left, r.top) { move_to(self.main.hwnd, x, y); }
                }
            }
            if IsWindowVisible(self.overlay.hwnd) != 0 {
                let scale = Self::dpi(self.overlay.hwnd) * self.settings.overlay_scale;
                let frame = ui::overlay(&mut self.fonts, scale, &state);
                // Against the right or bottom edge, it stays there when its size changes.
                let kept = current_monitor(self.overlay.hwnd)
                    .filter(|_| self.resizing.is_none() && self.overlay.frame.is_some())
                    .map(|m| {
                        let r = rect(self.overlay.hwnd);
                        let old = (r.left, r.top, r.right - r.left, r.bottom - r.top);
                        let new = keep_edges(m.1, old, frame.canvas.w as i32, frame.canvas.h as i32);
                        (m, old, new)
                    });
                present(self.overlay.hwnd, &frame);
                if let Some(((name, area, _), old, (x, y))) = kept {
                    if (x, y) != (old.0, old.1) {
                        move_to(self.overlay.hwnd, x, y);
                        self.settings.overlay_spot = Some(Spot { monitor: name, x: x - area.0, y: y - area.1 });
                        self.save_settings();
                    }
                }
                self.overlay.frame = Some(discard_pixels(frame));
            }
        }
    }

    /// Window styles, visibility and what the workers may do. Call after any change.
    fn apply(&mut self) {
        unsafe {
            let style = |locked: bool, extra: u32| WS_EX_LAYERED | WS_EX_TOOLWINDOW | extra | if locked { WS_EX_TRANSPARENT } else { 0 };
            let consenting = self.screen != Screen::Widget;
            SetWindowLongPtrW(self.main.hwnd, GWL_EXSTYLE, style(self.settings.locked && !consenting, 0) as isize);
            let z = if self.settings.on_top { HWND_TOPMOST } else { HWND_NOTOPMOST };
            SetWindowPos(self.main.hwnd, z, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            SetWindowLongPtrW(self.overlay.hwnd, GWL_EXSTYLE, style(self.settings.overlay_locked, WS_EX_NOACTIVATE | WS_EX_TOPMOST) as isize);
            let show = self.settings.overlay && self.consent.done();
            let shown = IsWindowVisible(self.overlay.hwnd) != 0;
            if show && !shown { self.show_overlay(); }
            if !show && shown { ShowWindow(self.overlay.hwnd, SW_HIDE); }
        }
        self.sync();
        self.render();
    }

    fn sync(&mut self) {
        let visible = unsafe { IsWindowVisible(self.main.hwnd) != 0 || IsWindowVisible(self.overlay.hwnd) != 0 };
        let (lock, cv) = &*self.link;
        let mut s = lock.lock().unwrap();
        let (c, old, new) = (s.consent, &s.settings, &self.settings);
        let changed = c.hardware != self.consent.hardware || c.network != self.consent.network || c.gaming != self.consent.gaming
            || c.public_ip != self.consent.public_ip || c.fps != self.consent.fps || c.version != self.consent.version
            || old.demo != new.demo || old.region != new.region;
        if changed {
            // Forget old readings so nothing from a revoked or demo source remains.
            s.epoch += 1;
            s.data = Data::default();
            if new.demo { s.data = demo_data(0); }
            for t in &mut s.test { *t += 1; }
        }
        s.consent = self.consent;
        s.settings = self.settings.clone();
        s.visible = visible;
        cv.notify_all();
    }

    fn save_settings(&self) { save("settings.json", &self.settings); }

    unsafe fn place_main(&mut self) {
        self.render();
        let list = monitors();
        // Saved monitor, else a second screen, else the main one.
        let saved = self.settings.spot.clone();
        let chosen = list.iter().find(|m| saved.as_ref().is_some_and(|s| s.monitor == m.0))
            .or_else(|| list.iter().find(|m| !m.2)).or(list.first());
        let Some((name, area, _)) = chosen.cloned() else { return };
        // Two passes: changing monitor may change DPI and size.
        for _ in 0..2 {
            let r = rect(self.main.hwnd);
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let (x, y) = match &saved {
                Some(s) if s.monitor == name => (area.0 + s.x, area.1 + s.y),
                _ => (area.0 + area.2 - w - 12, area.1 + 12),
            };
            let (x, y) = clamp_to(area, x, y, w, h);
            move_to(self.main.hwnd, x, y);
            self.render();
        }
    }

    unsafe fn show_overlay(&mut self) {
        ShowWindow(self.overlay.hwnd, SW_SHOWNOACTIVATE);
        self.render();
        let list = monitors();
        let saved = self.settings.overlay_spot.clone();
        let chosen = list.iter().find(|m| saved.as_ref().is_some_and(|s| s.monitor == m.0))
            .or_else(|| list.iter().find(|m| m.2)).or(list.first());
        let Some((name, area, _)) = chosen.cloned() else { return };
        for _ in 0..2 {
            let r = rect(self.overlay.hwnd);
            let (x, y) = match &saved { Some(s) if s.monitor == name => (area.0 + s.x, area.1 + s.y), _ => (area.0 + 12, area.1 + 12) };
            let (x, y) = clamp_to(area, x, y, r.right - r.left, r.bottom - r.top);
            move_to(self.overlay.hwnd, x, y);
            self.render();
        }
    }

    /// Saves the position after a drag, snapping to screen edges.
    unsafe fn dropped(&mut self, hwnd: HWND) {
        let Some((name, area, _)) = current_monitor(hwnd) else { return };
        let r = rect(hwnd);
        let (x, y) = snap(area, r.left, r.top, r.right - r.left, r.bottom - r.top);
        move_to(hwnd, x, y);
        let spot = Some(Spot { monitor: name, x: x - area.0, y: y - area.1 });
        if hwnd == self.main.hwnd { self.settings.spot = spot; } else { self.settings.overlay_spot = spot; }
        self.save_settings();
        self.render();
    }

    /// "Move": unlock it so it can be dragged and resized; press again when done.
    fn edit_overlay(&mut self) {
        let editing = self.settings.overlay && !self.settings.overlay_locked;
        self.settings.overlay = true;
        self.settings.overlay_locked = editing;
        self.save_settings();
        self.apply();
    }

    /// Sends the overlay to a position button's spot, or to the next monitor.
    unsafe fn place_overlay(&mut self, place: Option<usize>) {
        if !self.settings.overlay {
            self.settings.overlay = true;
            self.apply();
        }
        let hwnd = self.overlay.hwnd;
        let Some((name, area, _)) = current_monitor(hwnd) else { return };
        let r = rect(hwnd);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let (name, area, (x, y)) = match place {
            Some(i) => (name, area, corner(area, w, h, i)),
            None => {
                let list = monitors();
                if list.len() < 2 {
                    defer(Deferred::Say("Only one screen was found.".into()));
                    return;
                }
                let at = list.iter().position(|m| m.0 == name).unwrap_or(0);
                let (next, to, _) = list[(at + 1) % list.len()].clone();
                (next, to, move_between(area, to, r.left, r.top, w, h))
            }
        };
        // Forget the old frame so the edge rule does not fight the move.
        self.overlay.frame = None;
        move_to(hwnd, x, y);
        self.render(); // the new screen may use another scaling
        let r = rect(hwnd);
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let (x, y) = match place { Some(i) => corner(area, w, h, i), None => clamp_to(area, x, y, w, h) };
        move_to(hwnd, x, y);
        self.settings.overlay_spot = Some(Spot { monitor: name, x: x - area.0, y: y - area.1 });
        self.save_settings();
    }

    fn set_consent(&mut self, c: Consent) {
        self.consent = c;
        // Never leave an older, more permissive file behind.
        if !save("consent.json", &c) && std::fs::remove_file(install::data_dir().join("consent.json")).is_err() {
            defer(Deferred::Say("Your choice could not be saved. Delete consent.json in %LOCALAPPDATA%\\HudWidget.".into()));
        }
    }

    fn flip(&mut self, flag: Flag) {
        let s = &mut self.settings;
        let mut c = self.consent;
        match flag {
            Flag::Hardware => c.hardware = !c.hardware,
            Flag::Network => { c.network = !c.network; if !c.network { c.public_ip = false; } }
            Flag::PublicIp => c.public_ip = !c.public_ip,
            Flag::Gaming => c.gaming = !c.gaming,
            Flag::OnTop => s.on_top = !s.on_top,
            Flag::Locked => s.locked = !s.locked,
            Flag::PauseHidden => s.pause_hidden = !s.pause_hidden,
            Flag::Overlay => s.overlay = !s.overlay,
            Flag::OverlayLocked => s.overlay_locked = !s.overlay_locked,
            Flag::Demo => s.demo = !s.demo,
            Flag::AppGlass => s.app_glass = !s.app_glass,
            Flag::OverlayGlass => s.overlay_glass = !s.overlay_glass,
            Flag::Autostart => { set_autostart(!self.autostart); self.autostart = autostart_enabled(); }
        }
        if matches!(flag, Flag::Hardware | Flag::Network | Flag::PublicIp | Flag::Gaming) { self.set_consent(c); }
        self.save_settings();
        self.apply();
    }

    fn toggle_item(&mut self, item: usize) {
        if item == 0 && !self.consent.fps {
            defer(Deferred::AskFps);
            return;
        }
        self.settings.overlay_items ^= 1 << item;
        if item == 0 && !self.settings.shows(0) {
            let mut c = self.consent;
            c.fps = false;
            self.set_consent(c);
        }
        self.save_settings();
        self.apply();
    }

    unsafe fn start_resize(&mut self, hwnd: HWND) {
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        let r = rect(hwnd);
        let scale = if hwnd == self.main.hwnd { self.settings.scale } else { self.settings.overlay_scale };
        self.resizing = Some(Resizing { hwnd, cursor: (p.x, p.y), size: ((r.right - r.left) as f32, (r.bottom - r.top) as f32), scale });
        SetCapture(hwnd);
    }

    unsafe fn drag_resize(&mut self) {
        let Some(r) = self.resizing else { return };
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        let main = r.hwnd == self.main.hwnd;
        let max = if main { MAX_SCALE } else { MAX_OVERLAY_SCALE };
        let scale = drag_scale(r.scale, r.size.0, r.size.1, (p.x - r.cursor.0) as f32, (p.y - r.cursor.1) as f32, max);
        let target = if main { &mut self.settings.scale } else { &mut self.settings.overlay_scale };
        if *target != scale {
            *target = scale;
            self.render();
        }
    }

    unsafe fn end_resize(&mut self) {
        if let Some(r) = self.resizing.take() {
            ReleaseCapture();
            // Saves the size, and the position in case the window was nudged back on screen.
            self.dropped(r.hwnd);
        }
    }

    fn step(&mut self, value: Value, direction: i32) {
        let s = &mut self.settings;
        let d = direction as f32;
        let secs = |v: u32, max: u32| match (v, direction) {
            (0, 1) => 5, (0, _) => 0, (5, -1) => 0,
            _ => (v as i32 + direction).clamp(5, max as i32) as u32,
        };
        match value {
            Value::Opacity => s.overlay_opacity += d * 0.05,
            Value::OverlaySize => s.overlay_scale = ((s.overlay_scale + d * 0.1) * 10.0).round() / 10.0,
            Value::HardwareSecs => s.hardware_secs = (s.hardware_secs as i32 + direction).max(1) as u32,
            Value::NetworkSecs => s.network_secs = secs(s.network_secs, 15),
            Value::GamingSecs => s.gaming_secs = secs(s.gaming_secs, 60),
        }
        self.settings = self.settings.clone().normalize();
        self.save_settings();
        self.apply();
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::Hide => unsafe { ShowWindow(self.main.hwnd, SW_HIDE); self.sync(); },
            Action::OpenSettings => { self.screen = Screen::Settings; self.main.scroll = 0.0; self.apply(); }
            Action::Back => { self.screen = Screen::Widget; self.main.scroll = 0.0; self.apply(); }
            Action::TestNow => {
                let (lock, cv) = &*self.link;
                for t in &mut lock.lock().unwrap().test { *t += 1; }
                cv.notify_all();
            }
            Action::NextRegion => { self.settings.region = (self.settings.region + 1) % REGIONS.len(); self.save_settings(); self.apply(); }
            Action::ClearRam => defer(Deferred::ClearRam),
            Action::ToggleDrawer => {
                let mut s = self.link.0.lock().unwrap();
                s.drawer = !s.drawer;
                s.test[0] += 1;
                drop(s);
                self.link.1.notify_all();
                self.render();
            }
            Action::CopyReport => {
                let h = self.link.0.lock().unwrap().data.hw.clone();
                let n = |v: Option<f64>| v.map_or("-".into(), |v| format!("{v:.1}"));
                defer(Deferred::Copy(format!(
                    "HUD Widget {}\nadmin {}  PawnIO {}\nCPU {} temp {}\nGPU {} temp {} hotspot {} vram-temp {} load {}\n{}",
                    env!("CARGO_PKG_VERSION"), is_elevated(), sensors::driver_installed(), h.cpu_name, n(h.cpu_temp),
                    h.gpu_name, n(h.gpu_temp), n(h.gpu_hot), n(h.gpu_vram_temp), n(h.gpu_load), h.extra.join("\n"))));
            }
            Action::Choose(i, yes) => { self.choices[i] = Some(yes); self.render(); }
            Action::TogglePublicIp => { self.public_ip = !self.public_ip; self.render(); }
            Action::Continue => {
                let [Some(hardware), Some(network), Some(gaming)] = self.choices else { return };
                self.set_consent(Consent { version: CONSENT_VERSION, hardware, network, gaming, public_ip: network && self.public_ip, fps: false });
                self.screen = Screen::Widget;
                self.main.scroll = 0.0;
                self.apply();
            }
            Action::Flip(f) => self.flip(f),
            Action::Step(v, d) => self.step(v, d),
            Action::Item(i) => self.toggle_item(i),
            Action::EditOverlay => self.edit_overlay(),
            Action::Place(i) => unsafe { self.place_overlay(Some(i)) },
            Action::NextScreen => unsafe { self.place_overlay(None) },
            Action::Answer(_) | Action::Resize => {}
            Action::InstallDriver => defer(Deferred::InstallDriver),
            Action::Elevate => defer(Deferred::Elevate),
        }
    }
}

// ---- things that open dialogs run outside the app borrow ----

enum Deferred { AskFps, Say(String), ClearRam, Copy(String), InstallDriver, Elevate, Uninstall, Menu }

thread_local! { static LATER: RefCell<Vec<Deferred>> = const { RefCell::new(Vec::new()) }; }

fn defer(d: Deferred) { LATER.with(|l| l.borrow_mut().push(d)); }

fn run_deferred() {
    // While a pop-up is open the rest waits for it to close.
    if dialog::is_open() { return; }
    while let Some(d) = LATER.with(|l| l.borrow_mut().pop()) {
        match d {
            Deferred::Say(t) => tell(&t),
            Deferred::AskFps => {
                if ask("Turn on the FPS counter?\n\nWhile FPS is shown, HUD Widget reads Windows' records of which programs draw frames, to count the frames of the game in front. Nothing is stored or sent, and nothing is injected into games. It needs Administrator rights.") {
                    let restart = with(|a| {
                        let mut c = a.consent;
                        c.fps = true;
                        a.set_consent(c);
                        a.settings.overlay_items |= 1;
                        a.settings.overlay = true;
                        a.save_settings();
                        a.apply();
                        !is_elevated()
                    });
                    if restart == Some(true) && ask("Restart HUD Widget as administrator now?") { elevate(); }
                }
            }
            Deferred::ClearRam => clear_ram(),
            Deferred::Copy(t) => tell(if copy(&t) { "Sensor report copied." } else { "The clipboard is busy. Try again." }),
            Deferred::InstallDriver => {
                if ask("CPU temperature needs PawnIO, a signed hardware driver by namazso (pawnio.eu).\n\nDownload and install it now with winget? Windows will ask for permission. Some game anti-cheats may object to hardware drivers.")
                    && !shell("open", "cmd.exe", "/k winget install -e --id namazso.PawnIO && echo Done. Now restart HUD Widget as administrator.") {
                    tell("Could not start winget. Download PawnIO from https://pawnio.eu");
                }
            }
            Deferred::Elevate => elevate(),
            Deferred::Uninstall => {
                if ask("Remove HUD Widget's shortcuts and settings?") {
                    install::uninstall();
                    quit();
                }
            }
            Deferred::Menu => tray_menu(),
        }
    }
}

fn elevate() {
    let Ok(exe) = std::env::current_exe() else { return };
    // The new copy waits for this one to release the single-instance lock.
    if shell("runas", &exe.to_string_lossy(), "--restarted") { quit(); }
}

fn quit() {
    if let Some(hwnd) = with(|a| a.main.hwnd) { unsafe { PostMessageW(hwnd, WM_QUIT_APP, 0, 0); } }
}

fn clear_ram() {
    if !with(|a| a.consent.hardware_ok() && !a.settings.demo).unwrap_or(false) { return; }
    if !is_elevated() {
        if ask("Clearing the RAM cache needs Administrator rights. Restart as administrator now?") { elevate(); }
        return;
    }
    let before = sensors::memory().2;
    match sensors::purge_cache() {
        Ok(()) => {
            std::thread::sleep(Duration::from_millis(500));
            let gb = |v: Option<f64>| v.map_or("N/A".into(), |v| format!("{v:.2} GB"));
            tell(&format!("Cache: {} → {}\n\nUsed RAM usually stays the same, because Windows already counts cache as free.",
                          gb(before), gb(sensors::memory().2)));
        }
        Err(e) => tell(&format!("Could not clear the cache: {e}")),
    }
}

fn copy(text: &str) -> bool {
    let w = wide(text);
    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 { return false; }
        EmptyClipboard();
        let memory = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2);
        let mut ok = false;
        if !memory.is_null() {
            let p = GlobalLock(memory) as *mut u16;
            if !p.is_null() {
                ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
                GlobalUnlock(memory);
                ok = !SetClipboardData(13, memory).is_null(); // CF_UNICODETEXT
            }
        }
        CloseClipboard();
        ok
    }
}

// ---- tray ----

unsafe fn tray(hwnd: HWND, message: u32) {
    let mut n: NOTIFYICONDATAW = mem::zeroed();
    n.cbSize = mem::size_of::<NOTIFYICONDATAW>() as u32;
    n.hWnd = hwnd;
    n.uID = 1;
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    n.uCallbackMessage = WM_TRAY;
    n.hIcon = LoadImageW(GetModuleHandleW(ptr::null()), 1 as *const u16, IMAGE_ICON,
                         GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_SHARED) as HICON;
    for (d, s) in n.szTip.iter_mut().zip(wide("HUD Widget")) { *d = s; }
    Shell_NotifyIconW(message, &n);
}

fn toggle_main() {
    let Some((hwnd, shown)) = with(|a| (a.main.hwnd, unsafe { IsWindowVisible(a.main.hwnd) != 0 })) else { return };
    unsafe { ShowWindow(hwnd, if shown { SW_HIDE } else { SW_SHOW }); }
    with(|a| { a.sync(); a.render(); });
}

fn tray_menu() {
    let Some((hwnd, s, consented)) = with(|a| (a.main.hwnd, a.settings.clone(), a.consent.done())) else { return };
    unsafe {
        let menu = CreatePopupMenu();
        let add = |id: usize, text: &str, checked: bool| {
            AppendMenuW(menu, MF_STRING | if checked { MF_CHECKED } else { 0 }, id, wide(text).as_ptr());
        };
        add(1, "Show / hide", false);
        if consented {
            add(2, "Lock widget (click-through)", s.locked);
            add(3, "Always on top", s.on_top);
            add(4, "Game overlay\tCtrl+Shift+F9", s.overlay);
            add(5, "Lock overlay\tCtrl+Shift+F10", s.overlay_locked);
            add(10, "Move / resize overlay", s.overlay && !s.overlay_locked);
            add(11, "Glass effect in app", s.app_glass);
            add(12, "Glass effect in overlay", s.overlay_glass);
            add(6, "Reset window positions", false);
            add(7, "Settings and permissions", false);
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
        add(8, "Uninstall", false);
        add(9, "Exit", false);
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, 0, hwnd, ptr::null());
        DestroyMenu(menu);
        match id {
            1 => toggle_main(),
            2 => { with(|a| a.flip(Flag::Locked)); }
            3 => { with(|a| a.flip(Flag::OnTop)); }
            4 => { with(|a| a.flip(Flag::Overlay)); }
            5 => { with(|a| a.flip(Flag::OverlayLocked)); }
            6 => {
                with(|a| {
                    a.settings.spot = None;
                    a.settings.overlay_spot = None;
                    a.save_settings();
                    ShowWindow(a.main.hwnd, SW_SHOW);
                    ShowWindow(a.overlay.hwnd, SW_HIDE);
                    a.place_main();
                    a.apply();
                });
            }
            7 => {
                ShowWindow(hwnd, SW_SHOW);
                with(|a| { a.screen = Screen::Settings; a.main.scroll = 0.0; a.apply(); });
            }
            10 => { with(|a| a.edit_overlay()); }
            11 => { with(|a| a.flip(Flag::AppGlass)); }
            12 => { with(|a| a.flip(Flag::OverlayGlass)); }
            8 => defer(Deferred::Uninstall),
            9 => quit(),
            _ => {}
        }
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let x = (lp & 0xFFFF) as i16 as f32;
    let y = ((lp >> 16) & 0xFFFF) as i16 as f32;
    match msg {
        WM_LBUTTONDOWN => {
            // The corner resizes; anything else that is not a button drags the window.
            let hit = with(|a| {
                let v = if hwnd == a.main.hwnd { &a.main } else { &a.overlay };
                v.frame.as_ref().map(|f| f.hit(x, y))
            }).flatten();
            if hit == Some(Some(Action::Resize)) {
                with(|a| a.start_resize(hwnd));
            } else if hit == Some(None) {
                ReleaseCapture();
                SendMessageW(hwnd, WM_NCLBUTTONDOWN, HTCAPTION as usize, 0);
                with(|a| a.dropped(hwnd));
            }
        }
        WM_LBUTTONUP => {
            with(|a| {
                if a.resizing.is_some() { a.end_resize(); return; }
                let view = if hwnd == a.main.hwnd { &a.main } else { &a.overlay };
                if let Some(action) = view.frame.as_ref().and_then(|f| f.hit(x, y)) { a.act(action); }
            });
        }
        WM_MOUSEWHEEL => {
            let notch = ((wp >> 16) as u16 as i16).signum() as f32;
            with(|a| {
                if hwnd != a.main.hwnd { return; }
                a.main.scroll = (a.main.scroll - notch * 60.0).clamp(0.0, 4000.0);
                a.render();
            });
        }
        WM_MOUSEMOVE => { with(|a| a.drag_resize()); }
        WM_CAPTURECHANGED => { with(|a| a.end_resize()); }
        WM_DATA => { with(|a| a.render()); }
        WM_SHOW_APP => { ShowWindow(hwnd, SW_SHOW); with(|a| { a.sync(); a.render(); }); }
        WM_TIMER => {
            with(|a| {
                if a.settings.demo && a.consent.done() {
                    a.demo_tick += 1;
                    a.link.0.lock().unwrap().data = demo_data(a.demo_tick);
                    a.render();
                }
                // Some games raise themselves above the overlay.
                if IsWindowVisible(a.overlay.hwnd) != 0 {
                    SetWindowPos(a.overlay.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                }
            });
        }
        WM_HOTKEY => { with(|a| if a.consent.done() { a.flip(if wp == 1 { Flag::Overlay } else { Flag::OverlayLocked }) }); }
        WM_TRAY => match lp as u32 {
            WM_LBUTTONDBLCLK => toggle_main(),
            WM_RBUTTONUP => defer(Deferred::Menu),
            _ => {}
        },
        WM_DISPLAYCHANGE | WM_DPICHANGED => { with(|a| if hwnd == a.main.hwnd && msg == WM_DISPLAYCHANGE { a.place_main() } else { a.render() }); }
        WM_WTSSESSION_CHANGE => {
            with(|a| {
                if wp == 7 || wp == 8 { // lock, unlock
                    a.link.0.lock().unwrap().session_locked = wp == 7;
                    a.link.1.notify_all();
                }
            });
        }
        WM_CLOSE => { ShowWindow(hwnd, SW_HIDE); with(|a| a.sync()); return 0; }
        WM_QUIT_APP => { tray(hwnd, NIM_DELETE); PostQuitMessage(0); }
        _ => {
            if msg == RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) { tray(hwnd, NIM_ADD); }
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
    }
    run_deferred();
    0
}

unsafe fn create(class: &str) -> HWND {
    let instance = GetModuleHandleW(ptr::null());
    let name = wide(class);
    let mut wc: WNDCLASSW = mem::zeroed();
    wc.lpfnWndProc = Some(window_proc);
    wc.hInstance = instance;
    wc.lpszClassName = name.as_ptr();
    wc.hCursor = LoadCursorW(ptr::null_mut(), IDC_ARROW);
    wc.hIcon = LoadIconW(instance, 1 as *const u16);
    RegisterClassW(&wc);
    CreateWindowExW(WS_EX_LAYERED | WS_EX_TOOLWINDOW, name.as_ptr(), wide("HUD Widget").as_ptr(), WS_POPUP,
                    0, 0, 10, 10, ptr::null_mut(), ptr::null_mut(), instance, ptr::null())
}

pub fn run() {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        CoInitializeEx(ptr::null(), COINIT_APARTMENTTHREADED as u32);
    }
    let args: Vec<String> = std::env::args().collect();
    if !args.iter().any(|a| a == "--portable" || a == "--restarted") && !install::ensure_installed() { return; }

    unsafe {
        // One instance only. After elevation, wait for the old one to leave.
        let restarted = args.iter().any(|a| a == "--restarted");
        for attempt in 0.. {
            let mutex = CreateMutexW(ptr::null(), 0, wide(r"Local\HudWidgetRs").as_ptr());
            let exists = GetLastError() == ERROR_ALREADY_EXISTS;
            if !mutex.is_null() && !exists { break; }
            if !mutex.is_null() { CloseHandle(mutex); }
            if !restarted || attempt > 100 {
                // Already running: show it.
                let w = FindWindowW(wide(install::WINDOW_CLASS).as_ptr(), ptr::null());
                if !w.is_null() { ShowWindow(w, SW_SHOW); PostMessageW(w, WM_SHOW_APP, 0, 0); }
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }

        let Some(fonts) = Fonts::load(&fonts_dir()) else { tell("No usable font was found in Windows\\Fonts."); return };

        let consent: Consent = load("consent.json");
        let mut settings = load::<Settings>("settings.json").normalize();
        if args.iter().any(|a| a == "--demo") { settings.demo = true; }

        let main = create(install::WINDOW_CLASS);
        let overlay = create(OVERLAY_CLASS);
        if main.is_null() || overlay.is_null() { tell("Could not create the window."); return; }

        let link: Link = Arc::default();
        // Nothing is probed until consent is stored in the shared state by sync().
        for worker in [hardware_worker, network_worker, gaming_worker, fps_worker] {
            let (link, hwnd) = (link.clone(), main as usize);
            std::thread::spawn(move || worker(link, hwnd));
        }

        APP.with(|a| *a.borrow_mut() = Some(App {
            link: link.clone(), fonts,
            main: View { hwnd: main, frame: None, scroll: 0.0 },
            overlay: View { hwnd: overlay, frame: None, scroll: 0.0 },
            screen: if consent.done() { Screen::Widget } else { Screen::Consent },
            choices: [None; 3], public_ip: false,
            consent, settings, autostart: autostart_enabled(), demo_tick: 0, resizing: None,
        }));

        ShowWindow(main, SW_SHOW);
        with(|a| { a.place_main(); a.apply(); });
        tray(main, NIM_ADD);
        let keys = MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT;
        let f9 = RegisterHotKey(main, 1, keys, VK_F9 as u32);
        let f10 = RegisterHotKey(main, 2, keys, VK_F10 as u32);
        if f9 == 0 || f10 == 0 { tell("Another program already uses Ctrl+Shift+F9 or F10. Use the tray menu for the overlay."); }
        WTSRegisterSessionNotification(main, 0);
        SetTimer(main, 1, 2000, None);

        let mut msg: MSG = mem::zeroed();
        while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
            run_deferred();
        }
        link.0.lock().unwrap().quit = true;
        link.1.notify_all();
        // The process ends now, so stop the trace session here rather than in the worker.
        if with(|a| a.consent.fps) == Some(true) { fps::stop_session(); }
    }
}
