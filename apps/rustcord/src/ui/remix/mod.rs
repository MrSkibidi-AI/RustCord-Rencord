//! Remix: the in-app image editor. Pixel layers hold brush work. Text, shapes and
//! stickers are object layers that re-render at their bounds, so they can be moved,
//! stretched and recoloured until the file is exported. Export is always CPU-composed.

mod raster;

use crate::app::RustCord;
use eframe::egui::{self, vec2, Color32, Pos2, Rect, Sense, Stroke, TextureHandle, Vec2};
use image::{Rgba, RgbaImage};
use raster::{blend, blit, ShapeKind};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_SIDE: u32 = 2560;
const MAX_UNDO: usize = 10;
const MIN_OBJECT: f32 = 4.0;
const HANDLE_PX: f32 = 8.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RemixTool {
    Move,
    Brush,
    Eraser,
    Highlighter,
    Text,
    Crop,
    Shape,
    Fill,
    Dropper,
    Emoji,
    Sticker,
}

const TOOLS: [(RemixTool, &str); 11] = [
    (RemixTool::Move, "Move (V): select, drag and stretch layers"),
    (RemixTool::Brush, "Brush (B): paint with the selected colour"),
    (RemixTool::Eraser, "Eraser (E): make pixels transparent"),
    (RemixTool::Highlighter, "Highlighter (H): translucent brush"),
    (RemixTool::Text, "Text (T): add and edit text layers"),
    (RemixTool::Crop, "Crop (C): drag an area, then Enter or Apply"),
    (RemixTool::Shape, "Shape (U): drag to draw. Right-click or hold for more shapes"),
    (RemixTool::Fill, "Fill (G): flood fill similar pixels"),
    (RemixTool::Dropper, "Eyedropper (I): pick a colour from the image"),
    (RemixTool::Emoji, "Emoji: Discord emoji"),
    (RemixTool::Sticker, "Sticker: server stickers"),
];

const SCALES: [(&str, f32); 6] = [("Original", 1.0), ("-25%", 0.75), ("-33%", 0.67), ("-50%", 0.5), ("+50%", 1.5), ("+100%", 2.0)];
const FORMATS: [(&str, &str); 4] = [("PNG", "png"), ("JPEG", "jpg"), ("WebP (lossless)", "webp"), ("GIF", "gif")];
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
    Color32::from_rgb(88, 101, 242),
];

#[derive(Clone)]
enum Kind {
    Pixels,
    Text { text: String, size: f32, mono: bool, color: Color32 },
    Shape { kind: ShapeKind, rounding: f32, color: Color32 },
    Image { source: Arc<RgbaImage>, emoji: bool },
}

#[derive(Clone, Copy)]
enum LayerIcon {
    Brush,
    Text,
    Shape(ShapeKind),
    Emoji,
    Sticker,
}

#[derive(Clone)]
struct Layer {
    id: usize,
    kind: Kind,
    rect: Rect,
    /// Shared: an undo snapshot is a refcount bump, not a copy of the picture.
    /// The first write after a snapshot copies (copy-on-write) only this layer.
    raster: Arc<RgbaImage>,
    visible: bool,
    dirty: Option<Rect>,
    /// Bumped on every change, so the layer list rebuilds a thumbnail only
    /// when the picture actually changed (it used to resample every frame).
    rev: u64,
    tex: Option<TextureHandle>,
    thumb: Option<(TextureHandle, u64)>,
}

impl Layer {
    fn new(id: usize, kind: Kind, rect: Rect, raster: Arc<RgbaImage>) -> Self {
        let (w, h) = raster.dimensions();
        Self { id, kind, rect, raster, visible: true, dirty: Some(canvas_rect(w, h)), rev: 0, tex: None, thumb: None }
    }

    fn is_pixels(&self) -> bool {
        matches!(self.kind, Kind::Pixels)
    }

    fn label(&self) -> String {
        match &self.kind {
            Kind::Pixels => format!("Layer {}", self.id + 1),
            Kind::Text { text, .. } => {
                let first: String = text.lines().next().unwrap_or("").chars().take(14).collect();
                if first.is_empty() { "Text".into() } else { format!("Text: {first}") }
            }
            Kind::Shape { kind, .. } => kind.label().into(),
            Kind::Image { emoji, .. } => (if *emoji { "Emoji" } else { "Sticker" }).into(),
        }
    }

    fn icon(&self) -> LayerIcon {
        match &self.kind {
            Kind::Pixels => LayerIcon::Brush,
            Kind::Text { .. } => LayerIcon::Text,
            Kind::Shape { kind, .. } => LayerIcon::Shape(*kind),
            Kind::Image { emoji, .. } => if *emoji { LayerIcon::Emoji } else { LayerIcon::Sticker },
        }
    }
}

#[derive(Clone)]
struct Snapshot {
    layers: Vec<Layer>,
    active: usize,
    selected: Option<usize>,
    canvas: (u32, u32),
}

/// One undo step: a full state for edits that change pixels, or only the layer
/// order for a reorder (full copies of every raster on a drop froze the editor).
enum Step {
    Full(Snapshot),
    Order(Vec<usize>),
}

/// A move or stretch of the selected object. `edges` is [left, top, right, bottom].
#[derive(Clone, Copy)]
struct Grab {
    id: usize,
    edges: [bool; 4],
    start: Rect,
    pointer: Pos2,
    pushed: bool,
}

const HANDLES: [[bool; 4]; 8] = [
    [true, true, false, false],
    [false, true, false, false],
    [false, true, true, false],
    [true, false, false, false],
    [false, false, true, false],
    [true, false, false, true],
    [false, false, false, true],
    [false, false, true, true],
];

/// Window placement: only the top bar drags, and we set the position ourselves.
pub struct WinState {
    last: Rect,
    bar: Rect,
    bar_h: f32,
    move_to: Option<Pos2>,
    drag_from: Option<Vec2>,
    fixed: Option<Rect>,
    restore: Option<Rect>,
    maximized: bool,
    minimized: bool,
}

impl WinState {
    fn new() -> Self {
        Self {
            last: Rect::NOTHING,
            bar: Rect::NOTHING,
            bar_h: 0.0,
            move_to: None,
            drag_from: None,
            fixed: None,
            restore: None,
            maximized: false,
            minimized: false,
        }
    }

    fn toggle_maximize(&mut self) {
        self.drag_from = None;
        if self.maximized {
            self.maximized = false;
            self.fixed = self.restore.take();
        } else {
            self.restore = Some(self.last);
            self.maximized = true;
            self.minimized = false;
        }
    }

    fn toggle_minimize(&mut self) {
        self.drag_from = None;
        if self.minimized {
            self.minimized = false;
            self.fixed = self.restore.take();
        } else {
            if !self.maximized {
                self.restore = Some(self.last);
            }
            self.minimized = true;
            self.maximized = false;
        }
    }

    /// The window follows the pointer at a fixed offset, so a queued move is never fed back in.
    fn start_drag(&mut self, pointer: Pos2) {
        self.drag_from = Some(pointer - self.last.min);
    }

    fn drag_to(&mut self, pointer: Pos2) {
        let offset = self.drag_from.unwrap_or_else(|| pointer - self.last.min);
        self.drag_from = Some(offset);
        self.move_to = Some(pointer - offset);
    }

    fn stop_drag(&mut self) {
        self.drag_from = None;
    }
}

pub struct RemixState {
    pub channel: discord::model::Id,
    pub name: String,
    original: Arc<RgbaImage>,
    layers: Vec<Layer>,
    active: usize,
    selected: Option<usize>,
    canvas: (u32, u32),
    next_id: usize,
    undo: Vec<Step>,
    redo: Vec<Step>,
    pub tool: RemixTool,
    pub color: Color32,
    pub brush: f32,
    pub opacity: f32,
    pub fill_tolerance: u8,
    pub shape: ShapeKind,
    pub rounding: f32,
    pub text: String,
    pub text_size: f32,
    pub mono: bool,
    pub crop_a: Option<Pos2>,
    pub crop_b: Option<Pos2>,
    drag: Option<Pos2>,
    line_anchor: Option<Pos2>,
    grab: Option<Grab>,
    shape_start: Option<Pos2>,
    /// Which pixels this stroke already touched (a generation, not a fresh
    /// `w*h` buffer on every press).
    stroke_seen: Vec<u32>,
    stroke_gen: u32,
    pending: Option<Receiver<Result<(Arc<RgbaImage>, bool), String>>>,
    stamp: Option<(Arc<RgbaImage>, bool)>,
    pub quality: u8,
    pub scale: usize,
    pub format: usize,
    pub status: String,
    pub zoom: f32,
    pub pan: Vec2,
    pan_drag: bool,
    emoji_hover: Option<&'static str>,
    pub recent: Vec<Color32>,
    pub hex: String,
    pub gpu: bool,
    canvas_tex: Option<TextureHandle>,
    checker: Option<TextureHandle>,
    comp_dirty: bool,
    /// A text/shape rerender held back while a slider or the text box is busy.
    rerender_due: Option<(usize, Instant)>,
    shape_menu: Option<Pos2>,
    shape_press: Option<f64>,
    layer_rows: Vec<(usize, Rect)>,
    layer_press: Option<(usize, f64)>,
    layer_drag: Option<usize>,
    layer_lift: Option<f64>,
    layer_drop: Option<usize>,
    pub win: WinState,
    first_frame: bool,
}

fn canvas_rect(w: u32, h: u32) -> Rect {
    Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32))
}

fn px(rect: Rect) -> (u32, u32) {
    ((rect.width().round() as u32).max(1), (rect.height().round() as u32).max(1))
}

fn snap(rect: Rect) -> Rect {
    let (w, h) = px(rect);
    Rect::from_min_size(Pos2::new(rect.min.x.round(), rect.min.y.round()), vec2(w as f32, h as f32))
}

fn handle_pos(rect: Rect, edges: [bool; 4]) -> Pos2 {
    let x = if edges[0] { rect.min.x } else if edges[2] { rect.max.x } else { rect.center().x };
    let y = if edges[1] { rect.min.y } else if edges[3] { rect.max.y } else { rect.center().y };
    Pos2::new(x, y)
}

fn resized(start: Rect, grab: &Grab, d: Vec2) -> Rect {
    let [left, top, right, bottom] = grab.edges;
    if !(left || top || right || bottom) {
        return start.translate(d);
    }
    let mut r = start;
    if left {
        r.min.x = (start.min.x + d.x).min(start.max.x - MIN_OBJECT);
    }
    if right {
        r.max.x = (start.max.x + d.x).max(start.min.x + MIN_OBJECT);
    }
    if top {
        r.min.y = (start.min.y + d.y).min(start.max.y - MIN_OBJECT);
    }
    if bottom {
        r.max.y = (start.max.y + d.y).max(start.min.y + MIN_OBJECT);
    }
    r
}

fn render_object(kind: &Kind, w: u32, h: u32) -> RgbaImage {
    match kind {
        Kind::Pixels => RgbaImage::new(w, h),
        Kind::Text { text, size, mono, color } => raster::resize_to(&raster::render_text(text, *mono, *size, *color), w, h),
        Kind::Shape { kind, rounding, color } => {
            let mut img = RgbaImage::new(w, h);
            let pts = raster::shape_outline(*kind, *rounding, w as f32, h as f32);
            raster::fill_polygon(&mut img, &pts, color.to_array());
            img
        }
        Kind::Image { source, .. } => raster::resize_to(source, w, h),
    }
}

fn push_capped(stack: &mut Vec<Step>, step: Step) {
    stack.push(step);
    if stack.len() > MAX_UNDO {
        stack.remove(0);
    }
}

impl RemixState {
    fn new(channel: discord::model::Id, name: String, image: RgbaImage) -> Self {
        let image = Arc::new(fit(image));
        let (w, h) = image.dimensions();
        Self {
            channel,
            name,
            original: Arc::clone(&image),
            layers: vec![Layer::new(0, Kind::Pixels, canvas_rect(w, h), image)],
            active: 0,
            selected: None,
            canvas: (w, h),
            next_id: 1,
            undo: Vec::new(),
            redo: Vec::new(),
            tool: RemixTool::Brush,
            color: Color32::from_rgb(230, 57, 70),
            brush: 8.0,
            opacity: 1.0,
            fill_tolerance: 32,
            shape: ShapeKind::Rectangle,
            rounding: 0.0,
            text: String::new(),
            text_size: 48.0,
            mono: false,
            crop_a: None,
            crop_b: None,
            drag: None,
            line_anchor: None,
            grab: None,
            shape_start: None,
            stroke_seen: Vec::new(),
            stroke_gen: 0,
            pending: None,
            stamp: None,
            quality: 90,
            scale: 0,
            format: 0,
            status: String::new(),
            zoom: 1.0,
            pan: Vec2::ZERO,
            pan_drag: false,
            emoji_hover: None,
            recent: vec![Color32::from_rgb(230, 57, 70)],
            hex: String::new(),
            gpu: true,
            canvas_tex: None,
            checker: None,
            comp_dirty: true,
            rerender_due: None,
            shape_menu: None,
            shape_press: None,
            layer_rows: Vec::new(),
            layer_press: None,
            layer_drag: None,
            layer_lift: None,
            layer_drop: None,
            win: WinState::new(),
            first_frame: true,
        }
    }

    fn fresh_id(&mut self) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn update_status(&mut self, text: &str) {
        self.status = text.to_string();
    }

    fn layer_index(&self, id: usize) -> Option<usize> {
        self.layers.iter().position(|l| l.id == id)
    }

    fn selected_index(&self) -> Option<usize> {
        self.selected.and_then(|id| self.layer_index(id))
    }

    fn object_at(&self, p: Pos2) -> Option<usize> {
        (0..self.layers.len()).rev().find(|&i| {
            let l = &self.layers[i];
            !l.is_pixels() && l.visible && l.rect.contains(p)
        })
    }

    fn snapshot(&self) -> Snapshot {
        let mut layers = self.layers.clone();
        for layer in &mut layers {
            // Undo stores pixels, not GPU handles: cloning a texture per step
            // kept a full-resolution VRAM copy alive until it fell off the stack.
            layer.tex = None;
            layer.thumb = None;
        }
        Snapshot { layers, active: self.active, selected: self.selected, canvas: self.canvas }
    }

    fn restore(&mut self, mut s: Snapshot) {
        // The snapshot shares textures that may have been updated since; let
        // the next sync upload the restored pixels instead of showing the new
        // ones through the old handles.
        for layer in &mut s.layers {
            layer.tex = None;
            layer.thumb = None;
        }
        self.layers = s.layers;
        self.active = s.active;
        self.selected = s.selected;
        self.canvas = s.canvas;
        self.mark_all();
    }

    fn push_undo(&mut self) {
        let s = self.snapshot();
        push_capped(&mut self.undo, Step::Full(s));
        self.redo.clear();
    }

    fn ids(&self) -> Vec<usize> {
        self.layers.iter().map(|l| l.id).collect()
    }

    /// A reorder leaves every pixel alone, so its undo step is just the id order.
    fn push_order_undo(&mut self) {
        let order = self.ids();
        push_capped(&mut self.undo, Step::Order(order));
        self.redo.clear();
    }

    fn apply_order(&mut self, order: &[usize]) {
        if order.len() != self.layers.len() {
            return;
        }
        let active_id = self.layers[self.active].id;
        let mut layers = Vec::with_capacity(order.len());
        for id in order {
            let Some(pos) = self.layers.iter().position(|l| l.id == *id) else { return };
            layers.push(self.layers.remove(pos));
        }
        self.layers = layers;
        self.active = self.layer_index(active_id).unwrap_or(0);
        self.comp_dirty = true;
    }

