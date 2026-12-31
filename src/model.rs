//! Platform-independent state and logic.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

pub const CONSENT_VERSION: u32 = 2;

/// Everything defaults to false, so a missing or damaged file grants nothing.
#[derive(Serialize, Deserialize, Default, Clone, Copy)]
#[serde(default)]
pub struct Consent {
    pub version: u32,
    pub hardware: bool,
    pub network: bool,
    pub gaming: bool,
    pub public_ip: bool,
    /// Frame counting watches which program presents frames; asked when FPS is switched on.
    pub fps: bool,
}

impl Consent {
    pub fn done(&self) -> bool { self.version == CONSENT_VERSION }
    pub fn hardware_ok(&self) -> bool { self.done() && self.hardware }
    pub fn network_ok(&self) -> bool { self.done() && self.network }
    pub fn gaming_ok(&self) -> bool { self.done() && self.gaming }
    pub fn public_ip_ok(&self) -> bool { self.network_ok() && self.public_ip }
    pub fn fps_ok(&self) -> bool { self.done() && self.fps }
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq)]
#[serde(default)]
pub struct Spot {
    pub monitor: String,
    pub x: i32,
    pub y: i32,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Settings {
    pub hardware_secs: u32,
    /// 0 = only on "Test now".
    pub network_secs: u32,
    pub gaming_secs: u32,
    pub pause_hidden: bool,
    pub on_top: bool,
    pub locked: bool,
    pub demo: bool,
    pub scale: f32,
    pub overlay: bool,
    pub overlay_locked: bool,
    pub overlay_scale: f32,
    pub overlay_opacity: f32,
    /// See-through glass look for each window.
    pub app_glass: bool,
    pub overlay_glass: bool,
    /// One bit per entry of OVERLAY_ITEMS.
    pub overlay_items: u32,
    pub region: usize,
    pub offset_min: u32,
    pub offset_max: u32,
    pub spot: Option<Spot>,
    pub overlay_spot: Option<Spot>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hardware_secs: 2, network_secs: 5, gaming_secs: 15, pause_hidden: true,
            on_top: false, locked: false, demo: false, scale: 1.0,
            overlay: false, overlay_locked: true, overlay_scale: 1.0, overlay_opacity: 0.55, app_glass: false, overlay_glass: true, overlay_items: DEFAULT_ITEMS,
            region: 0, offset_min: 5, offset_max: 25, spot: None, overlay_spot: None,
        }
    }
}

impl Settings {
    /// Repairs hand-edited values.
    pub fn normalize(mut self) -> Self {
        let finite = |v: f32, d: f32| if v.is_finite() { v } else { d };
        self.hardware_secs = self.hardware_secs.clamp(1, 5);
        if self.network_secs != 0 { self.network_secs = self.network_secs.clamp(5, 15); }
        if self.gaming_secs != 0 { self.gaming_secs = self.gaming_secs.clamp(5, 60); }
        self.scale = finite(self.scale, 1.0).clamp(MIN_SCALE, MAX_SCALE);
        self.overlay_scale = finite(self.overlay_scale, 1.0).clamp(MIN_SCALE, MAX_OVERLAY_SCALE);
        self.overlay_opacity = finite(self.overlay_opacity, 0.55).clamp(0.25, 0.95);
        self.region %= REGIONS.len();
        self.offset_min = self.offset_min.min(200);
        self.offset_max = self.offset_max.clamp(self.offset_min, 300);
        self
    }
}

pub const MIN_SCALE: f32 = 0.6;
pub const MAX_SCALE: f32 = 2.0;
pub const MAX_OVERLAY_SCALE: f32 = 2.5;

/// What the user can put in the game overlay, in display order.
pub const OVERLAY_ITEMS: [&str; 13] = [
    "FPS", "CPU temperature", "CPU load", "CPU clock", "GPU temperature", "GPU load",
    "GPU hotspot", "VRAM temperature", "VRAM used", "GPU power", "GPU fan", "RAM", "Internet ping",
];
/// Everything that was shown before, without FPS (it needs its own permission).
pub const DEFAULT_ITEMS: u32 = (1 << 1) | (1 << 2) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7) | (1 << 11) | (1 << 12);

impl Settings {
    pub fn shows(&self, item: usize) -> bool { self.overlay_items & (1 << item) != 0 }
}

