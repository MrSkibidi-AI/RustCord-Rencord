//! Pixel work for Remix: blending, text, shape outlines and resampling. No UI state here.

use eframe::egui::{Color32, Pos2, Vec2};
use image::{imageops::FilterType, Rgba, RgbaImage};
use std::f32::consts::{FRAC_PI_2, TAU};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum ShapeKind {
    Rectangle,
    Ellipse,
    Polygon { sides: u8 },
    Star { points: u8, inner: f32 },
}

impl ShapeKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rectangle => "Rectangle",
            Self::Ellipse => "Ellipse",
            Self::Polygon { sides: 3 } => "Triangle",
            Self::Polygon { .. } => "Polygon",
            Self::Star { .. } => "Star",
        }
    }
}

pub fn blend(p: &mut Rgba<u8>, src: [u8; 4], alpha: u8) {
    if alpha == 255 && p[3] == 0 {
        *p = Rgba(src);
        return;
    }
    let sa = (src[3] as f32 / 255.0) * (alpha as f32 / 255.0);
    let da = p[3] as f32 / 255.0;
    let oa = sa + da * (1.0 - sa);
    if oa <= 0.0 {
        *p = Rgba([0, 0, 0, 0]);
        return;
    }
    for c in 0..3 {
        p[c] = ((src[c] as f32 * sa + p[c] as f32 * da * (1.0 - sa)) / oa) as u8;
    }
    p[3] = (oa * 255.0) as u8;
}

/// Source-over `src` onto `dst` with its top-left at (`ox`, `oy`).
pub fn blit(dst: &mut RgbaImage, src: &RgbaImage, ox: i64, oy: i64) {
    let (w, h) = (dst.width() as i64, dst.height() as i64);
    for (x, y, p) in src.enumerate_pixels() {
        let (dx, dy) = (ox + x as i64, oy + y as i64);
        if p[3] == 0 || dx < 0 || dy < 0 || dx >= w || dy >= h {
            continue;
        }
        blend(dst.get_pixel_mut(dx as u32, dy as u32), p.0, 255);
    }
}

pub fn font(mono: bool) -> &'static ab_glyph::FontArc {
    use std::sync::OnceLock;
    static NORMAL: OnceLock<ab_glyph::FontArc> = OnceLock::new();
    static MONO: OnceLock<ab_glyph::FontArc> = OnceLock::new();
    if mono {
        MONO.get_or_init(|| ab_glyph::FontArc::try_from_slice(include_bytes!("../../../fonts/rrsans/rrsansmono.ttf")).expect("mono font"))
    } else {
        NORMAL.get_or_init(|| ab_glyph::FontArc::try_from_slice(include_bytes!("../../../fonts/rrsans/rrsans.ttf")).expect("font"))
    }
}

/// Size of laid-out text in pixels, matching `draw_text`.
pub fn text_extent(text: &str, mono: bool, size: f32) -> Vec2 {
    use ab_glyph::{Font, PxScale, ScaleFont};
    let font = font(mono);
    let scaled = font.as_scaled(PxScale::from(size.max(4.0)));
    let mut width: f32 = 0.0;
    let mut lines = 0;
    for line in text.split('\n') {
        lines += 1;
        width = width.max(line.chars().map(|ch| scaled.h_advance(font.glyph_id(ch))).sum::<f32>());
    }
    Vec2::new(width, lines as f32 * size * 1.2)
}

/// `(x, y)` is the top-left of the text box; the baseline sits one ascent below it.
pub fn draw_text(img: &mut RgbaImage, text: &str, mono: bool, size: f32, color: Color32, x: f32, y: f32) {
    use ab_glyph::{Font, PxScale, ScaleFont};
    let font = font(mono);
    let scale = PxScale::from(size.max(4.0));
    let rgba = color.to_array();
    let scaled = font.as_scaled(scale);
    let (mut pen_x, mut pen_y) = (x, y + scaled.ascent());
    for ch in text.chars() {
        if ch == '\n' {
            pen_x = x;
            pen_y += size * 1.2;
            continue;
        }
        let glyph_id = font.glyph_id(ch);
        let glyph = glyph_id.with_scale(scale);
        if let Some(outline) = font.outline_glyph(glyph) {
            let b = outline.px_bounds();
            outline.draw(|gx, gy, cov| {
                let px = (pen_x + b.min.x + gx as f32) as i32;
                let py = (pen_y + b.min.y + gy as f32) as i32;
                if px < 0 || py < 0 || px >= img.width() as i32 || py >= img.height() as i32 {
                    return;
                }
                blend(img.get_pixel_mut(px as u32, py as u32), rgba, (cov * 255.0) as u8);
            });
        }
        pen_x += scaled.h_advance(glyph_id);
    }
}