    /// Call before a live edit of the selected object so one drag is one undo step.
    fn undo_for_selection(&mut self) {
        if self.selected_index().is_some() {
            self.push_undo();
        }
    }

    pub fn undo(&mut self) {
        match self.undo.pop() {
            Some(Step::Full(prev)) => {
                let now = self.snapshot();
                push_capped(&mut self.redo, Step::Full(now));
                self.restore(prev);
            }
            Some(Step::Order(order)) => {
                let now = self.ids();
                push_capped(&mut self.redo, Step::Order(now));
                self.apply_order(&order);
            }
            None => {}
        }
    }

    pub fn redo(&mut self) {
        match self.redo.pop() {
            Some(Step::Full(next)) => {
                let now = self.snapshot();
                push_capped(&mut self.undo, Step::Full(now));
                self.restore(next);
            }
            Some(Step::Order(order)) => {
                let now = self.ids();
                push_capped(&mut self.undo, Step::Order(now));
                self.apply_order(&order);
            }
            None => {}
        }
    }

    fn mark(&mut self, idx: usize, region: Option<Rect>) {
        let (w, h) = self.layers[idx].raster.dimensions();
        let r = region.unwrap_or(canvas_rect(w, h));
        let layer = &mut self.layers[idx];
        layer.dirty = Some(layer.dirty.map_or(r, |d| d.union(r)));
        layer.rev = layer.rev.wrapping_add(1);
    }

    fn mark_all(&mut self) {
        for i in 0..self.layers.len() {
            self.mark(i, None);
        }
        // A structural change (order, visibility, add/remove, crop, undo) may
        // leave no dirty pixel behind, so the CPU view must recompose fully.
        self.comp_dirty = true;
    }

    fn insert_layer(&mut self, at: usize, layer: Layer) {
        self.layers.insert(at, layer);
        self.active = at;
        self.comp_dirty = true;
    }

    /// Paint and fill go to the active pixel layer, so a paint on a text or shape layer starts a new pixel layer.
    fn begin_paint(&mut self) {
        self.push_undo();
        // New generation instead of clearing a w*h buffer: a 2560² press used
        // to zero 6.5 MB before the first dab.
        self.stroke_gen = self.stroke_gen.wrapping_add(1);
        if self.stroke_gen == 0 {
            self.stroke_seen.fill(0);
            self.stroke_gen = 1;
        }
        if !self.layers[self.active].is_pixels() {
            let id = self.fresh_id();
            let (w, h) = self.canvas;
            let at = self.active + 1;
            self.insert_layer(at, Layer::new(id, Kind::Pixels, canvas_rect(w, h), Arc::new(RgbaImage::new(w, h))));
            self.selected = None;
        }
    }

    fn add_layer(&mut self) {
        self.push_undo();
        let id = self.fresh_id();
        let (w, h) = self.canvas;
        let at = self.active + 1;
        self.insert_layer(at, Layer::new(id, Kind::Pixels, canvas_rect(w, h), Arc::new(RgbaImage::new(w, h))));
        self.selected = None;
        self.update_status("Layer added.");
    }

    fn add_object(&mut self, kind: Kind, rect: Rect) {
        self.push_undo();
        let rect = snap(rect);
        let (w, h) = px(rect);
        let raster = render_object(&kind, w, h);
        let id = self.fresh_id();
        let at = self.active + 1;
        self.insert_layer(at, Layer::new(id, kind, rect, Arc::new(raster)));
        self.selected = Some(id);
    }

    fn add_text(&mut self, at: Pos2) {
        if self.text.trim().is_empty() {
            self.update_status("Type something first.");
            return;
        }
        let extent = raster::text_extent(&self.text, self.mono, self.text_size);
        let kind = Kind::Text { text: self.text.clone(), size: self.text_size, mono: self.mono, color: self.color };
        self.add_object(kind, Rect::from_min_size(at, extent));
        self.update_status("Text added. Drag to move, handles to stretch.");
    }

    fn add_shape(&mut self, rect: Rect) {
        let kind = Kind::Shape { kind: self.shape, rounding: self.rounding, color: self.color };
        self.add_object(kind, rect);
        self.update_status("Shape added.");
    }

    fn place_stamp(&mut self, at: Pos2) {
        let Some((source, sticker)) = self.stamp.clone() else { return };
        let w = (self.brush * 4.0).clamp(32.0, 512.0);
        let h = w * source.height() as f32 / source.width().max(1) as f32;
        self.add_object(Kind::Image { source, emoji: !sticker }, Rect::from_center_size(at, vec2(w, h)));
        self.update_status(if sticker { "Sticker placed." } else { "Emoji placed." });
    }

    fn rerender(&mut self, idx: usize) {
        let (w, h) = px(self.layers[idx].rect);
        let raster = render_object(&self.layers[idx].kind, w, h);
        self.layers[idx].raster = Arc::new(raster);
        self.mark(idx, None);
    }

    #[cfg(test)]
    fn set_rect(&mut self, idx: usize, rect: Rect) {
        let rect = snap(rect);
        let resized = px(rect) != px(self.layers[idx].rect);
        self.layers[idx].rect = rect;
        // A rect change can leave old pixels outside the new one in CPU mode.
        self.comp_dirty = true;
        if resized {
            self.rerender(idx);
        }
    }

    /// A stretch frame: the painter scales the existing raster, so the object
    /// does not re-render (and re-resample) on every pointer move.
    fn set_rect_live(&mut self, idx: usize, rect: Rect) {
        let rect = snap(rect);
        if self.layers[idx].rect != rect {
            self.layers[idx].rect = rect;
            self.comp_dirty = true;
            // The CPU composite draws the raster unscaled, so it needs the
            // re-render now; GPU mode stretches the texture and catches up on release.
            if !self.gpu {
                self.rerender(idx);
            }
        }
    }

    /// After a stretch: bring the raster up to the new size once.
    fn sync_raster(&mut self, idx: usize) {
        if px(self.layers[idx].rect) != self.layers[idx].raster.dimensions() {
            self.rerender(idx);
        }
    }

    fn rerender_selected(&mut self) {
        if let Some(idx) = self.selected_index() {
            self.rerender(idx);
        }
    }

    /// Hold a text/shape rerender back for a moment (a slider or typing would
    /// otherwise rasterise the whole layer on every tick).
    fn defer_rerender(&mut self, idx: usize, after: Duration) {
        self.rerender_due = Some((self.layers[idx].id, Instant::now() + after));
    }

    fn flush_rerender(&mut self, force: bool) {
        let Some((id, at)) = self.rerender_due else { return };
        if force || Instant::now() >= at {
            self.rerender_due = None;
            if let Some(idx) = self.layer_index(id) {
                self.rerender(idx);
            }
        }
    }

    fn edit_selected(&mut self, edit: impl FnOnce(&mut Kind)) {
        let Some(idx) = self.selected_index() else { return };
        if self.layers[idx].is_pixels() {
            return;
        }
        edit(&mut self.layers[idx].kind);
        self.rerender(idx);
    }

    fn remember(&mut self, color: Color32) {
        self.recent.retain(|c| *c != color);
        self.recent.insert(0, color);
        self.recent.truncate(8);
    }

    /// Sets the brush colour, and recolours the selected text or shape.
    fn set_color(&mut self, color: Color32) {
        self.pick_color(color);
        if self.selected_index().is_some() {
            self.push_undo();
            self.edit_selected(|kind| {
                if let Kind::Text { color: c, .. } | Kind::Shape { color: c, .. } = kind {
                    *c = color;
                }
            });
        }
    }

    fn pick_color(&mut self, color: Color32) {
        self.color = color;
        self.remember(color);
    }

    fn set_rounding(&mut self, rounding: f32, live: bool) {
        self.rounding = rounding;
        let Some(idx) = self.selected_index() else { return };
        if let Kind::Shape { rounding: r, .. } = &mut self.layers[idx].kind {
            *r = rounding;
            if live {
                self.defer_rerender(idx, Duration::from_millis(40));
            } else {
                self.rerender(idx);
            }
        }
    }

    fn set_shape(&mut self, shape: ShapeKind) {
        self.shape = shape;
        self.edit_selected(|kind| {
            if let Kind::Shape { kind: k, .. } = kind {
                *k = shape;
            }
        });
    }

    fn set_text(&mut self, text: String) {
        let Some(idx) = self.selected_index() else { return };
        if let Kind::Text { text: t, .. } = &mut self.layers[idx].kind {
            *t = text;
            self.defer_rerender(idx, Duration::from_millis(80));
        }
    }

    fn set_text_size(&mut self, size: f32, live: bool) {
        self.text_size = size;
        let Some(idx) = self.selected_index() else { return };
        let ratio = match &mut self.layers[idx].kind {
            Kind::Text { size: s, .. } => {
                let ratio = size / s.max(1.0);
                *s = size;
                ratio
            }
            _ => return,
        };
        let rect = self.layers[idx].rect;
        self.layers[idx].rect = Rect::from_min_size(rect.min, rect.size() * ratio);
        // The old pixels may stick out past the new rect; the CPU view has to
        // clear them, so it recomposes (GPU just draws the smaller texture).
        self.comp_dirty = true;
        if live {
            // The object stretches on screen; the glyphs catch up shortly.
            self.defer_rerender(idx, Duration::from_millis(80));
        } else {
            self.rerender(idx);
        }
    }

    fn set_mono(&mut self, mono: bool) {
        self.mono = mono;
        self.edit_selected(|kind| {
            if let Kind::Text { mono: m, .. } = kind {
                *m = mono;
            }
        });
    }

    fn select_layer(&mut self, idx: usize) {
        self.active = idx;
        self.selected = if self.layers[idx].is_pixels() { None } else { Some(self.layers[idx].id) };
    }

    fn set_visible(&mut self, idx: usize, visible: bool) {
        self.push_undo();
        self.layers[idx].visible = visible;
        self.mark_all();
    }

    fn set_gpu(&mut self, gpu: bool) {
        self.gpu = gpu;
        self.mark_all();
    }

    fn remove_layer(&mut self, idx: usize) {
        if self.layers.len() <= 1 {
            self.update_status("Keep at least one layer.");
            return;
        }
        self.push_undo();
        let removed = self.layers.remove(idx);
        if self.selected == Some(removed.id) {
            self.selected = None;
        }
        self.active = if self.active > idx { self.active - 1 } else { self.active.min(self.layers.len() - 1) };
        self.mark_all();
        self.update_status("Layer deleted.");
    }

    fn merge_down(&mut self) {
        if self.active == 0 {
            self.update_status("Nothing below to merge into.");
            return;
        }
        let below = self.active - 1;
        if !self.layers[below].is_pixels() {
            self.update_status("Merge needs a pixel layer below.");
            return;
        }
        self.push_undo();
        let upper = self.layers.remove(self.active);
        if self.selected == Some(upper.id) {
            self.selected = None;
        }
        if upper.visible {
            let (ox, oy) = (upper.rect.min.x.round() as i64, upper.rect.min.y.round() as i64);
            blit(Arc::make_mut(&mut self.layers[below].raster), &upper.raster, ox, oy);
        }
        self.active = below;
        self.mark_all();
        self.update_status("Merged down.");
    }

    /// Moves a layer to another row's position, keeping the active layer selected.
    fn move_layer(&mut self, from: usize, to: usize) {
        if from == to || from >= self.layers.len() || to >= self.layers.len() {
            return;
        }
        self.push_order_undo();
        let active_id = self.layers[self.active].id;
        let layer = self.layers.remove(from);
        self.layers.insert(to, layer);
        self.active = self.layers.iter().position(|l| l.id == active_id).unwrap_or(0);
        self.comp_dirty = true; // the draw order changed; the pixels did not
        self.update_status("Layer moved.");
    }

    /// Drops a layer into the visual gap between rows: 0 is above the top row, `len` below the bottom.
    fn move_layer_to_gap(&mut self, from: usize, gap: usize) {
        let n = self.layers.len();
        if from >= n {
            return;
        }
        let from_disp = n - 1 - from;
        let pos = if from_disp < gap { gap - 1 } else { gap };
        self.move_layer(from, (n - 1) - pos.min(n - 1));
    }

    fn move_active(&mut self, up: bool) {
        let target = if up {
            self.active + 1
        } else if self.active > 0 {
            self.active - 1
        } else {
            return;
        };
        if target >= self.layers.len() {
            return;
        }
        self.push_order_undo();
        self.layers.swap(self.active, target);
        self.active = target;
        self.comp_dirty = true;
    }

    fn dot(&mut self, x: f32, y: f32, radius: f32, erase: bool, alpha: u8) {
        let color = self.color.to_array();
        let gen = self.stroke_gen;
        let cx = x.round() as i32;
        let cy = y.round() as i32;
        let r = radius.max(0.5);
        let ri = r.ceil() as i32;
        let (w, h) = self.layers[self.active].raster.dimensions();
        // Copy-on-write: this copies the layer once, at the first dab after a
        // snapshot, instead of every snapshot copying every layer.
        let seen = &mut self.stroke_seen;
        let raster = Arc::make_mut(&mut self.layers[self.active].raster);
        for yy in (cy - ri).max(0)..=(cy + ri).min(h as i32 - 1) {
            for xx in (cx - ri).max(0)..=(cx + ri).min(w as i32 - 1) {
                let dx = (xx - cx) as f32;
                let dy = (yy - cy) as f32;
                if dx * dx + dy * dy > r * r {
                    continue;
                }
                // Each pixel takes a stroke once, so opacity does not build up along it.
                let i = yy as usize * w as usize + xx as usize;
                if seen[i] == gen {
                    continue;
                }
                seen[i] = gen;
                let p = raster.get_pixel_mut(xx as u32, yy as u32);
                if erase {
                    *p = Rgba([0, 0, 0, 0]);
                } else {
                    blend(p, color, alpha);
                }
            }
        }
    }

    fn stroke(&mut self, from: Pos2, to: Pos2, erase: bool, alpha: u8) {
        let (w, h) = self.layers[self.active].raster.dimensions();
        if self.stroke_seen.len() != (w * h) as usize {
            self.stroke_seen = vec![0; (w * h) as usize];
        }
        let dist = (to - from).length();
        let step = (self.brush * 0.35).max(1.0);
        let n = (dist / step).ceil().max(1.0) as usize;
        for i in 0..=n {
            let t = i as f32 / n as f32;
            let p = from + (to - from) * t;
            self.dot(p.x, p.y, self.brush * 0.5, erase, alpha);
        }
        let pad = self.brush * 0.5 + 1.0;
        let region = Rect::from_two_pos(from, to).expand(pad).intersect(canvas_rect(w, h));
        if region.is_positive() {
            self.mark(self.active, Some(region));
        }
    }

