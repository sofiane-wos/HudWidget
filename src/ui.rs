//! Pages are laid out and painted here; clickable areas are returned as hit boxes.
use crate::gfx::{Canvas, Color, Face, Fonts};
use crate::model::*;

const BG: Color = Color(13, 17, 23, 248);
const GLASS_CARD: Color = Color(16, 22, 32, 130);
const GLASS_EDGE: Color = Color(210, 232, 255, 48);
const CARD: Color = Color(22, 27, 34, 255);
const EDGE: Color = Color(48, 56, 68, 255);
const TEXT: Color = Color(230, 237, 243, 255);
const DIM: Color = Color(139, 148, 158, 255);
const ACCENT: Color = Color(63, 184, 175, 255);
const OK: Color = Color(63, 185, 80, 255);
const WARN: Color = Color(210, 153, 34, 255);
const HOT: Color = Color(248, 81, 73, 255);

pub const WIDTH: f32 = 340.0;
pub const OVERLAY_WIDTH: f32 = 236.0;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Action {
    // widget
    Hide, OpenSettings, TestNow, NextRegion, ClearRam, ToggleDrawer, CopyReport,
    // consent: (row, accept)
    Choose(usize, bool), TogglePublicIp, Continue,
    // settings
    Back, Flip(Flag), Step(Value, i32), Item(usize), InstallDriver, Elevate,
    // overlay: move and resize mode, position buttons, next monitor
    EditOverlay, Place(usize), NextScreen,
    // pop-ups
    Answer(bool),
    Resize,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Flag { Hardware, Network, PublicIp, Gaming, OnTop, Locked, PauseHidden, Overlay, OverlayLocked, Demo, Autostart, AppGlass, OverlayGlass }

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Value { Opacity, OverlaySize, HardwareSecs, NetworkSecs, GamingSecs }

pub struct Frame {
    pub canvas: Canvas,
    pub hits: Vec<(f32, f32, f32, f32, Action)>,
}

impl Frame {
    pub fn hit(&self, x: f32, y: f32) -> Option<Action> {
        self.hits.iter().find(|h| x >= h.0 && y >= h.1 && x < h.0 + h.2 && y < h.1 + h.3).map(|h| h.4)
    }
}

enum Op {
    Rect(f32, f32, f32, f32, f32, Color, f32),
    Text(Face, f32, f32, f32, Color, String),
}

/// Lays out top to bottom in unscaled units, then paints at `scale`.
struct Page<'a> {
    fonts: &'a mut Fonts,
    scale: f32,
    width: f32,
    y: f32,
    ops: Vec<Op>,
    hits: Vec<(f32, f32, f32, f32, Action)>,
}

impl<'a> Page<'a> {
    fn new(fonts: &'a mut Fonts, scale: f32, width: f32) -> Self {
        Page { fonts, scale, width, y: 10.0, ops: Vec::new(), hits: Vec::new() }
    }

    fn text(&mut self, face: Face, size: f32, x: f32, y: f32, color: Color, s: &str) {
        let max = (self.width - 12.0 - x).max(0.0) * self.scale;
        let s = self.fonts.fit(face, size * self.scale, s, max);
        self.ops.push(Op::Text(face, size, x, y, color, s));
    }

    fn right(&mut self, face: Face, size: f32, right: f32, y: f32, color: Color, s: &str) {
        let w = self.fonts.width(face, size * self.scale, s) / self.scale;
        self.ops.push(Op::Text(face, size, right - w, y, color, s.to_string()));
    }

    fn width_of(&mut self, face: Face, size: f32, s: &str) -> f32 {
        self.fonts.width(face, size * self.scale, s) / self.scale
    }

    fn wrap(&mut self, size: f32, x: f32, color: Color, s: &str) {
        let max = self.width - x - 20.0;
        let mut line = String::new();
        for word in s.split(' ') {
            let mut word = word.to_string();
            while self.width_of(Face::Regular, size, &word) > max && word.chars().count() > 1 {
                if !line.is_empty() {
                    self.text(Face::Regular, size, x, self.y, color, &line);
                    self.y += size * 1.35;
                    line.clear();
                }
                let mut head = word.clone();
                while head.chars().count() > 1 && self.width_of(Face::Regular, size, &head) > max { head.pop(); }
                word = word[head.len()..].to_string();
                self.text(Face::Regular, size, x, self.y, color, &head);
                self.y += size * 1.35;
            }
            let next = if line.is_empty() { word.clone() } else { format!("{line} {word}") };
            if self.width_of(Face::Regular, size, &next) > max && !line.is_empty() {
                self.text(Face::Regular, size, x, self.y, color, &line);
                self.y += size * 1.35;
                line = word;
            } else {
                line = next;
            }
        }
        self.text(Face::Regular, size, x, self.y, color, &line);
        self.y += size * 1.35;
    }