/// New scale while the corner is dragged, from the size and cursor travel.
pub fn drag_scale(start: f32, width: f32, height: f32, dx: f32, dy: f32, max: f32) -> f32 {
    let size = (width + height).max(1.0);
    let scale = start * (size + dx + dy) / size;
    ((scale * 50.0).round() / 50.0).clamp(MIN_SCALE, max)
}

/// Counts presented frames; timestamps are in 100 ns units.
#[derive(Default)]
pub struct FrameClock {
    frames: u32,
    last: i64,
    previous: i64,
}

impl FrameClock {
    pub fn add(&mut self, time: i64) {
        self.frames += 1;
        self.last = self.last.max(time);
    }

    /// Frames per second since the previous call, measured between real frame times
    /// so that late event delivery does not make the number jump.
    pub fn take(&mut self) -> Option<f64> {
        if self.frames == 0 { return None; }
        let span = (self.last - self.previous) as f64 / 1e7;
        let fps = (self.previous > 0 && span > 0.0 && span < 5.0).then(|| self.frames as f64 / span);
        self.previous = self.last;
        self.frames = 0;
        fps
    }
}

/// Public cloud endpoints used only as distance markers. They are not game servers.
pub const REGIONS: [(&str, &[(&str, &str)]); 3] = [
    ("EU", &[("Frankfurt", "dynamodb.eu-central-1.amazonaws.com"),
             ("Paris", "dynamodb.eu-west-3.amazonaws.com"),
             ("Spain", "dynamodb.eu-south-2.amazonaws.com")]),
    ("MENA", &[("Jeddah", "objectstorage.me-jeddah-1.oraclecloud.com"),
               ("Dubai", "objectstorage.me-dubai-1.oraclecloud.com")]),
    ("NA", &[("N. Virginia", "dynamodb.us-east-1.amazonaws.com"),
             ("Oregon", "dynamodb.us-west-2.amazonaws.com")]),
];

#[derive(Default, Clone, Copy, PartialEq)]
pub struct Summary {
    pub last: Option<f64>,
    pub min: Option<f64>,
    pub avg: Option<f64>,
    pub max: Option<f64>,
    pub jitter: Option<f64>,
    pub loss: f64,
    pub samples: usize,
}

/// Rolling window of round-trip times; None is a lost probe.
#[derive(Default)]
pub struct PingStats(VecDeque<Option<f64>>);

impl PingStats {
    const WINDOW: usize = 30;

    pub fn add(&mut self, v: Option<f64>) {
        self.0.push_back(v);
        while self.0.len() > Self::WINDOW { self.0.pop_front(); }
    }

    pub fn summary(&self) -> Summary {
        let ok: Vec<f64> = self.0.iter().flatten().copied().collect();
        let n = self.0.len();
        let mut s = Summary { samples: n, last: self.0.back().copied().flatten(), ..Default::default() };
        if n > 0 { s.loss = 100.0 * (n - ok.len()) as f64 / n as f64; }
        if ok.is_empty() { return s; }
        s.min = ok.iter().copied().reduce(f64::min);
        s.max = ok.iter().copied().reduce(f64::max);
        s.avg = Some(ok.iter().sum::<f64>() / ok.len() as f64);
        if ok.len() > 1 {
            s.jitter = Some(ok.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (ok.len() - 1) as f64);
        }
        s
    }
}

/// Measured RTT plus an assumed server offset: an estimate, never in-match ping.
pub fn estimate(s: &Summary, min: u32, max: u32) -> Option<(f64, f64, &'static str)> {
    let avg = s.avg?;
    let (lo, hi) = (avg + min as f64, avg + max as f64);
    let mid = (lo + hi) / 2.0;
    let mut grade = if mid < 45.0 { 0 } else if mid < 80.0 { 1 } else if mid < 130.0 { 2 } else { 3 };
    if s.loss >= 10.0 { grade = 3; }
    else if s.loss >= 2.0 || s.jitter.unwrap_or(0.0) > 20.0 { grade = grade.max(2); }
    Some((lo, hi, ["Excellent", "Good", "Fair", "Poor"][grade]))
}

