//! Remix: the in-app quick image editor (Gartic-Phone layout).
//!
//! Colours on the left, tools on the right, size on the bottom. Brush, eraser,
//! highlighter, text stamps, freeform crop, emoji and stickers. Undo/redo,
//! size-targeted export and clipboard/upload output. No animation or AI.
//!
//! Text stamps are vector objects: they can be selected, moved and deleted
//! without flattening the brush work. Text is only rasterized for export.

use crate::app::RustCord;
use eframe::egui::{self, vec2, Color32, Pos2, Rect, Sense, TextureHandle, Vec2};
use image::{Rgba, RgbaImage};
use std::sync::mpsc::{self, Receiver};

const MAX_SIDE: u32 = 2560;
const MAX_UNDO: usize = 10;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RemixTool {
    Brush,
    Eraser,
    Highlighter,
    Text,
    Crop,
    Rect,
    Fill,
    Dropper,
    Emoji,
    Sticker,
}

#[derive(Clone)]
pub(crate) struct TextObject {
    id: usize,
    text: String,
    at: Pos2,
    size: f32,
    color: Color32,
    mono: bool,
}

#[derive(Clone)]
pub(crate) struct Layer {
    image: RgbaImage,
    visible: bool,
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    layers: Vec<Layer>,
    active_layer: usize,
    objects: Vec<TextObject>,
}

pub struct RemixState {
    pub channel: discord::model::Id,
    pub name: String,
    pub original: RgbaImage,
    pub layers: Vec<Layer>,
    pub active_layer: usize,
    pub texture: TextureHandle,
    pub undo: Vec<Snapshot>,
    pub redo: Vec<Snapshot>,
    pub objects: Vec<TextObject>,
    pub active: Option<usize>,
    pub tool: RemixTool,
    pub color: Color32,
    pub brush: f32,
    pub opacity: f32,
    pub text: String,
    pub text_size: f32,
    pub mono: bool,
    pub crop_a: Option<Pos2>,
    pub crop_b: Option<Pos2>,
    drag: Option<Pos2>,
    text_drag: Option<(usize, Vec2)>,
    line_anchor: Option<Pos2>,
    rect_start: Option<Pos2>,
    pending: Option<Receiver<Result<(RgbaImage, bool), String>>>,
    stamp: Option<RgbaImage>,
    stamp_sticker: bool,
    pub quality: u8,
    pub scale: usize,
    pub format: usize,
    pub status: String,
    pub zoom: f32,
    pub pan: Vec2,
    pub recent: Vec<Color32>,
    pub hex: String,
    next_id: usize,
}

const SCALES: [(&str, f32); 6] = [("Original", 1.0), ("-25%", 0.75), ("-33%", 0.67), ("-50%", 0.5), ("+50%", 1.5), ("+100%", 2.0)];
const FORMATS: [(&str, &str); 4] = [("PNG", "png"), ("JPEG", "jpg"), ("WebP", "webp"), ("GIF", "gif")];
const PALETTE: [Color32; 20] = [
    Color32::from_rgb(0, 0, 0),
    Color32::from_rgb(77, 77, 77),
    Color32::from_rgb(153, 153, 153),
    Color32::from_rgb(255, 255, 255),
    Color32::from_rgb(230, 57, 70),
    Color32::from_rgb(255, 128, 0),
    Color32::from_rgb(255, 214, 10),
    Color32::from_rgb(64, 192, 87),
    Color32::from_rgb(0, 168, 232),
    Color32::from_rgb(30, 90, 220),
    Color32::from_rgb(134, 69, 190),
    Color32::from_rgb(214, 51, 132),
    Color32::from_rgb(121, 85, 72),
    Color32::from_rgb(255, 173, 173),
    Color32::from_rgb(255, 224, 178),
    Color32::from_rgb(200, 240, 200),
    Color32::from_rgb(178, 223, 255),
    Color32::from_rgb(204, 204, 255),
    Color32::from_rgb(255, 204, 238),
    Color32::from_rgb(0, 0, 0),
];

impl RemixState {
    fn new(ctx: &egui::Context, channel: discord::model::Id, name: String, image: RgbaImage) -> Self {
        let image = fit(image);
        let texture = ctx.load_texture("remix", color_image(&image), egui::TextureOptions::LINEAR);
        Self {
            channel,
            name,
            original: image.clone(),
            layers: vec![Layer { image, visible: true }],
            active_layer: 0,
            texture,
            undo: Vec::new(),
            redo: Vec::new(),
            objects: Vec::new(),
            active: None,
            tool: RemixTool::Brush,
            color: Color32::from_rgb(230, 57, 70),
            brush: 8.0,
            opacity: 1.0,
            text: String::new(),
            text_size: 48.0,
            mono: false,
            crop_a: None,
            crop_b: None,
            drag: None,
            text_drag: None,
            line_anchor: None,
            rect_start: None,
            pending: None,
            stamp: None,
            stamp_sticker: false,
            quality: 90,
            scale: 0,
            format: 0,
            status: String::new(),
            zoom: 1.0,
            pan: Vec2::ZERO,
            recent: vec![Color32::from_rgb(230, 57, 70)],
            hex: String::new(),
            next_id: 0,
        }
    }

    fn layer(&self) -> &RgbaImage {
        &self.layers[self.active_layer].image
    }

    fn layer_mut(&mut self) -> &mut RgbaImage {
        &mut self.layers[self.active_layer].image
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { layers: self.layers.clone(), active_layer: self.active_layer, objects: self.objects.clone() }
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.layers = snapshot.layers;
        self.active_layer = snapshot.active_layer;
        self.objects = snapshot.objects;
    }

