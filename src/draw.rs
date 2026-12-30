//! Lightshot-style freeze-and-draw engine: Pen, Line, Arrow, Rectangle, Highlighter, Text,
//! color swatches, scroll-wheel thickness, undo/clear, and a movable floating dark-glass toolbar.
//!
//! Produces three clean outputs:
//! - `picture()`: pristine frozen frame + annotations (saved as the final `*-drawn.jpg`, no toolbar, no cursor)
//! - `video_frame(cursor)`: frozen frame + live annotations + live pointer (embedded into the MP4 video, no toolbar)
//! - `overlay_frame()`: frozen frame + live annotations + floating Lightshot toolbar + screen-edge frame (what the user sees)
use crate::still::Image;
use tiny_skia::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tool {
    Pen,
    Line,
    Arrow,
    Box,
    Highlighter,
    Text,
}

impl Tool {
    pub const ALL: [Tool; 6] = [Tool::Pen, Tool::Line, Tool::Arrow, Tool::Box, Tool::Highlighter, Tool::Text];

    pub fn label(self) -> &'static str {
        match self {
            Tool::Pen => "Pen (1)",
            Tool::Line => "Line (2)",
            Tool::Arrow => "Arrow (3)",
            Tool::Box => "Rectangle (4)",
            Tool::Highlighter => "Highlighter (5)",
            Tool::Text => "Text (6)",
        }
    }
}

/// RGB colors in our Lightshot-style palette (stored as RGB; converted to BGRA when rendering).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

pub const PALETTE: [Rgb; 6] = [
    Rgb(255, 59, 48),  // Red (default)
    Rgb(255, 214, 10), // Yellow
    Rgb(52, 199, 89),  // Green
    Rgb(10, 132, 255), // Blue
    Rgb(255, 255, 255), // White
    Rgb(20, 20, 20),   // Black
];

impl Rgb {
    /// Converts RGB into the BGRA byte order expected by our `Image` buffer when wrapped in `tiny_skia::PixmapMut`.
    fn bgra(self, a: u8) -> (u8, u8, u8, u8) {
        (self.2, self.1, self.0, a)
    }

    /// Luminance-aware halo so strokes pop on both dark editors and white web pages.
    fn halo(self) -> (u8, u8, u8, u8) {
        let luma = 0.299 * self.0 as f32 + 0.587 * self.1 as f32 + 0.114 * self.2 as f32;
        if luma > 165.0 { (0, 0, 0, 185) } else { (255, 255, 255, 190) }
    }
}

#[derive(Clone, Debug)]
pub struct Shape {
    pub tool: Tool,
    pub color: Rgb,
    pub thickness: f32,
    pub points: Vec<(f32, f32)>,
    pub text: String,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    None,
    Grip,
    Tool(Tool),
    Color(usize),
    Undo,
    Clear,
    Done,
    Bar,
}

/// Interactive Lightshot-style drawing session over a frozen screenshot.
pub struct Sheet {
    base: Image,
    /// Cached base + committed `shapes`, so live dragging only strokes the 1 active shape.
    committed: Image,
    pub shapes: Vec<Shape>,
    active: Option<Shape>,
    pub tool: Tool,
    pub color: usize,
    pub thick: f32,
    pub scale: f32,
    /// Floating toolbar top-left position in image pixels.
    bar_x: f32,
    bar_y: f32,
    bar_w: f32,
    bar_h: f32,
    dragging_bar: Option<(f32, f32)>,
    pub hover: Hit,
    pub cursor: Option<(f32, f32)>,
    pub done: bool,
    pub dirty_overlay: bool,
    pub dirty_canvas: bool,
    pub dirty_cursor: bool,
}

impl Sheet {
    pub fn new(base: Image) -> Sheet {
        let scale = (base.h as f32 / 1080.0).min(base.w as f32 / 640.0).clamp(0.55, 2.75);
        let thick = (4.0 * scale).max(3.0);
        let (bar_w, bar_h) = toolbar_size(scale);
        let bar_x = ((base.w as f32 - bar_w) * 0.5).max(12.0);
        let bar_y = (base.h as f32 - bar_h - 36.0 * scale).max(12.0);
        let committed = base.clone();
        Sheet {
            base,
            committed,
            shapes: vec![],
            active: None,
            tool: Tool::Pen,
            color: 0,
            thick,
            scale,
            bar_x,
            bar_y,
            bar_w,
            bar_h,
            dragging_bar: None,
            hover: Hit::None,
            cursor: None,
            done: false,
            dirty_overlay: true,
            dirty_canvas: false,
            dirty_cursor: false,
        }
    }

    pub fn is_typing(&self) -> bool {
        self.active.as_ref().is_some_and(|s| s.tool == Tool::Text)
    }

    pub fn has_annotations(&self) -> bool {
        !self.shapes.is_empty() || self.active.as_ref().is_some_and(|s| s.tool == Tool::Text && !s.text.trim().is_empty())
    }

    pub fn over_toolbar(&self, x: f32, y: f32) -> bool {
        self.dragging_bar.is_some() || self.hit_test(x, y) != Hit::None
    }