    fn button(&mut self, x: f32, y: f32, label: &str, action: Action, selected: bool) -> f32 {
        let w = self.width_of(Face::Regular, 12.0, label) + 18.0;
        self.ops.push(Op::Rect(x, y, w, 22.0, 5.0, if selected { ACCENT } else { EDGE }, 0.0));
        self.ops.push(Op::Text(Face::Regular, 12.0, x + 9.0, y + 3.0, if selected { BG } else { TEXT }, label.into()));
        self.hits.push((x, y, w, 22.0, action));
        w
    }

    fn button_right(&mut self, right: f32, y: f32, label: &str, action: Action) -> f32 {
        let w = self.width_of(Face::Regular, 12.0, label) + 18.0;
        self.button(right - w, y, label, action, false);
        right - w - 6.0
    }

    fn bar(&mut self, x: f32, w: f32, value: Option<f64>) {
        self.ops.push(Op::Rect(x, self.y, w, 4.0, 2.0, EDGE, 0.0));
        let f = (value.unwrap_or(0.0) / 100.0).clamp(0.0, 1.0) as f32;
        if f > 0.0 { self.ops.push(Op::Rect(x, self.y, w * f, 4.0, 2.0, ACCENT, 0.0)); }
        self.y += 10.0;
    }

    /// Starts a card; returns the index where its background goes.
    fn card(&mut self) -> (usize, f32) {
        let at = (self.ops.len(), self.y);
        self.y += 8.0;
        at
    }

    fn end_card(&mut self, (index, top): (usize, f32)) {
        let h = self.y + 6.0 - top;
        self.ops.insert(index, Op::Rect(10.0, top, self.width - 20.0, h, 7.0, CARD, 0.0));
        self.ops.insert(index + 1, Op::Rect(10.0, top, self.width - 20.0, h, 7.0, EDGE, 1.0));
        self.y += 14.0;
    }

    /// `view` limits the window height (screen size); `scroll` moves the content.
    fn paint(self, view: f32, scroll: f32, glass: Option<f32>, grip: bool) -> Frame {
        let s = self.scale;
        let full = (self.y + 2.0) * s;
        let h = full.min(view).ceil().max(1.0);
        let off = scroll.clamp(0.0, (full - h).max(0.0));
        let w = (self.width * s).ceil();
        let mut c = Canvas::new(w as usize, h as usize);
        match glass {
            // A see-through tinted pane with a light edge. Only the pane fades.
            Some(opacity) => {
                let a = (opacity * 255.0) as u8;
                c.round_rect(0.0, 0.0, w, h, 14.0 * s, |u, v| {
                    let k = ((u + v) / 0.9).min(1.0);
                    let mix = |from: f32, to: f32| (from + (to - from) * k) as u8;
                    Color(mix(62.0, 10.0), mix(78.0, 15.0), mix(104.0, 24.0), a)
                }, 0.0);
                c.round_rect(0.0, 0.0, w, h, 14.0 * s, |u, v| {
                    Color(220, 240, 255, (200.0 - 150.0 * ((u + v) / 2.0 * 1.6).min(1.0)) as u8)
                }, 1.2 * s);
            }
            None => {
                c.round_rect(0.0, 0.0, w, h, 10.0 * s, |_, _| BG, 0.0);
                c.round_rect(0.0, 0.0, w, h, 10.0 * s, |_, _| EDGE, 1.0);
            }
        }
        for op in self.ops {
            // On glass, solid cards would hide the effect.
            let op = match op {
                Op::Rect(x, y, w, h, r, c, stroke) if glass.is_some() && r >= 7.0 && c == CARD => Op::Rect(x, y, w, h, r, GLASS_CARD, stroke),
                Op::Rect(x, y, w, h, r, c, stroke) if glass.is_some() && r >= 7.0 && c == EDGE => Op::Rect(x, y, w, h, r, GLASS_EDGE, stroke),
                other => other,
            };
            match op {
                Op::Rect(x, y, w, h, r, color, stroke) =>
                    c.round_rect(x * s, y * s - off, w * s, h * s, r * s, |_, _| color, stroke * s),
                Op::Text(face, size, x, y, color, text) =>
                    self.fonts.draw(&mut c, face, size * s, x * s, y * s - off, color, &text),
            }
        }
        let mut hits: Vec<_> = self.hits.into_iter().map(|(x, y, w, h, a)| (x * s, y * s - off, w * s, h * s, a)).collect();
        if grip {
            // Three dots in the corner: drag to resize.
            let (cw, ch) = (c.w as f32, c.h as f32);
            for (dx, dy) in [(6.0, 6.0), (11.0, 6.0), (6.0, 11.0)] {
                c.round_rect(cw - dx * s, ch - dy * s, 3.0 * s, 3.0 * s, 1.5 * s, |_, _| DIM, 0.0);
            }
            hits.insert(0, (cw - 18.0 * s, ch - 18.0 * s, 18.0 * s, 18.0 * s, Action::Resize));
        }
        Frame { canvas: c, hits }
    }
}