    fn push_undo(&mut self) {
        let snapshot = self.snapshot();
        self.undo.push(snapshot);
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn update(&mut self, ctx: &egui::Context) {
        self.texture.set(color_image(&self.composed()), egui::TextureOptions::LINEAR);
        ctx.request_repaint();
    }

    fn undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            let snapshot = self.snapshot();
            self.redo.push(snapshot);
            if self.redo.len() > MAX_UNDO {
                self.redo.remove(0);
            }
            self.restore(prev);
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            let snapshot = self.snapshot();
            self.undo.push(snapshot);
            if self.undo.len() > MAX_UNDO {
                self.undo.remove(0);
            }
            self.restore(next);
        }
    }

    fn composed(&self) -> RgbaImage {
        let mut image = if self.layers.len() == 1 {
            self.layer().clone()
        } else {
            let mut out = RgbaImage::new(self.layer().width(), self.layer().height());
            for layer in &self.layers {
                if !layer.visible {
                    continue;
                }
                for (x, y, p) in layer.image.enumerate_pixels() {
                    blend(out.get_pixel_mut(x, y), p.0, 255);
                }
            }
            out
        };
        for object in &self.objects {
            draw_text(&mut image, &object.text, font(object.mono), object.size, object.color, object.at.x, object.at.y);
        }
        image
    }

    fn add_layer(&mut self) {
        self.push_undo();
        let image = RgbaImage::new(self.layer().width(), self.layer().height());
        self.layers.insert(self.active_layer + 1, Layer { image, visible: true });
        self.active_layer += 1;
        self.update_status("Layer added.");
    }

    fn delete_layer(&mut self) {
        if self.layers.len() <= 1 {
            self.update_status("Keep at least one layer.");
            return;
        }
        self.push_undo();
        self.layers.remove(self.active_layer);
        self.active_layer = self.active_layer.min(self.layers.len() - 1);
        self.update_status("Layer deleted.");
    }

    fn merge_down(&mut self) {
        if self.active_layer == 0 {
            self.update_status("Nothing below to merge into.");
            return;
        }
        self.push_undo();
        let top = self.layers.remove(self.active_layer);
        let below = &mut self.layers[self.active_layer - 1];
        for (x, y, p) in top.image.enumerate_pixels() {
            blend(below.image.get_pixel_mut(x, y), p.0, 255);
        }
        below.visible = below.visible || top.visible;
        self.active_layer -= 1;
        self.update_status("Merged down.");
    }

    fn dot(&mut self, x: f32, y: f32, radius: f32, erase: bool, alpha: u8) {
        let cx = x.round() as i32;
        let cy = y.round() as i32;
        let r = radius.max(0.5);
        let ri = r.ceil() as i32;
        let color = self.color.to_array();
        let (w, h) = self.layer().dimensions();
        for yy in (cy - ri).max(0)..=(cy + ri).min(h as i32 - 1) {
            for xx in (cx - ri).max(0)..=(cx + ri).min(w as i32 - 1) {
                let dx = (xx - cx) as f32;
                let dy = (yy - cy) as f32;
                if dx * dx + dy * dy > r * r {
                    continue;
                }
                if erase {
                    self.layer_mut().put_pixel(xx as u32, yy as u32, Rgba([0, 0, 0, 0]));
                } else {
                    let p = self.layer_mut().get_pixel_mut(xx as u32, yy as u32);
                    blend(p, color, alpha);
                }
            }
        }
    }

    fn stroke(&mut self, from: Pos2, to: Pos2, erase: bool, alpha: u8) {
        let dist = (to - from).length();
        let step = (self.brush * 0.35).max(1.0);
        let n = (dist / step).ceil().max(1.0) as usize;
        for i in 0..=n {
            let t = i as f32 / n as f32;
            let p = from + (to - from) * t;
            self.dot(p.x, p.y, self.brush * 0.5, erase, alpha);
        }
    }

    fn line(&mut self, from: Pos2, to: Pos2, erase: bool, alpha: u8) {
        self.stroke(from, to, erase, alpha);
    }

    fn stamp_at(&mut self, x: f32, y: f32) {
        let Some(stamp) = self.stamp.clone() else { return };
        self.push_undo();
        let width = (self.brush * 4.0).clamp(32.0, 512.0);
        let scale = width / stamp.width() as f32;
        let resized = image::imageops::resize(&stamp, width as u32, (stamp.height() as f32 * scale) as u32, image::imageops::FilterType::Lanczos3);
        let ox = x as i32 - resized.width() as i32 / 2;
        let oy = y as i32 - resized.height() as i32 / 2;
        for (sx, sy, p) in resized.enumerate_pixels() {
            let dx = ox + sx as i32;
            let dy = oy + sy as i32;
            if dx < 0 || dy < 0 || dx >= self.layer().width() as i32 || dy >= self.layer().height() as i32 {
                continue;
            }
            let a = p[3] as u16;
            if a == 0 {
                continue;
            }
            let dst = self.layer_mut().get_pixel_mut(dx as u32, dy as u32);
            let src = [p[0], p[1], p[2], p[3]];
            blend(dst, src, 255);
        }
        self.update_status(if self.stamp_sticker { "Sticker placed." } else { "Emoji placed." });
    }

    fn crop_rect(&self) -> Option<(u32, u32, u32, u32)> {
        let a = self.crop_a?;
        let b = self.crop_b?;
        let (w, h) = self.layer().dimensions();
        let x0 = a.x.min(b.x).clamp(0.0, w as f32) as u32;
        let y0 = a.y.min(b.y).clamp(0.0, h as f32) as u32;
        let x1 = a.x.max(b.x).clamp(0.0, w as f32) as u32;
        let y1 = a.y.max(b.y).clamp(0.0, h as f32) as u32;
        (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
    }

    fn apply_crop(&mut self) {
        let Some((x, y, w, h)) = self.crop_rect() else { return };
        self.push_undo();
        for layer in &mut self.layers {
            layer.image = image::imageops::crop_imm(&layer.image, x, y, w, h).to_image();
        }
        for object in &mut self.objects {
            object.at -= vec2(x as f32, y as f32);
        }
        self.crop_a = None;
        self.crop_b = None;
        self.update_status("Cropped.");
    }

    fn reset_crop(&mut self) {
        self.push_undo();
        self.layers = vec![Layer { image: self.original.clone(), visible: true }];
        self.active_layer = 0;
        self.crop_a = None;
        self.crop_b = None;
        self.objects.clear();
        self.active = None;
        self.update_status("Reset to the original.");
    }

    fn fill(&mut self, start: Pos2) {
        let (w, h) = self.layer().dimensions();
        let (sx, sy) = (start.x as i32, start.y as i32);
        if sx < 0 || sy < 0 || sx >= w as i32 || sy >= h as i32 {
            return;
        }
        let target = *self.layer().get_pixel(sx as u32, sy as u32);
        let color = self.color.to_array();
        self.push_undo();
        let mut stack = vec![(sx, sy)];
        let mut seen = std::collections::HashSet::new();
        while let Some((x, y)) = stack.pop() {
            if x < 0 || y < 0 || x >= w as i32 || y >= h as i32 || !seen.insert((x, y)) {
                continue;
            }
            let p = *self.layer().get_pixel(x as u32, y as u32);
            if p != target {
                continue;
            }
            *self.layer_mut().get_pixel_mut(x as u32, y as u32) = Rgba(color);
            for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                stack.push((nx, ny));
            }
        }
        self.update_status("Filled.");
    }

    fn add_text(&mut self, at: Pos2) {
        if self.text.trim().is_empty() {
            return;
        }
        self.push_undo();
        let id = self.next_id;
        self.next_id += 1;
        self.objects.push(TextObject { id, text: self.text.clone(), at, size: self.text_size, color: self.color, mono: self.mono });
        self.active = Some(id);
        self.update_status("Text added. Drag it to move it.");
    }

    fn delete_active(&mut self) {
        if let Some(id) = self.active.take() {
            self.push_undo();
            self.objects.retain(|o| o.id != id);
            self.update_status("Text object removed.");
        }
    }

    fn update_status(&mut self, text: &str) {
        self.status = text.to_string();
    }


}