#[derive(Default, Clone, PartialEq)]
pub struct Hardware {
    pub cpu_name: String,
    pub cpu_temp: Option<f64>,
    pub cpu_load: Option<f64>,
    pub cpu_mhz: Option<f64>,
    pub gpu_name: String,
    pub gpu_temp: Option<f64>,
    pub gpu_hot: Option<f64>,
    pub gpu_vram_temp: Option<f64>,
    pub gpu_load: Option<f64>,
    pub vram_used_gb: Option<f64>,
    pub vram_total_gb: Option<f64>,
    pub gpu_watts: Option<f64>,
    pub fan_rpm: Option<f64>,
    pub fan_pct: Option<f64>,
    pub ram_used_gb: Option<f64>,
    pub ram_total_gb: Option<f64>,
    pub cache_gb: Option<f64>,
    /// Why CPU temperature is missing, if it is.
    pub note: String,
    /// Drives, board and fans for the "All sensors" list.
    pub extra: Vec<String>,
}

#[derive(Default, Clone, Copy, PartialEq)]
pub struct Peaks {
    pub cpu: Option<f64>,
    pub gpu: Option<f64>,
    pub hot: Option<f64>,
    pub vram: Option<f64>,
}

impl Peaks {
    pub fn update(&mut self, h: &Hardware) {
        let up = |p: &mut Option<f64>, v: Option<f64>| {
            if let Some(v) = v { *p = Some(p.map_or(v, |o| o.max(v))); }
        };
        up(&mut self.cpu, h.cpu_temp);
        up(&mut self.gpu, h.gpu_temp);
        up(&mut self.hot, h.gpu_hot);
        up(&mut self.vram, h.gpu_vram_temp);
    }
}

#[derive(Default, Clone, PartialEq)]
pub struct Network {
    pub adapter: String,
    pub ping: Option<f64>,
    pub lines: Vec<String>,
    pub public_ip: String,
}

#[derive(Default, Clone, PartialEq)]
pub struct Data {
    pub hw: Hardware,
    pub peaks: Peaks,
    pub net: Network,
    pub game: Vec<String>,
    pub fps: Option<f64>,
    /// Why there is no FPS number.
    pub fps_note: &'static str,
}

pub fn demo_data(tick: u32) -> Data {
    let w = (tick % 10) as f64;
    let hw = Hardware {
        cpu_name: "Demo CPU".into(), cpu_temp: Some(52.0 + w), cpu_load: Some(20.0 + w * 3.0), cpu_mhz: Some(4200.0),
        gpu_name: "Demo GPU".into(), gpu_temp: Some(61.0 + w), gpu_hot: Some(74.0 + w), gpu_vram_temp: Some(68.0),
        gpu_load: Some(45.0 + w), vram_used_gb: Some(3.2), vram_total_gb: Some(8.0), gpu_watts: Some(120.0),
        fan_rpm: None, fan_pct: Some(38.0), ram_used_gb: Some(9.6), ram_total_gb: Some(16.0), cache_gb: Some(4.1),
        note: String::new(), extra: vec!["Demo SSD: 41 °C".into(), "Demo fan: 900 RPM".into()],
    };
    let mut peaks = Peaks::default();
    peaks.update(&hw);
    Data {
        hw, peaks,
        net: Network { adapter: "Ethernet · demo · 1000 Mbit/s".into(), ping: Some(18.0),
            lines: vec!["Gateway  1 ms   Internet 18 ms   DNS 9 ms".into(), "jitter 1.4 ms · loss 0%".into()],
            public_ip: String::new() },
        game: vec!["Frankfurt  30 ms → est 35–55  Excellent".into()],
        fps: Some(140.0 + w), fps_note: "",
    }
}

/// Window position inside a work area: (left, top, width, height).
pub fn clamp_to(area: (i32, i32, i32, i32), x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    let (l, t, aw, ah) = area;
    (x.min(l + aw - w).max(l), y.min(t + ah - h).max(t))
}

/// Gap used by the position buttons.
pub const MARGIN: i32 = 12;

/// The position buttons: top left, top centre, top right, bottom left, bottom right.
pub const PLACES: [&str; 5] = ["Top left", "Top", "Top right", "Bottom left", "Bottom right"];

pub fn corner(area: (i32, i32, i32, i32), w: i32, h: i32, place: usize) -> (i32, i32) {
    let (l, t, aw, ah) = area;
    let x = match place { 0 | 3 => l + MARGIN, 1 => l + (aw - w) / 2, _ => l + aw - w - MARGIN };
    let y = if place < 3 { t + MARGIN } else { t + ah - h - MARGIN };
    clamp_to(area, x, y, w, h)
}