fn num(v: Option<f64>, unit: &str, decimals: usize) -> String {
    v.map_or("N/A".into(), |v| format!("{v:.decimals$}{unit}"))
}

fn level(v: Option<f64>, warm: f64, hot: f64) -> Color {
    match v { None => TEXT, Some(v) if v >= hot => HOT, Some(v) if v >= warm => WARN, Some(_) => OK }
}

fn peak(now: Option<f64>, peak: Option<f64>) -> String {
    match now { None => "not reported".into(), Some(n) => format!("{n:.0}°C (peak {:.0})", peak.unwrap_or(n)) }
}

pub struct WidgetState<'a> {
    pub data: &'a Data,
    pub consent: Consent,
    pub settings: &'a Settings,
    pub drawer: bool,
}

pub fn widget(fonts: &mut Fonts, scale: f32, view: f32, scroll: f32, st: &WidgetState) -> Frame {
    let mut p = Page::new(fonts, scale, WIDTH);
    let (d, demo) = (st.data, st.settings.demo);
    let hw_on = demo || st.consent.hardware_ok();
    let (left, right) = (20.0, WIDTH - 20.0);

    p.text(Face::Bold, 14.0, 14.0, p.y + 2.0, ACCENT, "TELEMETRY");
    let x = p.button_right(WIDTH - 10.0, p.y, "X", Action::Hide);
    let x = p.button_right(x, p.y, "Settings", Action::OpenSettings);
    p.button_right(x, p.y, "Test now", Action::TestNow);
    p.y += 28.0;
    let set = st.settings;
    let editing = set.overlay && !set.overlay_locked;
    let mut x = 10.0;
    x += 6.0 + p.button(x, p.y, "Overlay", Action::Flip(Flag::Overlay), set.overlay);
    x += 6.0 + p.button(x, p.y, "Move", Action::EditOverlay, editing);
    x += 6.0 + p.button(x, p.y, "App glass", Action::Flip(Flag::AppGlass), set.app_glass);
    p.button(x, p.y, "Overlay glass", Action::Flip(Flag::OverlayGlass), set.overlay_glass);
    p.y += 30.0;
    if demo { p.wrap(11.0, 14.0, WARN, "DEMO DATA: nothing below is measured"); p.y += 4.0; }
    if hw_on && !d.hw.note.is_empty() { p.wrap(11.0, 14.0, WARN, &d.hw.note); p.y += 4.0; }

    let declined = |p: &mut Page, title: &str| {
        let card = p.card();
        p.text(Face::Bold, 13.0, 20.0, p.y, ACCENT, title);
        p.y += 18.0;
        p.text(Face::Regular, 12.0, 20.0, p.y, DIM, "Permission declined / N/A");
        p.y += 17.0;
        p.end_card(card);
    };

    if hw_on {
        let h = &d.hw;
        // CPU
        let card = p.card();
        p.text(Face::Bold, 13.0, left, p.y, ACCENT, "CPU");
        p.right(Face::Mono, 24.0, right, p.y, level(h.cpu_temp, 70.0, 85.0), &num(h.cpu_temp, "°C", 0));
        let name = p.fonts.fit(Face::Regular, 11.0 * scale, &h.cpu_name, 200.0 * scale);
        p.text(Face::Regular, 11.0, left, p.y + 17.0, DIM, &name);
        p.y += 34.0;
        p.bar(left, right - left, h.cpu_load);
        p.text(Face::Mono, 12.0, left, p.y, TEXT,
               &format!("load {} · {} · peak {}", num(h.cpu_load, "%", 0), num(h.cpu_mhz, " MHz", 0), num(d.peaks.cpu, "°", 0)));
        p.y += 16.0;
        p.end_card(card);
        // GPU
        let card = p.card();
        p.text(Face::Bold, 13.0, left, p.y, ACCENT, "GPU");
        p.right(Face::Mono, 24.0, right, p.y, level(h.gpu_temp, 70.0, 83.0), &num(h.gpu_temp, "°C", 0));
        let name = p.fonts.fit(Face::Regular, 11.0 * scale, &h.gpu_name, 200.0 * scale);
        p.text(Face::Regular, 11.0, left, p.y + 17.0, DIM, &name);
        p.y += 34.0;
        p.bar(left, right - left, h.gpu_load);
        p.text(Face::Regular, 10.0, left, p.y, DIM, "HOTSPOT");
        p.text(Face::Regular, 10.0, 175.0, p.y, DIM, "VRAM TEMP");
        p.y += 13.0;
        p.text(Face::Mono, 12.0, left, p.y, level(h.gpu_hot, 85.0, 100.0), &peak(h.gpu_hot, d.peaks.hot));
        p.text(Face::Mono, 12.0, 175.0, p.y, level(h.gpu_vram_temp, 85.0, 100.0), &peak(h.gpu_vram_temp, d.peaks.vram));
        p.y += 18.0;
        p.text(Face::Mono, 12.0, left, p.y, TEXT,
               &format!("load {} · peak {} · {}", num(h.gpu_load, "%", 0), num(d.peaks.gpu, "°", 0), num(h.gpu_watts, " W", 0)));
        p.y += 16.0;
        let fan = if h.fan_rpm.is_some() { num(h.fan_rpm, " RPM", 0) } else { num(h.fan_pct, "%", 0) };
        p.text(Face::Mono, 12.0, left, p.y, TEXT,
               &format!("VRAM {}/{} · fan {fan}", num(h.vram_used_gb, "", 1), num(h.vram_total_gb, " GB", 1)));
        p.y += 16.0;
        p.end_card(card);
        // RAM
        let card = p.card();
        p.text(Face::Bold, 13.0, left, p.y, ACCENT, "RAM");
        p.right(Face::Mono, 13.0, right, p.y, TEXT, &format!("{} / {}", num(h.ram_used_gb, "", 1), num(h.ram_total_gb, " GB", 1)));
        p.y += 20.0;
        let pct = h.ram_used_gb.zip(h.ram_total_gb).map(|(u, t)| 100.0 * u / t.max(0.1));
        p.bar(left, right - left, pct);
        p.text(Face::Mono, 12.0, left, p.y + 3.0, DIM, &format!("cache {}", num(h.cache_gb, " GB", 1)));
        if !demo { p.button_right(right, p.y, "Clear RAM cache", Action::ClearRam); }
        p.y += 24.0;
        p.end_card(card);
    } else {
        declined(&mut p, "HARDWARE");
    }

    if demo || st.consent.network_ok() {
        let n = &d.net;
        let card = p.card();
        p.text(Face::Bold, 13.0, left, p.y, ACCENT, "NETWORK");
        p.right(Face::Mono, 24.0, right, p.y, TEXT, &num(n.ping, " ms", 0));
        let manual = st.settings.network_secs == 0 && n.adapter.is_empty();
        let adapter = if manual { "Manual: press Test now" } else if n.adapter.is_empty() { "Testing…" } else { &n.adapter };
        let adapter = p.fonts.fit(Face::Regular, 11.0 * scale, adapter, 210.0 * scale);
        p.text(Face::Regular, 11.0, left, p.y + 17.0, DIM, &adapter);
        p.y += 36.0;
        for line in &n.lines { p.text(Face::Mono, 11.0, left, p.y, TEXT, line); p.y += 15.0; }
        if !n.public_ip.is_empty() { p.text(Face::Regular, 11.0, left, p.y, DIM, &n.public_ip); p.y += 15.0; }
        p.end_card(card);
    } else {
        declined(&mut p, "NETWORK");
    }

    if demo || st.consent.gaming_ok() {
        let card = p.card();
        p.text(Face::Bold, 13.0, left, p.y + 3.0, ACCENT, "GAMING PING (ESTIMATED)");
        p.button_right(right, p.y, REGIONS[st.settings.region].0, Action::NextRegion);
        p.y += 28.0;
        if d.game.is_empty() {
            let s = if st.settings.gaming_secs == 0 { "Manual: press Test now" } else { "Testing…" };
            p.text(Face::Mono, 11.0, left, p.y, TEXT, s);
            p.y += 15.0;
        }
        for line in &d.game { p.text(Face::Mono, 11.0, left, p.y, TEXT, line); p.y += 15.0; }
        p.y += 4.0;
        p.wrap(10.0, left, DIM, "Time to a public cloud server plus an assumed server offset. Not your in-match ping.");
        p.end_card(card);
    } else {
        declined(&mut p, "GAMING PING");
    }

    if hw_on {
        p.button(10.0, p.y, if st.drawer { "Hide all sensors" } else { "All PC sensors" }, Action::ToggleDrawer, false);
        p.y += 30.0;
        if st.drawer {
            p.button(10.0, p.y, "Copy sensor report", Action::CopyReport, false);
            p.y += 28.0;
            if d.hw.extra.is_empty() { p.text(Face::Mono, 11.0, 14.0, p.y, DIM, "No drive or board sensors found"); p.y += 15.0; }
            for line in &d.hw.extra { p.text(Face::Mono, 11.0, 14.0, p.y, TEXT, line); p.y += 15.0; }
            p.y += 6.0;
        }
    }
    p.y += 6.0;
    p.paint(view, scroll, app_glass(st.settings), !st.settings.locked)
}