pub fn render_text(text: &str, mono: bool, size: f32, color: Color32) -> RgbaImage {
    let e = text_extent(text, mono, size);
    let mut img = RgbaImage::new((e.x.ceil() as u32).max(1), (e.y.ceil() as u32).max(1));
    draw_text(&mut img, text, mono, size, color, 0.0, 0.0);
    img
}

pub fn resize_to(src: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    if src.dimensions() == (w, h) {
        src.clone()
    } else {
        image::imageops::resize(src, w, h, FilterType::Lanczos3)
    }
}

/// Outline of a shape filling a `w` x `h` box, with corners rounded by `rounding` (0..=1).
pub fn shape_outline(kind: ShapeKind, rounding: f32, w: f32, h: f32) -> Vec<Pos2> {
    let (rx, ry) = (w / 2.0, h / 2.0);
    let at = |k: usize, n: usize, radius: f32| {
        let a = -FRAC_PI_2 + TAU * k as f32 / n as f32;
        Pos2::new(rx + rx * radius * a.cos(), ry + ry * radius * a.sin())
    };
    let corners = match kind {
        ShapeKind::Rectangle => vec![Pos2::ZERO, Pos2::new(w, 0.0), Pos2::new(w, h), Pos2::new(0.0, h)],
        ShapeKind::Ellipse => return (0..96).map(|k| at(k, 96, 1.0)).collect(),
        ShapeKind::Polygon { sides } => {
            let n = sides.max(3) as usize;
            (0..n).map(|k| at(k, n, 1.0)).collect()
        }
        ShapeKind::Star { points, inner } => {
            let n = points.max(3) as usize * 2;
            (0..n).map(|k| at(k, n, if k % 2 == 0 { 1.0 } else { inner.clamp(0.05, 1.0) })).collect()
        }
    };
    round_corners(&corners, rounding)
}

/// Replaces each corner with a quadratic curve that pulls inwards; `amount` is the share of half an edge that is cut.
fn round_corners(pts: &[Pos2], amount: f32) -> Vec<Pos2> {
    let amount = amount.clamp(0.0, 1.0);
    if amount <= 0.0 {
        return pts.to_vec();
    }
    let n = pts.len();
    let mut out = Vec::with_capacity(n * 7);
    for i in 0..n {
        let v = pts[i];
        let a = pts[(i + n - 1) % n] - v;
        let b = pts[(i + 1) % n] - v;
        let d = amount * 0.5 * a.length().min(b.length());
        let p1 = v + a.normalized() * d;
        let p2 = v + b.normalized() * d;
        for s in 0..=6 {
            let t = s as f32 / 6.0;
            let u = 1.0 - t;
            let q = p1.to_vec2() * (u * u) + v.to_vec2() * (2.0 * u * t) + p2.to_vec2() * (t * t);
            out.push(q.to_pos2());
        }
    }
    out
}

/// Fills a polygon (even-odd) with 4 sub-scanlines per row for soft vertical edges.
pub fn fill_polygon(img: &mut RgbaImage, pts: &[Pos2], color: [u8; 4]) {
    if pts.len() < 3 {
        return;
    }
    const SUB: usize = 4;
    let (w, h) = img.dimensions();
    let top = pts.iter().map(|p| p.y).fold(f32::MAX, f32::min).max(0.0).floor() as u32;
    let bottom = (pts.iter().map(|p| p.y).fold(f32::MIN, f32::max).ceil().max(0.0) as u32).min(h);
    let mut cover = vec![0.0_f32; w as usize];
    for y in top..bottom {
        cover.iter_mut().for_each(|c| *c = 0.0);
        for s in 0..SUB {
            let sy = y as f32 + (s as f32 + 0.5) / SUB as f32;
            let mut xs: Vec<f32> = Vec::new();
            for i in 0..pts.len() {
                let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
                if (a.y <= sy && b.y > sy) || (b.y <= sy && a.y > sy) {
                    xs.push(a.x + (sy - a.y) / (b.y - a.y) * (b.x - a.x));
                }
            }
            xs.sort_by(|a, b| a.total_cmp(b));
            for span in xs.chunks_exact(2) {
                let first = (span[0] - 0.5).ceil().max(0.0) as usize;
                let last = ((span[1] - 0.5).ceil().max(0.0) as usize).min(w as usize);
                for c in cover.iter_mut().take(last).skip(first) {
                    *c += 1.0 / SUB as f32;
                }
            }
        }
        for (x, &c) in cover.iter().enumerate() {
            if c > 0.0 {
                let a = (color[3] as f32 * c.min(1.0)).round() as u8;
                blend(img.get_pixel_mut(x as u32, y), [color[0], color[1], color[2], 255], a);
            }
        }
    }
}