    /// Flood-fills the contiguous area whose pixels are within `tolerance` of the clicked one.
    fn fill(&mut self, start: Pos2, tolerance: u8, alpha: u8) {
        let idx = self.active;
        let color = self.color.to_array();
        let img = Arc::make_mut(&mut self.layers[idx].raster);
        let (w, h) = img.dimensions();
        if start.x < 0.0 || start.y < 0.0 || start.x >= w as f32 || start.y >= h as f32 {
            return;
        }
        let (sx, sy) = (start.x as u32, start.y as u32);
        let target = *img.get_pixel(sx, sy);
        let near = |p: &Rgba<u8>| (0..4).all(|i| (p[i] as i32 - target[i] as i32).abs() <= tolerance as i32);
        let mut seen = vec![false; (w * h) as usize];
        seen[(sy * w + sx) as usize] = true;
        let mut stack = vec![(sx, sy)];
        while let Some((x, y)) = stack.pop() {
            blend(img.get_pixel_mut(x, y), color, alpha);
            for (nx, ny) in [(x.wrapping_sub(1), y), (x + 1, y), (x, y.wrapping_sub(1)), (x, y + 1)] {
                if nx >= w || ny >= h {
                    continue;
                }
                let i = (ny * w + nx) as usize;
                if !seen[i] && near(img.get_pixel(nx, ny)) {
                    seen[i] = true;
                    stack.push((nx, ny));
                }
            }
        }
        self.mark(idx, None);
        self.update_status("Filled.");
    }

    fn crop_rect(&self) -> Option<(u32, u32, u32, u32)> {
        let a = self.crop_a?;
        let b = self.crop_b?;
        let (w, h) = self.canvas;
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
            if layer.is_pixels() {
                layer.raster = Arc::new(image::imageops::crop_imm(&*layer.raster, x, y, w, h).to_image());
                layer.rect = canvas_rect(w, h);
            } else {
                layer.rect = layer.rect.translate(vec2(-(x as f32), -(y as f32)));
            }
        }
        self.canvas = (w, h);
        self.crop_a = None;
        self.crop_b = None;
        self.mark_all();
        self.update_status("Cropped.");
    }

    fn reset_crop(&mut self) {
        self.push_undo();
        let id = self.fresh_id();
        let (w, h) = self.original.dimensions();
        self.layers = vec![Layer::new(id, Kind::Pixels, canvas_rect(w, h), self.original.clone())];
        self.active = 0;
        self.selected = None;
        self.canvas = (w, h);
        self.crop_a = None;
        self.crop_b = None;
        self.mark_all();
        self.update_status("Reset to the original.");
    }

    /// The whole canvas as one image, for export and the CPU view.
    pub fn composed(&self) -> RgbaImage {
        let (w, h) = self.canvas;
        let mut out = RgbaImage::new(w, h);
        for layer in self.layers.iter().filter(|l| l.visible) {
            blit(&mut out, &layer.raster, layer.rect.min.x.round() as i64, layer.rect.min.y.round() as i64);
        }
        out
    }

    /// Only `w*h` at (`x0`,`y0`): a brush dab in CPU mode used to recompose the
    /// whole canvas and re-upload it.
    fn composed_region(&self, x0: u32, y0: u32, w: u32, h: u32) -> RgbaImage {
        let mut out = RgbaImage::new(w, h);
        for layer in self.layers.iter().filter(|l| l.visible) {
            let ox = layer.rect.min.x.round() as i64;
            let oy = layer.rect.min.y.round() as i64;
            let (lw, lh) = layer.raster.dimensions();
            for (x, y, p) in out.enumerate_pixels_mut() {
                let sx = x0 as i64 + x as i64 - ox;
                let sy = y0 as i64 + y as i64 - oy;
                if sx < 0 || sy < 0 || sx >= lw as i64 || sy >= lh as i64 {
                    continue;
                }
                let q = layer.raster.get_pixel(sx as u32, sy as u32);
                if q[3] != 0 {
                    blend(p, q.0, 255);
                }
            }
        }
        out
    }

    /// The visible colour at a canvas point, without composing the whole image.
    fn pixel_at(&self, p: Pos2) -> Option<Color32> {
        let (w, h) = self.canvas;
        if p.x < 0.0 || p.y < 0.0 || p.x >= w as f32 || p.y >= h as f32 {
            return None;
        }
        let (x, y) = (p.x.floor() as i64, p.y.floor() as i64);
        let mut out = Rgba([0, 0, 0, 0]);
        for layer in self.layers.iter().filter(|l| l.visible) {
            let ox = layer.rect.min.x.round() as i64;
            let oy = layer.rect.min.y.round() as i64;
            let (sx, sy) = (x - ox, y - oy);
            if sx < 0 || sy < 0 || sx >= layer.raster.width() as i64 || sy >= layer.raster.height() as i64 {
                continue;
            }
            let q = layer.raster.get_pixel(sx as u32, sy as u32);
            if q[3] != 0 {
                blend(&mut out, q.0, 255);
            }
        }
        Some(Color32::from_rgb(out[0], out[1], out[2]))
    }

    /// The canvas-space region any visible layer needs repainted, in CPU mode.
    fn dirty_region(&self) -> Option<Rect> {
        self.layers.iter().filter(|l| l.visible).filter_map(|l| {
            // Dirty rects are layer-local; the CPU texture is canvas-sized.
            l.dirty.map(|d| d.translate(l.rect.min.to_vec2()))
        }).reduce(|a, b| a.union(b))
    }

    /// Pushes changed pixels to the screen: one composite in CPU mode, region uploads per layer in GPU mode.
    fn sync(&mut self, ctx: &egui::Context) {
        if self.gpu {
            for layer in &mut self.layers {
                upload_layer(ctx, layer);
            }
        } else {
            let (cw, ch) = self.canvas;
            let resize = self.canvas_tex.as_ref().map_or(true, |t| t.size() != [cw as usize, ch as usize]);
            if self.comp_dirty || resize {
                let image = color_image(&self.composed());
                for layer in &mut self.layers {
                    layer.dirty = None;
                }
                if self.canvas_tex.is_none() {
                    self.canvas_tex = Some(ctx.load_texture("remix-canvas", image, egui::TextureOptions::LINEAR));
                } else if let Some(tex) = self.canvas_tex.as_mut() {
                    tex.set(image, egui::TextureOptions::LINEAR);
                }
            } else if let Some(r) = self.dirty_region() {
                let x0 = r.min.x.max(0.0).floor() as u32;
                let y0 = r.min.y.max(0.0).floor() as u32;
                let x1 = (r.max.x.ceil().max(0.0) as u32).min(cw);
                let y1 = (r.max.y.ceil().max(0.0) as u32).min(ch);
                if x1 > x0 && y1 > y0 {
                    let sub = self.composed_region(x0, y0, x1 - x0, y1 - y0);
                    if let Some(tex) = self.canvas_tex.as_mut() {
                        tex.set_partial([x0 as usize, y0 as usize], color_image(&sub), egui::TextureOptions::LINEAR);
                    }
                }
                for layer in &mut self.layers {
                    layer.dirty = None;
                }
            }
        }
        self.comp_dirty = false;
    }
}

fn upload_layer(ctx: &egui::Context, layer: &mut Layer) {
    let (w, h) = layer.raster.dimensions();
    let full = [w as usize, h as usize];
    let dirty = layer.dirty.take();
    if layer.tex.is_none() {
        layer.tex = Some(ctx.load_texture("remix-layer", color_image(&layer.raster), egui::TextureOptions::LINEAR));
        return;
    }
    let Some(tex) = layer.tex.as_mut() else { return };
    if tex.size() != full {
        tex.set(color_image(&layer.raster), egui::TextureOptions::LINEAR);
        return;
    }
    let Some(r) = dirty else { return };
    let x0 = r.min.x.max(0.0).floor() as u32;
    let y0 = r.min.y.max(0.0).floor() as u32;
    let x1 = (r.max.x.ceil().max(0.0) as u32).min(w);
    let y1 = (r.max.y.ceil().max(0.0) as u32).min(h);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    if (x0, y0, x1, y1) == (0, 0, w, h) {
        tex.set(color_image(&layer.raster), egui::TextureOptions::LINEAR);
    } else {
        let sub = image::imageops::crop_imm(&*layer.raster, x0, y0, x1 - x0, y1 - y0).to_image();
        tex.set_partial([x0 as usize, y0 as usize], color_image(&sub), egui::TextureOptions::LINEAR);
    }
}

/// A 28px preview of a layer, for the layers list.
fn thumb_image(layer: &Layer) -> egui::ColorImage {
    let (rw, rh) = layer.raster.dimensions();
    let s = 28.0 / rw.max(rh) as f32;
    let (tw, th) = (((rw as f32 * s).round() as usize).max(1), ((rh as f32 * s).round() as usize).max(1));
    let mut bytes = Vec::with_capacity(tw * th * 4);
    for ty in 0..th {
        for tx in 0..tw {
            let sx = (((tx as f32 + 0.5) / tw as f32 * rw as f32) as u32).min(rw - 1);
            let sy = (((ty as f32 + 0.5) / th as f32 * rh as f32) as u32).min(rh - 1);
            bytes.extend_from_slice(&layer.raster.get_pixel(sx, sy).0);
        }
    }
    egui::ColorImage::from_rgba_unmultiplied([tw, th], &bytes)
}