fn fit(image: RgbaImage) -> RgbaImage {
    let (w, h) = image.dimensions();
    if w <= MAX_SIDE && h <= MAX_SIDE {
        return image;
    }
    let scale = (MAX_SIDE as f32 / w.max(h) as f32).min(1.0);
    image::imageops::resize(&image, ((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1), image::imageops::FilterType::Lanczos3)
}

fn tool_button(ui: &mut egui::Ui, tool: RemixTool, selected: bool, accent: Color32, text: Color32, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
    let resp = resp.on_hover_text(tip);
    let p = ui.painter();
    if selected || resp.hovered() {
        p.rect_filled(rect, 6.0, if selected { accent.gamma_multiply(0.28) } else { Color32::from_gray(60) });
    }
    if selected {
        p.rect_stroke(rect, 6.0, egui::Stroke::new(1.0_f32, accent));
    }
    let c = if selected { accent } else { text };
    let r = Rect::from_center_size(rect.center(), vec2(20.0, 20.0));
    let s = egui::Stroke::new(1.6_f32, c);
    let cxy = r.center();
    match tool {
        RemixTool::Brush => {
            p.line_segment([r.left_bottom(), r.right_top()], egui::Stroke::new(2.5_f32, c));
            p.circle_filled(r.right_top(), 2.5, c);
        }
        RemixTool::Eraser => {
            p.line_segment([r.left_bottom() + vec2(4.0, -2.0), r.right_top() + vec2(-2.0, 4.0)], egui::Stroke::new(6.0_f32, c));
        }
        RemixTool::Highlighter => {
            p.line_segment([r.left_bottom(), r.right_top()], egui::Stroke::new(7.0_f32, c.gamma_multiply(0.45)));
        }
        RemixTool::Text => {
            p.text(cxy, egui::Align2::CENTER_CENTER, "T", egui::FontId::proportional(18.0), c);
        }
        RemixTool::Crop => {
            let k = 5.0;
            p.add(egui::Shape::line(vec![Pos2::new(r.left(), r.top() + k), r.left_top(), Pos2::new(r.left() + k, r.top())], s));
            p.add(egui::Shape::line(vec![Pos2::new(r.right() - k, r.bottom()), r.right_bottom(), Pos2::new(r.right(), r.bottom() - k)], s));
        }
        RemixTool::Rect => {
            p.rect_stroke(r, 1.0, s);
        }
        RemixTool::Fill => {
            p.circle_filled(Pos2::new(cxy.x, r.bottom() - 5.0), 4.5, c);
            p.add(egui::Shape::convex_polygon(vec![Pos2::new(cxy.x, r.top()), Pos2::new(cxy.x - 4.5, r.bottom() - 7.0), Pos2::new(cxy.x + 4.5, r.bottom() - 7.0)], c, egui::Stroke::NONE));
        }
        RemixTool::Dropper => {
            p.line_segment([r.left_bottom(), r.right_top()], egui::Stroke::new(2.0_f32, c));
            p.circle_stroke(r.right_top(), 3.0, s);
            p.circle_filled(r.left_bottom(), 1.5, c);
        }
        RemixTool::Emoji => {
            p.circle_stroke(cxy, 8.0, s);
            p.circle_filled(Pos2::new(cxy.x - 3.0, cxy.y - 2.0), 1.2, c);
            p.circle_filled(Pos2::new(cxy.x + 3.0, cxy.y - 2.0), 1.2, c);
            p.add(egui::Shape::line(vec![Pos2::new(cxy.x - 4.0, cxy.y + 3.0), Pos2::new(cxy.x, cxy.y + 5.0), Pos2::new(cxy.x + 4.0, cxy.y + 3.0)], s));
        }
        RemixTool::Sticker => {
            let r = r.shrink(1.0);
            p.rect_stroke(r, 3.0, s);
            p.add(egui::Shape::line(vec![Pos2::new(r.right() - 6.0, r.bottom()), Pos2::new(r.right(), r.bottom() - 6.0)], s));
        }
    }
    resp.clicked()
}

fn color_image(image: &RgbaImage) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], image.as_raw())
}

fn blend(p: &mut Rgba<u8>, src: [u8; 4], alpha: u8) {
    let sa = (src[3] as f32 / 255.0) * (alpha as f32 / 255.0);
    let da = p[3] as f32 / 255.0;
    let oa = sa + da * (1.0 - sa);
    if oa <= 0.0 {
        *p = Rgba([0, 0, 0, 0]);
        return;
    }
    p[0] = ((src[0] as f32 * sa + p[0] as f32 * da * (1.0 - sa)) / oa) as u8;
    p[1] = ((src[1] as f32 * sa + p[1] as f32 * da * (1.0 - sa)) / oa) as u8;
    p[2] = ((src[2] as f32 * sa + p[2] as f32 * da * (1.0 - sa)) / oa) as u8;
    p[3] = (oa * 255.0) as u8;
}

fn font(mono: bool) -> &'static ab_glyph::FontArc {
    use std::sync::OnceLock;
    static NORMAL: OnceLock<ab_glyph::FontArc> = OnceLock::new();
    static MONO: OnceLock<ab_glyph::FontArc> = OnceLock::new();
    if mono {
        MONO.get_or_init(|| ab_glyph::FontArc::try_from_slice(include_bytes!("../../fonts/rrsans/rrsansmono.ttf")).expect("mono font"))
    } else {
        NORMAL.get_or_init(|| ab_glyph::FontArc::try_from_slice(include_bytes!("../../fonts/rrsans/rrsans.ttf")).expect("font"))
    }
}

fn draw_text(img: &mut RgbaImage, text: &str, font: &ab_glyph::FontArc, size: f32, color: Color32, x: f32, y: f32) {
    use ab_glyph::{Font, PxScale, ScaleFont};
    let scale = PxScale::from(size.max(4.0));
    let rgba = color.to_array();
    let scaled = font.as_scaled(scale);
    let (mut pen_x, mut pen_y) = (x, y);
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
                let p = img.get_pixel_mut(px as u32, py as u32);
                blend(p, rgba, (cov * 255.0) as u8);
            });
        }
        pen_x += scaled.h_advance(glyph_id);
    }
}