    /// Mouse pressed at image pixel `(x, y)`. `shift`/`ctrl` optionally override Pen to Arrow/Box for fast workflows.
    pub fn mouse_down(&mut self, x: f32, y: f32, shift: bool, ctrl: bool) {
        self.cursor = Some((x, y));
        let hit = self.hit_test(x, y);
        if hit != Hit::None {
            self.commit_text();
            match hit {
                Hit::Grip | Hit::Bar => {
                    self.dragging_bar = Some((x - self.bar_x, y - self.bar_y));
                }
                Hit::Tool(t) => {
                    self.tool = t;
                    self.dirty_overlay = true;
                }
                Hit::Color(i) => {
                    self.color = i.min(PALETTE.len() - 1);
                    self.dirty_overlay = true;
                }
                Hit::Undo => self.undo(),
                Hit::Clear => self.clear(),
                Hit::Done => self.done = true,
                Hit::None => {}
            }
            return;
        }

        if self.tool == Tool::Text {
            self.commit_text();
            self.active = Some(Shape {
                tool: Tool::Text,
                color: PALETTE[self.color],
                thickness: self.thick,
                points: vec![(x, y)],
                text: String::new(),
            });
            self.dirty_overlay = true;
            return;
        }

        self.commit_text();
        let tool = if self.tool == Tool::Pen && shift {
            Tool::Arrow
        } else if self.tool == Tool::Pen && ctrl {
            Tool::Box
        } else {
            self.tool
        };
        self.active = Some(Shape {
            tool,
            color: PALETTE[self.color],
            thickness: self.thick,
            points: vec![(x, y)],
            text: String::new(),
        });
        self.dirty_overlay = true;
    }

    /// Mouse moved/dragged to image pixel `(x, y)`. `shift` constrains lines to 45-degree angles.
    pub fn mouse_move(&mut self, x: f32, y: f32, shift: bool) {
        let prev = self.cursor;
        self.cursor = Some((x, y));
        if prev != self.cursor {
            self.dirty_cursor = true;
        }
        if let Some((ox, oy)) = self.dragging_bar {
            self.bar_x = (x - ox).clamp(8.0, (self.base.w as f32 - self.bar_w - 8.0).max(8.0));
            self.bar_y = (y - oy).clamp(8.0, (self.base.h as f32 - self.bar_h - 8.0).max(8.0));
            self.dirty_overlay = true;
            return;
        }
        if let Some(s) = &mut self.active && s.tool != Tool::Text {
            let mut pt = (x, y);
            if matches!(s.tool, Tool::Line | Tool::Arrow) && shift && let Some(&(ax, ay)) = s.points.first() {
                let (dx, dy) = (x - ax, y - ay);
                let angle = (dy.atan2(dx) / (std::f32::consts::FRAC_PI_4)).round() * std::f32::consts::FRAC_PI_4;
                let len = dx.hypot(dy);
                pt = (ax + angle.cos() * len, ay + angle.sin() * len);
            }
            if !matches!(s.tool, Tool::Pen | Tool::Highlighter) {
                s.points.truncate(1);
            }
            s.points.push(pt);
            self.dirty_overlay = true;
            self.dirty_canvas = true;
            return;
        }
        let hit = self.hit_test(x, y);
        if hit != self.hover {
            self.hover = hit;
            self.dirty_overlay = true;
        }
    }

    pub fn mouse_up(&mut self) {
        if self.dragging_bar.take().is_some() {
            return;
        }
        if self.is_typing() {
            return;
        }
        if let Some(s) = self.active.take() {
            if s.is_meaningful() {
                paint_shape_onto(&mut self.committed, &s, self.scale, false);
                self.shapes.push(s);
            }
            self.dirty_overlay = true;
            self.dirty_canvas = true;
        }
    }

    /// Scroll wheel adjusts stroke thickness smoothly (Lightshot-style).
    pub fn scroll(&mut self, delta: f32) {
        let factor = if delta > 0.0 { 1.15 } else { 1.0 / 1.15 };
        let min_t = (2.0 * self.scale).max(2.0);
        let max_t = (18.0 * self.scale).max(12.0);
        self.thick = (self.thick * factor).clamp(min_t, max_t);
        self.dirty_overlay = true;
    }

    /// Inserts typed text while the Text tool is active.
    pub fn type_text(&mut self, s: &str) {
        if !self.is_typing() {
            return;
        }
        if let Some(shape) = &mut self.active {
            for ch in s.chars() {
                if !ch.is_control() && shape.text.chars().count() < 120 {
                    shape.text.push(ch);
                }
            }
            self.dirty_overlay = true;
            self.dirty_canvas = true;
        }
    }

    pub fn backspace(&mut self) {
        if let Some(shape) = &mut self.active && shape.tool == Tool::Text {
            shape.text.pop();
            self.dirty_overlay = true;
            self.dirty_canvas = true;
        }
    }

    /// Handles Enter key: commits active text label, or finishes drawing mode if not typing.
    pub fn enter(&mut self) {
        if self.is_typing() {
            self.commit_text();
        } else {
            self.done = true;
        }
    }

    /// Handles Esc key: cancels active empty/editing text box, or finishes drawing mode.
    pub fn escape(&mut self) {
        if self.is_typing() {
            self.active = None;
            self.dirty_overlay = true;
            self.dirty_canvas = true;
        } else {
            self.done = true;
        }
    }

    /// Handles number hotkeys `1`..`6` when not typing text.
    pub fn select_shortcut(&mut self, ch: char) -> bool {
        if self.is_typing() {
            return false;
        }
        let idx = match ch {
            '1' => 0,
            '2' => 1,
            '3' => 2,
            '4' => 3,
            '5' => 4,
            '6' => 5,
            _ => return false,
        };
        self.tool = Tool::ALL[idx];
        self.dirty_overlay = true;
        true
    }

    pub fn commit_text(&mut self) {
        if let Some(s) = self.active.take() {
            if s.tool == Tool::Text && !s.text.trim().is_empty() {
                paint_shape_onto(&mut self.committed, &s, self.scale, false);
                self.shapes.push(s);
            }
            self.dirty_overlay = true;
            self.dirty_canvas = true;
        }
    }