/// A 2×2 checker of 10px squares, repeated under the image.
fn checker_image() -> egui::ColorImage {
    let mut bytes = vec![255u8; 20 * 20 * 4];
    for y in 0..20usize {
        for x in 0..20usize {
            let c = if ((x / 10) + (y / 10)) % 2 == 1 { 200 } else { 235 };
            let i = (y * 20 + x) * 4;
            bytes[i] = c;
            bytes[i + 1] = c;
            bytes[i + 2] = c;
        }
    }
    egui::ColorImage::from_rgba_unmultiplied([20, 20], &bytes)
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
    /// Poll a chat image that was downloaded for Remix, and any export worker.
    pub fn remix_tick(&mut self) {
        if let Some(rx) = self.remix_pending.take() {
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
        if let Some(rx) = self.remix_export.take() {
            match rx.try_recv() {
                Ok(Ok(done)) => {
                    // The clipboard wants the UI thread; the encode did not.
                    copy_image(&done.pixels);
                    match done.action {
                        ExportAction::Attach => {
                            self.add_upload_bytes(done.channel, done.name, done.bytes);
                            self.toast("Remix attached and copied to the clipboard.", false);
                            self.remix = None;
                        }
                        ExportAction::Save => {
                            let text = match done.saved {
                                Some(Ok(())) => format!("Saved {} to Pictures and copied it.", done.name),
                                Some(Err(e)) => format!("Couldn't save: {e}"),
                                None => String::new(),
                            };
                            if let Some(st) = &mut self.remix {
                                st.update_status(&text);
                            }
                        }
                        ExportAction::Copy => self.toast("Remix copied to the clipboard.", false),
                    }
                }
                Ok(Err(e)) => {
                    if let Some(st) = &mut self.remix {
                        st.status = format!("Couldn't export: {e}");
                    }
                    self.toast(format!("Couldn't export: {e}"), true);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.remix_export = Some(rx),
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.toast("Couldn't export: the worker stopped.", true);
                }
            }
        }
    }

    fn open_remix_image(&mut self, channel: discord::model::Id, name: String, image: RgbaImage) {
        self.remix = Some(RemixState::new(channel, name, image));
    }

    /// Remix an image already attached to the composer.
    pub fn open_remix_upload(&mut self, channel: discord::model::Id, index: usize) {
        let Some(upload) = self.uploads.get(&channel).and_then(|list| list.get(index)) else { return };
        let name = upload.name.clone();
        let data = upload.data.clone();
        // Reading and decoding a 20 MB screenshot on the UI thread froze the
        // window; the chat-image path already did this on a worker.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = (|| -> Result<RgbaImage, String> {
                let bytes = match data {
                    discord::model::UploadData::Memory(bytes) => bytes.to_vec(),
                    discord::model::UploadData::Disk(path) => {
                        std::fs::read(&path).map_err(|e| format!("Couldn't read {}: {e}", path.display()))?
                    }
                };
                image::load_from_memory(&bytes).map(|image| image.to_rgba8()).map_err(|e| format!("Couldn't decode that image: {e}"))
            })();
            let _ = tx.send(result);
        });
        self.remix_pending = Some(rx);
        self.remix_pending_name = Some((channel, name));
        self.toast("Opening the image for Remix…", false);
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
        st.flush_rerender(false);
        if st.rerender_due.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
        if st.pending.is_some() {
            // A stamp is loading off-thread: keep frames coming so it lands
            // without waiting for the user to move the mouse.
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        if let Some(rx) = &st.pending {
            match rx.try_recv() {
                Ok(Ok((image, sticker))) => {
                    st.stamp = Some((image, sticker));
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

        // Keys go to the chat box only after the user clicks into it. A click in Remix, or opening it, takes focus back.
        let pressed_inside = ctx.input(|i| i.pointer.primary_pressed() && i.pointer.interact_pos().is_some_and(|p| st.win.last.contains(p)));
        if pressed_inside || st.first_frame {
            if let Some(id) = ctx.memory(|m| m.focused()) {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
        }
        st.first_frame = false;

        let mut action = Action::None;
        if !ctx.wants_keyboard_input() {
            let (undo, redo, esc, zoom_in, zoom_out, fit_view, apply, delete, tool) = ctx.input(|i| {
                let ctrl = i.modifiers.ctrl;
                let plain = !i.modifiers.any();
                let tool = [
                    (egui::Key::V, RemixTool::Move),
                    (egui::Key::B, RemixTool::Brush),
                    (egui::Key::E, RemixTool::Eraser),
                    (egui::Key::H, RemixTool::Highlighter),
                    (egui::Key::T, RemixTool::Text),
                    (egui::Key::C, RemixTool::Crop),
                    (egui::Key::U, RemixTool::Shape),
                    (egui::Key::G, RemixTool::Fill),
                    (egui::Key::I, RemixTool::Dropper),
                ]
                .into_iter()
                .find(|(key, _)| plain && i.key_pressed(*key))
                .map(|(_, tool)| tool);
                (
                    ctrl && !i.modifiers.shift && i.key_pressed(egui::Key::Z),
                    ctrl && (i.key_pressed(egui::Key::Y) || (i.modifiers.shift && i.key_pressed(egui::Key::Z))),
                    i.key_pressed(egui::Key::Escape),
                    ctrl && (i.key_pressed(egui::Key::Plus) || i.key_pressed(egui::Key::Equals)),
                    ctrl && i.key_pressed(egui::Key::Minus),
                    ctrl && i.key_pressed(egui::Key::Num0),
                    plain && i.key_pressed(egui::Key::Enter),
                    plain && i.key_pressed(egui::Key::Delete),
                    tool,
                )
            });
            if undo {
                st.undo();
            }
            if redo {
                st.redo();
            }
            if zoom_in {
                st.zoom = (st.zoom * 1.25).min(12.0);
            }
            if zoom_out {
                st.zoom = (st.zoom / 1.25).max(0.1);
            }
            if fit_view {
                st.zoom = 1.0;
                st.pan = Vec2::ZERO;
            }
            if let Some(tool) = tool {
                st.tool = tool;
            }
            if apply && st.tool == RemixTool::Crop && st.crop_rect().is_some() {
                st.apply_crop();
            }
            if delete {
                st.delete_layer_key();
            }
            if esc {
                self.remix = None;
                return;
            }
        }

        let screen = ctx.screen_rect();
        let default_size = vec2((screen.width() * 0.7).clamp(560.0, 1000.0), (screen.height() * 0.75).clamp(460.0, 680.0));
        let (minimized, maximized) = (st.win.minimized, st.win.maximized);
        let mut window = egui::Window::new("Remix")
            .id(egui::Id::new("remix_editor"))
            .title_bar(false)
            .movable(false)
            .collapsible(false)
            .resizable(!minimized && !maximized)
            .min_width(if minimized { 0.0 } else { 520.0 })
            .min_height(if minimized { 0.0 } else { 440.0 });
        window = if maximized {
            window.fixed_rect(screen.shrink(4.0))
        } else if minimized {
            let base = st.win.restore.unwrap_or(st.win.last);
            window.fixed_rect(Rect::from_min_size(base.min, vec2(base.width(), st.win.bar_h)))
        } else if let Some(rect) = st.win.fixed.take() {
            window.fixed_rect(rect)
        } else if let Some(pos) = st.win.move_to.take() {
            window.current_pos(pos).default_size(default_size)
        } else {
            window.default_size(default_size)
        };

        let shown = window.show(ctx, |ui| {
            egui::TopBottomPanel::top("remix_top").show_inside(ui, |ui| {
                let drag = ui.interact(st.win.bar, egui::Id::new("remix_bar"), Sense::drag());
                if drag.drag_started() {
                    if let Some(p) = ctx.input(|i| i.pointer.interact_pos()) {
                        st.win.start_drag(p);
                    }
                }
                if drag.dragged() && !maximized && !minimized {
                    if let Some(p) = ctx.input(|i| i.pointer.interact_pos()) {
                        st.win.drag_to(p);
                    }
                }
                if drag.drag_stopped() {
                    st.win.stop_drag();
                }
                let row = ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Remix").size(16.0).strong());
                    if ui.button("Undo").on_hover_text("Ctrl+Z").clicked() {
                        st.undo();
                    }
                    if ui.button("Redo").on_hover_text("Ctrl+Y / Ctrl+Shift+Z").clicked() {
                        st.redo();
                    }
                    if ui.button("−").on_hover_text("Zoom out (Ctrl+-)").clicked() {
                        st.zoom = (st.zoom / 1.25).max(0.1);
                    }
                    ui.label(format!("{:.0}%", st.zoom * 100.0));
                    if ui.button("+").on_hover_text("Zoom in (Ctrl++)").clicked() {
                        st.zoom = (st.zoom * 1.25).min(12.0);
                    }
                    if ui.button("Fit").on_hover_text("Reset zoom and pan (Ctrl+0)").clicked() {
                        st.zoom = 1.0;
                        st.pan = Vec2::ZERO;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if bar_button(ui, BarIcon::Close, "Close (discard edits)") {
                            action = Action::Close;
                        }
                        let (icon, tip) = if maximized { (BarIcon::Restore, "Restore") } else { (BarIcon::Maximise, "Maximise") };
                        if bar_button(ui, icon, tip) {
                            st.win.toggle_maximize();
                        }
                        if bar_button(ui, BarIcon::Minimise, "Minimise") {
                            st.win.toggle_minimize();
                        }
                    });
                });
                st.win.bar = row.response.rect;
                st.win.bar_h = row.response.rect.height() + 14.0;
            });
            if !minimized {
                egui::TopBottomPanel::top("remix_options").exact_height(34.0).show_inside(ui, |ui| {
                    ui.horizontal_centered(|ui| {
                        ui.spacing_mut().slider_width = 90.0;
                        options_bar(ui, &mut st);
                    });
                });
                egui::TopBottomPanel::bottom("remix_bottom").show_inside(ui, |ui| {
                    ui.horizontal_wrapped(|ui| bottom_bar(ui, &mut st, &mut action));
                });
                egui::SidePanel::left("remix_tools").exact_width(104.0).resizable(false).show_inside(ui, |ui| tools_panel(ui, &mut st, &t));
                egui::SidePanel::right("remix_side").exact_width(200.0).resizable(false).show_inside(ui, |ui| right_panel(ui, &mut st, &stickers));
                egui::CentralPanel::default().show_inside(ui, |ui| canvas(ui, &mut st, ctx));
            }
        });
        if let Some(out) = shown {
            if !st.win.maximized && !st.win.minimized {
                st.win.last = out.response.rect;
            }
        }
        shape_menu(ctx, &mut st);

        match action {
            Action::Close => {
                self.remix = None;
                return;
            }
            Action::Attach => {
                st.flush_rerender(true);
                self.remix_export = Some(export(&st, ExportAction::Attach, None));
                st.update_status("Exporting…");
            }
            Action::Save => {
                let dir = std::env::var_os("USERPROFILE")
                    .map(std::path::PathBuf::from)
                    .map(|p| p.join("Pictures").join("RustCord Remix"));
                match dir {
                    Some(dir) => {
                        st.flush_rerender(true);
                        self.remix_export = Some(export(&st, ExportAction::Save, Some(dir)));
                        st.update_status("Saving…");
                    }
                    None => self.toast("Couldn't find your Pictures folder.", true),
                }
            }
            Action::Copy => {
                st.flush_rerender(true);
                self.remix_export = Some(export(&st, ExportAction::Copy, None));
                st.update_status("Exporting…");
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

impl RemixState {
    /// Delete key: the selected object's layer, or the active layer when none is selected.
    fn delete_layer_key(&mut self) {
        let idx = self.selected_index().unwrap_or(self.active);
        self.remove_layer(idx);
    }
}

#[derive(Clone, Copy)]
enum BarIcon {
    Minimise,
    Maximise,
    Restore,
    Close,
}

fn bar_button(ui: &mut egui::Ui, icon: BarIcon, tip: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 24.0), Sense::click());
    let resp = resp.on_hover_text(tip);
    let p = ui.painter();
    if resp.hovered() {
        let fill = if matches!(icon, BarIcon::Close) { Color32::from_rgb(200, 60, 60) } else { Color32::from_gray(60) };
        p.rect_filled(rect, 4.0, fill);
    }
    let s = Stroke::new(1.2_f32, Color32::from_gray(220));
    let r = Rect::from_center_size(rect.center(), vec2(10.0, 10.0));
    match icon {
        BarIcon::Minimise => {
            p.line_segment([r.left_bottom(), r.right_bottom()], s);
        }
        BarIcon::Maximise => {
            p.rect_stroke(r, 0.0, s);
        }
        BarIcon::Restore => {
            p.rect_stroke(Rect::from_min_size(r.min + vec2(2.0, 0.0), vec2(8.0, 8.0)), 0.0, s);
            p.rect_stroke(Rect::from_min_size(r.min + vec2(0.0, 2.0), vec2(8.0, 8.0)), 0.0, s);
        }
        BarIcon::Close => {
            p.line_segment([r.left_top(), r.right_bottom()], s);
            p.line_segment([r.right_top(), r.left_bottom()], s);
        }
    }
    resp.clicked()
}

fn options_bar(ui: &mut egui::Ui, st: &mut RemixState) {
    match st.tool {
        RemixTool::Brush | RemixTool::Eraser | RemixTool::Highlighter => {
            ui.add(egui::Slider::new(&mut st.brush, 1.0..=80.0).text("Size"));
            ui.add(egui::Slider::new(&mut st.opacity, 0.05..=1.0).text("Opacity"));
        }
        RemixTool::Move => {
            let text = match st.selected_index() {
                Some(idx) => {
                    let (w, h) = px(st.layers[idx].rect);
                    format!("{}  {w}×{h}  (drag to move, handles to stretch, Delete removes)", st.layers[idx].label())
                }
                None => "Click a text, shape or sticker layer to select it.".into(),
            };
            ui.label(egui::RichText::new(text).color(Color32::GRAY));
        }
        RemixTool::Text => {
            let mut size = st.text_size;
            let resp = ui.add(egui::Slider::new(&mut size, 8.0..=200.0).text("Text size"));
            if resp.drag_started() {
                st.undo_for_selection();
            }
            if resp.changed() {
                st.set_text_size(size, resp.dragged());
            }
            if resp.drag_stopped() {
                st.rerender_selected();
            }
            let mut mono = st.mono;
            if ui.checkbox(&mut mono, "Code font").changed() {
                st.set_mono(mono);
            }
        }
        RemixTool::Shape => {
            let mut rounding = st.rounding;
            let resp = ui.add(egui::Slider::new(&mut rounding, 0.0..=1.0).text("Corner smoothing"));
            if resp.drag_started() {
                st.undo_for_selection();
            }
            if resp.changed() {
                st.set_rounding(rounding, resp.dragged());
            }
            if resp.drag_stopped() {
                st.rerender_selected();
            }
            ui.label(egui::RichText::new(format!("{} (right-click or hold for shapes)", st.shape.label())).color(Color32::GRAY));
        }
        RemixTool::Fill => {
            ui.add(egui::Slider::new(&mut st.fill_tolerance, 0..=128).text("Tolerance"));
            ui.add(egui::Slider::new(&mut st.opacity, 0.05..=1.0).text("Opacity"));
        }
        RemixTool::Crop => {
            let ready = st.crop_rect().is_some();
            if ui.add_enabled(ready, egui::Button::new("Apply crop")).on_hover_text("Enter").clicked() {
                st.apply_crop();
            }
            if ui.add_enabled(st.crop_a.is_some(), egui::Button::new("Cancel crop")).clicked() {
                st.crop_a = None;
                st.crop_b = None;
            }
            if ui.button("Reset image").on_hover_text("Restore the original and remove all edits").clicked() {
                st.reset_crop();
            }
            ui.label(egui::RichText::new("Drag on the image to select an area.").color(Color32::GRAY));
        }
        RemixTool::Dropper => {
            ui.label(egui::RichText::new("Click the image to pick its colour.").color(Color32::GRAY));
        }
        RemixTool::Emoji | RemixTool::Sticker => {
            ui.add(egui::Slider::new(&mut st.brush, 1.0..=80.0).text("Size"));
            ui.label(egui::RichText::new("Pick one on the right, then click the image to place it.").color(Color32::GRAY));
        }
    }
}

fn bottom_bar(ui: &mut egui::Ui, st: &mut RemixState, action: &mut Action) {
    let (w, h) = st.canvas;
    ui.label(egui::RichText::new(format!("{w}×{h}")).color(Color32::GRAY));
    ui.label(egui::RichText::new(&st.status).size(11.0).color(Color32::GRAY));
    ui.separator();
    egui::ComboBox::from_id_salt("remix_render").selected_text(if st.gpu { "GPU" } else { "CPU" }).show_ui(ui, |ui| {
        let mut gpu = st.gpu;
        ui.selectable_value(&mut gpu, true, "GPU").on_hover_text("Layers are drawn as separate textures; only changed areas upload.");
        ui.selectable_value(&mut gpu, false, "CPU").on_hover_text("The canvas is composited on the CPU; only changed areas upload.");
        if gpu != st.gpu {
            st.set_gpu(gpu);
        }
    });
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
    if ui.button("Copy").on_hover_text("Copy to clipboard").clicked() {
        *action = Action::Copy;
    }
    if ui.button("Attach").on_hover_text("Attach to the message and copy").clicked() {
        *action = Action::Attach;
    }
    if ui.button("Save").on_hover_text("Save to Pictures and copy").clicked() {
        *action = Action::Save;
    }
}

fn tools_panel(ui: &mut egui::Ui, st: &mut RemixState, t: &crate::style::Theme) {
    egui::ScrollArea::vertical()
        .drag_to_scroll(false)
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, false])
        .show(ui, |ui| {
        let gap = 8.0;
        ui.spacing_mut().item_spacing = vec2(gap, gap);
        let (cols, cell, pad) = grid_layout(ui.available_width(), gap);
        for row in TOOLS.chunks(cols) {
            ui.horizontal(|ui| {
                ui.add_space(pad);
                for (tool, tip) in row {
                    let resp = tool_button(ui, *tool, st.tool == *tool, t.accent, t.text_normal, tip, cell, &mut st.emoji_hover);
                    if *tool == RemixTool::Shape {
                        shape_button(ui, st, &resp);
                    }
                    if resp.clicked() {
                        st.tool = *tool;
                    }
                }
            });
        }
        ui.add_space(gap);
        for row in PALETTE.chunks(cols) {
            ui.horizontal(|ui| {
                ui.add_space(pad);
                for &color in row {
                    if swatch(ui, color, st.color == color, cell) {
                        st.set_color(color);
                    }
                }
            });
        }
        ui.add_space(gap);
        ui.horizontal(|ui| {
            ui.add_space(pad);
            ui.label(egui::RichText::new("Recent").size(11.0).color(Color32::GRAY));
        });
        let recent = st.recent.clone();
        for row in recent.chunks(cols) {
            ui.horizontal(|ui| {
                ui.add_space(pad);
                for &color in row {
                    if swatch(ui, color, st.color == color, cell) {
                        st.set_color(color);
                    }
                }
            });
        }
        ui.horizontal(|ui| {
            ui.add_space(pad);
            let width = (ui.available_width() - pad).max(40.0);
            ui.add_sized(vec2(width, 22.0), egui::TextEdit::singleline(&mut st.hex).hint_text("#RRGGBB"));
        });
        if let Some(color) = parse_hex(&st.hex) {
            st.set_color(color);
            st.hex.clear();
        }
    });
}

/// Right-click or hold on the shape tool to open the shape picker.
fn shape_button(ui: &egui::Ui, st: &mut RemixState, resp: &egui::Response) {
    let now = ui.input(|i| i.time);
    if resp.is_pointer_button_down_on() {
        let start = *st.shape_press.get_or_insert(now);
        if now - start > 0.35 && st.shape_menu.is_none() {
            st.shape_menu = Some(resp.rect.right_top());
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    } else {
        st.shape_press = None;
    }
    if resp.secondary_clicked() {
        st.shape_menu = Some(resp.rect.right_top());
    }
}

fn shape_menu(ctx: &egui::Context, st: &mut RemixState) {
    let Some(anchor) = st.shape_menu else { return };
    let area = egui::Area::new(egui::Id::new("remix_shapes")).order(egui::Order::Foreground).fixed_pos(anchor).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.set_width(180.0);
            ui.label(egui::RichText::new("Shapes").size(12.0).color(Color32::GRAY));
            ui.horizontal_wrapped(|ui| {
                if ui.button("Rectangle").clicked() {
                    st.tool = RemixTool::Shape;
                    st.undo_for_selection();
                    st.set_shape(ShapeKind::Rectangle);
                }
                if ui.button("Ellipse").clicked() {
                    st.tool = RemixTool::Shape;
                    st.undo_for_selection();
                    st.set_shape(ShapeKind::Ellipse);
                }
                if ui.button("Triangle").clicked() {
                    st.tool = RemixTool::Shape;
                    st.undo_for_selection();
                    st.set_shape(ShapeKind::Polygon { sides: 3 });
                }
                if ui.button("Polygon").clicked() {
                    st.tool = RemixTool::Shape;
                    st.undo_for_selection();
                    let sides = if let ShapeKind::Polygon { sides } = st.shape { sides } else { 5 };
                    st.set_shape(ShapeKind::Polygon { sides });
                }
                if ui.button("Star").clicked() {
                    st.tool = RemixTool::Shape;
                    st.undo_for_selection();
                    let (points, inner) = if let ShapeKind::Star { points, inner } = st.shape { (points, inner) } else { (5, 0.5) };
                    st.set_shape(ShapeKind::Star { points, inner });
                }
            });
            if let ShapeKind::Polygon { sides } = st.shape {
                let mut n = sides;
                let resp = ui.add(egui::Slider::new(&mut n, 3..=12).text("Corners"));
                if resp.drag_started() {
                    st.undo_for_selection();
                }
                if resp.changed() {
                    st.set_shape(ShapeKind::Polygon { sides: n });
                }
            }
            if let ShapeKind::Star { points, inner } = st.shape {
                let (mut n, mut i) = (points, inner);
                let r1 = ui.add(egui::Slider::new(&mut n, 3..=12).text("Points"));
                let r2 = ui.add(egui::Slider::new(&mut i, 0.1..=1.0).text("Inside out"));
                if r1.drag_started() || r2.drag_started() {
                    st.undo_for_selection();
                }
                if r1.changed() || r2.changed() {
                    st.set_shape(ShapeKind::Star { points: n, inner: i });
                }
            }
        });
    });
    let outside = ctx.input(|i| i.pointer.primary_pressed() && i.pointer.interact_pos().is_some_and(|p| !area.response.rect.contains(p)));
    if outside {
        st.shape_menu = None;
    }
}