/// The app keeps a little more darkness than the overlay so long text stays readable.
fn app_glass(s: &Settings) -> Option<f32> {
    s.app_glass.then(|| (s.overlay_opacity + 0.15).min(0.95))
}

/// A pop-up in the app's own style: a message with OK, or a question with Yes and No.
pub fn dialog(fonts: &mut Fonts, scale: f32, text: &str, question: bool, s: &Settings) -> Frame {
    let mut p = Page::new(fonts, scale, WIDTH);
    p.text(Face::Bold, 14.0, 14.0, p.y + 2.0, ACCENT, "HUD WIDGET");
    p.button_right(WIDTH - 10.0, p.y, "X", Action::Answer(false));
    p.y += 32.0;
    let card = p.card();
    for (i, paragraph) in text.split('\n').filter(|l| !l.is_empty()).enumerate() {
        if i > 0 { p.y += 7.0; }
        p.wrap(12.0, 20.0, TEXT, paragraph);
    }
    p.end_card(card);
    if question {
        let x = WIDTH - 90.0;
        p.button(x - 76.0, p.y, "    Yes    ", Action::Answer(true), true);
        p.button(x + 14.0, p.y, "    No    ", Action::Answer(false), false);
    } else {
        p.button(WIDTH - 82.0, p.y, "     OK     ", Action::Answer(true), true);
    }
    p.y += 32.0;
    p.paint(f32::MAX, 0.0, app_glass(s), false)
}