    pub fn undo(&mut self) {
        if self.is_typing() {
            self.active = None;
        } else if self.shapes.pop().is_none() {
            return;
        }
        self.rebuild_committed();
        self.dirty_overlay = true;
        self.dirty_canvas = true;
    }

    pub fn clear(&mut self) {
        self.active = None;
        if self.shapes.is_empty() {
            return;
        }
        self.shapes.clear();
        self.committed = self.base.clone();
        self.dirty_overlay = true;
        self.dirty_canvas = true;
    }

    /// Direct low-level helpers used by tests.
    #[cfg(test)]
    pub fn begin(&mut self, tool: Tool, x: f32, y: f32) {
        self.active = Some(Shape {
            tool,
            color: PALETTE[self.color],
            thickness: self.thick,
            points: vec![(x, y)],
            text: String::new(),
        });
    }

    #[cfg(test)]
    pub fn to(&mut self, x: f32, y: f32) {
        let Some(s) = &mut self.active else { return };
        if !matches!(s.tool, Tool::Pen | Tool::Highlighter) {
            s.points.truncate(1);
        }
        s.points.push((x, y));
    }

    #[cfg(test)]
    pub fn end(&mut self) {
        self.mouse_up();
    }

    fn rebuild_committed(&mut self) {
        self.committed = self.base.clone();
        for s in &self.shapes {
            paint_shape_onto(&mut self.committed, s, self.scale, false);
        }
    }

    /// Clean annotated image (frozen frame + annotations, NO toolbar, NO cursor) for saving `*-drawn.jpg`.
    pub fn picture(&self) -> Image {
        let mut out = self.committed.clone();
        if let Some(s) = &self.active && s.is_meaningful() {
            paint_shape_onto(&mut out, s, self.scale, false);
        }
        out
    }

    /// Image sent into the MP4 video while frozen: annotations + optional live mouse cursor (NO toolbar!).
    pub fn video_frame(&self, show_cursor: bool) -> Image {
        let mut out = self.committed.clone();
        if let Some(s) = &self.active && (s.is_meaningful() || (s.tool == Tool::Text && !s.text.is_empty())) {
            paint_shape_onto(&mut out, s, self.scale, false);
        }
        if show_cursor && let Some((cx, cy)) = self.cursor {
            paint_cursor(&mut out, cx, cy, self.scale);
        }
        out
    }

    /// Image displayed on the user's interactive overlay: annotations + screen-freeze border + floating Lightshot toolbar.
    pub fn overlay_frame(&self) -> Image {
        let mut out = self.committed.clone();
        if let Some(s) = &self.active {
            paint_shape_onto(&mut out, s, self.scale, s.tool == Tool::Text);
        }
        self.paint_hud(&mut out);
        out
    }

    /// Concise human- and AI-readable summary of annotations on this frozen frame for clipboard metadata.
    pub fn summary(&self) -> Vec<String> {
        let mut counts = [0usize; 5]; // pen, line, arrow, box, highlighter
        let mut texts = Vec::new();
        for s in self.shapes.iter().chain(self.active.iter().filter(|s| s.tool == Tool::Text && !s.text.trim().is_empty())) {
            match s.tool {
                Tool::Pen => counts[0] += 1,
                Tool::Line => counts[1] += 1,
                Tool::Arrow => counts[2] += 1,
                Tool::Box => counts[3] += 1,
                Tool::Highlighter => counts[4] += 1,
                Tool::Text => texts.push(s.text.trim().to_string()),
            }
        }
        let mut out = Vec::new();
        for (n, sg, pl) in [
            (counts[2], "arrow", "arrows"),
            (counts[3], "box", "boxes"),
            (counts[0], "freehand stroke", "freehand strokes"),
            (counts[1], "line", "lines"),
            (counts[4], "highlight", "highlights"),
        ] {
            if n == 1 {
                out.push(format!("1 {sg}"));
            } else if n > 1 {
                out.push(format!("{n} {pl}"));
            }
        }
        for t in texts {
            out.push(format!("text: \"{t}\""));
        }
        out
    }

    // ---------------------------------------------------------------- Lightshot toolbar layout & rendering

    fn layout(&self) -> ToolbarLayout {
        ToolbarLayout::new(self.bar_x, self.bar_y, self.scale)
    }

    fn hit_test(&self, x: f32, y: f32) -> Hit {
        let l = self.layout();
        if !in_rect(x, y, l.bg) {
            return Hit::None;
        }
        if in_rect(x, y, l.grip) {
            return Hit::Grip;
        }
        for (t, r) in &l.tools {
            if in_rect(x, y, *r) {
                return Hit::Tool(*t);
            }
        }
        for (i, r) in l.colors.iter().enumerate() {
            if in_rect(x, y, *r) {
                return Hit::Color(i);
            }
        }
        if in_rect(x, y, l.undo) {
            return Hit::Undo;
        }
        if in_rect(x, y, l.clear) {
            return Hit::Clear;
        }
        if in_rect(x, y, l.done) {
            return Hit::Done;
        }
        Hit::Bar
    }