fn right_panel(ui: &mut egui::Ui, st: &mut RemixState, stickers: &[(discord::model::Id, u8, String)]) {
    egui::ScrollArea::vertical().drag_to_scroll(false).auto_shrink([false, false]).show(ui, |ui| {
        let selected_text = st.selected_index().filter(|&i| matches!(st.layers[i].kind, Kind::Text { .. }));
        if let Some(i) = selected_text {
            let mut text = match &st.layers[i].kind {
                Kind::Text { text, .. } => text.clone(),
                _ => String::new(),
            };
            ui.label(egui::RichText::new("Selected text").size(12.0).color(Color32::GRAY));
            let resp = ui.add(egui::TextEdit::multiline(&mut text).desired_rows(3).desired_width(f32::INFINITY));
            if resp.gained_focus() {
                st.push_undo();
            }
            if resp.changed() {
                st.set_text(text);
            }
            if resp.lost_focus() {
                st.rerender_selected();
            }
            ui.separator();
        } else if st.tool == RemixTool::Text {
            ui.add(egui::TextEdit::multiline(&mut st.text).hint_text("Type, then click the image").desired_rows(3).desired_width(f32::INFINITY));
            ui.separator();
        }
        if st.tool == RemixTool::Emoji {
            ui.label(egui::RichText::new("Discord emoji").size(12.0).color(Color32::GRAY));
            let urls = emoji_urls();
            const COLS: usize = 8;
            let rows = urls.len().div_ceil(COLS);
            egui::ScrollArea::vertical().drag_to_scroll(false).id_salt("remix_emoji").max_height(220.0).show_rows(
                ui,
                28.0,
                rows,
                |ui, range| {
                    for row in range {
                        ui.horizontal(|ui| {
                            for i in row * COLS..(row * COLS + COLS).min(urls.len()) {
                                let url = &urls[i];
                                if ui.add(egui::ImageButton::new(egui::Image::new(url.clone()).fit_to_exact_size(vec2(24.0, 24.0)))).clicked() {
                                    fetch_stamp(st, url.clone(), false);
                                }
                            }
                        });
                    }
                },
            );
            ui.separator();
        }
        if st.tool == RemixTool::Sticker {
            ui.label(egui::RichText::new("Server stickers").size(12.0).color(Color32::GRAY));
            egui::ScrollArea::vertical().drag_to_scroll(false).id_salt("remix_stickers").max_height(220.0).show(ui, |ui| {
                for (id, format, name) in stickers {
                    if *format == 3 {
                        continue;
                    }
                    let Some(uri) = discord::model::Sticker::image_url(*id, *format, 160) else { continue };
                    let label = if name.is_empty() { "sticker".to_string() } else { name.clone() };
                    if ui.add(egui::ImageButton::new(egui::Image::new(uri.clone()).fit_to_exact_size(vec2(48.0, 48.0)))).on_hover_text(label).clicked() {
                        fetch_stamp(st, uri, true);
                    }
                }
            });
            ui.separator();
        }
        layers_list(ui, st);
    });
}

/// The layers list: visible rows, per-row delete, and hold-0.5s drag to reorder.
fn layers_list(ui: &mut egui::Ui, st: &mut RemixState) {
    st.layer_rows.clear();
    ui.label(egui::RichText::new("Layers").size(12.0).color(Color32::GRAY));
    ui.horizontal_wrapped(|ui| {
        if ui.small_button("Add").on_hover_text("Add a transparent layer above").clicked() {
            st.add_layer();
        }
        if ui.small_button("Up").on_hover_text("Move up").clicked() {
            st.move_active(true);
        }
        if ui.small_button("Down").on_hover_text("Move down").clicked() {
            st.move_active(false);
        }
        if ui.small_button("Merge").on_hover_text("Merge this layer down into the pixel layer below").clicked() {
            st.merge_down();
        }
    });
    for i in (0..st.layers.len()).rev() {
        layer_row(ui, st, i);
    }
    settle_layer_drag(ui, st);
}

