//! Drawing on a frozen picture: freehand, arrows and boxes, in one strong colour with a pale edge so it shows on anything.
use crate::still::Image;
use tiny_skia::*;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Tool { Pen, Arrow, Box }

pub struct Shape { tool: Tool, points: Vec<(f32, f32)> }

pub struct Sheet {
    base: Image,
    pub shapes: Vec<Shape>,
    thick: f32,
}

impl Sheet {
    pub fn new(base: Image) -> Sheet {
        let thick = (base.h as f32 / 270.0).max(3.0); // 4 at 1080
        Sheet { base, shapes: vec![], thick }
    }
    pub fn begin(&mut self, tool: Tool, x: f32, y: f32) { self.shapes.push(Shape { tool, points: vec![(x, y)] }) }
    pub fn to(&mut self, x: f32, y: f32) {
        let Some(s) = self.shapes.last_mut() else { return };
        if s.tool != Tool::Pen { s.points.truncate(1) }
        s.points.push((x, y));
    }
    /// A click without a drag leaves nothing behind.
    pub fn end(&mut self) {
        if self.shapes.last().is_some_and(|s| s.path(self.thick).is_none()) { self.shapes.pop(); }
    }
    pub fn undo(&mut self) { self.shapes.pop(); }
    pub fn size(&self) -> (usize, usize) { (self.base.w, self.base.h) }

    pub fn picture(&self) -> Image {
        let mut out = self.base.clone();
        let (w, h) = (out.w as u32, out.h as u32);
        // Blue and red change places in this buffer, so they do in the colour too.
        let Some(mut map) = PixmapMut::from_bytes(&mut out.data, w, h) else { return out };
        let mut paint = Paint { anti_alias: true, ..Default::default() };
        for (colour, extra) in [((255, 255, 255, 170), 2.5), ((56, 40, 255, 255), 0.0)] {
            paint.set_color_rgba8(colour.0, colour.1, colour.2, colour.3);
            let stroke = Stroke { width: self.thick + extra, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Default::default() };
            for p in self.shapes.iter().filter_map(|s| s.path(self.thick)) { map.stroke_path(&p, &paint, &stroke, Transform::identity(), None) }
        }
        out
    }
}

impl Shape {
    fn path(&self, thick: f32) -> Option<Path> {
        let (a, z) = (*self.points.first()?, *self.points.last()?);
        let mut p = PathBuilder::new();
        match self.tool {
            _ if self.points.len() < 2 || (self.tool != Tool::Pen && (z.0 - a.0).hypot(z.1 - a.1) < 4.0) => return None,
            Tool::Pen => {
                p.move_to(a.0, a.1);
                // Through the middles of the steps: a hand-drawn line looks round, not like a saw.
                for w in self.points.windows(2) { p.quad_to(w[0].0, w[0].1, (w[0].0 + w[1].0) / 2.0, (w[0].1 + w[1].1) / 2.0) }
                p.line_to(z.0, z.1);
            }
            Tool::Arrow => {
                let (dx, dy) = (z.0 - a.0, z.1 - a.1);
                let len = dx.hypot(dy);
                let (ux, uy, head) = (dx / len, dy / len, (thick * 5.0).min(len * 0.6));
                p.move_to(a.0, a.1);
                p.line_to(z.0, z.1);
                for side in [-0.55, 0.55] {
                    p.move_to(z.0, z.1);
                    p.line_to(z.0 - head * (ux + uy * side), z.1 - head * (uy - ux * side));
                }
            }
            Tool::Box => p.push_rect(Rect::from_ltrb(a.0.min(z.0), a.1.min(z.1), a.0.max(z.0), a.1.max(z.1))?),
        }
        p.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sheet() -> Sheet { Sheet::new(Image { w: 100, h: 60, data: [10, 20, 30, 255].repeat(6000) }) }
    fn px(i: &Image, x: usize, y: usize) -> [u8; 3] { i.data[(y * i.w + x) * 4..][..3].try_into().unwrap() }

    #[test]
    fn a_line_is_red_and_the_rest_untouched() {
        let mut s = sheet();
        s.begin(Tool::Arrow, 10.0, 30.0);
        s.to(90.0, 30.0);
        s.end();
        let i = s.picture();
        assert_eq!((px(&i, 40, 30), px(&i, 40, 5)), ([56, 40, 255], [10, 20, 30]));
        s.undo();
        assert_eq!(s.picture().data, sheet().base.data);
    }
    #[test]
    fn a_click_leaves_nothing() {
        for t in [Tool::Pen, Tool::Arrow, Tool::Box] {
            let mut s = sheet();
            s.begin(t, 5.0, 5.0);
            s.end();
            assert!(s.shapes.is_empty());
        }
    }
}