fn encode(st: &RemixState) -> Result<(String, Vec<u8>), String> {
    let factor = SCALES[st.scale].1;
    let image = if (factor - 1.0).abs() < 0.001 {
        st.composed()
    } else {
        let composed = st.composed();
        image::imageops::resize(
            &composed,
            ((composed.width() as f32 * factor) as u32).max(1),
            ((composed.height() as f32 * factor) as u32).max(1),
            image::imageops::FilterType::Lanczos3,
        )
    };
    let stem = std::path::Path::new(&st.name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "remix".into());
    let ext = FORMATS[st.format].1;
    let name = format!("{stem}-remix.{ext}");
    let mut out = Vec::new();
    match st.format {
        1 => {
            let mut rgb = image::RgbImage::new(image.width(), image.height());
            for (p, q) in image.pixels().zip(rgb.pixels_mut()) {
                let a = p[3] as f32 / 255.0;
                *q = image::Rgb([
                    (p[0] as f32 * a + 255.0 * (1.0 - a)) as u8,
                    (p[1] as f32 * a + 255.0 * (1.0 - a)) as u8,
                    (p[2] as f32 * a + 255.0 * (1.0 - a)) as u8,
                ]);
            }
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, st.quality)
                .encode_image(&image::DynamicImage::ImageRgb8(rgb))
                .map_err(|e| e.to_string())?;
        }
        2 => {
            use image::ImageEncoder;
            image::codecs::webp::WebPEncoder::new_lossless(&mut out)
                .write_image(image.as_raw(), image.width(), image.height(), image::ExtendedColorType::Rgba8)
                .map_err(|e| e.to_string())?;
        }
        3 => {
            use image::ImageEncoder;
            image::codecs::gif::GifEncoder::new(&mut out)
                .write_image(image.as_raw(), image.width(), image.height(), image::ExtendedColorType::Rgba8)
                .map_err(|e| e.to_string())?;
        }
        _ => {
            image::DynamicImage::ImageRgba8(image).write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png).map_err(|e| e.to_string())?;
        }
    }
    Ok((name, out))
}

#[derive(PartialEq)]
enum Action {
    None,
    Attach,
    Save,
    Copy,
    Close,
}