/// `choices` holds Some(true/false) once each of the three is answered.
pub fn consent(fonts: &mut Fonts, scale: f32, view: f32, scroll: f32, choices: [Option<bool>; 3], public_ip: bool) -> Frame {
    let mut p = Page::new(fonts, scale, WIDTH);
    p.text(Face::Bold, 15.0, 14.0, p.y, ACCENT, "Permissions");
    p.button_right(WIDTH - 10.0, p.y, "X", Action::Hide);
    p.y += 28.0;
    p.wrap(12.0, 14.0, TEXT, "Accept or Decline each one. Nothing is read until you press Continue.");
    p.y += 8.0;
    let rows = [
        ("1. Hardware sensors", "Temperatures, loads, clocks, fans and memory on this PC. CPU temperature also needs Administrator rights and the PawnIO driver (installed only if you ask)."),
        ("2. Network diagnostics", "Adapter and speed, pings to your router and 1.1.1.1, and a DNS lookup of example.com."),
        ("3. Gaming ping estimate", "Short connections to public AWS and Oracle Cloud servers. An estimate, never live match ping."),
    ];
    for (i, (title, body)) in rows.iter().enumerate() {
        let card = p.card();
        p.text(Face::Bold, 13.0, 20.0, p.y, ACCENT, title);
        p.y += 20.0;
        p.wrap(11.0, 20.0, DIM, body);
        p.y += 6.0;
        let w = p.button(20.0, p.y, "Accept", Action::Choose(i, true), choices[i] == Some(true));
        p.button(28.0 + w, p.y, "Decline", Action::Choose(i, false), choices[i] == Some(false));
        p.y += 26.0;
        if i == 1 && choices[1] == Some(true) {
            let label = if public_ip { "Public IP lookup (ipinfo.io): ON" } else { "Public IP lookup (ipinfo.io): off" };
            p.button(20.0, p.y, label, Action::TogglePublicIp, public_ip);
            p.y += 26.0;
        }
        p.end_card(card);
    }
    if choices.iter().all(Option::is_some) {
        p.button(10.0, p.y, "Continue", Action::Continue, true);
    } else {
        p.text(Face::Regular, 12.0, 14.0, p.y + 3.0, DIM, "Answer all three to continue.");
    }
    p.y += 32.0;
    p.paint(view, scroll, None, false)
}

pub struct SettingsState<'a> {
    pub settings: &'a Settings,
    pub consent: Consent,
    pub autostart: bool,
    pub elevated: bool,
    pub driver: bool,
}

