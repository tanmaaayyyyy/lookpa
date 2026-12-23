//! A small software rasteriser for the overlay: anti-aliased outlines, lines,
//! circles and cards into a premultiplied ARGB buffer that a layered window
//! shows with per-pixel alpha. Text comes from a [`Fonts`] (GDI on Windows,
//! a stand-in in tests), so everything here runs and is tested on any OS.

use lookpa_client_core::draw::{Drawing, Pt, Rect, Shape};

/// Coverage of text, one byte per pixel (0 = none).
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub a: Vec<u8>,
}

pub trait Fonts {
    /// Size of `text` laid out at `size` px, wrapped at `max_w`.
    fn measure(&self, text: &str, size: f64, max_w: f64) -> (f64, f64);
    fn mask(&self, text: &str, size: f64, max_w: f64, bold: bool) -> Mask;
}

/// Premultiplied 0xAARRGGBB, the layered window's format.
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
}

fn unpack(c: u32) -> (f32, f32, f32, f32) {
    (
        (c >> 24) as f32 / 255.0,
        ((c >> 16) & 0xFF) as f32 / 255.0,
        ((c >> 8) & 0xFF) as f32 / 255.0,
        (c & 0xFF) as f32 / 255.0,
    )
}

fn pack(a: f32, r: f32, g: f32, b: f32) -> u32 {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    (q(a) << 24) | (q(r) << 16) | (q(g) << 8) | q(b)
}

/// 0xRRGGBBAA to (r, g, b, a) in 0..1.
fn rgba(c: u32) -> (f32, f32, f32, f32) {
    (
        (c >> 24) as f32 / 255.0,
        ((c >> 16) & 0xFF) as f32 / 255.0,
        ((c >> 8) & 0xFF) as f32 / 255.0,
        (c & 0xFF) as f32 / 255.0,
    )
}

fn with_alpha(c: u32, k: f64) -> u32 {
    let a = ((c & 0xFF) as f64 * k).round().clamp(0.0, 255.0) as u32;
    (c & !0xFF) | a
}

type Seg = (Pt, Pt);