    fn paint_hud(&self, img: &mut Image) {
        let (w, h) = (img.w as u32, img.h as u32);
        let Some(mut map) = PixmapMut::from_bytes(&mut img.data, w, h) else { return };
        let k = self.scale;

        // Subtle colored border around frozen screen so the user clearly knows the screen is frozen.
        let mut paint = Paint { anti_alias: true, ..Default::default() };
        paint.set_color_rgba8(PALETTE[self.color].2, PALETTE[self.color].1, PALETTE[self.color].0, 175);
        let bw = (3.0 * k).max(2.0);
        if let Some(r) = Rect::from_ltrb(bw * 0.5, bw * 0.5, w as f32 - bw * 0.5, h as f32 - bw * 0.5) {
            let mut pb = PathBuilder::new();
            pb.push_rect(r);
            if let Some(p) = pb.finish() {
                map.stroke_path(&p, &paint, &Stroke { width: bw, ..Default::default() }, Transform::identity(), None);
            }
        }

        let l = self.layout();

        // Soft drop shadow behind floating toolbar.
        for step in (1..=4).rev() {
            let spread = step as f32 * 2.5 * k;
            let alpha = (34 / step) as u8;
            fill_rounded(&mut map, [l.bg[0] - spread, l.bg[1] - spread + 3.0 * k, l.bg[2] + spread * 2.0, l.bg[3] + spread * 2.0], 12.0 * k + spread * 0.5, (0, 0, 0, alpha));
        }

        // Dark frosted-glass toolbar background + crisp hairline border.
        fill_rounded(&mut map, l.bg, 12.0 * k, (32, 30, 28, 240));
        stroke_rounded(&mut map, l.bg, 12.0 * k, 1.0 * k, (255, 255, 255, 48));

        // Drag grip dots on the left.
        paint.set_color_rgba8(255, 255, 255, 95);
        let gx = l.grip[0] + l.grip[2] * 0.5;
        let gy = l.grip[1] + l.grip[3] * 0.5;
        for col in [-2.5f32, 2.5] {
            for row in [-6.0f32, 0.0, 6.0] {
                if let Some(dot) = PathBuilder::from_circle(gx + col * k, gy + row * k, 1.4 * k) {
                    map.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
                }
            }
        }

        // Tool buttons
        for &(tool, r) in &l.tools {
            let active = self.tool == tool;
            let hovered = self.hover == Hit::Tool(tool);
            if active {
                fill_rounded(&mut map, r, 7.0 * k, (255, 255, 255, 48));
                stroke_rounded(&mut map, r, 7.0 * k, 1.2 * k, (255, 255, 255, 120));
            } else if hovered {
                fill_rounded(&mut map, r, 7.0 * k, (255, 255, 255, 26));
            }
            let ink = if active { (255, 255, 255, 255) } else { (225, 225, 225, 220) };
            paint_tool_icon(&mut map, tool, r, k, ink);
        }

        // Dividers
        for &dx in &l.dividers {
            fill_rounded(&mut map, [dx, l.bg[1] + 9.0 * k, 1.0 * k, l.bg[3] - 18.0 * k], 0.5, (255, 255, 255, 45));
        }

        // Color swatches
        for (i, &r) in l.colors.iter().enumerate() {
            let cx = r[0] + r[2] * 0.5;
            let cy = r[1] + r[3] * 0.5;
            let rad = 7.5 * k;
            let c = PALETTE[i];
            if self.color == i {
                paint.set_color_rgba8(255, 255, 255, 240);
                if let Some(ring) = PathBuilder::from_circle(cx, cy, rad + 3.0 * k) {
                    map.stroke_path(&ring, &paint, &Stroke { width: 1.8 * k, ..Default::default() }, Transform::identity(), None);
                }
            } else if self.hover == Hit::Color(i) {
                paint.set_color_rgba8(255, 255, 255, 120);
                if let Some(ring) = PathBuilder::from_circle(cx, cy, rad + 2.5 * k) {
                    map.stroke_path(&ring, &paint, &Stroke { width: 1.2 * k, ..Default::default() }, Transform::identity(), None);
                }
            }
            let bgra = c.bgra(255);
            paint.set_color_rgba8(bgra.0, bgra.1, bgra.2, bgra.3);
            if let Some(dot) = PathBuilder::from_circle(cx, cy, rad) {
                map.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
            }
            // Faint rim for black swatch so it's visible on dark glass.
            if c.0 < 40 && c.1 < 40 && c.2 < 40 {
                paint.set_color_rgba8(255, 255, 255, 110);
                if let Some(dot) = PathBuilder::from_circle(cx, cy, rad) {
                    map.stroke_path(&dot, &paint, &Stroke { width: 1.0 * k, ..Default::default() }, Transform::identity(), None);
                }
            }
        }

        // Undo & Clear buttons
        let has_shapes = !self.shapes.is_empty();
        for (hit, r, enabled) in [(Hit::Undo, l.undo, has_shapes), (Hit::Clear, l.clear, has_shapes)] {
            if self.hover == hit && enabled {
                fill_rounded(&mut map, r, 7.0 * k, (255, 255, 255, 28));
            }
            let ink = if enabled { (235, 235, 235, 235) } else { (160, 160, 160, 95) };
            if hit == Hit::Undo {
                paint_undo_icon(&mut map, r, k, ink);
            } else {
                paint_clear_icon(&mut map, r, k, ink);
            }
        }

        // Green Done checkmark button
        let done_bg = if self.hover == Hit::Done { (82, 215, 70, 255) } else { (68, 185, 58, 245) }; // BGRA for green
        fill_rounded(&mut map, l.done, 8.0 * k, done_bg);
        paint_done_icon(&mut map, l.done, k, (255, 255, 255, 255));

        // Hover tooltip above toolbar!
        let tip: Option<(&str, [f32; 4])> = match self.hover {
            Hit::Tool(t) => l.tools.iter().find(|x| x.0 == t).map(|x| (t.label(), x.1)),
            Hit::Undo => Some(("Undo (Right-click)", l.undo)),
            Hit::Clear => Some(("Clear all", l.clear)),
            Hit::Done => Some(("Done & resume (Esc)", l.done)),
            Hit::Grip => Some(("Drag toolbar", l.grip)),
            _ => None,
        };
        if let Some((label, anchor)) = tip {
            drop(map);
            paint_tooltip(img, label, anchor[0] + anchor[2] * 0.5, l.bg[1] - 8.0 * k, k);
        }
    }
}

