//! Tiny software renderer: premultiplied 0xAARRGGBB pixels, rounded rects and text.
use ab_glyph::{point, Font, FontVec, PxScale};
use std::collections::HashMap;

#[derive(Clone, Copy, PartialEq)]
pub struct Color(pub u8, pub u8, pub u8, pub u8); // r, g, b, a

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Self { Canvas { w, h, px: vec![0; w * h] } }

    fn blend(&mut self, x: usize, y: usize, c: Color, coverage: f32) {
        let a = (c.3 as f32 * coverage.clamp(0.0, 1.0)).round() as u32;
        if a == 0 { return; }
        let dst = &mut self.px[y * self.w + x];
        let inv = 255 - a;
        let mix = |src: u32, shift: u32| (src * a + ((*dst >> shift) & 0xFF) * inv + 127) / 255;
        let r = mix(c.0 as u32, 16);
        let g = mix(c.1 as u32, 8);
        let b = mix(c.2 as u32, 0);
        let alpha = a + (((*dst >> 24) * inv + 127) / 255);
        *dst = (alpha << 24) | (r << 16) | (g << 8) | b;
    }

    /// Anti-aliased rounded rectangle. `stroke` > 0 draws only the outline.
    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: impl Fn(f32, f32) -> Color, stroke: f32) {
        if w <= 0.0 || h <= 0.0 { return; }
        let r = r.min(w / 2.0).min(h / 2.0);
        let (x0, y0) = (x.floor().max(0.0) as usize, y.floor().max(0.0) as usize);
        let (x1, y1) = (((x + w).ceil().max(0.0) as usize).min(self.w), ((y + h).ceil().max(0.0) as usize).min(self.h));
        for py in y0..y1 {
            for px in x0..x1 {
                let (fx, fy) = (px as f32 + 0.5, py as f32 + 0.5);
                // Signed distance to the rounded box.
                let dx = (fx - (x + w / 2.0)).abs() - (w / 2.0 - r);
                let dy = (fy - (y + h / 2.0)).abs() - (h / 2.0 - r);
                let d = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
                let mut cov = (0.5 - d).clamp(0.0, 1.0);
                if stroke > 0.0 { cov -= (0.5 - d - stroke).clamp(0.0, 1.0); }
                if cov > 0.0 { self.blend(px, py, color((fx - x) / w, (fy - y) / h), cov); }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Face { Regular, Bold, Mono }

/// One rasterised glyph, placed relative to the pen position on the baseline.
struct Glyph { left: i32, top: i32, w: usize, h: usize, advance: f32, coverage: Vec<u8> }

pub struct Fonts {
    faces: [FontVec; 3],
    cache: HashMap<(Face, char, u32), Glyph>,
}

/// Pixels per font unit when `size` is the height of the em square.
fn unit(font: &FontVec, size: f32) -> f32 { size / font.units_per_em().unwrap_or(1000.0) }

impl Fonts {
    /// Uses the fonts already installed with Windows. Outlines are read only when
    /// a letter is first drawn, so three fonts cost a few megabytes at most.
    pub fn load(dir: &str) -> Option<Self> {
        let read = |names: &[&str]| names.iter().find_map(|n| {
            FontVec::try_from_vec(std::fs::read(format!("{dir}/{n}")).ok()?).ok()
        });
        let regular = ["segoeui.ttf", "arial.ttf", "tahoma.ttf", "DejaVuSans.ttf", "LiberationSans-Regular.ttf"];
        let bold = ["seguisb.ttf", "segoeuib.ttf", "arialbd.ttf", "tahomabd.ttf", "DejaVuSans-Bold.ttf"];
        let mono = ["consola.ttf", "cour.ttf", "DejaVuSansMono.ttf", "LiberationMono-Regular.ttf"];
        let r = read(&regular)?;
        let b = read(&bold).or_else(|| read(&regular))?;
        let m = read(&mono).or_else(|| read(&regular))?;
        Some(Fonts { faces: [r, b, m], cache: HashMap::new() })
    }

    fn glyph(&mut self, face: Face, ch: char, size: f32) -> &Glyph {
        if self.cache.len() > 1500 { self.cache.clear(); }
        let font = &self.faces[face as usize];
        self.cache.entry((face, ch, (size * 4.0) as u32)).or_insert_with(|| {
            let id = font.glyph_id(ch);
            let k = unit(font, size);
            let mut g = Glyph { left: 0, top: 0, w: 0, h: 0, advance: font.h_advance_unscaled(id) * k, coverage: Vec::new() };
            let scale = PxScale::from(font.height_unscaled() * k);
            if let Some(o) = font.outline_glyph(id.with_scale_and_position(scale, point(0.0, 0.0))) {
                let b = o.px_bounds();
                (g.left, g.top, g.w, g.h) = (b.min.x as i32, b.min.y as i32, b.width() as usize, b.height() as usize);
                g.coverage = vec![0; g.w * g.h];
                o.draw(|x, y, c| {
                    if let Some(p) = g.coverage.get_mut(y as usize * g.w + x as usize) { *p = (c.clamp(0.0, 1.0) * 255.0) as u8; }
                });
            }
            g
        })
    }

    pub fn width(&mut self, face: Face, size: f32, text: &str) -> f32 {
        text.chars().map(|c| self.glyph(face, c, size).advance).sum()
    }

    /// Shortens with "…" so text never leaves its box.
    pub fn fit(&mut self, face: Face, size: f32, text: &str, max: f32) -> String {
        if self.width(face, size, text) <= max { return text.to_string(); }
        let mut s: String = text.to_string();
        while !s.is_empty() && self.width(face, size, &format!("{s}…")) > max { s.pop(); }
        s + "…"
    }

    /// `y` is the top of the line.
    pub fn draw(&mut self, c: &mut Canvas, face: Face, size: f32, x: f32, y: f32, color: Color, text: &str) {
        let font = &self.faces[face as usize];
        let baseline = (y + font.ascent_unscaled() * unit(font, size)).round() as i32;
        let mut pen = x;
        for ch in text.chars() {
            let g = self.glyph(face, ch, size);
            let left = pen.round() as i32 + g.left;
            let top = baseline + g.top;
            for gy in 0..g.h {
                for gx in 0..g.w {
                    let (px, py) = (left + gx as i32, top + gy as i32);
                    if px >= 0 && py >= 0 && (px as usize) < c.w && (py as usize) < c.h {
                        c.blend(px as usize, py as usize, color, g.coverage[gy * g.w + gx] as f32 / 255.0);
                    }
                }
            }
            pen += g.advance;
        }
    }
}
