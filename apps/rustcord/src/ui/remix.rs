//! Remix: the in-app quick image editor (Gartic-Phone layout).
//!
//! Colours on the left, tools on the right, size on the bottom. Brush, eraser,
//! highlighter, text stamps, freeform crop, emoji and stickers. Undo/redo,
//! size-targeted export and clipboard/upload output. No layers, filters,
//! animation or AI.

use crate::app::RustCord;
use eframe::egui::{self, vec2, Color32, Pos2, Rect, Sense, TextureHandle};
use image::{Rgba, RgbaImage};
use std::sync::mpsc::{self, Receiver};

const MAX_SIDE: u32 = 2560;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RemixTool {
    Brush,
    Eraser,
    Highlighter,
    Text,
    Crop,
    Emoji,
    Sticker,
}

pub struct RemixState {
    pub channel: discord::model::Id,
    pub name: String,
    pub original: RgbaImage,
    pub image: RgbaImage,
    pub texture: TextureHandle,
    pub undo: Vec<RgbaImage>,
    pub redo: Vec<RgbaImage>,
    pub tool: RemixTool,
    pub color: Color32,
    pub brush: f32,
    pub text: String,
    pub text_size: f32,
    pub mono: bool,
    pub crop_a: Option<Pos2>,
    pub crop_b: Option<Pos2>,
    drag: Option<Pos2>,
    pending: Option<Receiver<Result<(RgbaImage, bool), String>>>,
    stamp: Option<RgbaImage>,
    stamp_sticker: bool,
    pub quality: u8,
    pub scale: usize,
    pub format: usize,
    pub save_pictures: bool,
    pub status: String,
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
            image,
            texture,
            undo: Vec::new(),
            redo: Vec::new(),
            tool: RemixTool::Brush,
            color: Color32::from_rgb(230, 57, 70),
            brush: 8.0,
            text: String::new(),
            text_size: 48.0,
            mono: false,
            crop_a: None,
            crop_b: None,
            drag: None,
            pending: None,
            stamp: None,
            stamp_sticker: false,
            quality: 90,
            scale: 0,
            format: 0,
            save_pictures: false,
            status: String::new(),
        }
    }

    fn push_undo(&mut self) {
        self.undo.push(self.image.clone());
        if self.undo.len() > 10 {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    fn update(&mut self, ctx: &egui::Context) {
        self.texture.set(color_image(&self.image), egui::TextureOptions::LINEAR);
        ctx.request_repaint();
    }

    fn undo(&mut self) {
        if let Some(prev) = self.undo.pop() {
            self.redo.push(std::mem::replace(&mut self.image, prev));
            if self.redo.len() > 10 {
                self.redo.remove(0);
            }
        }
    }

    fn redo(&mut self) {
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.image, next));
            if self.undo.len() > 10 {
                self.undo.remove(0);
            }
        }
    }

    fn dot(&mut self, x: f32, y: f32, radius: f32, erase: bool, alpha: u8) {
        let cx = x.round() as i32;
        let cy = y.round() as i32;
        let r = radius.max(0.5);
        let ri = r.ceil() as i32;
        let color = self.color.to_array();
        let (w, h) = self.image.dimensions();
        for yy in (cy - ri).max(0)..=(cy + ri).min(h as i32 - 1) {
            for xx in (cx - ri).max(0)..=(cx + ri).min(w as i32 - 1) {
                let dx = (xx - cx) as f32;
                let dy = (yy - cy) as f32;
                if dx * dx + dy * dy > r * r {
                    continue;
                }
                if erase {
                    self.image.put_pixel(xx as u32, yy as u32, Rgba([0, 0, 0, 0]));
                } else {
                    let p = self.image.get_pixel_mut(xx as u32, yy as u32);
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
            if dx < 0 || dy < 0 || dx >= self.image.width() as i32 || dy >= self.image.height() as i32 {
                continue;
            }
            let a = p[3] as u16;
            if a == 0 {
                continue;
            }
            let dst = self.image.get_pixel_mut(dx as u32, dy as u32);
            let src = [p[0], p[1], p[2], p[3]];
            blend(dst, src, 255);
        }
        self.update_status(if self.stamp_sticker { "Sticker placed." } else { "Emoji placed." });
    }

    fn update_status(&mut self, text: &str) {
        self.status = text.to_string();
    }

    fn crop_rect(&self) -> Option<(u32, u32, u32, u32)> {
        let a = self.crop_a?;
        let b = self.crop_b?;
        let (w, h) = self.image.dimensions();
        let x0 = a.x.min(b.x).clamp(0.0, w as f32) as u32;
        let y0 = a.y.min(b.y).clamp(0.0, h as f32) as u32;
        let x1 = a.x.max(b.x).clamp(0.0, w as f32) as u32;
        let y1 = a.y.max(b.y).clamp(0.0, h as f32) as u32;
        (x1 > x0 + 4 && y1 > y0 + 4).then_some((x0, y0, x1 - x0, y1 - y0))
    }

    fn apply_crop(&mut self) {
        let Some((x, y, w, h)) = self.crop_rect() else { return };
        self.push_undo();
        self.image = image::imageops::crop_imm(&self.image, x, y, w, h).to_image();
        self.crop_a = None;
        self.crop_b = None;
        self.update_status("Cropped.");
    }

    fn reset_crop(&mut self) {
        self.push_undo();
        self.image = self.original.clone();
        self.crop_a = None;
        self.crop_b = None;
        self.update_status("Reset to the original.");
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
        st.image.clone()
    } else {
        image::imageops::resize(
            &st.image,
            ((st.image.width() as f32 * factor) as u32).max(1),
            ((st.image.height() as f32 * factor) as u32).max(1),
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
        let mut action = Action::None;
        egui::Window::new("Remix")
            .id(egui::Id::new("remix_editor"))
            .collapsible(false)
            .resizable(true)
            .default_size(vec2(1040.0, 760.0))
            .min_width(760.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Remix").size(18.0).strong());
                    ui.add_space(8.0);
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
                    ui.add(egui::Slider::new(&mut st.quality, 75..=100).text("Quality"));
                    ui.checkbox(&mut st.save_pictures, "Save to Pictures");
                    if ui.button("Undo").clicked() {
                        st.undo();
                    }
                    if ui.button("Redo").clicked() {
                        st.redo();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Close").clicked() {
                            action = Action::Close;
                        }
                        if ui.button("Attach").clicked() {
                            action = Action::Attach;
                        }
                        if ui.button("Copy").clicked() {
                            action = Action::Copy;
                        }
                    });
                });
                ui.separator();
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(54.0);
                        for row in PALETTE.chunks(2) {
                            ui.horizontal(|ui| {
                                for &color in row {
                                    let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
                                    ui.painter().rect(rect, 4.0, color, egui::Stroke::new(1.0_f32, if st.color == color { Color32::WHITE } else { Color32::from_gray(80) }));
                                    if resp.clicked() {
                                        st.color = color;
                                    }
                                }
                            });
                        }
                        ui.add_space(8.0);
                        ui.label(egui::RichText::new("Colour").size(11.0).color(Color32::GRAY));
                    });
                    ui.separator();
                    let right_width = 190.0;
                    let size = vec2((ui.available_width() - right_width - 16.0).max(240.0), ui.available_height() - 8.0);
                    let (canvas_rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
                    let (iw, ih) = st.image.dimensions();
                    let scale = (canvas_rect.width() / iw as f32).min(canvas_rect.height() / ih as f32).max(0.01);
                    let image_rect = Rect::from_center_size(canvas_rect.center(), vec2(iw as f32 * scale, ih as f32 * scale));
                    ui.painter().rect_filled(canvas_rect, 4.0, Color32::from_rgb(30, 31, 34));
                    ui.painter().image(st.texture.id(), image_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    let to_image = |p: Pos2| Pos2::new(((p.x - image_rect.min.x) / scale).clamp(0.0, iw as f32), ((p.y - image_rect.min.y) / scale).clamp(0.0, ih as f32));
                    let pointer = resp.interact_pointer_pos().map(to_image);
                    match st.tool {
                        RemixTool::Brush | RemixTool::Eraser | RemixTool::Highlighter => {
                            if resp.is_pointer_button_down_on() {
                                if let Some(p) = pointer {
                                    if st.drag.is_none() {
                                        st.push_undo();
                                    }
                                    let erase = st.tool == RemixTool::Eraser;
                                    let alpha = if st.tool == RemixTool::Highlighter { 90 } else { 255 };
                                    let from = st.drag.unwrap_or(p);
                                    st.stroke(from, p, erase, alpha);
                                    st.drag = Some(p);
                                    st.update(ctx);
                                }
                            } else {
                                st.drag = None;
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
                        RemixTool::Text => {
                            if resp.clicked() {
                                if let Some(p) = pointer {
                                    if !st.text.trim().is_empty() {
                                        st.push_undo();
                                        draw_text(&mut st.image, &st.text, font(st.mono), st.text_size, st.color, p.x, p.y);
                                        st.update(ctx);
                                        st.update_status("Text added.");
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
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_width(right_width);
                        ui.label(egui::RichText::new("Tools").size(12.0).color(Color32::GRAY));
                        for (tool, label) in [
                            (RemixTool::Brush, "Brush"),
                            (RemixTool::Eraser, "Eraser"),
                            (RemixTool::Highlighter, "Highlighter"),
                            (RemixTool::Text, "Text"),
                            (RemixTool::Crop, "Crop"),
                            (RemixTool::Emoji, "Emoji"),
                            (RemixTool::Sticker, "Sticker"),
                        ] {
                            if ui.selectable_label(st.tool == tool, label).clicked() {
                                st.tool = tool;
                            }
                        }
                        ui.add_space(6.0);
                        if st.tool == RemixTool::Text {
                            ui.add(egui::TextEdit::multiline(&mut st.text).hint_text("Type, then click the image").desired_width(f32::INFINITY));
                            ui.add(egui::Slider::new(&mut st.text_size, 8.0..=200.0).text("Text size"));
                            ui.checkbox(&mut st.mono, "Code font");
                        }
                        if st.tool == RemixTool::Crop {
                            if ui.button("Apply crop").clicked() {
                                st.apply_crop();
                                st.update(ctx);
                            }
                            if ui.button("Reset crop").clicked() {
                                st.reset_crop();
                                st.update(ctx);
                            }
                        }
                        if st.tool == RemixTool::Emoji {
                            ui.label(egui::RichText::new("Discord emoji").size(12.0).color(Color32::GRAY));
                            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                                ui.horizontal_wrapped(|ui| {
                                    for (emoji, _) in crate::emoji_data::CATEGORIES.iter().take(120) {
                                        let url = crate::emoji::twemoji_url(emoji);
                                        if ui.add(egui::ImageButton::new(egui::Image::new(url).fit_to_exact_size(vec2(24.0, 24.0)))).clicked() {
                                            fetch_stamp(&mut st, crate::emoji::twemoji_url(emoji), false);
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
                                    let uri = format!("https://cdn.discordapp.com/stickers/{id}.{}?size=160", if *format == 4 { "gif" } else { "png" });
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
                ui.separator();
                ui.horizontal(|ui| {
                    ui.add(egui::Slider::new(&mut st.brush, 1.0..=80.0).text("Size"));
                    ui.label(egui::RichText::new(format!("{}×{}", st.image.width(), st.image.height())).color(Color32::GRAY));
                });
                if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Z)) {
                    if ctx.input(|i| i.modifiers.shift) {
                        st.redo();
                    } else {
                        st.undo();
                    }
                }
                if ctx.input(|i| i.modifiers.command && i.key_pressed(egui::Key::Y)) {
                    st.redo();
                }
            });
        match action {
            Action::Close => {
                self.remix = None;
                return;
            }
            Action::Attach => match encode(&st) {
                Ok((name, bytes)) => {
                    copy_image(&st.image);
                    self.add_upload_bytes(st.channel, name, bytes);
                    self.toast("Remix attached and copied to the clipboard.", false);
                    self.remix = None;
                    return;
                }
                Err(e) => self.toast(format!("Couldn't export: {e}"), true),
            },
            Action::Copy => {
                copy_image(&st.image);
                self.toast("Remix copied to the clipboard.", false);
            }
            Action::None => {}
        }
        if st.save_pictures {
            if let Ok((name, bytes)) = encode(&st) {
                let dir = std::env::var_os("USERPROFILE").map(std::path::PathBuf::from).map(|p| p.join("Pictures").join("RustCord Remix"));
                if let Some(dir) = dir {
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::fs::write(dir.join(name), bytes);
                }
            }
            st.save_pictures = false;
            st.update_status("Saved to Pictures.");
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