/// A window resting against the right or bottom edge stays there when its size changes.
pub fn keep_edges(area: (i32, i32, i32, i32), old: (i32, i32, i32, i32), w: i32, h: i32) -> (i32, i32) {
    let (l, t, aw, ah) = area;
    let (x, y, ow, oh) = old;
    let right = l + aw - x - ow;
    let bottom = t + ah - y - oh;
    let near = MARGIN + 4;
    let nx = if x - l > near && (0..=near).contains(&right) { l + aw - w - right } else { x };
    let ny = if y - t > near && (0..=near).contains(&bottom) { t + ah - h - bottom } else { y };
    clamp_to(area, nx, ny, w, h)
}

/// The same relative place on another screen.
pub fn move_between(from: (i32, i32, i32, i32), to: (i32, i32, i32, i32), x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    let map = |v: i32, start: i32, len: i32, size: i32, new_start: i32, new_len: i32| {
        new_start + ((v - start) as i64 * (new_len - size).max(0) as i64 / (len - size).max(1) as i64) as i32
    };
    clamp_to(to, map(x, from.0, from.2, w, to.0, to.2), map(y, from.1, from.3, h, to.1, to.3), w, h)
}

/// Snaps to a work-area edge when released close to it.
pub fn snap(area: (i32, i32, i32, i32), x: i32, y: i32, w: i32, h: i32) -> (i32, i32) {
    let (l, t, aw, ah) = area;
    const D: i32 = 24;
    let x = if (x - l).abs() <= D { l } else if (l + aw - x - w).abs() <= D { l + aw - w } else { x };
    let y = if (y - t).abs() <= D { t } else if (t + ah - y - h).abs() <= D { t + ah - h } else { y };
    clamp_to(area, x, y, w, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consent_is_off_until_completed() {
        let c = Consent { hardware: true, network: true, public_ip: true, ..Default::default() };
        assert!(!c.hardware_ok() && !c.network_ok() && !c.public_ip_ok());
        assert!(serde_json::from_str::<Consent>("{}").map(|c| !c.done()).unwrap());
    }

    #[test]
    fn settings_are_repaired() {
        let s = Settings { hardware_secs: 0, network_secs: 1, gaming_secs: 0, scale: f32::NAN, region: 7, ..Default::default() }.normalize();
        assert_eq!((s.hardware_secs, s.network_secs, s.gaming_secs, s.region), (1, 5, 0, 1));
        assert_eq!(s.scale, 1.0);
    }

    #[test]
    fn ping_statistics() {
        let mut p = PingStats::default();
        for v in [Some(10.0), Some(14.0), None, Some(12.0)] { p.add(v); }
        let s = p.summary();
        assert_eq!((s.min, s.avg, s.max, s.jitter, s.loss), (Some(10.0), Some(12.0), Some(14.0), Some(3.0), 25.0));
        assert_eq!(estimate(&s, 5, 25).unwrap().2, "Poor");
        assert!(estimate(&PingStats::default().summary(), 5, 25).is_none());
    }

    #[test]
    fn corner_drag_and_frames() {
        assert_eq!(drag_scale(1.0, 300.0, 200.0, 150.0, 100.0, 2.5), 1.5);
        assert_eq!(drag_scale(1.0, 300.0, 200.0, -900.0, 0.0, 2.5), MIN_SCALE);
        let mut c = FrameClock::default();
        c.add(10_000_000);
        assert_eq!(c.take(), None); // nothing to measure from yet
        for i in 1..=60 { c.add(10_000_000 + i * 10_000_000 / 60); }
        assert!((c.take().unwrap() - 60.0).abs() < 0.01);
    }

    #[test]
    fn overlay_positions() {
        let area = (0, 0, 1920, 1040);
        assert_eq!(corner(area, 200, 300, 0), (12, 12));
        assert_eq!(corner(area, 200, 300, 1), (860, 12));
        assert_eq!(corner(area, 200, 300, 4), (1708, 728));
        // Bottom right stays bottom right when it grows; a free window does not move.
        assert_eq!(keep_edges(area, (1708, 728, 200, 300), 300, 400), (1608, 628));
        assert_eq!(keep_edges(area, (500, 400, 200, 300), 300, 400), (500, 400));
        assert_eq!(move_between(area, (1920, 0, 1280, 720), 1720, 0, 200, 300), (3000, 0));
    }

    #[test]
    fn placement() {
        let area = (-1280, 0, 1280, 1000);
        assert_eq!(clamp_to(area, 5000, -50, 340, 600), (-340, 0));
        assert_eq!(snap((0, 0, 1920, 1040), 10, 430, 340, 600), (0, 440));
    }
}