struct ToolbarLayout {
    bg: [f32; 4],
    grip: [f32; 4],
    tools: Vec<(Tool, [f32; 4])>,
    colors: Vec<[f32; 4]>,
    dividers: Vec<f32>,
    undo: [f32; 4],
    clear: [f32; 4],
    done: [f32; 4],
}

fn toolbar_size(k: f32) -> (f32, f32) {
    let l = ToolbarLayout::new(0.0, 0.0, k);
    (l.bg[2], l.bg[3])
}

impl ToolbarLayout {
    fn new(x0: f32, y0: f32, k: f32) -> Self {
        let h = 44.0 * k;
        let pad = 7.0 * k;
        let btn = 32.0 * k;
        let gap = 3.0 * k;
        let by = y0 + (h - btn) * 0.5;
        let mut x = x0 + pad;

        let grip = [x, by, 16.0 * k, btn];
        x += grip[2] + gap;

        let mut tools = Vec::with_capacity(Tool::ALL.len());
        for t in Tool::ALL {
            tools.push((t, [x, by, btn, btn]));
            x += btn + gap;
        }

        let mut dividers = Vec::new();
        x += 3.0 * k;
        dividers.push(x);
        x += 7.0 * k;

        let swatch = 22.0 * k;
        let sy = y0 + (h - swatch) * 0.5;
        let mut colors = Vec::with_capacity(PALETTE.len());
        for _ in 0..PALETTE.len() {
            colors.push([x, sy, swatch, swatch]);
            x += swatch + 3.0 * k;
        }

        x += 3.0 * k;
        dividers.push(x);
        x += 7.0 * k;

        let undo = [x, by, btn, btn];
        x += btn + gap;
        let clear = [x, by, btn, btn];
        x += btn + 6.0 * k;
        let done = [x, by, 40.0 * k, btn];
        x += done[2] + pad;

        ToolbarLayout { bg: [x0, y0, x - x0, h], grip, tools, colors, dividers, undo, clear, done }
    }
}

fn in_rect(x: f32, y: f32, r: [f32; 4]) -> bool {
    x >= r[0] && x <= r[0] + r[2] && y >= r[1] && y <= r[1] + r[3]
}

// ---------------------------------------------------------------- shape painting

impl Shape {
    fn is_meaningful(&self) -> bool {
        if self.tool == Tool::Text {
            return !self.text.trim().is_empty();
        }
        let (Some(&a), Some(&z)) = (self.points.first(), self.points.last()) else { return false };
        if self.points.len() < 2 {
            return false;
        }
        if matches!(self.tool, Tool::Pen | Tool::Highlighter) {
            return self.points.windows(2).any(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1) >= 1.0);
        }
        (z.0 - a.0).hypot(z.1 - a.1) >= 4.0
    }

    fn path(&self) -> Option<Path> {
        let (a, z) = (*self.points.first()?, *self.points.last()?);
        let mut p = PathBuilder::new();
        match self.tool {
            Tool::Text => return None,
            _ if !self.is_meaningful() => return None,
            Tool::Pen | Tool::Highlighter => {
                p.move_to(a.0, a.1);
                for w in self.points.windows(2) {
                    p.quad_to(w[0].0, w[0].1, (w[0].0 + w[1].0) * 0.5, (w[0].1 + w[1].1) * 0.5);
                }
                p.line_to(z.0, z.1);
            }
            Tool::Line => {
                p.move_to(a.0, a.1);
                p.line_to(z.0, z.1);
            }
            Tool::Arrow => {
                let (dx, dy) = (z.0 - a.0, z.1 - a.1);
                let len = dx.hypot(dy);
                let (ux, uy, head) = (dx / len, dy / len, (self.thickness * 5.2).min(len * 0.55));
                p.move_to(a.0, a.1);
                p.line_to(z.0, z.1);
                for side in [-0.52f32, 0.52] {
                    p.move_to(z.0, z.1);
                    p.line_to(z.0 - head * (ux + uy * side), z.1 - head * (uy - ux * side));
                }
            }
            Tool::Box => {
                p.push_rect(Rect::from_ltrb(a.0.min(z.0), a.1.min(z.1), a.0.max(z.0), a.1.max(z.1))?);
            }
        }
        p.finish()
    }
}