fn layer_row(ui: &mut egui::Ui, st: &mut RemixState, i: usize) {
    if i >= st.layers.len() {
        return;
    }
    let rev = st.layers[i].rev;
    // Rebuild the 28px preview only when the layer changed; this used to
    // resample every layer and upload every thumbnail, every frame.
    let stale = st.layers[i].thumb.as_ref().map_or(true, |(_, at)| *at != rev);
    if stale {
        let image = thumb_image(&st.layers[i]);
        let layer = &mut st.layers[i];
        if let Some((tex, at)) = layer.thumb.as_mut() {
            tex.set(image, egui::TextureOptions::LINEAR);
            *at = rev;
        } else {
            let tex = ui.ctx().load_texture("remix-thumb", image, egui::TextureOptions::LINEAR);
            layer.thumb = Some((tex, rev));
        }
    }
    let layer = &mut st.layers[i];
    let size = layer.thumb.as_ref().map_or([1, 1], |(t, _)| t.size());
    let thumb_id = layer.thumb.as_ref().map(|(t, _)| t.id());
    let visible = layer.visible;
    let icon = layer.icon();
    let label = layer.label();
    let Some(thumb_id) = thumb_id else { return };
    let row = ui.horizontal(|ui| {
        let mut shown = visible;
        if ui.add(egui::Checkbox::without_text(&mut shown)).on_hover_text("Visible").changed() {
            st.set_visible(i, shown);
        }
        let (thumb_rect, thumb_resp) = ui.allocate_exact_size(vec2(32.0, 32.0), Sense::click_and_drag());
        let p = ui.painter();
        p.rect_filled(thumb_rect, 3.0, Color32::from_gray(235));
        let tr = Rect::from_center_size(thumb_rect.center(), vec2(size[0] as f32, size[1] as f32));
        p.image(thumb_id, tr, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        p.rect_stroke(thumb_rect, 3.0, Stroke::new(1.0_f32, Color32::from_gray(90)));
        let (icon_rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        paint_icon(ui.painter(), icon_rect, icon);
        let width = (ui.available_width() - 30.0).max(20.0);
        let label_resp = layer_label(ui, &label, st.active == i, width);
        if label_resp.clicked() {
            st.select_layer(i);
        }
        let delete = ui.small_button("x").on_hover_text("Delete this layer").clicked();
        // A press here starts the 0.3s hold that turns into a reorder drag.
        let held = thumb_resp.is_pointer_button_down_on() || label_resp.is_pointer_button_down_on();
        (held, delete)
    });
    let (held, delete) = row.inner;
    if delete {
        // Removed rows shift the indices of the ones already drawn; next frame rebuilds the list.
        st.layer_rows.clear();
        st.remove_layer(i);
        return;
    }
    if held && st.layer_press.is_none() && !ui.ctx().input(|i| i.pointer.any_released()) {
        let now = ui.input(|i| i.time);
        st.layer_press = Some((st.layers[i].id, now));
    }
    st.layer_rows.push((i, row.response.rect));
}

fn layer_label(ui: &mut egui::Ui, text: &str, selected: bool, width: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(width, 24.0), Sense::click_and_drag());
    let fill = if selected {
        Some(ui.visuals().selection.bg_fill)
    } else if resp.hovered() {
        Some(Color32::from_gray(58))
    } else {
        None
    };
    let p = ui.painter();
    if let Some(fill) = fill {
        p.rect_filled(rect, 3.0, fill);
    }
    p.text(rect.left_center() + vec2(4.0, 0.0), egui::Align2::LEFT_CENTER, text, egui::FontId::proportional(13.0), ui.visuals().text_color());
    resp
}

fn settle_layer_drag(ui: &egui::Ui, st: &mut RemixState) {
    let (now, pointer, down) = ui.input(|i| (i.time, i.pointer.interact_pos(), i.pointer.primary_down()));
    if let Some((id, start)) = st.layer_press {
        if st.layer_drag.is_none() && down && now - start > 0.3 {
            st.layer_drag = Some(id);
            st.layer_lift = Some(now);
            if let Some(idx) = st.layer_index(id) {
                st.select_layer(idx);
            }
        }
    }
    if let Some(id) = st.layer_drag {
        let span = st.layer_rows.iter().map(|(_, r)| *r).reduce(|a, b| a.union(b));
        st.layer_drop = pointer.filter(|p| span.is_some_and(|s| s.contains(*p))).map(|p| {
            let mut gap = st.layer_rows.len();
            for (k, (_, r)) in st.layer_rows.iter().enumerate() {
                if p.y < r.center().y {
                    gap = k;
                    break;
                }
            }
            gap
        });
        if let Some(gap) = st.layer_drop {
            if let (Some((_, first)), Some((_, last))) = (st.layer_rows.first(), st.layer_rows.last()) {
                // A line in the gap the layer will land in, like a text caret.
                let y = st.layer_rows.get(gap).map(|(_, r)| r.top()).unwrap_or(last.bottom());
                let line = Rect::from_min_max(Pos2::new(first.left(), y - 1.5), Pos2::new(first.right(), y + 1.5));
                ui.painter().rect_filled(line, 1.5, ui.visuals().selection.bg_fill);
            }
        }
        if let (Some(p), Some(idx)) = (pointer, st.layer_index(id)) {
            let lift = st.layer_lift.unwrap_or(now);
            let animate = !super::REDUCED_MOTION.load(std::sync::atomic::Ordering::Relaxed);
            let t = ((now - lift) / 0.16).clamp(0.0, 1.0) as f32;
            if animate && t < 1.0 {
                ui.ctx().request_repaint();
            }
            // Pick-up pop: overshoots 1.13 then settles at 1.05 while the card sits slightly high.
            let pop = if animate { (1.0 - t).powi(2) } else { 0.0 };
            let scale = 1.05 + 0.13 * pop;
            let galley = ui.painter().layout_no_wrap(st.layers[idx].label(), egui::FontId::proportional(13.0 * scale), Color32::WHITE);
            let pad = vec2(10.0, 7.0) * scale;
            let size = galley.size() + pad * 2.0;
            let dir = if p.x + size.x + 24.0 > ui.clip_rect().right() { -1.0 } else { 1.0 };
            let center = p + vec2(dir * (12.0 + size.x * 0.5), -10.0 - size.y * 0.5 - 10.0 * pop);
            let rect = Rect::from_center_size(center, size);
            let painter = ui.painter();
            painter.rect_filled(rect.translate(vec2(2.0, 3.0)), 6.0 * scale, Color32::from_black_alpha(90));
            painter.rect_filled(rect, 6.0 * scale, Color32::from_black_alpha(230));
            painter.rect_stroke(rect, 6.0 * scale, Stroke::new(1.5_f32, ui.visuals().selection.bg_fill));
            painter.galley(rect.min + pad, galley, Color32::WHITE);
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        if !down {
            if let (Some(from), Some(gap)) = (st.layer_index(id), st.layer_drop) {
                st.move_layer_to_gap(from, gap);
            }
        }
    }
    if !down {
        st.layer_press = None;
        st.layer_drag = None;
        st.layer_lift = None;
        st.layer_drop = None;
    }
}

fn paint_icon(p: &egui::Painter, r: Rect, icon: LayerIcon) {
    let c = Color32::from_gray(190);
    let s = Stroke::new(1.3_f32, c);
    match icon {
        LayerIcon::Brush => {
            p.line_segment([r.left_bottom(), r.right_top()], Stroke::new(2.5_f32, c));
            p.circle_filled(r.right_top(), 2.0, c);
        }
        LayerIcon::Text => {
            p.text(r.center(), egui::Align2::CENTER_CENTER, "T", egui::FontId::proportional(13.0), c);
        }
        LayerIcon::Shape(kind) => {
            let pts: Vec<Pos2> = raster::shape_outline(kind, 0.0, r.width(), r.height()).into_iter().map(|q| r.min + q.to_vec2()).collect();
            p.add(egui::Shape::closed_line(pts, s));
        }
        LayerIcon::Emoji => {
            p.circle_stroke(r.center(), 6.5, s);
            p.circle_filled(r.center() + vec2(-2.5, -1.5), 1.0, c);
            p.circle_filled(r.center() + vec2(2.5, -1.5), 1.0, c);
        }
        LayerIcon::Sticker => {
            p.rect_stroke(r.shrink(2.0), 3.0, s);
        }
    }
}

fn canvas(ui: &mut egui::Ui, st: &mut RemixState, ctx: &egui::Context) {
    let (canvas_rect, resp) = ui.allocate_exact_size(ui.available_size(), Sense::click_and_drag());
    let painter = ui.painter_at(canvas_rect);
    let (cw, ch) = st.canvas;
    let fit = (canvas_rect.width() / cw as f32).min(canvas_rect.height() / ch as f32).max(0.01);
    let scale = fit * st.zoom;
    let image_rect = Rect::from_center_size(canvas_rect.center() + st.pan, vec2(cw as f32, ch as f32) * scale);
    let to_image = |p: Pos2| Pos2::new((p.x - image_rect.min.x) / scale, (p.y - image_rect.min.y) / scale);
    let to_screen = |p: Pos2| image_rect.min + p.to_vec2() * scale;

    let (space, primary_down, primary_pressed, delta) = ctx.input(|i| {
        (i.key_down(egui::Key::Space), i.pointer.primary_down(), i.pointer.primary_pressed(), i.pointer.delta())
    });
    // Latch the pan on the press: focus changes mid-drag must not end it.
    if space && primary_pressed && resp.hovered() {
        st.pan_drag = true;
    }
    if !primary_down {
        st.pan_drag = false;
    }
    let panning = st.pan_drag || resp.dragged_by(egui::PointerButton::Middle);
    if panning {
        ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    } else if space && resp.hovered() {
        ctx.set_cursor_icon(egui::CursorIcon::Grab);
    }
    if panning {
        st.pan += delta;
    }
    let (wheel, modifiers, hover) = ui.input(|i| (i.raw_scroll_delta, i.modifiers, i.pointer.hover_pos()));
    if resp.hovered() && wheel != Vec2::ZERO {
        if modifiers.ctrl || modifiers.alt || modifiers.shift {
            let old = st.zoom;
            let next = (old * (wheel.y * 0.001).exp()).clamp(0.1, 12.0);
            if let Some(p) = hover {
                let rel = p - canvas_rect.center();
                st.pan = rel - (rel - st.pan) * (next / old);
            }
            st.zoom = next;
        } else {
            st.pan += wheel;
        }
    }

    st.sync(ctx);
    painter.rect_filled(canvas_rect, 4.0, Color32::from_rgb(30, 31, 34));
    let view = image_rect.intersect(canvas_rect);
    if view.is_positive() {
        // One repeating texture instead of thousands of per-frame rectangles:
        // a 2×2 checker of 10px squares, so two cells are 20px.
        if st.checker.is_none() {
            let options = egui::TextureOptions {
                magnification: egui::TextureFilter::Nearest,
                minification: egui::TextureFilter::Nearest,
                wrap_mode: egui::TextureWrapMode::Repeat,
                ..Default::default()
            };
            st.checker = Some(ctx.load_texture("remix-checker", checker_image(), options));
        }
        if let Some(tex) = &st.checker {
            let cell = 20.0;
            let uv = Rect::from_min_max(
                ((view.min - image_rect.min) / cell).to_pos2(),
                ((view.max - image_rect.min) / cell).to_pos2(),
            );
            painter.image(tex.id(), view, uv, Color32::WHITE);
        }
    }
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    if st.gpu {
        for layer in st.layers.iter().filter(|l| l.visible) {
            if let Some(tex) = &layer.tex {
                painter.image(tex.id(), Rect::from_min_size(to_screen(layer.rect.min), layer.rect.size() * scale), uv, Color32::WHITE);
            }
        }
    } else if let Some(tex) = &st.canvas_tex {
        painter.image(tex.id(), image_rect, uv, Color32::WHITE);
    }

    let hand = space || panning;
    let pointer = resp.interact_pointer_pos().map(to_image);
    if !hand {
        let pressed = resp.hovered() && ctx.input(|i| i.pointer.primary_pressed());
        tool_input(st, ctx, &resp, pointer, pressed, scale);
    }

    if st.tool == RemixTool::Crop {
        if let Some((x, y, w, h)) = st.crop_rect() {
            let r = Rect::from_min_size(to_screen(Pos2::new(x as f32, y as f32)), vec2(w as f32, h as f32) * scale);
            let dark = Color32::from_black_alpha(120);
            painter.rect_filled(Rect::from_min_max(image_rect.min, Pos2::new(image_rect.max.x, r.min.y)), 0.0, dark);
            painter.rect_filled(Rect::from_min_max(Pos2::new(image_rect.min.x, r.max.y), image_rect.max), 0.0, dark);
            painter.rect_filled(Rect::from_min_max(Pos2::new(image_rect.min.x, r.min.y), Pos2::new(r.min.x, r.max.y)), 0.0, dark);
            painter.rect_filled(Rect::from_min_max(Pos2::new(r.max.x, r.min.y), Pos2::new(image_rect.max.x, r.max.y)), 0.0, dark);
            painter.rect_stroke(r, 0.0, Stroke::new(2.0_f32, Color32::WHITE));
        }
    }
    if let (Some(start), Some(p)) = (st.shape_start, pointer) {
        let r = if (p - start).length() < 4.0 { Rect::from_center_size(start, vec2(120.0, 120.0)) } else { Rect::from_two_pos(start, p) };
        let pts: Vec<Pos2> = raster::shape_outline(st.shape, st.rounding, r.width(), r.height()).into_iter().map(|q| to_screen(r.min + q.to_vec2())).collect();
        painter.add(egui::Shape::closed_line(pts, Stroke::new(1.5_f32, st.color)));
    }
    if let Some(idx) = st.selected_index() {
        let r = st.layers[idx].rect;
        let sr = Rect::from_min_max(to_screen(r.min), to_screen(r.max));
        painter.rect_stroke(sr, 0.0, Stroke::new(1.0_f32, Color32::from_rgb(120, 170, 255)));
        for edges in HANDLES {
            let c = to_screen(handle_pos(r, edges));
            let hr = Rect::from_center_size(c, vec2(7.0, 7.0));
            painter.rect(hr, 1.0, Color32::WHITE, Stroke::new(1.0_f32, Color32::from_gray(40)));
        }
    }
    if matches!(st.tool, RemixTool::Brush | RemixTool::Eraser | RemixTool::Highlighter) && resp.hovered() && !hand {
        ctx.set_cursor_icon(egui::CursorIcon::None);
        if let Some(p) = resp.hover_pos() {
            let r = (st.brush * scale * 0.5).max(1.0);
            painter.circle_stroke(p, r + 0.5, Stroke::new(1.0_f32, Color32::BLACK));
            painter.circle_stroke(p, r, Stroke::new(1.0_f32, Color32::WHITE));
        }
    }
}

fn tool_input(st: &mut RemixState, ctx: &egui::Context, resp: &egui::Response, pointer: Option<Pos2>, pressed: bool, scale: f32) {
    let alpha = (st.opacity * 255.0) as u8;
    match st.tool {
        RemixTool::Move | RemixTool::Text => {
            object_grab(st, resp, pointer, pressed, scale);
            if st.tool == RemixTool::Text && resp.clicked() {
                if let Some(p) = pointer {
                    if st.object_at(p).is_none() {
                        st.add_text(p);
                    }
                }
            }
        }
        RemixTool::Brush | RemixTool::Eraser | RemixTool::Highlighter => {
            let erase = st.tool == RemixTool::Eraser;
            let paint_alpha = if st.tool == RemixTool::Highlighter { (st.opacity * 115.0) as u8 } else { alpha };
            if resp.is_pointer_button_down_on() {
                if let Some(p) = pointer {
                    let last = st.drag;
                    match last {
                        None => {
                            st.begin_paint();
                            let from = if ctx.input(|i| i.modifiers.shift) { st.line_anchor.unwrap_or(p) } else { p };
                            st.stroke(from, p, erase, paint_alpha);
                        }
                        Some(last) => st.stroke(last, p, erase, paint_alpha),
                    }
                    st.drag = Some(p);
                }
            } else if let Some(last) = st.drag.take() {
                st.line_anchor = Some(last);
            }
        }
        RemixTool::Crop => {
            if resp.is_pointer_button_down_on() {
                if let Some(p) = pointer {
                    if st.drag.is_none() {
                        st.crop_a = Some(p);
                    }
                    st.drag = Some(p);
                    st.crop_b = Some(p);
                }
            } else {
                st.drag = None;
            }
        }
        RemixTool::Shape => {
            if pressed {
                st.shape_start = pointer;
            }
            if !resp.is_pointer_button_down_on() {
                if let Some(start) = st.shape_start.take() {
                    let end = pointer.unwrap_or(start);
                    let rect = if (end - start).length() < 4.0 { Rect::from_center_size(start, vec2(120.0, 120.0)) } else { Rect::from_two_pos(start, end) };
                    st.add_shape(rect);
                }
            }
        }
        RemixTool::Fill => {
            if resp.clicked() {
                if let Some(p) = pointer {
                    st.begin_paint();
                    let tolerance = st.fill_tolerance;
                    st.fill(p, tolerance, alpha);
                }
            }
        }
        RemixTool::Dropper => {
            if resp.clicked() {
                if let Some(p) = pointer {
                    if let Some(color) = st.pixel_at(p) {
                        st.pick_color(color);
                    }
                }
            }
        }
        RemixTool::Emoji | RemixTool::Sticker => {
            if resp.clicked() {
                if let Some(p) = pointer {
                    st.place_stamp(p);
                }
            }
        }
    }
}

/// Select, move and stretch objects. A press on a handle stretches; a press inside moves.
fn object_grab(st: &mut RemixState, resp: &egui::Response, pointer: Option<Pos2>, pressed: bool, scale: f32) {
    let Some(p) = pointer else { return };
    if pressed {
        st.grab = None;
        let tol = HANDLE_PX / scale;
        let hit = match st.selected_index() {
            Some(idx) => {
                let r = st.layers[idx].rect;
                match HANDLES.iter().find(|edges| handle_pos(r, **edges).distance(p) <= tol) {
                    Some(edges) => Some((idx, *edges, r)),
                    None if r.contains(p) => Some((idx, [false; 4], r)),
                    None => None,
                }
            }
            None => None,
        };
        let hit = hit.or_else(|| st.object_at(p).map(|idx| (idx, [false; 4], st.layers[idx].rect)));
        match hit {
            Some((idx, edges, rect)) => {
                st.select_layer(idx);
                st.grab = Some(Grab { id: st.layers[idx].id, edges, start: rect, pointer: p, pushed: false });
            }
            None => st.selected = None,
        }
    }
    if let Some(g) = st.grab {
        if resp.is_pointer_button_down_on() {
            let moved = p - g.pointer;
            let any_move = moved != Vec2::ZERO;
            if any_move && !g.pushed {
                st.push_undo();
            }
            st.grab = Some(Grab { pushed: g.pushed || any_move, ..g });
            if let Some(idx) = st.layer_index(g.id) {
                let rect = resized(g.start, &g, moved);
                // Scale the existing raster while the pointer moves; the
                // object re-renders once when the stretch ends.
                st.set_rect_live(idx, rect);
            }
        } else {
            if let Some(idx) = st.layer_index(g.id) {
                st.sync_raster(idx);
            }
            st.grab = None;
        }
    }
}

fn tool_button(
    ui: &mut egui::Ui,
    tool: RemixTool,
    selected: bool,
    accent: Color32,
    text: Color32,
    tip: &str,
    size: f32,
    emoji_hover: &mut Option<&'static str>,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let resp = resp.on_hover_text(tip);
    let p = ui.painter();
    if selected || resp.hovered() {
        p.rect_filled(rect, 6.0, if selected { accent.gamma_multiply(0.28) } else { Color32::from_gray(60) });
    }
    let border = if selected {
        Stroke::new(1.2_f32, accent)
    } else if resp.hovered() {
        Stroke::new(1.0_f32, Color32::from_gray(105))
    } else {
        Stroke::new(1.0_f32, Color32::from_gray(62))
    };
    p.rect_stroke(rect.shrink(0.5), 5.5, border);
    let c = if selected { accent } else { text };
    let r = Rect::from_center_size(rect.center(), vec2(20.0, 20.0));
    let s = Stroke::new(1.6_f32, c);
    let cxy = r.center();
    match tool {
        RemixTool::Move => {
            let (h, w) = (3.2, 2.4);
            p.line_segment([Pos2::new(cxy.x, r.top()), Pos2::new(cxy.x, r.bottom())], s);
            p.line_segment([Pos2::new(r.left(), cxy.y), Pos2::new(r.right(), cxy.y)], s);
            for (tip, dx, dy) in [
                (Pos2::new(cxy.x, r.top()), -w, h),
                (Pos2::new(cxy.x, r.top()), w, h),
                (Pos2::new(cxy.x, r.bottom()), -w, -h),
                (Pos2::new(cxy.x, r.bottom()), w, -h),
                (Pos2::new(r.left(), cxy.y), h, -w),
                (Pos2::new(r.left(), cxy.y), h, w),
                (Pos2::new(r.right(), cxy.y), -h, -w),
                (Pos2::new(r.right(), cxy.y), -h, w),
            ] {
                p.line_segment([tip, tip + vec2(dx, dy)], s);
            }
        }
        RemixTool::Brush => {
            let dir = vec2(0.707, -0.707);
            let perp = vec2(0.707, 0.707);
            let tip = Pos2::new(r.right() - 2.5, r.top() + 2.5);
            let base = tip - dir * 6.5;
            p.add(egui::Shape::convex_polygon(
                vec![tip + perp * 1.8, base + perp * 3.2, base - perp * 3.2, tip - perp * 1.8],
                c,
                Stroke::NONE,
            ));
            p.line_segment([base - perp * 3.6, base + perp * 3.6], Stroke::new(1.6_f32, c));
            p.line_segment([base - dir * 1.5, Pos2::new(r.left() + 2.5, r.bottom() - 2.0)], Stroke::new(2.4_f32, c));
        }
        RemixTool::Eraser => {
            let along = vec2(0.707, -0.707) * 6.2;
            let across = vec2(0.707, 0.707) * 2.8;
            p.add(egui::Shape::convex_polygon(
                vec![cxy + along + across, cxy + along - across, cxy - along - across, cxy - along + across],
                Color32::TRANSPARENT,
                s,
            ));
            p.line_segment([cxy + across, cxy - across], s);
        }
        RemixTool::Highlighter => {
            let dir = vec2(0.707, -0.707);
            let perp = vec2(0.707, 0.707);
            p.line_segment(
                [Pos2::new(r.left() + 1.0, r.bottom() - 2.5), Pos2::new(r.right() - 1.0, r.bottom() - 2.5)],
                Stroke::new(3.0_f32, c.gamma_multiply(0.30)),
            );
            let tip = Pos2::new(r.left() + 5.0, r.bottom() - 6.0);
            let end = tip - dir * 9.0;
            p.line_segment([tip, end], Stroke::new(4.6_f32, c.gamma_multiply(0.65)));
            p.line_segment([tip - perp * 3.0, tip + perp * 3.0], Stroke::new(1.6_f32, c));
            p.line_segment([end - perp * 2.2, end + perp * 2.2], Stroke::new(1.6_f32, c));
        }
        RemixTool::Text => {
            p.text(cxy, egui::Align2::CENTER_CENTER, "T", egui::FontId::proportional(19.0), c);
        }
        RemixTool::Crop => {
            let (l, t, rr, b) = (r.left() + 2.0, r.top() + 2.0, r.right() - 2.0, r.bottom() - 2.0);
            p.add(egui::Shape::line(
                vec![Pos2::new(l + 4.0, t), Pos2::new(l + 4.0, b - 4.0), Pos2::new(rr, b - 4.0)],
                s,
            ));
            p.add(egui::Shape::line(
                vec![Pos2::new(l, t + 4.0), Pos2::new(rr - 4.0, t + 4.0), Pos2::new(rr - 4.0, b)],
                s,
            ));
        }
        RemixTool::Shape => {
            p.rect_stroke(r.shrink(1.0), 1.5, s);
            p.rect_filled(Rect::from_center_size(Pos2::new(r.right() - 2.0, r.bottom() - 2.0), vec2(3.6, 3.6)), 0.5, c);
        }
        RemixTool::Fill => {
            let brim_l = Pos2::new(r.left() + 3.5, r.top() + 7.0);
            let brim_r = Pos2::new(r.right() - 3.5, r.top() + 7.0);
            let bot_l = Pos2::new(r.left() + 6.0, r.bottom() - 3.0);
            let bot_r = Pos2::new(r.right() - 6.0, r.bottom() - 3.0);
            p.add(egui::Shape::convex_polygon(
                vec![brim_l + vec2(0.0, 2.0), brim_r + vec2(0.0, 2.0), bot_r, bot_l],
                c.gamma_multiply(0.22),
                Stroke::NONE,
            ));
            p.add(egui::Shape::line(vec![brim_l, bot_l, bot_r, brim_r], s));
            p.add(egui::Shape::line(
                vec![brim_l, Pos2::new(cxy.x, r.top() + 1.0), brim_r],
                Stroke::new(1.4_f32, c),
            ));
            p.circle_filled(Pos2::new(r.right() - 2.5, r.bottom() - 3.0), 1.9, c);
        }
        RemixTool::Dropper => {
            let tip = Pos2::new(r.left() + 2.0, r.bottom() - 2.0);
            let top = Pos2::new(r.right() - 4.0, r.top() + 4.0);
            p.line_segment([tip, top], Stroke::new(2.2_f32, c));
            p.circle_filled(top, 2.7, c);
            let d = (top - tip).normalized();
            let n = vec2(-d.y, d.x);
            let mid = tip + d * 7.0;
            p.line_segment([mid - n * 2.0, mid + n * 2.0], Stroke::new(1.4_f32, c));
            p.line_segment([tip, tip + d * 2.2], Stroke::new(3.4_f32, c));
        }
        RemixTool::Emoji => {
            if resp.hovered() {
                if emoji_hover.is_none() {
                    *emoji_hover = Some(random_emoji((ui.input(|i| i.time) * 1000.0) as u64));
                }
                if let Some(emoji) = *emoji_hover {
                    let box_size = (size * 0.66).clamp(16.0, 24.0);
                    let at = Rect::from_center_size(cxy, vec2(box_size, box_size));
                    egui::Image::new(crate::emoji::twemoji_url(emoji)).fit_to_exact_size(at.size()).paint_at(ui, at);
                }
            } else {
                *emoji_hover = None;
                p.circle_stroke(cxy, 8.0, s);
                p.circle_filled(cxy + vec2(-3.0, -2.0), 1.3, c);
                p.circle_filled(cxy + vec2(3.0, -2.0), 1.3, c);
                p.add(egui::Shape::line(
                    vec![cxy + vec2(-4.0, 2.5), cxy + vec2(0.0, 5.0), cxy + vec2(4.0, 2.5)],
                    s,
                ));
            }
        }
        RemixTool::Sticker => {
            let r = r.shrink(1.0);
            p.rect_stroke(r, 3.0, s);
            p.add(egui::Shape::line(
                vec![
                    Pos2::new(r.right() - 7.0, r.bottom()),
                    Pos2::new(r.right(), r.bottom() - 7.0),
                    Pos2::new(r.right() - 7.0, r.bottom() - 7.0),
                    Pos2::new(r.right() - 7.0, r.bottom()),
                ],
                s,
            ));
        }
    }
    resp
}

/// Every picker emoji's image URL, built once (the grid used to format 320
/// URLs on every frame).
fn emoji_urls() -> &'static Vec<String> {
    use std::sync::OnceLock;
    static URLS: OnceLock<Vec<String>> = OnceLock::new();
    URLS.get_or_init(|| {
        let mut out = Vec::new();
        for (_, emojis) in crate::emoji_data::CATEGORIES.iter() {
            for (emoji, _) in emojis.iter().take(40) {
                out.push(crate::emoji::twemoji_url(emoji));
            }
        }
        out
    })
}

/// A hover emoji, picked from the same lists as the emoji picker.
fn random_emoji(seed: u64) -> &'static str {
    let total: usize = crate::emoji_data::CATEGORIES.iter().map(|(_, list)| list.len()).sum();
    if total == 0 {
        return "🙂";
    }
    let mut pick = seed as usize % total;
    for (_, list) in crate::emoji_data::CATEGORIES {
        if pick < list.len() {
            return list[pick].0;
        }
        pick -= list.len();
    }
    "🙂"
}