fn seg_dist(p: Pt, s: &Seg) -> f64 {
    let (a, b) = *s;
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let l2 = dx * dx + dy * dy;
    let t = if l2 == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / l2).clamp(0.0, 1.0)
    };
    ((p.0 - a.0 - t * dx).powi(2) + (p.1 - a.1 - t * dy).powi(2)).sqrt()
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![0; w * h],
        }
    }

    pub fn clear(&mut self) {
        self.px.fill(0);
    }

    /// Composite `color` (0xRRGGBBAA) at (x, y) with extra coverage `cov`.
    fn over(&mut self, x: usize, y: usize, color: u32, cov: f32) {
        let (r, g, b, a) = rgba(color);
        let sa = a * cov;
        if sa <= 0.0 {
            return;
        }
        let (da, dr, dg, db) = unpack(self.px[y * self.w + x]);
        let k = 1.0 - sa;
        self.px[y * self.w + x] = pack(sa + da * k, r * sa + dr * k, g * sa + dg * k, b * sa + db * k);
    }

    /// Paint where `dist(point)` (in px, negative inside) says, anti-aliased,
    /// over the box `bb` only.
    fn paint(&mut self, bb: Rect, color: u32, dist: impl Fn(Pt) -> f64) {
        let x0 = (bb.x.floor().max(0.0)) as usize;
        let y0 = (bb.y.floor().max(0.0)) as usize;
        let x1 = ((bb.x + bb.w).ceil().max(0.0) as usize).min(self.w);
        let y1 = ((bb.y + bb.h).ceil().max(0.0) as usize).min(self.h);
        for y in y0..y1 {
            for x in x0..x1 {
                let d = dist((x as f64 + 0.5, y as f64 + 0.5));
                let cov = (0.5 - d).clamp(0.0, 1.0) as f32;
                if cov > 0.0 {
                    self.over(x, y, color, cov);
                }
            }
        }
    }

    pub fn segments(&mut self, segs: &[Seg], width: f64, color: u32) {
        if segs.is_empty() {
            return;
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for (a, b) in segs {
            for p in [a, b] {
                x0 = x0.min(p.0);
                y0 = y0.min(p.1);
                x1 = x1.max(p.0);
                y1 = y1.max(p.1);
            }
        }
        let pad = width / 2.0 + 1.5;
        let bb = Rect::new(x0 - pad, y0 - pad, x1 - x0 + 2.0 * pad, y1 - y0 + 2.0 * pad);
        self.paint(bb, color, |p| {
            segs.iter().map(|s| seg_dist(p, s)).fold(f64::MAX, f64::min) - width / 2.0
        });
    }

    fn round_rect_sd(r: &Rect, radius: f64, p: Pt) -> f64 {
        let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        let rad = radius.min(r.w / 2.0).min(r.h / 2.0);
        let (qx, qy) = (
            (p.0 - cx).abs() - (r.w / 2.0 - rad),
            (p.1 - cy).abs() - (r.h / 2.0 - rad),
        );
        (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt() + qx.max(qy).min(0.0) - rad
    }

    pub fn fill_round_rect(&mut self, r: Rect, radius: f64, color: u32) {
        let bb = Rect::new(r.x - 1.0, r.y - 1.0, r.w + 2.0, r.h + 2.0);
        self.paint(bb, color, |p| Self::round_rect_sd(&r, radius, p));
    }

    pub fn stroke_round_rect(&mut self, r: Rect, radius: f64, width: f64, color: u32) {
        let pad = width / 2.0 + 1.5;
        let bb = Rect::new(r.x - pad, r.y - pad, r.w + 2.0 * pad, r.h + 2.0 * pad);
        self.paint(bb, color, |p| Self::round_rect_sd(&r, radius, p).abs() - width / 2.0);
    }

    fn ellipse_sd(r: &Rect, p: Pt) -> f64 {
        let (rx, ry) = ((r.w / 2.0).max(0.5), (r.h / 2.0).max(0.5));
        let (dx, dy) = (p.0 - (r.x + rx), p.1 - (r.y + ry));
        (((dx / rx).powi(2) + (dy / ry).powi(2)).sqrt() - 1.0) * rx.min(ry)
    }

    pub fn fill_ellipse(&mut self, r: Rect, color: u32) {
        let bb = Rect::new(r.x - 1.0, r.y - 1.0, r.w + 2.0, r.h + 2.0);
        self.paint(bb, color, |p| Self::ellipse_sd(&r, p));
    }

    pub fn stroke_ellipse(&mut self, r: Rect, width: f64, color: u32) {
        let pad = width / 2.0 + 1.5;
        let bb = Rect::new(r.x - pad, r.y - pad, r.w + 2.0 * pad, r.h + 2.0 * pad);
        self.paint(bb, color, |p| Self::ellipse_sd(&r, p).abs() - width / 2.0);
    }

    /// Fill the closed shape through `pts` (even-odd), anti-aliased.
    pub fn fill_polygon(&mut self, pts: &[Pt], color: u32) {
        if pts.len() < 3 {
            return;
        }
        let edges: Vec<Seg> = (0..pts.len()).map(|i| (pts[i], pts[(i + 1) % pts.len()])).collect();
        let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
        for p in pts {
            x0 = x0.min(p.0);
            y0 = y0.min(p.1);
            x1 = x1.max(p.0);
            y1 = y1.max(p.1);
        }
        let bb = Rect::new(x0 - 1.0, y0 - 1.0, x1 - x0 + 2.0, y1 - y0 + 2.0);
        self.paint(bb, color, |p| {
            let near = edges.iter().map(|s| seg_dist(p, s)).fold(f64::MAX, f64::min);
            let crossings = edges
                .iter()
                .filter(|(a, b)| (a.1 > p.1) != (b.1 > p.1) && p.0 < a.0 + (p.1 - a.1) / (b.1 - a.1) * (b.0 - a.0))
                .count();
            if crossings % 2 == 1 { -near } else { near }
        });
    }

    /// Text coverage `m` at (x, y) in `color`.
    pub fn text(&mut self, m: &Mask, x: f64, y: f64, color: u32) {
        let (ox, oy) = (x.round() as i64, y.round() as i64);
        for my in 0..m.h {
            for mx in 0..m.w {
                let a = m.a[my * m.w + mx];
                let (px, py) = (ox + mx as i64, oy + my as i64);
                if a > 0 && px >= 0 && py >= 0 && (px as usize) < self.w && (py as usize) < self.h {
                    self.over(px as usize, py as usize, color, a as f32 / 255.0);
                }
            }
        }
    }
}

/// A curved (or straight) line from `a` to `b`, with its arrowhead at `b`.
pub fn arrow_segments(a: Pt, b: Pt, straight: bool, head: f64) -> Vec<Seg> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len = (dx * dx + dy * dy).sqrt().max(1.0);
    let bend = if straight { 0.0 } else { 0.18 * len };
    let ctrl = ((a.0 + b.0) / 2.0 - dy / len * bend, (a.1 + b.1) / 2.0 + dx / len * bend);
    let at = |t: f64| {
        let u = 1.0 - t;
        (
            u * u * a.0 + 2.0 * u * t * ctrl.0 + t * t * b.0,
            u * u * a.1 + 2.0 * u * t * ctrl.1 + t * t * b.1,
        )
    };
    let mut segs: Vec<Seg> = (0..24)
        .map(|i| (at(i as f64 / 24.0), at((i + 1) as f64 / 24.0)))
        .collect();
    // The head follows the curve's direction at its end.
    let (px, py) = at(0.95);
    let ang = (b.1 - py).atan2(b.0 - px);
    for side in [-0.5f64, 0.5] {
        let t = ang + std::f64::consts::PI + side;
        segs.push((b, (b.0 + head * t.cos(), b.1 + head * t.sin())));
    }
    segs
}