fn paint_shape_onto(img: &mut Image, s: &Shape, scale: f32, show_caret: bool) {
    if s.tool == Tool::Text {
        let Some(&(x, y)) = s.points.first() else { return };
        let display = if show_caret { format!("{}|", s.text) } else { s.text.clone() };
        if display.is_empty() {
            return;
        }
        paint_text_annotation(img, &display, x, y, s.color, (s.thickness * 5.2).clamp(16.0 * scale, 56.0 * scale), scale);
        return;
    }
    let Some(path) = s.path() else { return };
    let (w, h) = (img.w as u32, img.h as u32);
    let Some(mut map) = PixmapMut::from_bytes(&mut img.data, w, h) else { return };
    let mut paint = Paint { anti_alias: true, ..Default::default() };

    if s.tool == Tool::Highlighter {
        let c = s.color.bgra(105);
        paint.set_color_rgba8(c.0, c.1, c.2, c.3);
        let stroke = Stroke { width: s.thickness * 4.5, line_cap: LineCap::Square, line_join: LineJoin::Round, ..Default::default() };
        map.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        return;
    }

    let halo = s.color.halo();
    let main = s.color.bgra(255);
    for (col, extra) in [(halo, (2.6 * scale).max(2.0)), (main, 0.0)] {
        paint.set_color_rgba8(col.0, col.1, col.2, col.3);
        let stroke = Stroke { width: s.thickness + extra, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
        map.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn paint_text_annotation(img: &mut Image, text: &str, x: f32, y: f32, color: Rgb, font_px: f32, scale: f32) {
    let Some((tw, th, alpha)) = crate::here::paint::rasterize_text(text, font_px) else { return };
    let pad_x = (8.0 * scale).round();
    let pad_y = (4.0 * scale).round();
    let box_w = tw as f32 + pad_x * 2.0;
    let box_h = th as f32 + pad_y * 2.0;
    let bx = x.clamp(4.0, (img.w as f32 - box_w - 4.0).max(4.0));
    let by = (y - box_h * 0.5).clamp(4.0, (img.h as f32 - box_h - 4.0).max(4.0));

    let luma = 0.299 * color.0 as f32 + 0.587 * color.1 as f32 + 0.114 * color.2 as f32;
    let pill_bg = if luma < 70.0 { (245, 245, 245, 225) } else { (18, 18, 20, 210) };
    let pill_edge = color.bgra(200);
    if let Some(mut map) = PixmapMut::from_bytes(&mut img.data, img.w as u32, img.h as u32) {
        fill_rounded(&mut map, [bx, by, box_w, box_h], 6.0 * scale, pill_bg);
        stroke_rounded(&mut map, [bx, by, box_w, box_h], 6.0 * scale, (1.5 * scale).max(1.0), pill_edge);
    }
    blit_alpha(img, (bx + pad_x).round() as i32, (by + pad_y).round() as i32, tw, th, &alpha, color.bgra(255));
}

fn paint_tooltip(img: &mut Image, text: &str, center_x: f32, bottom_y: f32, scale: f32) {
    let Some((tw, th, alpha)) = crate::here::paint::rasterize_text(text, (13.0 * scale).max(11.0)) else { return };
    let pad_x = (8.0 * scale).round();
    let pad_y = (4.0 * scale).round();
    let bw = tw as f32 + pad_x * 2.0;
    let bh = th as f32 + pad_y * 2.0;
    let bx = (center_x - bw * 0.5).clamp(6.0, (img.w as f32 - bw - 6.0).max(6.0));
    let by = (bottom_y - bh).max(6.0);
    if let Some(mut map) = PixmapMut::from_bytes(&mut img.data, img.w as u32, img.h as u32) {
        fill_rounded(&mut map, [bx, by, bw, bh], 6.0 * scale, (24, 24, 26, 235));
        stroke_rounded(&mut map, [bx, by, bw, bh], 6.0 * scale, 1.0 * scale, (255, 255, 255, 50));
    }
    blit_alpha(img, (bx + pad_x).round() as i32, (by + pad_y).round() as i32, tw, th, &alpha, (255, 255, 255, 245));
}

fn blit_alpha(img: &mut Image, ox: i32, oy: i32, tw: usize, th: usize, alpha: &[u8], bgra: (u8, u8, u8, u8)) {
    let (iw, ih) = (img.w as i32, img.h as i32);
    for y in 0..th {
        let dy = oy + y as i32;
        if dy < 0 || dy >= ih {
            continue;
        }
        for x in 0..tw {
            let dx = ox + x as i32;
            if dx < 0 || dx >= iw {
                continue;
            }
            let a = (alpha[y * tw + x] as u32 * bgra.3 as u32) / 255;
            if a == 0 {
                continue;
            }
            let dst = &mut img.data[((dy as usize) * img.w + dx as usize) * 4..][..4];
            let inv = 255 - a;
            dst[0] = ((bgra.0 as u32 * a + dst[0] as u32 * inv) / 255) as u8;
            dst[1] = ((bgra.1 as u32 * a + dst[1] as u32 * inv) / 255) as u8;
            dst[2] = ((bgra.2 as u32 * a + dst[2] as u32 * inv) / 255) as u8;
        }
    }
}

/// Crisp vector cursor drawn ONLY onto recorded video frames while frozen so viewers see the speaker pointing & drawing.
fn paint_cursor(img: &mut Image, x: f32, y: f32, scale: f32) {
    let Some(mut map) = PixmapMut::from_bytes(&mut img.data, img.w as u32, img.h as u32) else { return };
    let k = scale.max(1.0);
    let pts = [(0.0, 0.0), (0.0, 19.0), (4.6, 14.8), (8.2, 22.0), (10.8, 20.6), (7.3, 13.5), (13.4, 13.2)];
    let mut pb = PathBuilder::new();
    pb.move_to(x + pts[0].0 * k, y + pts[0].1 * k);
    for &(px, py) in &pts[1..] {
        pb.line_to(x + px * k, y + py * k);
    }
    pb.close();
    let Some(path) = pb.finish() else { return };
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    paint.set_color_rgba8(255, 255, 255, 255);
    map.stroke_path(&path, &paint, &Stroke { width: 2.8 * k, line_join: LineJoin::Round, ..Default::default() }, Transform::identity(), None);
    paint.set_color_rgba8(20, 20, 20, 255);
    map.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
}

// ---------------------------------------------------------------- vector icons & rounded rects

fn rounded_rect_path(r: [f32; 4], rad: f32) -> Option<Path> {
    let (x, y, w, h) = (r[0], r[1], r[2], r[3]);
    let rad = rad.min(w * 0.5).min(h * 0.5).max(0.0);
    let k = rad * 0.5522848;
    let mut p = PathBuilder::new();
    p.move_to(x + rad, y);
    p.line_to(x + w - rad, y);
    p.cubic_to(x + w - rad + k, y, x + w, y + rad - k, x + w, y + rad);
    p.line_to(x + w, y + h - rad);
    p.cubic_to(x + w, y + h - rad + k, x + w - rad + k, y + h, x + w - rad, y + h);
    p.line_to(x + rad, y + h);
    p.cubic_to(x + rad - k, y + h, x, y + h - rad + k, x, y + h - rad);
    p.line_to(x, y + rad);
    p.cubic_to(x, y + rad - k, x + rad - k, y, x + rad, y);
    p.close();
    p.finish()
}

fn fill_rounded(map: &mut PixmapMut, r: [f32; 4], rad: f32, bgra: (u8, u8, u8, u8)) {
    let Some(p) = rounded_rect_path(r, rad) else { return };
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    paint.set_color_rgba8(bgra.0, bgra.1, bgra.2, bgra.3);
    map.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
}

fn stroke_rounded(map: &mut PixmapMut, r: [f32; 4], rad: f32, width: f32, bgra: (u8, u8, u8, u8)) {
    let Some(p) = rounded_rect_path(r, rad) else { return };
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    paint.set_color_rgba8(bgra.0, bgra.1, bgra.2, bgra.3);
    map.stroke_path(&p, &paint, &Stroke { width, ..Default::default() }, Transform::identity(), None);
}

fn paint_tool_icon(map: &mut PixmapMut, tool: Tool, r: [f32; 4], k: f32, bgra: (u8, u8, u8, u8)) {
    let (cx, cy) = (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    paint.set_color_rgba8(bgra.0, bgra.1, bgra.2, bgra.3);
    let stroke = Stroke { width: 1.9 * k, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    let mut p = PathBuilder::new();
    match tool {
        Tool::Pen => {
            // Diagonal pen nib + squiggle
            p.move_to(cx - 7.0 * k, cy + 7.0 * k);
            p.line_to(cx - 3.5 * k, cy + 6.0 * k);
            p.line_to(cx + 6.5 * k, cy - 4.0 * k);
            p.line_to(cx + 4.0 * k, cy - 6.5 * k);
            p.line_to(cx - 6.0 * k, cy + 3.5 * k);
            p.close();
        }
        Tool::Line => {
            p.move_to(cx - 7.0 * k, cy + 7.0 * k);
            p.line_to(cx + 7.0 * k, cy - 7.0 * k);
        }
        Tool::Arrow => {
            p.move_to(cx - 7.0 * k, cy + 7.0 * k);
            p.line_to(cx + 7.0 * k, cy - 7.0 * k);
            p.move_to(cx + 1.0 * k, cy - 7.0 * k);
            p.line_to(cx + 7.0 * k, cy - 7.0 * k);
            p.line_to(cx + 7.0 * k, cy - 1.0 * k);
        }
        Tool::Box => {
            if let Some(rc) = Rect::from_ltrb(cx - 7.5 * k, cy - 5.5 * k, cx + 7.5 * k, cy + 5.5 * k) {
                p.push_rect(rc);
            }
        }
        Tool::Highlighter => {
            // Broad angled marker tip + underline bar
            p.move_to(cx - 7.5 * k, cy + 6.5 * k);
            p.line_to(cx + 7.5 * k, cy + 6.5 * k);
            if let Some(path) = p.finish() {
                let wide = Stroke { width: 3.4 * k, line_cap: LineCap::Square, ..Default::default() };
                paint.set_color_rgba8(bgra.0, bgra.1, bgra.2, bgra.3 / 2);
                map.stroke_path(&path, &paint, &wide, Transform::identity(), None);
            }
            paint.set_color_rgba8(bgra.0, bgra.1, bgra.2, bgra.3);
            let mut m = PathBuilder::new();
            m.move_to(cx - 4.0 * k, cy + 3.0 * k);
            m.line_to(cx + 4.5 * k, cy - 6.0 * k);
            m.line_to(cx + 7.0 * k, cy - 3.5 * k);
            m.line_to(cx - 1.0 * k, cy + 4.5 * k);
            m.close();
            if let Some(path) = m.finish() {
                map.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
            }
            return;
        }
        Tool::Text => {
            // Crisp 'T' glyph
            p.move_to(cx - 6.5 * k, cy - 6.5 * k);
            p.line_to(cx + 6.5 * k, cy - 6.5 * k);
            p.move_to(cx, cy - 6.5 * k);
            p.line_to(cx, cy + 7.0 * k);
            p.move_to(cx - 3.0 * k, cy + 7.0 * k);
            p.line_to(cx + 3.0 * k, cy + 7.0 * k);
        }
    }
    if let Some(path) = p.finish() {
        map.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn paint_undo_icon(map: &mut PixmapMut, r: [f32; 4], k: f32, bgra: (u8, u8, u8, u8)) {
    let (cx, cy) = (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    paint.set_color_rgba8(bgra.0, bgra.1, bgra.2, bgra.3);
    let stroke = Stroke { width: 1.9 * k, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    let mut p = PathBuilder::new();
    p.move_to(cx - 6.5 * k, cy - 2.0 * k);
    p.line_to(cx + 2.0 * k, cy - 2.0 * k);
    p.cubic_to(cx + 7.5 * k, cy - 2.0 * k, cx + 7.5 * k, cy + 6.0 * k, cx + 1.5 * k, cy + 6.0 * k);
    p.line_to(cx - 2.5 * k, cy + 6.0 * k);
    p.move_to(cx - 3.0 * k, cy - 5.5 * k);
    p.line_to(cx - 6.5 * k, cy - 2.0 * k);
    p.line_to(cx - 3.0 * k, cy + 1.5 * k);
    if let Some(path) = p.finish() {
        map.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn paint_clear_icon(map: &mut PixmapMut, r: [f32; 4], k: f32, bgra: (u8, u8, u8, u8)) {
    let (cx, cy) = (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    paint.set_color_rgba8(bgra.0, bgra.1, bgra.2, bgra.3);
    let stroke = Stroke { width: 1.9 * k, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    let mut p = PathBuilder::new();
    // Crisp X mark
    p.move_to(cx - 5.5 * k, cy - 5.5 * k);
    p.line_to(cx + 5.5 * k, cy + 5.5 * k);
    p.move_to(cx + 5.5 * k, cy - 5.5 * k);
    p.line_to(cx - 5.5 * k, cy + 5.5 * k);
    if let Some(path) = p.finish() {
        map.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn paint_done_icon(map: &mut PixmapMut, r: [f32; 4], k: f32, bgra: (u8, u8, u8, u8)) {
    let (cx, cy) = (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5);
    let mut paint = Paint { anti_alias: true, ..Default::default() };
    paint.set_color_rgba8(bgra.0, bgra.1, bgra.2, bgra.3);
    let stroke = Stroke { width: 2.3 * k, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
    let mut p = PathBuilder::new();
    p.move_to(cx - 6.0 * k, cy + 0.5 * k);
    p.line_to(cx - 1.5 * k, cy + 5.0 * k);
    p.line_to(cx + 6.5 * k, cy - 4.5 * k);
    if let Some(path) = p.finish() {
        map.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet() -> Sheet {
        Sheet::new(Image { w: 800, h: 600, data: [10, 20, 30, 255].repeat(800 * 600) })
    }
    fn px(i: &Image, x: usize, y: usize) -> [u8; 3] {
        i.data[(y * i.w + x) * 4..][..3].try_into().unwrap()
    }

    #[test]
    fn a_line_is_red_and_the_rest_untouched() {
        let mut s = sheet();
        s.begin(Tool::Arrow, 40.0, 120.0);
        s.to(300.0, 120.0);
        s.end();
        let i = s.picture();
        assert_eq!((px(&i, 150, 120), px(&i, 150, 40)), ([48, 59, 255], [10, 20, 30]));
        s.undo();
        assert_eq!(s.picture().data, sheet().base.data);
    }

    #[test]
    fn a_click_leaves_nothing() {
        for t in [Tool::Pen, Tool::Line, Tool::Arrow, Tool::Box, Tool::Highlighter] {
            let mut s = sheet();
            s.begin(t, 50.0, 50.0);
            s.end();
            assert!(s.shapes.is_empty());
        }
    }

    #[test]
    fn toolbar_selects_tools_colors_and_done_without_leaking_into_saved_still() {
        let mut s = sheet();
        let l = s.layout();
        // Click Arrow tool on toolbar
        let (_, arrow_r) = l.tools.iter().find(|x| x.0 == Tool::Arrow).unwrap();
        s.mouse_down(arrow_r[0] + 5.0, arrow_r[1] + 5.0, false, false);
        s.mouse_up();
        assert_eq!(s.tool, Tool::Arrow);
        // Click Yellow swatch (index 1)
        let yellow_r = l.colors[1];
        s.mouse_down(yellow_r[0] + 5.0, yellow_r[1] + 5.0, false, false);
        s.mouse_up();
        assert_eq!(s.color, 1);
        // Toolbar must show on overlay_frame, NOT on clean picture()!
        let ov = s.overlay_frame();
        let clean = s.picture();
        assert_ne!(ov.data, clean.data);
        assert_eq!(clean.data, s.base.data);
        // Draw a text annotation & check summary metadata!
        s.select_shortcut('6');
        assert_eq!(s.tool, Tool::Text);
        s.mouse_down(120.0, 120.0, false, false);
        s.type_text("fix padding");
        s.enter();
        assert_eq!(s.summary(), vec!["text: \"fix padding\""]);
        // Click Done button on toolbar
        s.mouse_down(l.done[0] + 5.0, l.done[1] + 5.0, false, false);
        assert!(s.done);
    }

    #[test]
    fn visual_preview_if_requested() {
        let Ok(out_path) = std::env::var("VROMPT_PREVIEW") else { return };
        let mut s = Sheet::new(Image { w: 1280, h: 720, data: [30, 24, 20, 255].repeat(1280 * 720) });
        // Draw yellow highlighter, blue box, red arrow, green pen, and white text label!
        s.color = 1; // Yellow
        s.tool = Tool::Highlighter;
        s.mouse_down(140.0, 160.0, false, false);
        s.mouse_move(540.0, 160.0, false);
        s.mouse_up();

        s.color = 3; // Blue
        s.tool = Tool::Box;
        s.mouse_down(120.0, 220.0, false, false);
        s.mouse_move(460.0, 320.0, false);
        s.mouse_up();

        s.color = 0; // Red
        s.tool = Tool::Arrow;
        s.mouse_down(660.0, 370.0, false, false);
        s.mouse_move(475.0, 275.0, false);
        s.mouse_up();

        s.color = 2; // Green
        s.tool = Tool::Pen;
        s.mouse_down(720.0, 190.0, false, false);
        for i in 1..20 {
            let t = i as f32 * 0.35;
            s.mouse_move(720.0 + i as f32 * 14.0, 190.0 + t.sin() * 28.0, false);
        }
        s.mouse_up();

        s.color = 0; // Red text label
        s.tool = Tool::Text;
        s.mouse_down(670.0, 395.0, false, false);
        s.type_text("Fix alignment here!");
        s.enter();

        // Hover over Arrow button so tooltip renders too!
        let l = s.layout();
        let (_, arrow_r) = l.tools.iter().find(|x| x.0 == Tool::Arrow).unwrap();
        s.tool = Tool::Arrow;
        s.mouse_move(arrow_r[0] + 10.0, arrow_r[1] + 10.0, false);

        let img = s.overlay_frame();
        crate::still::save(&img, std::path::Path::new(&out_path)).unwrap();
    }
}