impl RustCord {
    /// Poll a chat image that was downloaded for Remix.
    pub fn remix_tick(&mut self) {
        let Some(rx) = self.remix_pending.take() else { return };
        match rx.try_recv() {
            Ok(Ok(image)) => {
                if let Some((channel, name)) = self.remix_pending_name.take() {
                    self.open_remix_image(channel, name, image);
                }
            }
            Ok(Err(e)) => {
                self.remix_pending_name = None;
                self.toast(format!("Couldn't open that image: {e}"), true);
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => self.remix_pending = Some(rx),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.remix_pending_name = None,
        }
    }

    fn open_remix_image(&mut self, channel: discord::model::Id, name: String, image: RgbaImage) {
        self.remix = Some(RemixState::new(&self.ctx, channel, name, image));
    }

    /// Remix an image already attached to the composer.
    pub fn open_remix_upload(&mut self, channel: discord::model::Id, index: usize) {
        let Some(upload) = self.uploads.get(&channel).and_then(|list| list.get(index)) else { return };
        let name = upload.name.clone();
        let bytes = match &upload.data {
            discord::model::UploadData::Memory(bytes) => bytes.to_vec(),
            discord::model::UploadData::Disk(path) => match std::fs::read(path) {
                Ok(bytes) => bytes,
                Err(e) => return self.toast(format!("Couldn't read {}: {e}", path.display()), true),
            },
        };
        match image::load_from_memory(&bytes) {
            Ok(image) => self.open_remix_image(channel, name, image.to_rgba8()),
            Err(e) => self.toast(format!("Couldn't decode that image: {e}"), true),
        }
    }

    /// Remix a picture from chat; the bytes come from its URL.
    pub fn open_remix_url(&mut self, channel: discord::model::Id, name: String, url: String) {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = reqwest::blocking::get(url)
                .map_err(|e| e.to_string())
                .and_then(|r| r.error_for_status().map_err(|e| e.to_string()))
                .and_then(|r| r.bytes().map_err(|e| e.to_string()))
                .and_then(|bytes| image::load_from_memory(&bytes).map_err(|e| e.to_string()))
                .map(|image| image.to_rgba8());
            let _ = tx.send(result);
        });
        self.remix_pending = Some(rx);
        self.remix_pending_name = Some((channel, name));
        self.toast("Downloading the image for Remix…", false);
    }

    pub fn remix_ui(&mut self, ctx: &egui::Context) {
        let Some(mut st) = self.remix.take() else { return };
        if let Some(rx) = &st.pending {
            match rx.try_recv() {
                Ok(Ok((image, sticker))) => {
                    st.stamp = Some(image);
                    st.stamp_sticker = sticker;
                    st.pending = None;
                    st.update_status("Click the canvas to place it.");
                }
                Ok(Err(e)) => {
                    st.pending = None;
                    st.status = format!("Couldn't load it: {e}");
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {}
                Err(std::sync::mpsc::TryRecvError::Disconnected) => st.pending = None,
            }
        }
        let stickers = self.remix_stickers(st.channel);
        let t = self.theme.clone();
        let mut action = Action::None;
        if !ctx.wants_keyboard_input() {
            let (undo, redo, esc, zoom_in, zoom_out, fit) = ctx.input(|i| {
                let ctrl = i.modifiers.ctrl;
                (
                    ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                    ctrl && (i.key_pressed(egui::Key::Y) || (i.modifiers.shift && i.key_pressed(egui::Key::Z))),
                    i.key_pressed(egui::Key::Escape),
                    ctrl && (i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)),
                    ctrl && i.key_pressed(egui::Key::Minus),
                    ctrl && i.key_pressed(egui::Key::Num0),
                )
            });
            if undo {
                st.undo();
                st.update(ctx);
            }
            if redo {
                st.redo();
                st.update(ctx);
            }
            if zoom_in {
                st.zoom = (st.zoom * 1.25).min(12.0);
            }
            if zoom_out {
                st.zoom = (st.zoom / 1.25).max(0.1);
            }
            if fit {
                st.zoom = 1.0;
                st.pan = Vec2::ZERO;
            }
            if esc {
                self.remix = None;
                return;
            }
        }
        let screen = ctx.screen_rect();
        let default_size = vec2((screen.width() - 40.0).min(1100.0).max(480.0), (screen.height() - 40.0).min(760.0).max(420.0));
        egui::Window::new("Remix")
            .id(egui::Id::new("remix_editor"))
            .collapsible(false)
            .resizable(true)
            .default_size(default_size)
            .min_width(480.0)
            .min_height(420.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Remix").size(18.0).strong());
                    ui.add_space(8.0);
                    if ui.button("Undo").on_hover_text("Ctrl+Z").clicked() {
                        st.undo();
                        st.update(ctx);
                    }
                    if ui.button("Redo").on_hover_text("Ctrl+Y / Ctrl+Shift+Z").clicked() {
                        st.redo();
                        st.update(ctx);
                    }
                    ui.separator();
                    if ui.button("−").on_hover_text("Zoom out (Ctrl+-)").clicked() {
                        st.zoom = (st.zoom / 1.25).max(0.1);
                    }
                    ui.label(egui::RichText::new(format!("{:.0}%", st.zoom * 100.0)));
                    if ui.button("+").on_hover_text("Zoom in (Ctrl++)").clicked() {
                        st.zoom = (st.zoom * 1.25).min(12.0);
                    }
                    if ui.button("Fit").on_hover_text("Reset zoom/pan (Ctrl+0)").clicked() {
                        st.zoom = 1.0;
                        st.pan = Vec2::ZERO;
                    }
                    egui::ComboBox::from_id_salt("remix_format").selected_text(FORMATS[st.format].0).show_ui(ui, |ui| {
                        for (i, (label, _)) in FORMATS.iter().enumerate() {
                            ui.selectable_value(&mut st.format, i, *label);
                        }
                    });
                    egui::ComboBox::from_id_salt("remix_scale").selected_text(SCALES[st.scale].0).show_ui(ui, |ui| {
                        for (i, (label, _)) in SCALES.iter().enumerate() {
                            ui.selectable_value(&mut st.scale, i, *label);
                        }
                    });
                    if st.format == 1 {
                        ui.add(egui::Slider::new(&mut st.quality, 75..=100).text("Quality"));
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("X").on_hover_text("Close (discard edits)").clicked() {
                            action = Action::Close;
                        }
                        if ui.button("Copy").on_hover_text("Copy to clipboard").clicked() {
                            action = Action::Copy;
                        }
                        if ui.button("Attach").on_hover_text("Attach and copy").clicked() {
                            action = Action::Attach;
                        }
                        if ui.button("Save").on_hover_text("Save to Pictures and copy").clicked() {
                            action = Action::Save;
                        }
                    });
                });
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(&st.status).size(11.0).color(Color32::GRAY));
                });
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(44.0);
                            for (tool, tip) in [
                                (RemixTool::Brush, "Brush: paint with the selected colour"),
                                (RemixTool::Eraser, "Eraser: make pixels transparent"),
                                (RemixTool::Highlighter, "Highlighter: translucent brush"),
                                (RemixTool::Text, "Text: add and move text objects"),
                                (RemixTool::Crop, "Crop: drag a rectangle, then Apply"),
                                (RemixTool::Rect, "Rectangle: drag a filled rectangle"),
                                (RemixTool::Fill, "Fill: flood fill the matching area"),
                                (RemixTool::Dropper, "Eyedropper: pick a colour from the image"),
                                (RemixTool::Emoji, "Emoji: Discord emoji"),
                                (RemixTool::Sticker, "Sticker: server stickers"),
                            ] {
                                if tool_button(ui, tool, st.tool == tool, t.accent, t.text_normal, tip) {
                                    st.tool = tool;
                                }
                            }
                        });
                        ui.separator();
                        ui.vertical(|ui| {
                            ui.set_width(58.0);
                            for row in PALETTE.chunks(2) {
                                ui.horizontal(|ui| {
                                    for &color in row {
                                        let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                                        ui.painter().rect(rect, 4.0, color, egui::Stroke::new(1.0_f32, if st.color == color { Color32::WHITE } else { Color32::from_gray(80) }));
                                        if resp.clicked() {
                                            st.color = color;
                                            if !st.recent.contains(&color) {
                                                st.recent.insert(0, color);
                                                st.recent.truncate(8);
                                            }
                                        }
                                    }
                                });
                            }
                            ui.add_space(8.0);
                            ui.label(egui::RichText::new("Recent").size(11.0).color(Color32::GRAY));
                            for &color in &st.recent {
                                let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                                ui.painter().rect(rect, 4.0, color, egui::Stroke::new(1.0_f32, if st.color == color { Color32::WHITE } else { Color32::from_gray(80) }));
                                if resp.clicked() {
                                    st.color = color;
                                }
                            }
                            ui.add_space(6.0);
                            ui.add(egui::TextEdit::singleline(&mut st.hex).hint_text("#RRGGBB").desired_width(54.0));
                            if let Some(color) = parse_hex(&st.hex) {
                                st.color = color;
                                if !st.recent.contains(&color) {
                                    st.recent.insert(0, color);
                                    st.recent.truncate(8);
                                }
                                st.hex.clear();
                            }
                        });
                        ui.separator();
                        let right_width = 190.0;
                        let avail = ui.available_size();
                        let size = vec2((avail.x - right_width - 16.0).max(240.0), (avail.y - 8.0).max(220.0));
                        let (canvas_rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
                        let (iw, ih) = st.layer().dimensions();
                        let fit = (canvas_rect.width() / iw as f32).min(canvas_rect.height() / ih as f32).max(0.01);
                        let scale = fit * st.zoom;
                        let center = canvas_rect.center() + st.pan;
                        let image_rect = Rect::from_center_size(center, vec2(iw as f32 * scale, ih as f32 * scale));
                        ui.painter().rect_filled(canvas_rect, 4.0, Color32::from_rgb(30, 31, 34));
                        ui.painter().image(st.texture.id(), image_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                        let to_image = |p: Pos2| Pos2::new(((p.x - image_rect.min.x) / scale).clamp(0.0, iw as f32), ((p.y - image_rect.min.y) / scale).clamp(0.0, ih as f32));
                        let pointer = resp.interact_pointer_pos().map(to_image);
                        // Pan with the middle mouse button; the wheel zooms.
                        if resp.middle_clicked() || resp.dragged_by(egui::PointerButton::Middle) {
                            st.pan += resp.drag_delta();
                        }
                        let wheel = ui.input(|i| i.raw_scroll_delta.y);
                        if wheel != 0.0 {
                            if ui.input(|i| i.modifiers.ctrl || i.modifiers.alt) {
                                let old = st.zoom;
                                let next = (old * (-wheel * 0.001).exp()).clamp(0.1, 12.0);
                                if let Some(p) = pointer {
                                    let old_center = canvas_rect.center() + st.pan;
                                    let wanted = p - (p - old_center) * (next / old);
                                    st.pan = wanted - canvas_rect.center();
                                }
                                st.zoom = next;
                            } else if ui.input(|i| i.modifiers.shift) {
                                st.zoom = (st.zoom + wheel * 0.01).clamp(0.1, 12.0);
                            } else {
                                st.pan.y -= wheel * 0.4;
                            }
                        }
                        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Plus)) {
                            st.zoom = (st.zoom * 1.25).min(12.0);
                        }
                        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Minus)) {
                            st.zoom = (st.zoom / 1.25).max(0.1);
                        }
                        if ui.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::Num0)) {
                            st.zoom = 1.0;
                            st.pan = Vec2::ZERO;
                        }
                        match st.tool {
                            RemixTool::Brush | RemixTool::Eraser | RemixTool::Highlighter => {
                                let erase = st.tool == RemixTool::Eraser;
                                let alpha = if st.tool == RemixTool::Highlighter { (st.opacity * 115.0) as u8 } else { (st.opacity * 255.0) as u8 };
                                if resp.is_pointer_button_down_on() {
                                    if let Some(p) = pointer {
                                        if ui.input(|i| i.modifiers.shift) {
                                            if let Some(anchor) = st.line_anchor {
                                                if st.drag.is_none() {
                                                    st.push_undo();
                                                }
                                                st.line(anchor, p, erase, alpha);
                                            } else {
                                                st.line_anchor = Some(p);
                                            }
                                            st.drag = Some(p);
                                        } else {
                                            if st.drag.is_none() {
                                                st.push_undo();
                                            }
                                            let from = st.drag.unwrap_or(p);
                                            st.stroke(from, p, erase, alpha);
                                            st.drag = Some(p);
                                        }
                                        st.update(ctx);
                                    }
                                } else {
                                    if let Some(p) = st.drag.take() {
                                        st.line_anchor = Some(p);
                                    }
                                }
                            }
                            RemixTool::Crop => {
                                if resp.is_pointer_button_down_on() {
                                    if let Some(p) = pointer {
                                        if st.crop_a.is_none() || resp.drag_started() {
                                            st.crop_a = Some(p);
                                        }
                                        st.crop_b = Some(p);
                                    }
                                }
                            }
                            RemixTool::Rect => {
                                if resp.is_pointer_button_down_on() {
                                    if let Some(p) = pointer {
                                        if st.rect_start.is_none() {
                                            st.rect_start = Some(p);
                                        }
                                    }
                                } else if let Some(start) = st.rect_start.take() {
                                    if let Some(end) = pointer {
                                        st.push_undo();
                                        let color = st.color.to_array();
                                        fill_rect(st.layer_mut(), start, end, color);
                                        st.update(ctx);
                                    }
                                }
                            }
                            RemixTool::Fill => {
                                if resp.clicked() {
                                    if let Some(p) = pointer {
                                        st.fill(p);
                                        st.update(ctx);
                                    }
                                }
                            }
                            RemixTool::Dropper => {
                                if resp.clicked() {
                                    if let Some(p) = pointer {
                                        let x = p.x as u32;
                                        let y = p.y as u32;
                                        if x < iw && y < ih {
                                            let px = *st.layer().get_pixel(x, y);
                                            st.color = Color32::from_rgba_unmultiplied(px[0], px[1], px[2], px[3]);
                                            if !st.recent.contains(&st.color) {
                                                st.recent.insert(0, st.color);
                                                st.recent.truncate(8);
                                            }
                                        }
                                    }
                                }
                            }
                            RemixTool::Text => {
                                if resp.drag_stopped() {
                                    st.text_drag = None;
                                }
                                if let Some(p) = pointer {
                                    if let Some((idx, off)) = st.text_drag {
                                        if resp.is_pointer_button_down_on() {
                                            if let Some(object) = st.objects.get_mut(idx) {
                                                object.at = p - off;
                                            }
                                            st.update(ctx);
                                        }
                                    } else if resp.drag_started() {
                                        if let Some(idx) = st.objects.iter().position(|o| text_hit(o, p)) {
                                            st.active = Some(st.objects[idx].id);
                                            st.push_undo();
                                            st.text_drag = Some((idx, p - st.objects[idx].at));
                                        }
                                    } else if resp.clicked() {
                                        if let Some(idx) = st.objects.iter().position(|o| text_hit(o, p)) {
                                            st.active = Some(st.objects[idx].id);
                                        } else {
                                            st.add_text(p);
                                            st.update(ctx);
                                        }
                                    }
                                }
                            }
                            RemixTool::Emoji | RemixTool::Sticker => {
                                if resp.clicked() {
                                    if let Some(p) = pointer {
                                        st.stamp_at(p.x, p.y);
                                        st.update(ctx);
                                    }
                                }
                            }
                        }
                        // Crop and shape overlays.
                        if st.tool == RemixTool::Crop {
                            if let Some((x, y, w, h)) = st.crop_rect() {
                                let r = Rect::from_min_size(image_rect.min + vec2(x as f32, y as f32) * scale, vec2(w as f32, h as f32) * scale);
                                let dark = Color32::from_black_alpha(120);
                                ui.painter().rect_filled(Rect::from_min_max(image_rect.min, Pos2::new(image_rect.max.x, r.min.y)), 0.0, dark);
                                ui.painter().rect_filled(Rect::from_min_max(Pos2::new(image_rect.min.x, r.max.y), image_rect.max), 0.0, dark);
                                ui.painter().rect_filled(Rect::from_min_max(Pos2::new(image_rect.min.x, r.min.y), Pos2::new(r.min.x, r.max.y)), 0.0, dark);
                                ui.painter().rect_filled(Rect::from_min_max(Pos2::new(r.max.x, r.min.y), Pos2::new(image_rect.max.x, r.max.y)), 0.0, dark);
                                ui.painter().rect_stroke(r, 0.0, egui::Stroke::new(2.0_f32, Color32::WHITE));
                            }
                        }
                        if st.tool == RemixTool::Rect {
                            if let (Some(a), Some(b)) = (st.rect_start, pointer) {
                                let a = image_rect.min + a.to_vec2() * scale;
                                let b = image_rect.min + b.to_vec2() * scale;
                                let r = Rect::from_min_max(a, b);
                                ui.painter().rect_stroke(r, 0.0, egui::Stroke::new(1.5_f32, st.color));
                            }
                        }
                        // Reticle for brush/eraser/highlighter.
                        if matches!(st.tool, RemixTool::Brush | RemixTool::Eraser | RemixTool::Highlighter) {
                            if let Some(p) = pointer {
                                let radius = st.brush * scale * 0.5;
                                ui.painter().circle_stroke(p, radius, egui::Stroke::new(1.0_f32, Color32::WHITE));
                                ui.painter().circle_stroke(p, radius, egui::Stroke::new(2.0_f32, st.color));
                            }
                        }
                        // Selected text object's outline.
                        if let Some(id) = st.active {
                            if let Some(object) = st.objects.iter().find(|o| o.id == id) {
                                let top_left = image_rect.min + object.at.to_vec2() * scale;
                                let width = text_width(object) * scale;
                                let height = object.size * 1.25 * scale;
                                let r = Rect::from_min_size(top_left - vec2(3.0, 3.0), vec2(width + 6.0, height + 6.0));
                                ui.painter().rect_stroke(r, 2.0, egui::Stroke::new(1.0_f32, Color32::from_rgb(150, 190, 255)));
                            }
                        }
                    ui.separator();
                    egui::ScrollArea::vertical().id_salt("remix_tools").show(ui, |ui| {
                        ui.set_width(right_width);
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("Layers").size(12.0).color(Color32::GRAY));
                            if ui.small_button("Add").on_hover_text("Add a transparent layer above").clicked() {
                                st.add_layer();
                                st.update(ctx);
                            }
                            if ui.small_button("Merge").on_hover_text("Merge this layer down").clicked() {
                                st.merge_down();
                                st.update(ctx);
                            }
                            if ui.small_button("Del").on_hover_text("Delete this layer").clicked() {
                                st.delete_layer();
                                st.update(ctx);
                            }
                        });
                        for i in (0..st.layers.len()).rev() {
                            ui.horizontal(|ui| {
                                let mut visible = st.layers[i].visible;
                                if ui.add(egui::Checkbox::without_text(&mut visible)).on_hover_text("Visible").changed() {
                                    st.push_undo();
                                    st.layers[i].visible = visible;
                                    st.update(ctx);
                                }
                                if ui.selectable_label(st.active_layer == i, format!("Layer {}", i + 1)).clicked() {
                                    st.active_layer = i;
                                }
                            });
                        }
                        ui.separator();
                        ui.label(egui::RichText::new("Tools").size(12.0).color(Color32::GRAY));
                        ui.separator();
                        ui.add_space(6.0);
                        if st.tool == RemixTool::Text {
                            ui.add(egui::TextEdit::multiline(&mut st.text).hint_text("Type, then click the image").desired_width(f32::INFINITY));
                            ui.add(egui::Slider::new(&mut st.text_size, 8.0..=200.0).text("Text size"));
                            ui.checkbox(&mut st.mono, "Code font");
                            if !st.objects.is_empty() {
                                ui.label(egui::RichText::new("Text objects").size(11.0).color(Color32::GRAY));
                                let ids: Vec<usize> = st.objects.iter().map(|o| o.id).collect();
                                for id in ids {
                                    let label = st.objects.iter().find(|o| o.id == id).map(|o| o.text.clone()).unwrap_or_default();
                                    ui.horizontal(|ui| {
                                        if ui.selectable_label(st.active == Some(id), label).clicked() {
                                            st.active = Some(id);
                                        }
                                        if ui.small_button("x").clicked() {
                                            st.active = Some(id);
                                            st.delete_active();
                                            st.update(ctx);
                                        }
                                    });
                                }
                            }
                        }
                        if st.tool == RemixTool::Crop {
                            if ui.button("Apply crop").clicked() {
                                st.apply_crop();
                                st.update(ctx);
                            }
                            if ui.button("Cancel crop").clicked() {
                                st.crop_a = None;
                                st.crop_b = None;
                            }
                            if ui.button("Reset image").on_hover_text("Restore the original and remove all edits").clicked() {
                                st.reset_crop();
                                st.update(ctx);
                            }
                        }
                        if st.tool == RemixTool::Emoji {
                            ui.label(egui::RichText::new("Discord emoji").size(12.0).color(Color32::GRAY));
                            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    for (_, emojis) in crate::emoji_data::CATEGORIES.iter() {
                                        for (emoji, _) in emojis.iter().take(40) {
                                            let url = crate::emoji::twemoji_url(emoji);
                                            if ui.add(egui::ImageButton::new(egui::Image::new(url).fit_to_exact_size(vec2(24.0, 24.0)))).clicked() {
                                                fetch_stamp(&mut st, crate::emoji::twemoji_url(emoji), false);
                                            }
                                        }
                                    }
                                });
                            });
                        }
                        if st.tool == RemixTool::Sticker {
                            ui.label(egui::RichText::new("Server stickers").size(12.0).color(Color32::GRAY));
                            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                for (id, format, name) in &stickers {
                                    if *format == 3 {
                                        continue;
                                    }
                                    let Some(uri) = discord::model::Sticker::image_url(*id, *format, 160) else { continue };
                                    let label = if name.is_empty() { "sticker".to_string() } else { name.clone() };
                                    if ui.add(egui::ImageButton::new(egui::Image::new(uri.clone()).fit_to_exact_size(vec2(48.0, 48.0)))).on_hover_text(label).clicked() {
                                        fetch_stamp(&mut st, uri, true);
                                    }
                                }
                            });
                        }
                        if st.pending.is_some() {
                            ui.label(egui::RichText::new("Loading…").color(Color32::GRAY));
                        }
                        if !st.status.is_empty() {
                            ui.add_space(6.0);
                            ui.label(egui::RichText::new(&st.status).size(11.0).color(Color32::GRAY));
                        }
                    });
                    });
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.add(egui::Slider::new(&mut st.brush, 1.0..=80.0).text("Size"));
                    ui.add(egui::Slider::new(&mut st.opacity, 0.05..=1.0).text("Opacity"));
                    ui.label(egui::RichText::new(format!("{}×{}", st.layer().width(), st.layer().height())).color(Color32::GRAY));
                });
            });
        match action {
            Action::Close => {
                self.remix = None;
                return;
            }
            Action::Attach => match encode(&st) {
                Ok((name, bytes)) => {
                    copy_image(&st.composed());
                    self.add_upload_bytes(st.channel, name, bytes);
                    self.toast("Remix attached and copied to the clipboard.", false);
                    self.remix = None;
                    return;
                }
                Err(e) => self.toast(format!("Couldn't export: {e}"), true),
            },
            Action::Save => match encode(&st) {
                Ok((name, bytes)) => {
                    let dir = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from).map(|p| p.join("Pictures").join("RustCord Remix"));
                    let Some(dir) = dir else { self.toast("Couldn't find your Pictures folder.", true); self.remix = Some(st); return };
                    let _ = std::fs::create_dir_all(&dir);
                    match std::fs::write(dir.join(&name), &bytes) {
                        Ok(()) => {
                            copy_image(&st.composed());
                            st.update_status(&format!("Saved {name} to Pictures and copied it."));
                        }
                        Err(e) => st.update_status(&format!("Couldn't save: {e}")),
                    }
                }
                Err(e) => self.toast(format!("Couldn't export: {e}"), true),
            },
            Action::Copy => {
                copy_image(&st.composed());
                self.toast("Remix copied to the clipboard.", false);
            }
            Action::None => {}
        }
        self.remix = Some(st);
    }

    fn remix_stickers(&self, channel: discord::model::Id) -> Vec<(discord::model::Id, u8, String)> {
        let here = self.store.channels.get(&channel).and_then(|c| c.guild_id);
        let mut out = Vec::new();
        if let Some(guild) = here.and_then(|g| self.store.guilds.get(&g)) {
            for sticker in &guild.guild.stickers {
                out.push((sticker.id, sticker.format_type, sticker.name.clone()));
            }
        }
        out
    }
}