/// A centred rectangle for text of size `(w, h)` with padding.
fn padded(at: Pt, size: (f64, f64), pad: f64) -> Rect {
    Rect::new(at.0, at.1, size.0 + 2.0 * pad, size.1 + 2.0 * pad)
}

fn pill(c: &mut Canvas, f: &dyn Fonts, at: Pt, text: &str, color: u32, scale: f64, alpha: f64) {
    let size = 15.0 * scale;
    let (w, h) = f.measure(text, size, 520.0 * scale);
    let pad = 6.0 * scale;
    let r = padded(at, (w, h), pad);
    c.fill_round_rect(r, 8.0 * scale, with_alpha(color, alpha));
    let m = f.mask(text, size, 520.0 * scale, true);
    c.text(&m, r.x + pad, r.y + pad, with_alpha(0xFFFF_FFFF, alpha));
}

fn card(c: &mut Canvas, f: &dyn Fonts, at: Pt, text: &str, width: f64, scale: f64, alpha: f64) {
    let size = 16.0 * scale;
    let (w, h) = f.measure(text, size, width);
    let pad = 12.0 * scale;
    let r = padded(at, (w.max(width.min(w)), h), pad);
    c.fill_round_rect(r, 12.0 * scale, with_alpha(0x1C1C_1EE6, alpha));
    c.stroke_round_rect(r, 12.0 * scale, 1.0, with_alpha(0xFFFF_FF40, alpha));
    let m = f.mask(text, size, width, false);
    c.text(&m, r.x + pad, r.y + pad, with_alpha(0xFFFF_FFFF, alpha));
}