pub fn settings(fonts: &mut Fonts, scale: f32, view: f32, scroll: f32, st: &SettingsState) -> Frame {
    let mut p = Page::new(fonts, scale, WIDTH);
    let (s, c) = (st.settings, st.consent);
    p.text(Face::Bold, 15.0, 14.0, p.y, ACCENT, "Settings");
    p.button_right(WIDTH - 10.0, p.y, "Back", Action::Back);
    p.y += 30.0;

    let heading = |p: &mut Page, t: &str| {
        p.y += 6.0;
        p.text(Face::Bold, 12.0, 14.0, p.y, ACCENT, t);
        p.y += 20.0;
    };
    let toggle = |p: &mut Page, label: &str, on: bool, f: Flag| {
        p.text(Face::Regular, 12.0, 14.0, p.y + 3.0, TEXT, label);
        p.button(WIDTH - 54.0, p.y, if on { "ON " } else { "off" }, Action::Flip(f), on);
        p.y += 26.0;
    };
    let step = |p: &mut Page, label: &str, value: String, v: Value| {
        p.text(Face::Regular, 12.0, 14.0, p.y + 3.0, TEXT, label);
        p.button(WIDTH - 136.0, p.y, " − ", Action::Step(v, -1), false);
        p.text(Face::Mono, 12.0, WIDTH - 98.0, p.y + 4.0, TEXT, &value);
        p.button(WIDTH - 40.0, p.y, "+", Action::Step(v, 1), false);
        p.y += 26.0;
    };
    let secs = |v: u32| if v == 0 { "manual".to_string() } else { format!("{v} s") };

    heading(&mut p, "Permissions");
    toggle(&mut p, "Hardware sensors", c.hardware, Flag::Hardware);
    toggle(&mut p, "Network diagnostics", c.network, Flag::Network);
    if c.network { toggle(&mut p, "    Public IP and ISP", c.public_ip, Flag::PublicIp); }
    toggle(&mut p, "Gaming ping estimate", c.gaming, Flag::Gaming);

    heading(&mut p, "Look");
    toggle(&mut p, "Glass effect in the app", s.app_glass, Flag::AppGlass);
    toggle(&mut p, "Glass effect in the overlay", s.overlay_glass, Flag::OverlayGlass);
    step(&mut p, "Glass darkness", format!("{:.0}%", s.overlay_opacity * 100.0), Value::Opacity);

    heading(&mut p, "Game overlay");
    toggle(&mut p, "Show (Ctrl+Shift+F9)", s.overlay, Flag::Overlay);
    toggle(&mut p, "Lock (Ctrl+Shift+F10)", s.overlay_locked, Flag::OverlayLocked);
    step(&mut p, "Size", format!("{:.0}%", s.overlay_scale * 100.0), Value::OverlaySize);
    p.text(Face::Regular, 12.0, 14.0, p.y, TEXT, "Place");
    p.y += 20.0;
    let mut x = 14.0;
    for (i, name) in PLACES.iter().enumerate() {
        if i == 3 { x = 14.0; p.y += 27.0; }
        x += 6.0 + p.button(x, p.y, name, Action::Place(i), false);
    }
    p.button(x, p.y, "Next screen", Action::NextScreen, false);
    p.y += 30.0;
    p.button(14.0, p.y, "Move / resize with the mouse", Action::EditOverlay, s.overlay && !s.overlay_locked);
    p.y += 28.0;
    p.wrap(11.0, 14.0, DIM, "In the game, pick Borderless or Windowed fullscreen.");

    heading(&mut p, "Widget");
    p.wrap(11.0, 14.0, DIM, "Resize by dragging the dots in the bottom-right corner.");
    p.y += 4.0;
    toggle(&mut p, "Always on top", s.on_top, Flag::OnTop);
    toggle(&mut p, "Lock, clicks pass through", s.locked, Flag::Locked);
    toggle(&mut p, "Start with Windows", st.autostart, Flag::Autostart);

    heading(&mut p, "Show in overlay");
    for (i, name) in OVERLAY_ITEMS.iter().enumerate() {
        let on = s.shows(i) && (i != 0 || c.fps);
        p.text(Face::Regular, 12.0, 14.0, p.y + 3.0, TEXT, name);
        p.button(WIDTH - 54.0, p.y, if on { "ON " } else { "off" }, Action::Item(i), on);
        p.y += 26.0;
    }
    p.wrap(11.0, 14.0, DIM, "FPS needs Administrator. It counts the frames Windows reports and does not touch the game.");

    heading(&mut p, "Update speed");
    step(&mut p, "Hardware", secs(s.hardware_secs), Value::HardwareSecs);
    step(&mut p, "Network", secs(s.network_secs), Value::NetworkSecs);
    step(&mut p, "Gaming estimate", secs(s.gaming_secs), Value::GamingSecs);
    toggle(&mut p, "Pause when hidden or locked", s.pause_hidden, Flag::PauseHidden);
    toggle(&mut p, "Demo data", s.demo, Flag::Demo);

    heading(&mut p, "CPU temperature");
    p.wrap(11.0, 14.0, DIM, &format!("PawnIO driver: {}. Administrator: {}.",
        if st.driver { "installed" } else { "not installed" }, if st.elevated { "yes" } else { "no" }));
    p.y += 4.0;
    if !st.driver { p.button(14.0, p.y, "Install PawnIO driver…", Action::InstallDriver, false); p.y += 28.0; }
    if !st.elevated { p.button(14.0, p.y, "Restart as administrator", Action::Elevate, false); p.y += 28.0; }
    p.paint(view, scroll, app_glass(st.settings), false)
}