fn fetch_stamp(st: &mut RemixState, url: String, sticker: bool) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = reqwest::blocking::get(url)
            .map_err(|e| e.to_string())
            .and_then(|r| r.error_for_status().map_err(|e| e.to_string()))
            .and_then(|r| r.bytes().map_err(|e| e.to_string()))
            .and_then(|bytes| image::load_from_memory(&bytes).map_err(|e| e.to_string()))
            .map(|image| (image.to_rgba8(), sticker));
        let _ = tx.send(result);
    });
    st.pending = Some(rx);
    st.update_status("Loading…");
}

fn copy_image(image: &RgbaImage) {
    if let Ok(mut clipboard) = arboard::Clipboard::new() {
        let _ = clipboard.set_image(arboard::ImageData {
            width: image.width() as usize,
            height: image.height() as usize,
            bytes: std::borrow::Cow::Owned(image.as_raw().clone()),
        });
    }
}

fn fill_rect(image: &mut RgbaImage, a: Pos2, b: Pos2, color: [u8; 4]) {
    let (w, h) = image.dimensions();
    let x0 = a.x.min(b.x).clamp(0.0, w as f32) as u32;
    let y0 = a.y.min(b.y).clamp(0.0, h as f32) as u32;
    let x1 = a.x.max(b.x).clamp(0.0, w as f32) as u32;
    let y1 = a.y.max(b.y).clamp(0.0, h as f32) as u32;
    for y in y0..=y1 {
        for x in x0..=x1 {
            *image.get_pixel_mut(x, y) = Rgba(color);
        }
    }
}