fn swatch(ui: &mut egui::Ui, color: Color32, selected: bool, size: f32) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::click());
    let stroke = if selected { Stroke::new(2.0_f32, Color32::WHITE) } else { Stroke::new(1.0_f32, Color32::from_gray(80)) };
    ui.painter().rect(rect, 4.0, color, stroke);
    resp.clicked()
}

/// Columns, cell size and side padding for a grid with the same gap on every
/// edge and between cells, filling the panel width.
fn grid_layout(avail: f32, gap: f32) -> (usize, f32, f32) {
    let usable = (avail - 2.0 * gap).max(26.0);
    let cols = (((usable + gap) / (26.0 + gap)).floor() as usize).clamp(1, 4);
    let cell = ((usable - (cols - 1) as f32 * gap) / cols as f32).clamp(26.0, 40.0);
    let pad = ((avail - (cols as f32 * cell + (cols - 1) as f32 * gap)) * 0.5).max(0.0);
    (cols, cell, pad)
}

fn color_image(image: &RgbaImage) -> egui::ColorImage {
    egui::ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], image.as_raw())
}

/// What a finished export should do with itself.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ExportAction {
    Attach,
    Save,
    Copy,
}

/// A finished encode, made on a worker so Copy/Attach/Save never freeze the UI.
pub struct Exported {
    pub action: ExportAction,
    pub channel: discord::model::Id,
    pub name: String,
    pub bytes: Vec<u8>,
    /// The unscaled composite, for the clipboard.
    pub pixels: RgbaImage,
    /// `Save` only: whether the file was written.
    pub saved: Option<Result<(), String>>,
}

/// The pixels an export needs, shared with the worker (rasters are `Arc`s).
struct ExportParts {
    layers: Vec<(Arc<RgbaImage>, Rect, bool)>,
    canvas: (u32, u32),
    name: String,
    format: usize,
    scale: usize,
    quality: u8,
}

fn export_parts(st: &RemixState) -> ExportParts {
    ExportParts {
        layers: st.layers.iter().map(|l| (Arc::clone(&l.raster), l.rect, l.visible)).collect(),
        canvas: st.canvas,
        name: st.name.clone(),
        format: st.format,
        scale: st.scale,
        quality: st.quality,
    }
}

fn compose_parts(parts: &ExportParts) -> RgbaImage {
    let (w, h) = parts.canvas;
    let mut out = RgbaImage::new(w, h);
    for (raster, rect, visible) in &parts.layers {
        if *visible {
            blit(&mut out, raster.as_ref(), rect.min.x.round() as i64, rect.min.y.round() as i64);
        }
    }
    out
}

/// Encode `composed` for the chosen format and scale. Pure: the worker and the
/// tests both call it.
fn encode_parts(parts: &ExportParts, composed: &RgbaImage) -> Result<(String, Vec<u8>), String> {
    let factor = SCALES[parts.scale].1;
    let image = if (factor - 1.0).abs() < 0.001 {
        composed.clone()
    } else {
        image::imageops::resize(
            composed,
            ((composed.width() as f32 * factor) as u32).max(1),
            ((composed.height() as f32 * factor) as u32).max(1),
            image::imageops::FilterType::Lanczos3,
        )
    };
    let stem = std::path::Path::new(&parts.name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "remix".into());
    let ext = FORMATS[parts.format].1;
    let name = format!("{stem}-remix.{ext}");
    let mut out = Vec::new();
    match parts.format {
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
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, parts.quality)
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

#[cfg(test)]
fn encode(st: &RemixState) -> Result<(String, Vec<u8>), String> {
    encode_parts(&export_parts(st), &st.composed())
}

/// Compose and encode on a worker thread; `remix_tick` finishes the job.
fn export(st: &RemixState, action: ExportAction, dir: Option<std::path::PathBuf>) -> Receiver<Result<Exported, String>> {
    let parts = export_parts(st);
    let channel = st.channel;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = (|| -> Result<Exported, String> {
            let composed = compose_parts(&parts);
            let (name, bytes) = encode_parts(&parts, &composed)?;
            let saved = dir.map(|dir| {
                std::fs::create_dir_all(&dir)
                    .and_then(|_| std::fs::write(dir.join(&name), &bytes))
                    .map_err(|e| e.to_string())
            });
            Ok(Exported { action, channel, name, bytes, pixels: composed, saved })
        })();
        let _ = tx.send(result);
    });
    rx
}

fn fit(image: RgbaImage) -> RgbaImage {
    let (w, h) = image.dimensions();
    if w <= MAX_SIDE && h <= MAX_SIDE {
        return image;
    }
    let scale = (MAX_SIDE as f32 / w.max(h) as f32).min(1.0);
    image::imageops::resize(&image, ((w as f32 * scale) as u32).max(1), ((h as f32 * scale) as u32).max(1), image::imageops::FilterType::Lanczos3)
}

fn parse_hex(text: &str) -> Option<Color32> {
    let s = text.trim().trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    let v = u32::from_str_radix(s, 16).ok()?;
    Some(Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8))
}