pub fn overlay(fonts: &mut Fonts, scale: f32, st: &WidgetState) -> Frame {
    let mut p = Page::new(fonts, scale, OVERLAY_WIDTH);
    let (d, demo) = (st.data, st.settings.demo);
    let right = OVERLAY_WIDTH - 14.0;
    if demo { p.text(Face::Regular, 10.0, 14.0, p.y, WARN, "DEMO DATA"); p.y += 14.0; }
    let row = |p: &mut Page, label: &str, mid: String, value: String, color: Color| {
        p.text(Face::Bold, 12.0, 14.0, p.y, ACCENT, label);
        if !mid.is_empty() { p.right(Face::Mono, 12.0, 140.0, p.y + 1.0, TEXT, &mid); }
        p.right(Face::Mono, 13.0, right, p.y, color, &value);
        p.y += 19.0;
    };
    let h = &d.hw;
    let set = st.settings;
    let hw = demo || st.consent.hardware_ok();
    let plain = String::new;
    if set.shows(0) && (demo || st.consent.fps_ok()) {
        let value = d.fps.map_or_else(|| if d.fps_note.is_empty() { "-".to_string() } else { d.fps_note.to_string() },
                                      |v| format!("{v:.0}"));
        p.text(Face::Bold, 14.0, 14.0, p.y + 3.0, ACCENT, "FPS");
        p.right(Face::Mono, if d.fps.is_some() { 20.0 } else { 12.0 }, right, p.y, TEXT, &value);
        p.y += 26.0;
    }
    if hw {
        // Load and temperature share one line.
        for (label, temp_item, load_item, temp, load, warm, hot) in [
            ("CPU", 1, 2, h.cpu_temp, h.cpu_load, 70.0, 85.0),
            ("GPU", 4, 5, h.gpu_temp, h.gpu_load, 70.0, 83.0),
        ] {
            let (t, l) = (set.shows(temp_item), set.shows(load_item));
            if t { row(&mut p, label, if l { num(load, "%", 0) } else { plain() }, num(temp, "°C", 0), level(temp, warm, hot)); }
            else if l { row(&mut p, label, plain(), num(load, "%", 0), TEXT); }
        }
        if set.shows(3) { row(&mut p, "CPU clock", plain(), num(h.cpu_mhz, " MHz", 0), TEXT); }
        if set.shows(6) { row(&mut p, "Hotspot", plain(), num(h.gpu_hot, "°C", 0), level(h.gpu_hot, 85.0, 100.0)); }
        if set.shows(7) { row(&mut p, "VRAM temp", plain(), num(h.gpu_vram_temp, "°C", 0), level(h.gpu_vram_temp, 85.0, 100.0)); }
        if set.shows(8) { row(&mut p, "VRAM", plain(), format!("{}/{}", num(h.vram_used_gb, "", 1), num(h.vram_total_gb, " GB", 0)), TEXT); }
        if set.shows(9) { row(&mut p, "GPU power", plain(), num(h.gpu_watts, " W", 0), TEXT); }
        if set.shows(10) {
            let fan = if h.fan_rpm.is_some() { num(h.fan_rpm, " RPM", 0) } else { num(h.fan_pct, "%", 0) };
            row(&mut p, "GPU fan", plain(), fan, TEXT);
        }
        if set.shows(11) { row(&mut p, "RAM", plain(), format!("{}/{}", num(h.ram_used_gb, "", 1), num(h.ram_total_gb, " GB", 0)), TEXT); }
    }
    if set.shows(12) && (demo || st.consent.network_ok()) {
        row(&mut p, "Ping", plain(), num(d.net.ping, " ms", 0), TEXT);
    }
    if p.ops.is_empty() { p.wrap(11.0, 14.0, DIM, "Choose items in Settings."); }
    if !set.overlay_locked {
        p.y += 4.0;
        p.wrap(10.0, 14.0, WARN, "Drag to move. Drag the corner dots to resize.");
        p.y += 3.0;
        p.button(14.0, p.y, "Done", Action::EditOverlay, true);
        p.y += 28.0;
    }
    p.y += 4.0;
    p.paint(f32::MAX, 0.0, set.overlay_glass.then_some(set.overlay_opacity), !set.overlay_locked)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn save(name: &str, f: &Frame) {
        let Ok(dir) = std::env::var("HUD_SHOTS") else { return };
        let file = std::fs::File::create(format!("{dir}/{name}.png")).unwrap();
        let mut enc = png::Encoder::new(file, f.canvas.w as u32, f.canvas.h as u32);
        enc.set_color(png::ColorType::Rgb);
        // Composite over a busy "game" backdrop to judge the glass.
        let mut rgb = Vec::new();
        for (i, p) in f.canvas.px.iter().enumerate() {
            let (x, y) = (i % f.canvas.w, i / f.canvas.w);
            let bg = if (x / 40 + y / 40) % 2 == 0 { [150u32, 170, 120] } else { [90, 110, 160] };
            let inv = 255 - (p >> 24);
            for (k, shift) in [16, 8, 0].iter().enumerate() {
                rgb.push((((p >> shift) & 0xFF) + bg[k] * inv / 255).min(255) as u8);
            }
        }
        enc.write_header().unwrap().write_image_data(&rgb).unwrap();
    }

    #[test]
    fn pages_render_and_buttons_respond() {
        let dir = ["/usr/share/fonts/truetype/dejavu", "C:/Windows/Fonts"];
        let Some(mut fonts) = dir.iter().find_map(|d| Fonts::load(d)) else { return };
        let data = demo_data(3);
        let settings = Settings { demo: true, overlay_locked: false, overlay_items: u32::MAX, ..Default::default() };
        let st = WidgetState { data: &data, consent: Consent::default(), settings: &settings, drawer: true };
        let w = widget(&mut fonts, 1.0, 4000.0, 0.0, &st);
        assert!(w.hits.iter().any(|h| h.4 == Action::OpenSettings));
        save("widget", &w);
        let o = overlay(&mut fonts, 1.25, &st);
        assert_eq!(o.hit(o.canvas.w as f32 - 3.0, o.canvas.h as f32 - 3.0), Some(Action::Resize));
        assert!(o.hits.iter().any(|h| h.4 == Action::EditOverlay));
        save("overlay", &o);
        let solid = Settings { overlay_glass: false, overlay_locked: true, app_glass: true, ..settings.clone() };
        let locked = WidgetState { data: &data, consent: Consent::default(), settings: &solid, drawer: false };
        let o = overlay(&mut fonts, 1.25, &locked);
        assert!(o.hits.is_empty());
        save("overlay_solid", &o);
        save("widget_glass", &widget(&mut fonts, 1.0, 4000.0, 0.0, &locked));
        let q = dialog(&mut fonts, 1.25, "Turn on the FPS counter?\n\nWhile FPS is shown, HUD Widget reads Windows' records of which programs draw frames. It needs Administrator rights.", true, &settings);
        assert!(q.hits.iter().any(|h| h.4 == Action::Answer(true)) && q.hits.iter().any(|h| h.4 == Action::Answer(false)));
        save("dialog", &q);
        let long = format!("Installed. The app is here:\nC:\\Users\\{}\\HudWidget.exe", "verylongname".repeat(8));
        save("dialog_ok", &dialog(&mut fonts, 1.0, &long, false, &solid));
        let c = consent(&mut fonts, 1.0, 4000.0, 0.0, [None; 3], false);
        assert!(!c.hits.iter().any(|h| h.4 == Action::Continue));
        let c = consent(&mut fonts, 1.0, 4000.0, 0.0, [Some(true), Some(true), Some(false)], false);
        let b = c.hits.iter().find(|h| h.4 == Action::Continue).unwrap();
        assert_eq!(c.hit(b.0 + 2.0, b.1 + 2.0), Some(Action::Continue));
        save("consent", &c);
        let ss = SettingsState { settings: &settings, consent: Consent { network: true, ..Default::default() }, autostart: false, elevated: false, driver: false };
        save("settings", &settings_page(&mut fonts, &ss));
        // Scrolling a short window keeps the height within the screen.
        assert_eq!(super::settings(&mut fonts, 1.0, 300.0, 99999.0, &ss).canvas.h, 300);
    }

    fn settings_page(fonts: &mut Fonts, ss: &SettingsState) -> Frame { super::settings(fonts, 1.0, 4000.0, 0.0, ss) }
}