fn text_width(object: &TextObject) -> f32 {
    use ab_glyph::{Font, PxScale, ScaleFont};
    let scale = PxScale::from(object.size.max(4.0));
    let font = font(object.mono);
    let scaled = font.as_scaled(scale);
    object.text.chars().map(|ch| scaled.h_advance(font.glyph_id(ch))).sum::<f32>()
}

fn text_hit(object: &TextObject, p: Pos2) -> bool {
    p.x >= object.at.x - 8.0
        && p.x <= object.at.x + text_width(object) + 8.0
        && p.y >= object.at.y - 8.0
        && p.y <= object.at.y + object.size * 1.3 + 8.0
}

fn parse_hex(text: &str) -> Option<Color32> {
    let s = text.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> RemixState {
        let ctx = egui::Context::default();
        RemixState::new(&ctx, discord::model::Id(1), "test.png".into(), image::RgbaImage::new(8, 8))
    }

    #[test]
    fn layers_stack_compose_and_merge() {
        let mut st = state();
        st.color = Color32::from_rgb(255, 0, 0);
        st.dot(1.0, 1.0, 2.0, false, 255);
        st.add_layer();
        assert_eq!(st.layers.len(), 2);
        assert_eq!(st.active_layer, 1);
        st.color = Color32::from_rgb(0, 0, 255);
        st.dot(5.0, 5.0, 2.0, false, 255);
        assert_eq!(st.layer().get_pixel(5, 5)[2], 255);
        st.layers[1].visible = false;
        assert_eq!(st.composed().get_pixel(5, 5)[3], 0);
        st.layers[1].visible = true;
        assert_eq!(st.composed().get_pixel(5, 5)[3], 255);
        st.merge_down();
        assert_eq!(st.layers.len(), 1);
        assert_eq!(st.active_layer, 0);
        assert_eq!(st.layer().get_pixel(5, 5)[2], 255);
        st.undo();
        assert_eq!(st.layers.len(), 2);
    }

    #[test]
    fn text_hit_uses_text_bounds() {
        let mut st = state();
        st.text = "hello".into();
        st.add_text(Pos2::new(2.0, 2.0));
        let object = &st.objects[0];
        assert!(text_hit(object, Pos2::new(5.0, 5.0)));
        assert!(!text_hit(object, Pos2::new(200.0, 5.0)));
    }

    #[test]
    fn delete_layer_keeps_one_and_undoes() {
        let mut st = state();
        st.add_layer();
        st.delete_layer();
        assert_eq!(st.layers.len(), 1);
        st.delete_layer();
        assert_eq!(st.layers.len(), 1);
        st.undo();
        assert_eq!(st.layers.len(), 2);
    }

    #[test]
    fn brush_and_undo_redo_restore_pixels() {
        let mut st = state();
        st.push_undo();
        st.dot(2.0, 2.0, 1.0, false, 255);
        assert!(st.layer().get_pixel(2, 2)[3] > 0);
        st.undo();
        assert_eq!(st.layer().get_pixel(2, 2)[3], 0);
        st.redo();
        assert!(st.layer().get_pixel(2, 2)[3] > 0);
    }

    #[test]
    fn eraser_clears_pixels() {
        let mut st = state();
        st.push_undo();
        st.dot(3.0, 3.0, 2.0, false, 255);
        st.push_undo();
        st.dot(3.0, 3.0, 2.0, true, 255);
        assert_eq!(st.layer().get_pixel(3, 3)[3], 0);
        st.undo();
        assert!(st.layer().get_pixel(3, 3)[3] > 0);
        st.redo();
        assert_eq!(st.layer().get_pixel(3, 3)[3], 0);
    }

    #[test]
    fn highlighter_is_translucent() {
        let mut st = state();
        st.dot(4.0, 4.0, 2.0, false, 90);
        assert!(st.layer().get_pixel(4, 4)[3] < 255);
    }

    #[test]
    fn shift_line_is_straight() {
        let mut st = state();
        st.line(Pos2::new(0.0, 0.0), Pos2::new(3.0, 3.0), false, 255);
        for i in 0..4 {
            assert!(st.layer().get_pixel(i, i)[3] > 0);
        }
    }

    #[test]
    fn crop_clamps_and_applies() {
        let mut st = state();
        st.crop_a = Some(Pos2::new(-10.0, -10.0));
        st.crop_b = Some(Pos2::new(4.0, 4.0));
        assert_eq!(st.crop_rect(), Some((0, 0, 4, 4)));
        st.apply_crop();
        assert_eq!(st.layer().dimensions(), (4, 4));
        assert_eq!((st.crop_a, st.crop_b), (None, None));
    }

    #[test]
    fn reset_crop_restores_image_and_objects() {
        let mut st = state();
        st.text = "hi".into();
        st.add_text(Pos2::new(1.0, 1.0));
        st.reset_crop();
        assert_eq!(st.layer().dimensions(), (8, 8));
        assert!(st.objects.is_empty());
        assert!(st.active.is_none());
    }

    #[test]
    fn flood_fill_changes_the_area() {
        let mut st = state();
        st.fill(Pos2::new(1.0, 1.0));
        assert!(st.layer().pixels().all(|p| p[3] == 255));
    }

    #[test]
    fn text_objects_move_delete_and_undo() {
        let mut st = state();
        st.text = "A".into();
        st.add_text(Pos2::new(1.0, 1.0));
        assert_eq!(st.objects.len(), 1);
        let id = st.active.unwrap();
        st.objects[0].at = Pos2::new(5.0, 5.0);
        st.delete_active();
        assert!(st.objects.is_empty());
        st.undo();
        assert_eq!(st.objects.len(), 1);
        assert_eq!(st.objects[0].id, id);
        st.redo();
        assert!(st.objects.is_empty());
    }

    #[test]
    fn export_scale_and_signatures() {
        let mut st = state();
        st.scale = 3;
        let (name, png) = encode(&st).expect("png");
        assert!(name.ends_with(".png"));
        assert_eq!(&png[..4], b"\x89PNG");
        st.format = 1;
        let (_, jpg) = encode(&st).expect("jpeg");
        assert_eq!(&jpg[..2], &[0xff, 0xd8]);
        st.format = 2;
        let (_, webp) = encode(&st).expect("webp");
        assert_eq!(&webp[..4], b"RIFF");
        st.format = 3;
        let (_, gif) = encode(&st).expect("gif");
        assert_eq!(&gif[..4], b"GIF8");
        st.format = 0;
        let (name, _) = encode(&st).expect("png");
        assert!(name.ends_with("-remix.png"));
    }

    #[test]
    fn custom_hex_parses() {
        assert_eq!(parse_hex("#ff0000"), Some(Color32::from_rgb(255, 0, 0)));
        assert_eq!(parse_hex("ff0000"), Some(Color32::from_rgb(255, 0, 0)));
        assert_eq!(parse_hex("bad"), None);
    }
}