fn fetch_stamp(st: &mut RemixState, url: String, sticker: bool) {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = reqwest::blocking::get(url)
            .map_err(|e| e.to_string())
            .and_then(|r| r.error_for_status().map_err(|e| e.to_string()))
            .and_then(|r| r.bytes().map_err(|e| e.to_string()))
            .and_then(|bytes| image::load_from_memory(&bytes).map_err(|e| e.to_string()))
            .map(|image| (Arc::new(image.to_rgba8()), sticker));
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

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> RemixState {
        RemixState::new(discord::model::Id(1), "test.png".into(), RgbaImage::new(8, 8))
    }

    /// One press-and-release at a point, as the brush sees it.
    fn dab(st: &mut RemixState, x: f32, y: f32, erase: bool, alpha: u8) {
        st.begin_paint();
        st.stroke(Pos2::new(x, y), Pos2::new(x, y), erase, alpha);
    }

    fn px_at(st: &RemixState, x: u32, y: u32) -> [u8; 4] {
        st.layers[st.active].raster.get_pixel(x, y).0
    }

    #[test]
    fn layers_stack_compose_and_merge() {
        let mut st = state();
        st.color = Color32::from_rgb(255, 0, 0);
        dab(&mut st, 1.0, 1.0, false, 255);
        st.add_layer();
        assert_eq!(st.layers.len(), 2);
        assert_eq!(st.active, 1);
        st.color = Color32::from_rgb(0, 0, 255);
        dab(&mut st, 5.0, 5.0, false, 255);
        assert_eq!(px_at(&st, 5, 5)[2], 255);
        st.layers[1].visible = false;
        assert_eq!(st.composed().get_pixel(5, 5)[3], 0);
        st.layers[1].visible = true;
        assert_eq!(st.composed().get_pixel(5, 5)[3], 255);
        st.merge_down();
        assert_eq!(st.layers.len(), 1);
        assert_eq!(st.active, 0);
        assert_eq!(px_at(&st, 5, 5)[2], 255);
        st.undo();
        assert_eq!(st.layers.len(), 2);
    }

    #[test]
    fn brush_and_undo_redo_restore_pixels() {
        let mut st = state();
        dab(&mut st, 2.0, 2.0, false, 255);
        assert!(px_at(&st, 2, 2)[3] > 0);
        st.undo();
        assert_eq!(px_at(&st, 2, 2)[3], 0);
        st.redo();
        assert!(px_at(&st, 2, 2)[3] > 0);
    }

    #[test]
    fn eraser_clears_pixels() {
        let mut st = state();
        dab(&mut st, 3.0, 3.0, false, 255);
        dab(&mut st, 3.0, 3.0, true, 255);
        assert_eq!(px_at(&st, 3, 3)[3], 0);
        st.undo();
        assert!(px_at(&st, 3, 3)[3] > 0);
        st.redo();
        assert_eq!(px_at(&st, 3, 3)[3], 0);
    }

    #[test]
    fn highlighter_is_translucent() {
        let mut st = state();
        dab(&mut st, 4.0, 4.0, false, 90);
        assert!(px_at(&st, 4, 4)[3] < 255);
    }

    #[test]
    fn stroke_opacity_does_not_build_up() {
        let mut st = state();
        st.brush = 6.0;
        st.begin_paint();
        let a = Pos2::new(4.0, 4.0);
        st.stroke(a, a, false, 128);
        let once = px_at(&st, 4, 4)[3];
        st.stroke(a, a, false, 128);
        assert_eq!(px_at(&st, 4, 4)[3], once);
    }

    #[test]
    fn shift_line_is_straight() {
        let mut st = state();
        st.brush = 2.0;
        st.begin_paint();
        st.stroke(Pos2::new(0.0, 0.0), Pos2::new(3.0, 3.0), false, 255);
        for i in 0..4 {
            assert!(px_at(&st, i, i)[3] > 0);
        }
    }

    #[test]
    fn painting_on_an_object_starts_a_pixel_layer() {
        let mut st = state();
        st.text = "A".into();
        st.add_text(Pos2::new(1.0, 1.0));
        let before = st.layers.len();
        st.begin_paint();
        assert_eq!(st.layers.len(), before + 1);
        assert!(st.layers[st.active].is_pixels());
    }

    #[test]
    fn crop_clamps_and_applies() {
        let mut st = state();
        st.crop_a = Some(Pos2::new(-10.0, -10.0));
        st.crop_b = Some(Pos2::new(4.0, 4.0));
        assert_eq!(st.crop_rect(), Some((0, 0, 4, 4)));
        st.apply_crop();
        assert_eq!(st.layers[0].raster.dimensions(), (4, 4));
        assert_eq!(st.canvas, (4, 4));
        assert_eq!((st.crop_a, st.crop_b), (None, None));
    }

    #[test]
    fn reset_crop_restores_image_and_objects() {
        let mut st = state();
        st.text = "hi".into();
        st.add_text(Pos2::new(1.0, 1.0));
        st.reset_crop();
        assert_eq!(st.canvas, (8, 8));
        assert_eq!(st.layers.len(), 1);
        assert!(st.selected.is_none());
    }

    #[test]
    fn flood_fill_changes_the_area() {
        let mut st = state();
        st.fill(Pos2::new(1.0, 1.0), 0, 255);
        assert!(st.layers[0].raster.pixels().all(|p| p[3] == 255));
    }

    #[test]
    fn flood_fill_stops_at_a_wall() {
        let mut st = state();
        for y in 0..8 {
            Arc::make_mut(&mut st.layers[0].raster).put_pixel(4, y, Rgba([0, 0, 0, 255]));
        }
        st.fill(Pos2::new(0.0, 0.0), 0, 255);
        assert_eq!(px_at(&st, 3, 7)[3], 255);
        assert_eq!(px_at(&st, 5, 0)[3], 0);
    }

    #[test]
    fn text_object_moves_stretches_and_undoes() {
        let mut st = state();
        st.text = "A".into();
        st.add_text(Pos2::new(1.0, 1.0));
        assert_eq!(st.layers.len(), 2);
        let idx = st.selected_index().expect("text selected");
        st.set_rect(idx, Rect::from_min_size(Pos2::new(5.0, 5.0), vec2(40.0, 30.0)));
        assert_eq!(st.layers[idx].raster.dimensions(), (40, 30));
        st.delete_layer_key();
        assert_eq!(st.layers.len(), 1);
        st.undo();
        assert_eq!(st.layers.len(), 2);
    }

    #[test]
    fn text_hit_uses_text_bounds() {
        let mut st = state();
        st.text = "hello".into();
        st.add_text(Pos2::new(2.0, 2.0));
        assert!(st.object_at(Pos2::new(5.0, 5.0)).is_some());
        assert!(st.object_at(Pos2::new(200.0, 5.0)).is_none());
    }

    #[test]
    fn star_has_two_points_per_spike_and_rounding_adds_curve_points() {
        let star = raster::shape_outline(ShapeKind::Star { points: 5, inner: 0.5 }, 0.0, 100.0, 100.0);
        assert_eq!(star.len(), 10);
        let rounded = raster::shape_outline(ShapeKind::Star { points: 5, inner: 0.5 }, 0.5, 100.0, 100.0);
        assert!(rounded.len() > star.len());
    }

    #[test]
    fn triangle_covers_about_a_third_of_its_box() {
        let mut img = RgbaImage::new(40, 40);
        let pts = raster::shape_outline(ShapeKind::Polygon { sides: 3 }, 0.0, 40.0, 40.0);
        raster::fill_polygon(&mut img, &pts, [255, 0, 0, 255]);
        let filled = img.pixels().filter(|p| p[3] > 0).count() as f32;
        let ratio = filled / (40.0 * 40.0);
        // An equilateral triangle inscribed in a circle covers 3*sqrt(3)/(4*pi) of its box, about 0.33.
        assert!((0.25..0.4).contains(&ratio), "ratio {ratio}");
    }

    #[test]
    fn polygon_clamps_to_the_canvas() {
        let mut img = RgbaImage::new(8, 8);
        let pts = [Pos2::new(-5.0, -5.0), Pos2::new(100.0, -5.0), Pos2::new(100.0, 100.0), Pos2::new(-5.0, 100.0)];
        raster::fill_polygon(&mut img, &pts, [255, 0, 0, 255]);
        assert_eq!(img.get_pixel(7, 7)[3], 255);
    }

    #[test]
    fn stretch_grab_keeps_a_minimum_size() {
        let start = Rect::from_min_size(Pos2::new(10.0, 10.0), vec2(40.0, 40.0));
        let grab = Grab { id: 0, edges: [true, false, false, false], start, pointer: Pos2::ZERO, pushed: false };
        let r = resized(start, &grab, vec2(100.0, 0.0));
        assert!(r.width() >= MIN_OBJECT);
    }

    #[test]
    fn delete_key_removes_the_active_layer_and_keeps_one() {
        let mut st = state();
        st.add_layer();
        assert_eq!(st.layers.len(), 2);
        st.delete_layer_key();
        assert_eq!(st.layers.len(), 1);
        st.delete_layer_key();
        assert_eq!(st.layers.len(), 1, "the last layer cannot be deleted");
    }

    #[test]
    fn window_drag_follows_the_pointer_even_when_last_lags() {
        let mut win = WinState::new();
        win.last = Rect::from_min_size(Pos2::new(100.0, 100.0), vec2(600.0, 400.0));
        win.start_drag(Pos2::new(130.0, 110.0)); // 30, 10 inside the bar
        win.drag_to(Pos2::new(140.0, 120.0));
        assert_eq!(win.move_to, Some(Pos2::new(110.0, 110.0)));
        // Next frame the window has applied the queued move, but `last` may still hold the old rect.
        win.drag_to(Pos2::new(150.0, 130.0));
        assert_eq!(win.move_to, Some(Pos2::new(120.0, 120.0)), "the base is the pointer, not the lagging last rect");
        win.stop_drag();
        assert!(win.drag_from.is_none(), "release ends the drag");
    }

    #[test]
    fn moving_to_a_gap_places_the_layer_on_that_line() {
        let mut st = state();
        st.add_layer();
        st.add_layer(); // bottom to top: 0, 1, 2
        st.active = 0;
        st.move_layer_to_gap(0, 0); // layer 0 above the top row
        let ids: Vec<usize> = st.layers.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![1, 2, 0]);
        st.move_layer_to_gap(2, 2); // layer 0 between the middle and bottom rows
        let ids: Vec<usize> = st.layers.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![1, 0, 2]);
        st.move_layer_to_gap(1, 3); // layer 0 below the bottom row
        let ids: Vec<usize> = st.layers.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![0, 1, 2]);
        st.move_layer_to_gap(1, 3); // layer 1 below the bottom row
        let ids: Vec<usize> = st.layers.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![1, 0, 2]);
    }

    #[test]
    fn move_layer_reorders_and_undoes() {
        let mut st = state();
        st.add_layer();
        st.add_layer();
        st.active = 1;
        st.move_layer(0, 2);
        let ids: Vec<usize> = st.layers.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![1, 2, 0]);
        assert_eq!(st.layers[st.active].id, 1, "the active layer is kept");
        st.undo();
        let ids: Vec<usize> = st.layers.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![0, 1, 2]);
    }

    #[test]
    fn reordering_a_layer_leaves_every_raster_and_texture_alone() {
        let ctx = egui::Context::default();
        let mut st = state();
        st.add_layer();
        st.add_layer();
        st.sync(&ctx);
        assert!(st.layers.iter().all(|l| l.dirty.is_none()));
        st.move_layer(0, 2);
        assert!(st.layers.iter().all(|l| l.dirty.is_none()), "a reorder must not re-upload pixels");
        assert!(matches!(st.undo.last(), Some(Step::Order(_))), "the undo step is the order, not full rasters");
        assert!(st.comp_dirty);
    }

    fn run_frame(ctx: &egui::Context, st: &mut RemixState, time: f64, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(260.0, 420.0))),
            time: Some(time),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::ScrollArea::vertical().drag_to_scroll(false).show(ui, |ui| layers_list(ui, st));
            });
        });
    }

    fn button(pos: Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::default() }
    }

    #[test]
    fn holding_a_layer_then_dropping_it_reorders() {
        let ctx = egui::Context::default();
        let mut st = state();
        st.add_layer();
        st.add_layer(); // bottom to top: 0, 1, 2
        run_frame(&ctx, &mut st, 1.0, vec![]);
        let bottom = st.layer_rows.iter().find(|(i, _)| *i == 0).expect("row 0").1;
        let top = st.layer_rows.iter().find(|(i, _)| *i == 2).expect("row 2").1;
        let from = Pos2::new(bottom.left() + 120.0, bottom.center().y);
        let to = Pos2::new(top.left() + 120.0, top.top() + 2.0);
        run_frame(&ctx, &mut st, 1.1, vec![egui::Event::PointerMoved(from), button(from, true)]);
        assert!(st.layer_press.is_some(), "a press on the row arms the hold");
        run_frame(&ctx, &mut st, 1.35, vec![]);
        assert!(st.layer_drag.is_none(), "0.25s is not a hold");
        run_frame(&ctx, &mut st, 1.45, vec![]);
        assert!(st.layer_drag.is_some(), "0.35s is a hold");
        assert!(st.layer_lift.is_some(), "picking the layer up starts the pop");
        run_frame(&ctx, &mut st, 1.55, vec![egui::Event::PointerMoved(to)]);
        assert_eq!(st.layer_drop, Some(0), "the line sits above the top row");
        run_frame(&ctx, &mut st, 1.65, vec![button(to, false)]);
        let ids: Vec<usize> = st.layers.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![1, 2, 0]);
        assert!(st.layer_drag.is_none() && st.layer_press.is_none() && st.layer_lift.is_none());
    }

    #[test]
    fn a_quick_click_does_not_reorder() {
        let ctx = egui::Context::default();
        let mut st = state();
        st.add_layer();
        run_frame(&ctx, &mut st, 1.0, vec![]);
        let bottom = st.layer_rows.iter().find(|(i, _)| *i == 0).expect("row 0").1;
        let to = Pos2::new(bottom.left() + 120.0, bottom.center().y);
        run_frame(&ctx, &mut st, 1.1, vec![egui::Event::PointerMoved(to), button(to, true)]);
        run_frame(&ctx, &mut st, 1.2, vec![button(to, false)]);
        let ids: Vec<usize> = st.layers.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![0, 1]);
        assert!(st.layer_drag.is_none());
    }

    #[test]
    fn clicking_a_rows_delete_button_removes_that_layer() {
        let ctx = egui::Context::default();
        let mut st = state();
        st.add_layer();
        run_frame(&ctx, &mut st, 1.0, vec![]);
        let bottom = st.layer_rows.iter().find(|(i, _)| *i == 0).expect("row 0").1;
        let x = Pos2::new(bottom.right() - 8.0, bottom.center().y);
        run_frame(&ctx, &mut st, 1.1, vec![egui::Event::PointerMoved(x), button(x, true)]);
        run_frame(&ctx, &mut st, 1.2, vec![button(x, false)]);
        let ids: Vec<usize> = st.layers.iter().map(|l| l.id).collect();
        assert_eq!(ids, vec![1], "the bottom row's x removes layer 0");
    }

    #[test]
    fn gpu_sync_uploads_each_layer_once() {
        let ctx = egui::Context::default();
        let mut st = state();
        dab(&mut st, 2.0, 2.0, false, 255);
        st.sync(&ctx);
        assert!(st.layers.iter().all(|l| l.dirty.is_none() && l.tex.is_some()));
        dab(&mut st, 3.0, 3.0, false, 255);
        assert!(st.layers[st.active].dirty.is_some());
        st.sync(&ctx);
        assert!(st.layers[st.active].dirty.is_none());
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
    fn worker_export_returns_the_same_pixels_and_bytes() {
        let mut st = state();
        st.color = Color32::from_rgb(10, 20, 30);
        dab(&mut st, 0.0, 0.0, false, 255);
        let finished = export(&st, ExportAction::Copy, None)
            .recv_timeout(Duration::from_secs(10))
            .expect("the worker answers")
            .expect("encodes");
        assert_eq!(finished.pixels.dimensions(), st.canvas);
        assert_eq!(&finished.pixels.get_pixel(0, 0).0[..3], &[10, 20, 30]);
        assert_eq!(&finished.bytes[..4], b"\x89PNG");
        assert_eq!(finished.name, "test-remix.png");
        assert!(finished.saved.is_none(), "Copy writes no file");
    }

    fn canvas_frame(ctx: &egui::Context, st: &mut RemixState, time: f64, events: Vec<egui::Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0))),
            time: Some(time),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| canvas(ui, st, ctx));
        });
    }

    #[test]
    fn space_drag_pans_on_every_move_until_release() {
        let ctx = egui::Context::default();
        let mut st = state();
        st.layers[0].raster = Arc::new(RgbaImage::from_pixel(64, 64, image::Rgba([200, 30, 30, 255])));
        st.canvas = (64, 64);
        st.mark_all();
        let start = Pos2::new(400.0, 300.0);
        let space = |pressed: bool| egui::Event::Key {
            key: egui::Key::Space,
            physical_key: None,
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        };
        canvas_frame(&ctx, &mut st, 1.0, vec![egui::Event::PointerMoved(start)]);
        canvas_frame(&ctx, &mut st, 1.1, vec![space(true)]);
        canvas_frame(&ctx, &mut st, 1.2, vec![button(start, true)]);
        canvas_frame(&ctx, &mut st, 1.3, vec![egui::Event::PointerMoved(start + vec2(10.0, 0.0))]);
        canvas_frame(&ctx, &mut st, 1.4, vec![egui::Event::PointerMoved(start + vec2(20.0, 0.0))]);
        // A widget grabbing keyboard focus mid-drag used to stop the pan.
        ctx.memory_mut(|m| m.request_focus(egui::Id::new("some_field")));
        assert!(ctx.wants_keyboard_input(), "focus is held for the next frame");
        canvas_frame(&ctx, &mut st, 1.5, vec![egui::Event::PointerMoved(start + vec2(30.0, 0.0))]);
        canvas_frame(&ctx, &mut st, 1.6, vec![egui::Event::PointerMoved(start + vec2(40.0, 0.0))]);
        assert_eq!(st.pan.x, 40.0, "every move pans while Space is held");
        canvas_frame(&ctx, &mut st, 1.7, vec![space(false)]);
        canvas_frame(&ctx, &mut st, 1.75, vec![egui::Event::PointerMoved(start + vec2(50.0, 0.0))]);
        assert_eq!(st.pan.x, 50.0, "the whole drag pans, even if Space is released early");
        canvas_frame(&ctx, &mut st, 1.8, vec![button(start + vec2(50.0, 0.0), false)]);
        canvas_frame(&ctx, &mut st, 1.9, vec![egui::Event::PointerMoved(start + vec2(70.0, 0.0))]);
        assert_eq!(st.pan.x, 50.0, "release ends the pan");
    }

    #[test]
    fn toolbar_grid_keeps_one_gap_on_every_edge() {
        let (cols, cell, pad) = grid_layout(88.0, 8.0);
        assert_eq!(cols, 2);
        assert!((cell - 32.0).abs() < 0.01, "two thicker cells fill the 104 px panel");
        assert!((pad - 8.0).abs() < 0.01);
        let grid = cols as f32 * cell + (cols - 1) as f32 * 8.0;
        assert!((88.0 - grid - 2.0 * pad).abs() < 0.01);
    }

    #[test]
    fn hover_emoji_is_a_real_picker_emoji() {
        let emoji = random_emoji(42);
        assert!(!emoji.is_empty());
        assert!(crate::emoji_data::CATEGORIES.iter().any(|(_, list)| list.iter().any(|(e, _)| *e == emoji)));
        assert_eq!(random_emoji(42), emoji, "the same hover keeps one emoji");
    }

    #[test]
    fn custom_hex_parses() {
        assert_eq!(parse_hex("#ff0000"), Some(Color32::from_rgb(255, 0, 0)));
        assert_eq!(parse_hex("ff0000"), Some(Color32::from_rgb(255, 0, 0)));
        assert_eq!(parse_hex("bad"), None);
    }

    #[test]
    fn undo_snapshots_share_pixels_until_a_stroke() {
        let mut st = state();
        let before = Arc::clone(&st.layers[0].raster);
        st.push_undo();
        assert!(Arc::ptr_eq(&before, &st.layers[0].raster), "the snapshot is a refcount, not a copy");
        st.begin_paint();
        st.stroke(Pos2::new(2.0, 2.0), Pos2::new(2.0, 2.0), false, 255);
        assert!(!Arc::ptr_eq(&before, &st.layers[0].raster), "the first dab copies this layer once");
        assert_eq!(before.get_pixel(2, 2)[3], 0, "the snapshot still has the old pixels");
    }

    #[test]
    fn a_second_stroke_can_paint_the_same_pixel_again() {
        let mut st = state();
        st.color = Color32::from_rgb(255, 0, 0);
        dab(&mut st, 3.0, 3.0, false, 255);
        st.color = Color32::from_rgb(0, 0, 255);
        dab(&mut st, 3.0, 3.0, false, 255);
        assert_eq!(px_at(&st, 3, 3), [0, 0, 255, 255], "the new stroke is not blocked by the last one");
    }

    #[test]
    fn cpu_region_upload_matches_the_full_composite() {
        let mut st = state();
        st.color = Color32::from_rgb(0, 200, 0);
        dab(&mut st, 2.0, 2.0, false, 255);
        let full = st.composed();
        let region = st.composed_region(1, 1, 3, 3);
        for y in 0..3 {
            for x in 0..3 {
                assert_eq!(region.get_pixel(x, y), full.get_pixel(x + 1, y + 1));
            }
        }
    }

    #[test]
    fn cpu_dirty_region_is_in_canvas_space() {
        let mut st = state();
        st.add_layer();
        let idx = st.active;
        for layer in &mut st.layers {
            layer.dirty = None;
        }
        st.layers[idx].rect = Rect::from_min_size(Pos2::new(10.0, 20.0), vec2(4.0, 4.0));
        st.mark(idx, Some(Rect::from_min_size(Pos2::new(1.0, 2.0), vec2(2.0, 2.0))));
        assert_eq!(st.dirty_region(), Some(Rect::from_min_size(Pos2::new(11.0, 22.0), vec2(2.0, 2.0))));
    }

    #[test]
    fn shrinking_text_recomposes_the_cpu_canvas() {
        let mut st = state();
        st.text = "Hello".into();
        st.add_text(Pos2::new(0.0, 0.0));
        st.set_gpu(false);
        st.comp_dirty = false;
        st.set_text_size(20.0, false);
        assert!(st.comp_dirty, "old pixels outside the smaller rect must be cleared");
    }

    #[test]
    fn cpu_mode_uploads_only_the_dirty_region_after_a_dab() {
        let ctx = egui::Context::default();
        let mut st = state();
        st.set_gpu(false);
        canvas_frame(&ctx, &mut st, 1.0, vec![]);
        assert!(!st.comp_dirty, "the first frame composites the whole canvas");
        st.begin_paint();
        st.stroke(Pos2::new(2.0, 2.0), Pos2::new(3.0, 3.0), false, 255);
        assert!(!st.comp_dirty, "a dab is a pixel change, not a structural one");
        assert!(st.dirty_region().is_some());
        canvas_frame(&ctx, &mut st, 2.0, vec![]);
        assert!(st.layers.iter().all(|l| l.dirty.is_none()), "the region upload clears it");
        assert_eq!(px_at(&st, 2, 2)[3], 255);
    }

    #[test]
    fn checker_is_the_light_and_dark_pair() {
        let image = checker_image();
        assert_eq!(image.size, [20, 20]);
        assert_eq!(image.pixels[0], Color32::from_gray(235));
        assert_eq!(image.pixels[10], Color32::from_gray(200));
    }
}