/// Draw `items` (with their fade alpha) into `canvas`, whose top-left is the
/// global point `origin`. `scale` is the monitor's DPI scale (1.0 at 96).
pub fn render(canvas: &mut Canvas, origin: Pt, items: &[(&Drawing, f64)], fonts: &dyn Fonts, scale: f64) {
    let to = |p: Pt| (p.0 - origin.0, p.1 - origin.1);
    let rect = |r: &Rect| Rect::new(r.x - origin.0, r.y - origin.1, r.w, r.h);
    for (d, alpha) in items {
        let color = with_alpha(d.color, *alpha);
        let w = d.width * scale.clamp(1.0, 2.0);
        match &d.shape {
            Shape::Box { rect: r, label } => {
                let r = rect(r);
                canvas.fill_round_rect(r, 6.0 * scale, with_alpha(d.color, 0.12 * alpha));
                canvas.stroke_round_rect(r, 6.0 * scale, w, color);
                if let Some(t) = label {
                    let h = fonts.measure(t, 15.0 * scale, 520.0 * scale).1 + 12.0 * scale;
                    pill(canvas, fonts, (r.x, r.y - h - 4.0 * scale), t, d.color, scale, *alpha);
                }
            }
            Shape::Ellipse { rect: r, label } => {
                let r = rect(r);
                canvas.stroke_ellipse(r, w, color);
                if let Some(t) = label {
                    let h = fonts.measure(t, 15.0 * scale, 520.0 * scale).1 + 12.0 * scale;
                    pill(canvas, fonts, (r.x, r.y - h - 4.0 * scale), t, d.color, scale, *alpha);
                }
            }
            Shape::Line { a, b } => canvas.segments(&[(to(*a), to(*b))], w, color),
            Shape::Arrow { a, b, label, straight } => {
                canvas.segments(&arrow_segments(to(*a), to(*b), *straight, 16.0 * scale + w), w, color);
                if let Some(t) = label {
                    let (ax, ay) = to(*a);
                    let h = fonts.measure(t, 15.0 * scale, 520.0 * scale).1 + 12.0 * scale;
                    pill(canvas, fonts, (ax, ay - h - 4.0 * scale), t, d.color, scale, *alpha);
                }
            }
            Shape::Stroke { pts } | Shape::Ink { pts, .. } => {
                let segs: Vec<Seg> = pts.windows(2).map(|p| (to(p[0]), to(p[1]))).collect();
                canvas.segments(&segs, w, color);
            }
            Shape::Step { n, at, label } => {
                let (x, y) = to(*at);
                let r = 13.0 * scale;
                canvas.fill_ellipse(Rect::new(x - r, y - r, 2.0 * r, 2.0 * r), color);
                let num = n.to_string();
                let m = fonts.mask(&num, 14.0 * scale, 60.0, true);
                canvas.text(
                    &m,
                    x - m.w as f64 / 2.0,
                    y - m.h as f64 / 2.0,
                    with_alpha(0xFFFF_FFFF, *alpha),
                );
                if let Some(t) = label {
                    pill(canvas, fonts, (x + r + 6.0 * scale, y - r), t, d.color, scale, *alpha);
                }
            }
            Shape::Label { at, text } => pill(canvas, fonts, to(*at), text, d.color, scale, *alpha),
            Shape::Card { at, text } => card(canvas, fonts, to(*at), text, 320.0 * scale, scale, *alpha),
            Shape::Answer { at, text } => card(canvas, fonts, to(*at), text, 420.0 * scale, scale, *alpha),
            Shape::Text { at, text } => {
                let m = fonts.mask(text, 18.0 * scale, 900.0 * scale, true);
                let (x, y) = to(*at);
                for (ox, oy) in [(-1.0, 0.0), (1.0, 0.0), (0.0, -1.0), (0.0, 1.0)] {
                    canvas.text(&m, x + ox, y + oy, with_alpha(0x0000_00C0, *alpha));
                }
                canvas.text(
                    &m,
                    x,
                    y,
                    with_alpha(if d.color == 0x4285_FFFF { 0xFFFF_FFFF } else { d.color }, *alpha),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lookpa_client_core::draw::BLUE;

    struct Blocks;
    impl Fonts for Blocks {
        fn measure(&self, text: &str, size: f64, _: f64) -> (f64, f64) {
            (text.chars().count() as f64 * size * 0.5, size * 1.2)
        }
        fn mask(&self, text: &str, size: f64, max_w: f64, _: bool) -> Mask {
            let (w, h) = self.measure(text, size, max_w);
            Mask {
                w: w as usize,
                h: h as usize,
                a: vec![255; w as usize * h as usize],
            }
        }
    }

    fn drawing(shape: Shape) -> Drawing {
        Drawing {
            id: None,
            keep: false,
            color: BLUE,
            width: 4.0,
            shape,
        }
    }

    /// The box of the non-transparent pixels, (x0, y0, x1, y1).
    fn ink_bounds(c: &Canvas) -> Option<(usize, usize, usize, usize)> {
        let mut b: Option<(usize, usize, usize, usize)> = None;
        for y in 0..c.h {
            for x in 0..c.w {
                if c.px[y * c.w + x] >> 24 != 0 {
                    b = Some(match b {
                        None => (x, y, x, y),
                        Some((a, bb, cc, dd)) => (a.min(x), bb.min(y), cc.max(x), dd.max(y)),
                    });
                }
            }
        }
        b
    }

    #[test]
    fn a_box_is_drawn_at_its_place_on_a_monitor_left_of_the_primary_one() {
        // The monitor's top-left is global (-2560, -200): the box at global
        // (-2160, 100) 160x80 is at (400, 300) on the canvas.
        let mut c = Canvas::new(2560, 1440);
        let d = drawing(Shape::Box {
            rect: Rect::new(-2160.0, 100.0, 160.0, 80.0),
            label: None,
        });
        render(&mut c, (-2560.0, -200.0), &[(&d, 1.0)], &Blocks, 1.0);
        let (x0, y0, x1, y1) = ink_bounds(&c).unwrap();
        assert!((x0 as i64 - (400 - 2)).abs() <= 1, "{x0}");
        assert!((y0 as i64 - (300 - 2)).abs() <= 1, "{y0}");
        assert!((x1 as i64 - (560 + 2)).abs() <= 1, "{x1}");
        assert!((y1 as i64 - (380 + 2)).abs() <= 1, "{y1}");
        // The outline is solid, the middle is only a light tint.
        assert_eq!(c.px[300 * 2560 + 480] >> 24, 255);
        assert!(c.px[340 * 2560 + 480] >> 24 < 60);
    }

    #[test]
    fn a_circle_is_a_ring_around_its_centre_and_a_shape_off_the_monitor_draws_nothing() {
        let mut c = Canvas::new(400, 400);
        let d = drawing(Shape::Ellipse {
            rect: Rect::new(100.0, 100.0, 200.0, 200.0),
            label: None,
        });
        render(&mut c, (0.0, 0.0), &[(&d, 1.0)], &Blocks, 1.0);
        assert_eq!(c.px[200 * 400 + 200], 0, "the middle is empty");
        assert!(c.px[200 * 400 + 100] >> 24 > 200, "the ring is at the left edge");
        let (x0, y0, x1, y1) = ink_bounds(&c).unwrap();
        assert!(x0 >= 96 && x1 <= 304 && y0 >= 96 && y1 <= 304, "{x0} {y0} {x1} {y1}");
        let mut other = Canvas::new(400, 400);
        render(&mut other, (1000.0, 0.0), &[(&d, 1.0)], &Blocks, 1.0);
        assert!(ink_bounds(&other).is_none());
    }

    #[test]
    fn an_arrow_ends_with_its_head_on_the_target_and_fading_lowers_alpha() {
        let mut c = Canvas::new(300, 300);
        let d = drawing(Shape::Arrow {
            a: (20.0, 20.0),
            b: (200.0, 150.0),
            label: None,
            straight: true,
        });
        render(&mut c, (0.0, 0.0), &[(&d, 1.0)], &Blocks, 1.0);
        let (_, _, x1, y1) = ink_bounds(&c).unwrap();
        assert!(
            (x1 as i64 - 200).abs() <= 4 && (y1 as i64 - 150).abs() <= 4,
            "{x1} {y1}"
        );
        let mut f = Canvas::new(300, 300);
        render(&mut f, (0.0, 0.0), &[(&d, 0.25)], &Blocks, 1.0);
        let at = |c: &Canvas| c.px[85 * 300 + 110] >> 24;
        assert!(at(&f) > 0 && at(&f) < at(&c));
    }

    #[test]
    fn text_cards_and_labels_land_where_they_are_anchored() {
        let mut c = Canvas::new(500, 300);
        let d = drawing(Shape::Card {
            at: (50.0, 60.0),
            text: "Click here".into(),
        });
        render(&mut c, (0.0, 0.0), &[(&d, 1.0)], &Blocks, 1.0);
        let (x0, y0, _, _) = ink_bounds(&c).unwrap();
        assert!((x0 as i64 - 50).abs() <= 2 && (y0 as i64 - 60).abs() <= 2, "{x0} {y0}");
    }
}
