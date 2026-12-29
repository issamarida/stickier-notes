//! Ink, paper and chalk: what the board is drawn with.
//!
//! Lines and paper are drawn here, sharp at any screen scale. The few things that are hard to
//! draw in code (the wood, the eraser, the chalks, Stickier) are small pictures in
//! `assets/board`, shrunk once to the size they are shown at.

use crate::render::{Canvas, Clip, blend, rgb};
use std::sync::{Arc, LazyLock};
use std::thread::{self, Scope};

/// The blackboard. It is one flat colour, so a finished note can be copied onto it as it is.
pub const BOARD: u32 = rgb(0x11, 0x11, 0x11);
pub const INK: u32 = rgb(0x16, 0x16, 0x16);
pub const CHALK: u32 = rgb(0xf2, 0xf0, 0xea);
pub const YELLOW_CHALK: u32 = rgb(0xff, 0xe1, 0x4d);
const PIN: u32 = rgb(0xe5, 0x23, 0x2b);

pub type Point = (f32, f32);

/// `a` with `amount` (0 to 1) of `b` mixed in.
pub fn mix(a: u32, b: u32, amount: f32) -> u32 {
    blend(a, b, (amount.clamp(0.0, 1.0) * 255.0).round() as u32)
}

/// A fixed random number for a place: the same note always gets the same wobble and the chalk
/// the same grain, frame after frame.
pub fn scatter(x: i32, y: i32, seed: u32) -> u32 {
    let mut h = (x as u32).wrapping_mul(0x9e37_79b1)
        ^ (y as u32).wrapping_mul(0x85eb_ca77)
        ^ seed.wrapping_mul(0xc2b2_ae3d);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^ (h >> 15)
}

/// A number from -1 to 1.
fn wobble(i: i32, seed: u32) -> f32 {
    (scatter(i, 7, seed) & 0xffff) as f32 / 32767.5 - 1.0
}

/// How much chalk sticks at a pixel, 0 to 255: rough, with a few holes.
pub fn grain(x: i32, y: i32) -> u32 {
    let n = scatter(x, y, 1) & 0xff;
    if n < 18 { 90 } else { 190 + n / 4 }
}

/// Fills shapes with smooth edges. It adds up how much of each pixel the shapes cover, so
/// shapes that overlap (the pieces of one line) don't get darker where they meet.
#[derive(Default)]
pub struct Pen {
    cover: Vec<f32>,
    x: i32,
    y: i32,
    w: usize,
    h: usize,
}

impl Pen {
    /// Starts a drawing that stays within this box.
    pub fn start(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        let (x0, y0) = (x0.floor() as i32 - 1, y0.floor() as i32 - 1);
        self.start_box(x0, y0, x1.ceil() as i32 + 1, y1.ceil() as i32 + 1);
    }

    /// Starts a drawing of which only what is in this box is wanted.
    fn start_box(&mut self, x0: i32, y0: i32, x1: i32, y1: i32) {
        (self.x, self.y) = (x0, y0);
        self.w = (x1 - x0).max(1) as usize;
        self.h = (y1 - y0).max(1) as usize;
        self.cover.clear();
        self.cover.resize((self.w + 2) * self.h, 0.0);
    }

    fn start_around(&mut self, points: &[Point], extra: f32) {
        let fold = |f: fn(f32, f32) -> f32, start, pick: fn(&Point) -> f32| {
            points.iter().map(pick).fold(start, f)
        };
        self.start(
            fold(f32::min, f32::MAX, |p| p.0) - extra,
            fold(f32::min, f32::MAX, |p| p.1) - extra,
            fold(f32::max, f32::MIN, |p| p.0) + extra,
            fold(f32::max, f32::MIN, |p| p.1) + extra,
        );
    }

    /// Adds a filled shape.
    pub fn shape(&mut self, points: &[Point]) {
        let area: f32 = points
            .iter()
            .zip(points.iter().cycle().skip(1))
            .map(|(a, b)| a.0 * b.1 - b.0 * a.1)
            .sum();
        for (a, b) in points.iter().zip(points.iter().cycle().skip(1)) {
            // All shapes turn the same way, so overlapping ones add up instead of cancelling.
            if area < 0.0 {
                self.edge(*a, *b);
            } else {
                self.edge(*b, *a);
            }
        }
    }

    /// Adds a line through `points`.
    pub fn line(&mut self, points: &[Point], width: f32) {
        let half = width / 2.0;
        for pair in points.windows(2) {
            let (a, b) = (pair[0], pair[1]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let len = dx.hypot(dy).max(0.001);
            // Along the line and across it; a little longer at both ends to close the joints.
            let (ux, uy) = (dx / len * half * 0.5, dy / len * half * 0.5);
            let (nx, ny) = (-dy / len * half, dx / len * half);
            self.shape(&[
                (a.0 - ux + nx, a.1 - uy + ny),
                (b.0 + ux + nx, b.1 + uy + ny),
                (b.0 + ux - nx, b.1 + uy - ny),
                (a.0 - ux - nx, a.1 - uy - ny),
            ]);
        }
    }

    /// Adds one edge to the running sums (the method of the font-rs rasterizer): each row holds
    /// the change in cover from the pixel before.
    fn edge(&mut self, a: Point, b: Point) {
        let (w, h) = (self.w as f32, self.h as f32);
        let from = |p: Point| (p.0 - self.x as f32, p.1 - self.y as f32);
        let (mut a, mut b) = (from(a), from(b));
        // What is above or below the box doesn't matter to it.
        let at_y = |y: f32| (a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1), y);
        let cut = |p: Point| match p.1 {
            y if y < 0.0 => at_y(0.0),
            y if y > h => at_y(h),
            _ => p,
        };
        if a.1 == b.1 || a.1.max(b.1) <= 0.0 || a.1.min(b.1) >= h {
            return;
        }
        (a, b) = (cut(a), cut(b));
        // What is left of it covers whole rows, as if it were at its left side.
        let mut last = a;
        let sides = if a.0 < b.0 { [0.0, w] } else { [w, 0.0] };
        for x in sides {
            if (a.0 < x) != (b.0 < x) && a.0 != x && b.0 != x {
                let at = (x, a.1 + (b.1 - a.1) * (x - a.0) / (b.0 - a.0));
                self.piece(last, at);
                last = at;
            }
        }
        self.piece(last, b);
    }

    /// Adds a part of an edge that doesn't cross the sides of the box.
    fn piece(&mut self, a: Point, b: Point) {
        let (w, h) = (self.w as f32, self.h as f32);
        let inside = |p: Point| (p.0.clamp(0.0, w), p.1.clamp(0.0, h));
        let (a, b) = (inside(a), inside(b));
        if a.1 == b.1 {
            return;
        }
        let (dir, a, b) = if a.1 < b.1 { (1.0, a, b) } else { (-1.0, b, a) };
        let slope = (b.0 - a.0) / (b.1 - a.1);
        let stride = self.w + 2;
        let mut x = a.0;
        for y in a.1 as usize..(b.1.ceil() as usize).min(self.h) {
            let dy = (y as f32 + 1.0).min(b.1) - (y as f32).max(a.1);
            let next = (x + slope * dy).clamp(0.0, self.w as f32);
            let d = dy * dir;
            let (x0, x1) = if x < next { (x, next) } else { (next, x) };
            let first = x0.floor();
            let i = first as usize;
            let last = x1.ceil() as usize;
            let row = &mut self.cover[y * stride..][..stride];
            if last <= i + 1 {
                let middle = 0.5 * (x + next) - first;
                row[i] += d - d * middle;
                row[i + 1] += d * middle;
            } else {
                let s = 1.0 / (x1 - x0);
                let from = x0 - first;
                let start = 0.5 * s * (1.0 - from) * (1.0 - from);
                let to = x1 - last as f32 + 1.0;
                let end = 0.5 * s * to * to;
                row[i] += d * start;
                if last == i + 2 {
                    row[i + 1] += d * (1.0 - start - end);
                } else {
                    let second = s * (1.5 - from);
                    row[i + 1] += d * (second - start);
                    for cell in &mut row[i + 2..last - 1] {
                        *cell += d * s;
                    }
                    let before = second + (last - i - 3) as f32 * s;
                    row[last - 1] += d * (1.0 - before - end);
                }
                row[last] += d * end;
            }
            x = next;
        }
    }

    /// Paints what was added. `ink` gives each pixel its colour and strength (0 to 255).
    pub fn paint(&self, canvas: &mut Canvas, clip: Clip, ink: impl Fn(i32, i32) -> (u32, u32)) {
        let stride = canvas.stride as usize;
        let x0 = clip.x0.max(0);
        let x1 = clip.x1.min(canvas.width as i32);
        let y0 = clip.y0.max(0);
        let y1 = clip.y1.min(canvas.height as i32);
        for row in 0..self.h {
            let y = self.y + row as i32;
            if y < y0 || y >= y1 {
                continue;
            }
            let mut sum = 0.0;
            for (col, change) in self.cover[row * (self.w + 2)..][..self.w]
                .iter()
                .enumerate()
            {
                sum += change;
                let x = self.x + col as i32;
                if x < x0 || x >= x1 || sum < 0.004 {
                    continue;
                }
                let (color, strength) = ink(x, y);
                let alpha = (sum.min(1.0) * strength as f32 + 0.5) as u32;
                let px = &mut canvas.pixels[y as usize * stride + x as usize];
                *px = blend(*px, color, alpha);
            }
        }
    }

    /// Paints what was added in one colour. Between a shape's edges the cover doesn't change, so
    /// whole runs are filled at once.
    fn paint_flat(&self, canvas: &mut Canvas, clip: Clip, color: u32) {
        let stride = canvas.stride as usize;
        let from = (clip.x0.max(0) - self.x).max(0) as usize;
        let to = (clip.x1.min(canvas.width as i32) - self.x).clamp(0, self.w as i32) as usize;
        let y0 = clip.y0.max(0);
        let y1 = clip.y1.min(canvas.height as i32);
        if from >= to {
            return;
        }
        for row in 0..self.h {
            let y = self.y + row as i32;
            if y < y0 || y >= y1 {
                continue;
            }
            let cover = &self.cover[row * (self.w + 2)..][..self.w];
            let start = (y as usize * stride) as i32 + self.x;
            let mut sum: f32 = cover[..from].iter().sum();
            let mut col = from;
            while col < to {
                sum += cover[col];
                let run = 1 + still(&cover[col + 1..to]);
                let alpha = (sum.min(1.0) * 255.0 + 0.5) as u32;
                let line = &mut canvas.pixels[(start + col as i32) as usize..][..run];
                match alpha {
                    0 => {}
                    255 => line.fill(color),
                    _ => line
                        .iter_mut()
                        .for_each(|px| *px = blend(*px, color, alpha)),
                }
                col += run;
            }
        }
    }

    pub fn fill(&mut self, canvas: &mut Canvas, clip: Clip, points: &[Point], color: u32) {
        self.start_around(points, 0.0);
        self.shape(points);
        self.paint_flat(canvas, clip, color);
    }

    pub fn ink_line(
        &mut self,
        canvas: &mut Canvas,
        clip: Clip,
        points: &[Point],
        width: f32,
        color: u32,
    ) {
        self.start_around(points, width);
        self.line(points, width);
        self.paint_flat(canvas, clip, color);
    }

    /// Slanted pencil lines over a shape: ink's way of making something darker.
    fn hatch(&mut self, canvas: &mut Canvas, clip: Clip, points: &[Point], look: Hatch) {
        self.start_around(points, 0.0);
        self.shape(points);
        self.paint(canvas, clip, |x, y| (look.color, look.at(x, y)));
    }

    pub fn chalk_line(
        &mut self,
        canvas: &mut Canvas,
        clip: Clip,
        points: &[Point],
        width: f32,
        color: u32,
    ) {
        self.start_around(points, width);
        self.line(points, width);
        self.paint(canvas, clip, |x, y| (color, grain(x, y)));
    }

    /// A chalk line around a box, a little uneven, as if drawn by hand.
    pub fn chalk_box(&mut self, canvas: &mut Canvas, clip: Clip, b: [f32; 4], scale: f32, c: u32) {
        let [x, y, w, h] = b;
        let off = |i| wobble(i, w as u32) * 1.2 * scale;
        let corners = [
            (x + off(0), y + off(1)),
            (x + w + off(2), y + off(3)),
            (x + w + off(4), y + h + off(5)),
            (x + off(6), y + h + off(7)),
        ];
        let r = 6.0 * scale;
        // Side by side: each is a thin box, where the whole square would be mostly nothing.
        for i in 0..4 {
            let (before, at, after) = (corners[(i + 3) % 4], corners[i], corners[(i + 1) % 4]);
            let mut points = Vec::with_capacity(7);
            curve(
                &mut points,
                toward(at, before, r),
                at,
                toward(at, after, r),
                5,
            );
            self.chalk_line(canvas, clip, &points, 3.2 * scale, c);
            let side = [toward(at, after, r), toward(after, at, r)];
            self.chalk_line(canvas, clip, &side, 3.2 * scale, c);
        }
    }

    /// A quick chalk ring around a word: one and a bit turns that don't quite meet.
    pub fn chalk_ring(&mut self, canvas: &mut Canvas, clip: Clip, b: [f32; 4], scale: f32, c: u32) {
        let [x, y, w, h] = b;
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let (rx, ry) = (w / 2.0 + 5.0 * scale, h / 2.0 + 0.5 * scale);
        let points: Vec<Point> = (0..=30)
            .map(|i| {
                let turn = i as f32 / 28.0;
                let angle = turn * std::f32::consts::TAU - 2.2;
                let out = 0.97 + 0.06 * turn;
                (cx + angle.cos() * rx * out, cy + angle.sin() * ry * out)
            })
            .collect();
        // A thin dark edge keeps yellow chalk readable on a yellow note.
        self.ink_line(canvas, clip, &points, 3.2 * scale, INK);
        self.start_around(&points, 4.0 * scale);
        self.line(&points, 2.2 * scale);
        self.paint(canvas, clip, |x, y| (c, grain(x, y).max(200)));
    }
}

/// How many zeros `cover` starts with.
fn still(cover: &[f32]) -> usize {
    let mut n = 0;
    for part in cover.as_chunks::<16>().0 {
        // Adding up is one instruction for several numbers; stopping at the first isn't.
        if part.iter().fold(0, |any, c| any | c.to_bits()) << 1 != 0 {
            break;
        }
        n += 16;
    }
    n + cover[n..].iter().take_while(|&&c| c == 0.0).count()
}

/// `from` moved `by` toward `to`.
fn toward(from: Point, to: Point, by: f32) -> Point {
    let (dx, dy) = (to.0 - from.0, to.1 - from.1);
    let t = by / dx.hypot(dy).max(0.001);
    (from.0 + dx * t, from.1 + dy * t)
}

/// Adds a curve from `a` to `b`, pulled toward `pull`, in `steps` straight pieces.
pub fn curve(points: &mut Vec<Point>, a: Point, pull: Point, b: Point, steps: usize) {
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let u = 1.0 - t;
        points.push((
            u * u * a.0 + 2.0 * u * t * pull.0 + t * t * b.0,
            u * u * a.1 + 2.0 * u * t * pull.1 + t * t * b.1,
        ));
    }
}

#[derive(Clone, Copy)]
struct Hatch {
    color: u32,
    /// From one line to the next, and how thick a line is, in pixels.
    step: f32,
    width: f32,
    strength: f32,
    seed: u32,
}

impl Hatch {
    /// How strong the lines are at a pixel. Each line has its own strength and small shift, so
    /// they look drawn one by one.
    #[inline]
    fn at(&self, x: i32, y: i32) -> u32 {
        let along = (x as f32 + 0.8 * y as f32) / self.step;
        let line = along.floor();
        let own = scatter(line as i32, 3, self.seed);
        let shift = (own & 0xff) as f32 / 255.0 * 0.3 + 0.35;
        // The lines run at a slant, so the distance across one is shorter than along the row.
        let away = (along - line - shift).abs() * self.step * 0.78;
        let cover = (self.width / 2.0 + 0.5 - away).clamp(0.0, 1.0);
        let own = 0.65 + ((own >> 8) & 0xff) as f32 / 255.0 * 0.35;
        (cover * own * self.strength * 255.0) as u32
    }
}

/// One sticky note's paper: where its edges are. No two are quite the same.
pub struct Paper {
    outline: Vec<Point>,
    strip: Vec<Point>,
    shade: Vec<Point>,
    flap: Vec<Point>,
    color: u32,
    seed: u32,
    scale: f32,
}

/// How high the glued strip at the top of a note is, in logical pixels.
pub const STRIP: f32 = 24.0;

impl Paper {
    /// The paper of a note of size `(w, h)` with its corner at `(x, y)`.
    pub fn new((x, y): Point, (w, h): Point, scale: f32, color: u32, seed: u32) -> Self {
        let off = |i| wobble(i, seed) * 2.6 * scale;
        let (r, b) = (x + w, y + h);
        let tl = (x + 2.0 * scale + off(0), y + off(1));
        let tr = (r - 1.0 * scale + off(2), y + off(3) * 0.7);
        let br = (r + off(4) * 0.6, b + off(5) * 0.5);
        let bl = (x + off(6) * 0.8, b + off(7) * 0.5);
        let between = |a: Point, b: Point, t: f32| (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t);
        // The bottom-right corner curls up: the paper ends on a slant from `low` to `high`, and
        // the corner itself is folded over to `tip`.
        let low = (br.0 - 46.0 * scale, br.1 + (bl.1 - br.1) * 46.0 * scale / w);
        let high = (br.0 + (tr.0 - br.0) * 42.0 * scale / h, br.1 - 42.0 * scale);
        let tip = (br.0 - 31.0 * scale, br.1 - 35.0 * scale);
        let bow = |a: Point, b: Point, i| {
            let m = between(a, b, 0.5);
            (m.0 + off(i) * 0.6, m.1 + off(i + 1) * 0.6)
        };
        let mut outline = Vec::with_capacity(40);
        curve(&mut outline, tl, bow(tl, tr, 8), tr, 8);
        curve(&mut outline, tr, bow(tr, br, 10), br, 8);
        curve(&mut outline, br, bow(br, bl, 12), bl, 8);
        curve(&mut outline, bl, bow(bl, tl, 14), tl, 8);
        let down = STRIP * scale / h;
        let strip = vec![
            tl,
            bow(tl, tr, 8),
            tr,
            between(tr, br, down + off(16) / h),
            between(tl, bl, down + off(17) / h),
        ];
        let mut shade = Vec::with_capacity(12);
        let fold = between(low, high, 0.5);
        let fold = (fold.0 + 5.0 * scale, fold.1 + 6.0 * scale);
        curve(&mut shade, low, fold, high, 8);
        shade.push(br);
        let mut flap = Vec::with_capacity(24);
        curve(&mut flap, low, fold, high, 8);
        let top = between(high, tip, 0.5);
        curve(&mut flap, high, (top.0, top.1 + 3.0 * scale), tip, 5);
        let left = between(tip, low, 0.55);
        curve(&mut flap, tip, (left.0 + 3.0 * scale, left.1), low, 5);
        Self {
            outline,
            strip,
            shade,
            flap,
            color,
            seed,
            scale,
        }
    }

    /// The sheet on the bare board. The note's text goes on top of this.
    pub fn draw(&self, pen: &mut Pen, canvas: &mut Canvas) {
        let Clip { x1: w, y1: h, .. } = canvas.full();
        let sides = self.outline.as_chunks::<9>().0;
        let most = |side: usize, pick: fn(&Point) -> f32| {
            sides[side].iter().map(pick).fold(f32::MIN, f32::max).ceil() as i32 + 1
        };
        let least = |side: usize, pick: fn(&Point) -> f32| {
            sides[side].iter().map(pick).fold(f32::MAX, f32::min) as i32 - 1
        };
        // Everything well within the outline is plain paper. Only the rest needs care.
        let x0 = most(3, |p| p.0).clamp(0, w);
        let x1 = least(1, |p| p.0).clamp(x0, w);
        let y0 = most(0, |p| p.1).clamp(0, h);
        let y1 = least(2, |p| p.1).clamp(y0, h);
        let rows = canvas.pixels.chunks_mut(canvas.stride as usize);
        for (y, row) in rows.enumerate().take(h as usize) {
            let row = &mut row[..w as usize];
            if (y0..y1).contains(&(y as i32)) {
                row[..x0 as usize].fill(BOARD);
                row[x0 as usize..x1 as usize].fill(self.color);
                row[x1 as usize..].fill(BOARD);
            } else {
                row.fill(BOARD);
            }
        }
        for (x0, y0, x1, y1) in [
            (0, 0, w, y0),
            (0, y1, w, h),
            (0, y0, x0, y1),
            (x1, y0, w, y1),
        ] {
            if x0 < x1 && y0 < y1 {
                pen.start_box(x0, y0, x1, y1);
                pen.shape(&self.outline);
                pen.paint_flat(canvas, Clip { x0, y0, x1, y1 }, self.color);
            }
        }
        self.draw_strip(pen, canvas);
    }

    /// The strip of glue along the top.
    fn draw_strip(&self, pen: &mut Pen, canvas: &mut Canvas) {
        let (s, clip) = (self.scale, canvas.full());
        pen.fill(canvas, clip, &self.strip, mix(self.color, INK, 0.10));
        let look = Hatch {
            color: mix(self.color, INK, 0.72),
            step: 4.6 * s,
            width: 0.9 * s,
            strength: 0.8,
            seed: self.seed,
        };
        pen.hatch(canvas, clip, &self.strip, look);
        let edge = [self.strip[3], self.strip[4]];
        pen.ink_line(canvas, clip, &edge, 1.1 * s, mix(self.color, INK, 0.8));
    }

    /// The curled corner and the ink around the sheet, over the text.
    pub fn finish(&self, pen: &mut Pen, canvas: &mut Canvas, clip: Clip) {
        let s = self.scale;
        pen.fill(canvas, clip, &self.shade, mix(self.color, INK, 0.42));
        let look = Hatch {
            color: INK,
            step: 3.4 * s,
            width: 1.2 * s,
            strength: 0.95,
            seed: self.seed ^ 5,
        };
        pen.hatch(canvas, clip, &self.shade, look);
        pen.fill(canvas, clip, &self.flap, mix(self.color, 0xff_ffff, 0.6));
        let mut around = self.flap.clone();
        around.push(self.flap[0]);
        pen.ink_line(canvas, clip, &around, 1.2 * s, INK);
        for side in self.outline.as_chunks::<9>().0 {
            pen.ink_line(canvas, clip, side, 1.6 * s, INK);
        }
    }
}

/// A red pin stuck in at `(x, y)`, the middle of its head.
pub fn pin(pen: &mut Pen, canvas: &mut Canvas, clip: Clip, (x, y): Point, s: f32) {
    let disc = |cx: f32, cy: f32, r: f32| -> Vec<Point> {
        (0..24)
            .map(|i| {
                let a = i as f32 / 24.0 * std::f32::consts::TAU;
                (cx + a.cos() * r, cy + a.sin() * r)
            })
            .collect()
    };
    // Its shadow on the paper, as slanted lines.
    let look = Hatch {
        color: INK,
        step: 3.0 * s,
        width: 1.0 * s,
        strength: 0.7,
        seed: 9,
    };
    pen.hatch(
        canvas,
        clip,
        &disc(x + 4.0 * s, y + 12.0 * s, 9.0 * s),
        look,
    );
    let needle = [(x - 2.0 * s, y + 5.0 * s), (x - 6.0 * s, y + 20.0 * s)];
    pen.ink_line(canvas, clip, &needle, 5.0 * s, INK);
    pen.ink_line(canvas, clip, &needle, 2.4 * s, rgb(0xe8, 0xe8, 0xe8));
    pen.fill(canvas, clip, &disc(x, y, 11.0 * s), INK);
    pen.fill(canvas, clip, &disc(x, y, 9.4 * s), PIN);
    // Darker below, a glint above.
    let mut shade = Vec::new();
    curve(
        &mut shade,
        (x + 9.0 * s, y - 1.0 * s),
        (x + 8.0 * s, y + 9.0 * s),
        (x - 5.0 * s, y + 7.6 * s),
        8,
    );
    curve(
        &mut shade,
        (x - 5.0 * s, y + 7.6 * s),
        (x + 5.0 * s, y + 6.0 * s),
        (x + 9.0 * s, y - 1.0 * s),
        8,
    );
    pen.fill(canvas, clip, &shade, mix(PIN, INK, 0.45));
    pen.fill(
        canvas,
        clip,
        &disc(x - 3.4 * s, y - 3.6 * s, 2.6 * s),
        0xff_ffff,
    );
}

/// A small picture: how light each pixel is, and how solid.
pub struct Picture {
    pub w: i32,
    pub h: i32,
    pixels: Vec<(u8, u8)>,
}

impl Picture {
    /// Reads one of the program's own PNGs: grey, or grey with transparency.
    pub fn load(png: &[u8]) -> Self {
        let mut decoder = png::Decoder::new(std::io::Cursor::new(png));
        decoder.set_transformations(png::Transformations::EXPAND);
        let mut reader = decoder.read_info().expect("a picture");
        let mut bytes = vec![0; reader.output_buffer_size().expect("a picture's size")];
        let info = reader.next_frame(&mut bytes).expect("a whole picture");
        let pixels = match info.color_type {
            png::ColorType::GrayscaleAlpha => bytes
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| (p[0], p[1]))
                .collect(),
            png::ColorType::Grayscale => bytes.iter().map(|&g| (g, 255)).collect(),
            other => unreachable!("a {other:?} picture"),
        };
        Self {
            w: info.width as i32,
            h: info.height as i32,
            pixels,
        }
    }

    /// The same picture `height` pixels high. Every pixel is the average of what it covers.
    pub fn sized(&self, height: f32) -> Self {
        let h = (height.round() as i32).max(1);
        let w = ((self.w as f32 * height / self.h as f32).round() as i32).max(1);
        // First each row to its new width, then each column to its new height.
        let shares = |from: i32, to: i32| -> Vec<Vec<(usize, f32)>> {
            let step = from as f32 / to as f32;
            (0..to)
                .map(|i| {
                    // At least a pixel wide, so growing a picture blends neighbours.
                    let middle = (i as f32 + 0.5) * step;
                    let half = step.max(1.0) / 2.0;
                    let (a, b) = (middle - half, middle + half);
                    let mut parts: Vec<(usize, f32)> = (a.floor() as i32..b.ceil() as i32)
                        .map(|p| {
                            let part = (b.min(p as f32 + 1.0) - a.max(p as f32)).max(0.0);
                            (p.clamp(0, from - 1) as usize, part)
                        })
                        .collect();
                    let total: f32 = parts.iter().map(|p| p.1).sum();
                    parts.iter_mut().for_each(|p| p.1 /= total);
                    parts
                })
                .collect()
        };
        let mut wide = vec![(0.0f32, 0.0f32); (w * self.h) as usize];
        let across = shares(self.w, w);
        for (row, out) in self
            .pixels
            .chunks_exact(self.w as usize)
            .zip(wide.chunks_exact_mut(w as usize))
        {
            for (px, parts) in out.iter_mut().zip(&across) {
                for &(i, part) in parts {
                    px.0 += row[i].0 as f32 * part;
                    px.1 += row[i].1 as f32 * part;
                }
            }
        }
        let mut pixels = Vec::with_capacity((w * h) as usize);
        for parts in shares(self.h, h) {
            for x in 0..w as usize {
                let (mut grey, mut solid) = (0.0, 0.0);
                for &(y, part) in &parts {
                    let px = wide[y * w as usize + x];
                    grey += px.0 * part;
                    solid += px.1 * part;
                }
                pixels.push((grey.round() as u8, solid.round() as u8));
            }
        }
        Self { w, h, pixels }
    }

    pub fn light(&self, x: i32, y: i32) -> u8 {
        self.pixels[(y * self.w + x) as usize].0
    }

    /// Draws it at `(x, y)`, with white parts in `color` and black parts black.
    pub fn draw(&self, canvas: &mut Canvas, clip: Clip, (x, y): (i32, i32), color: u32) {
        self.each(canvas, clip, (x, y), |(grey, solid)| {
            (mix(INK, color, grey as f32 / 255.0), solid as u32)
        });
    }

    /// Draws a white-on-black picture in chalk: only its white parts.
    pub fn draw_chalk(&self, canvas: &mut Canvas, clip: Clip, at: (i32, i32), color: u32) {
        self.each(canvas, clip, at, |(grey, _)| (color, grey as u32));
    }

    fn each(
        &self,
        canvas: &mut Canvas,
        clip: Clip,
        (x, y): (i32, i32),
        ink: impl Fn((u8, u8)) -> (u32, u32),
    ) {
        let x0 = x.max(clip.x0).max(0);
        let x1 = (x + self.w).min(clip.x1).min(canvas.width as i32);
        let y0 = y.max(clip.y0).max(0);
        let y1 = (y + self.h).min(clip.y1).min(canvas.height as i32);
        if x0 >= x1 {
            return;
        }
        for row in y0..y1 {
            let from = &self.pixels[((row - y) * self.w + x0 - x) as usize..];
            let to = &mut canvas.pixels[(row * canvas.stride as i32 + x0) as usize..];
            for (px, &p) in to[..(x1 - x0) as usize].iter_mut().zip(from) {
                let (color, alpha) = ink(p);
                if alpha > 0 {
                    *px = blend(*px, color, alpha);
                }
            }
        }
    }
}

/// Where a falling note is: its middle, how large, how far turned, and how limp it hangs.
#[derive(Clone, Copy)]
pub struct Fall {
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub turn: f32,
    pub limp: f32,
}

impl Fall {
    /// The box that a drawing of this size stays within.
    pub fn place(&self, (w, h): (i32, i32)) -> (i32, i32, i32, i32) {
        let (sin, cos) = self.turn.sin_cos();
        let reach = w.max(h) as f32 / 2.0 * self.size * (sin.abs() + cos.abs() + 0.3 * self.limp);
        (
            (self.x - reach) as i32 - 1,
            (self.y - reach) as i32 - 1,
            (self.x + reach) as i32 + 2,
            (self.y + reach) as i32 + 2,
        )
    }
}

/// Draws a finished drawing of a note, `w` pixels wide and `h` high, as it falls. What is board
/// in the drawing stays clear.
pub fn limp_note(canvas: &mut Canvas, clip: Clip, pixels: &[u32], (w, h): (i32, i32), fall: Fall) {
    let (x0, y0, x1, y1) = fall.place((w, h));
    let (x0, y0) = (x0.max(clip.x0).max(0), y0.max(clip.y0).max(0));
    let (x1, y1) = (
        x1.min(clip.x1).min(canvas.width as i32),
        y1.min(clip.y1).min(canvas.height as i32),
    );
    if x0 >= x1 {
        return;
    }
    let (sin, cos) = fall.turn.sin_cos();
    let (across_half, down_half) = (w as f32 / 2.0, h as f32 / 2.0);
    let (right, bottom) = ((w - 1) as f32, (h - 1) as f32);
    // The folds, by how far to the right: how much lower the paper hangs, and how dark it is.
    let wave = std::f32::consts::TAU * 1.1 / w as f32;
    let folds: Vec<(f32, f32)> = (0..w)
        .map(|u| {
            let (rise, slope) = (u as f32 * wave + 0.7).sin_cos();
            (
                rise * fall.limp * h as f32 * 0.09,
                slope.max(0.0) * fall.limp * 70.0,
            )
        })
        .collect();
    let (across, down) = (cos / fall.size, sin / fall.size);
    for y in y0..y1 {
        let row = &mut canvas.pixels[(y * canvas.stride as i32) as usize..];
        let row = &mut row[x0 as usize..x1 as usize];
        let (dx, dy) = (x0 as f32 + 0.5 - fall.x, y as f32 + 0.5 - fall.y);
        let left = dx * across + dy * down + across_half - 0.5;
        let top = dy * across - dx * down + down_half - 0.5;
        for (i, px) in row.iter_mut().enumerate() {
            let u = left + i as f32 * across;
            if !(0.0..right).contains(&u) {
                continue;
            }
            let v = top - i as f32 * down;
            // The lower a part is, the more it hangs in folds.
            let low = (v / h as f32).clamp(0.0, 1.0);
            let (rise, dark) = folds[u as usize];
            let v = v + rise * low * low;
            if !(0.0..bottom).contains(&v) {
                continue;
            }
            let at = (v as i32 * w + u as i32) as usize;
            let four = [
                pixels[at],
                pixels[at + 1],
                pixels[at + w as usize],
                pixels[at + w as usize + 1],
            ];
            // The folds that turn away are a little darker.
            let shade = 256 - (dark * low) as u32;
            let tone = |color: u32| {
                let two = (((color & 0xff_00ff) * shade) >> 8) & 0xff_00ff;
                two | (((color & 0x00_ff00) * shade) >> 8) & 0x00_ff00
            };
            if four[0] == four[1] && four[0] == four[2] && four[0] == four[3] {
                // Most of a note is plain paper.
                if four[0] != BOARD {
                    *px = tone(four[0]);
                }
                continue;
            }
            let (fu, fv) = ((u.fract() * 16.0) as u32, (v.fract() * 16.0) as u32);
            let parts = [
                (16 - fu) * (16 - fv),
                fu * (16 - fv),
                (16 - fu) * fv,
                fu * fv,
            ];
            let (mut red, mut green, mut blue, mut solid) = (0, 0, 0, 0);
            for (color, part) in four.into_iter().zip(parts) {
                if color != BOARD {
                    red += (color >> 16 & 0xff) * part;
                    green += (color >> 8 & 0xff) * part;
                    blue += (color & 0xff) * part;
                    solid += part;
                }
            }
            if solid > 0 {
                let part = |sum: u32| sum.checked_div(solid).unwrap_or(0);
                let color = rgb(part(red) as u8, part(green) as u8, part(blue) as u8);
                *px = blend(*px, tone(color), solid * 255 / 256);
            }
        }
    }
}

/// The program's own pictures, each read once.
macro_rules! picture {
    ($name:ident, $file:literal) => {
        pub static $name: LazyLock<Picture> =
            LazyLock::new(|| Picture::load(include_bytes!(concat!("../assets/board/", $file))));
    };
}
picture!(WOOD, "wood.png");
picture!(ERASER, "eraser.png");
picture!(WHITE_CHALK, "chalk-white.png");
picture!(YELLOW_CHALK_STICK, "chalk-yellow.png");
picture!(STICKIER, "stickier.png");
picture!(CRUMPLED, "crumpled.png");

/// Starts reading the pictures while the board still talks to the desktop.
pub fn warm_up() {
    static PARTS: [&[&LazyLock<Picture>]; 2] = [
        &[&WOOD, &WHITE_CHALK],
        &[&STICKIER, &ERASER, &YELLOW_CHALK_STICK, &CRUMPLED],
    ];
    for part in PARTS {
        // Without the thread, whoever needs a picture first reads it.
        let _ = thread::Builder::new()
            .name("pictures".into())
            .spawn(move || part.iter().for_each(|picture| _ = LazyLock::force(picture)));
    }
}

/// The wooden frame, the chalk tray and what lies on it, at one screen scale.
pub struct Frame {
    wood: Picture,
    /// The colour of each lightness of wood.
    tones: [u32; 256],
    eraser: Picture,
    white: Picture,
    yellow: Picture,
    /// The colours of the lines on the tray, for rows that start at each fifth of a pixel.
    lines: [Vec<u32>; 5],
    scale: f32,
}

/// After at most how many pixels the lines on the tray repeat.
const LINES: i32 = 2048;

/// How wide the frame is, in logical pixels.
pub const FRAME: f32 = 18.0;
/// The dark step between the frame and the board.
pub const LIP: f32 = 4.0;
/// The shelf the chalk lies on, seen from above, and its front edge.
pub const LEDGE: f32 = 26.0;
pub const FRONT: f32 = 16.0;

impl Frame {
    pub fn new(scale: f32) -> Self {
        let hatch = Hatch {
            color: rgb(0x2c, 0x2c, 0x2c),
            step: 3.6 * scale,
            width: 1.1 * scale,
            strength: 1.0,
            seed: 3,
        };
        let grey = rgb(0x74, 0x74, 0x74);
        // As long as a whole number of lines, or nearly, so there is no seam.
        let off = |long: i32| {
            let lines = long as f32 / hatch.step;
            (lines - lines.round()).abs()
        };
        let long = (LINES - 200..=LINES).min_by(|&a, &b| off(a).total_cmp(&off(b)));
        let long = long.unwrap_or(LINES);
        let line = |x, y| mix(grey, hatch.color, hatch.at(x, y) as f32 / 255.0);
        Self {
            lines: std::array::from_fn(|y| (0..long).map(|x| line(x, y as i32)).collect()),
            wood: WOOD.sized(60.0 * scale),
            // Never pure white: the frame stays calmer than the notes.
            tones: std::array::from_fn(|g| mix(INK, rgb(0xe2, 0xe0, 0xdc), g as f32 / 255.0)),
            eraser: ERASER.sized(38.0 * scale),
            white: WHITE_CHALK.sized(17.0 * scale),
            yellow: YELLOW_CHALK_STICK.sized(17.0 * scale),
            scale,
        }
    }

    /// The wood at `along` a beam and `across` it. The picture turns back at its ends, so it
    /// never shows a seam.
    #[inline]
    fn wood(&self, along: i32, across: i32) -> u32 {
        let span = 2 * self.wood.w - 2;
        let x = along.rem_euclid(span);
        let x = if x < self.wood.w { x } else { span - x };
        self.tones[self.wood.light(x, across.rem_euclid(self.wood.h)) as usize]
    }

    /// Draws the empty board within `clip`; `top` is how wide the frame is above the board.
    #[cfg(test)]
    pub fn draw(&self, canvas: &mut Canvas, clip: Clip, top: i32) {
        let size = (canvas.width, canvas.height);
        self.draw_rows(canvas.pixels, canvas.stride, 0, size, clip, top);
    }

    /// Draws all of the empty board, in several threads of `scope`: it is the largest part of a
    /// first frame.
    pub fn draw_beside<'s>(
        self: &Arc<Self>,
        scope: &'s Scope<'s, '_>,
        canvas: &'s mut Canvas,
        top: i32,
    ) {
        let (size, all) = ((canvas.width, canvas.height), canvas.full());
        let stride = canvas.stride;
        let cores = thread::available_parallelism().map_or(1, |n| n.get() as u32);
        let rows = size.1.div_ceil(cores.min(6)).max(1);
        let bands = canvas.pixels.chunks_mut((rows * stride) as usize);
        for (band, n) in bands.zip(0..) {
            let frame = self.clone();
            let from = (n * rows) as i32;
            let clip = Clip {
                y0: from,
                y1: from + rows as i32,
                ..all
            };
            scope.spawn(move || frame.draw_rows(band, stride, from, size, clip, top));
        }
    }

    /// Draws within `clip` on `pixels`, which start at row `from` of a board of size `(w, h)`.
    pub fn draw_rows(
        &self,
        pixels: &mut [u32],
        stride: u32,
        from: i32,
        (w, h): (u32, u32),
        clip: Clip,
        top: i32,
    ) {
        let s = self.scale;
        let (w, h) = (w as i32, h as i32);
        let px = |v: f32| (v * s).round() as i32;
        let (side, lip) = (px(FRAME), px(LIP));
        let front = h - px(FRONT);
        let ledge = front - px(LEDGE);
        let clip = Clip {
            x0: clip.x0.max(0),
            y0: clip.y0.max(0),
            x1: clip.x1.min(w),
            y1: clip.y1.min(h),
        };
        if clip.x0 >= clip.x1 {
            return;
        }
        let line = self.line();
        for y in clip.y0..clip.y1 {
            let row = &mut pixels[((y - from) * stride as i32) as usize..][..w as usize];
            // The long part of the row that is all the same thing, which goes fast.
            let from = if y >= front {
                line
            } else if y < top {
                side + line
            } else if y >= ledge {
                side
            } else if y >= top + lip {
                side + lip
            } else {
                w
            };
            let (x0, x1) = (from.max(clip.x0), (w - from).min(clip.x1));
            let (x0, x1) = if x0 < x1 {
                (x0, x1)
            } else {
                (clip.x1, clip.x1)
            };
            for x in (clip.x0..x0).chain(x1..clip.x1) {
                row[x as usize] = self.pixel((x, y), (w, h), top);
            }
            let long = &mut row[x0 as usize..x1 as usize];
            if y >= front {
                if y - front < line || h - 1 - y < line {
                    long.fill(INK);
                } else {
                    self.wood_row(long, x0 + 311, y - front + px(40.0));
                }
            } else if y < top {
                if y < line || top - 1 - y < line {
                    long.fill(INK);
                } else {
                    self.wood_row(long, x0, y);
                }
            } else if y >= ledge {
                self.tray_row(long, x0, y - ledge, line);
            } else {
                long.fill(BOARD);
            }
        }
    }

    /// How thick the lines around the parts are, in pixels.
    fn line(&self) -> i32 {
        (1.6 * self.scale).round().max(1.0) as i32
    }

    /// A row of wood along a beam, from `along` on.
    fn wood_row(&self, row: &mut [u32], along: i32, across: i32) {
        let wide = self.wood.w;
        let from = (across.rem_euclid(self.wood.h) * wide) as usize;
        let grain = &self.wood.pixels[from..][..wide as usize];
        let span = 2 * wide - 2;
        let mut x = along.rem_euclid(span);
        for to in row {
            let at = if x < wide { x } else { span - x };
            *to = self.tones[grain[at as usize].0 as usize];
            x = if x + 1 == span { 0 } else { x + 1 };
        }
    }

    /// A row of the tray, `down` from where it begins.
    fn tray_row(&self, row: &mut [u32], x: i32, down: i32, line: i32) {
        if down < line {
            row.fill(rgb(0xd8, 0xd6, 0xd2));
            return;
        }
        // Each row the lines are four fifths of a pixel further.
        let lines = &self.lines[(down % 5) as usize];
        let mut at = (x + down / 5 * 4) as usize % lines.len();
        let mut rest = row;
        while !rest.is_empty() {
            let n = rest.len().min(lines.len() - at);
            let (now, later) = rest.split_at_mut(n);
            now.copy_from_slice(&lines[at..at + n]);
            (rest, at) = (later, 0);
        }
    }

    /// One pixel of an empty board of size `(w, h)`.
    fn pixel(&self, (x, y): (i32, i32), (w, h): (i32, i32), top: i32) -> u32 {
        let px = |v: f32| (v * self.scale).round() as i32;
        let (side, lip) = (px(FRAME), px(LIP));
        let front = h - px(FRONT);
        let ledge = front - px(LEDGE);
        let line = self.line();
        let edge = x.min(w - 1 - x);
        if y >= front {
            // The tray's front edge, over the full width.
            if y - front < line || h - 1 - y < line || edge < line {
                INK
            } else {
                self.wood(x + 311, y - front + px(40.0))
            }
        } else if y < top && (y * side <= edge * top) {
            if y < line || top - 1 - y < line || (edge * top - y * side) < line * top {
                INK
            } else {
                self.wood(x, y)
            }
        } else if edge < side {
            if edge < line || side - 1 - edge < line {
                INK
            } else if x < side {
                self.wood(y + 97, x + px(20.0))
            } else {
                self.wood(y + 633, w - 1 - x + px(20.0))
            }
        } else if y >= ledge {
            let mut pixel = [0];
            self.tray_row(&mut pixel, x, y - ledge, line);
            pixel[0]
        } else if y < top + lip || edge < side + lip {
            // The step down to the board: dots, as printed manga does grey.
            let dot = (self.scale.round() as i32).max(1);
            if (x / dot + y / dot) % 2 == 0 {
                rgb(0x8a, 0x8a, 0x8a)
            } else {
                INK
            }
        } else {
            BOARD
        }
    }

    /// Where the things on the tray lie on a board of this size.
    pub fn tray_place(&self, h: i32) -> (i32, i32, i32, i32) {
        let px = |v: f32| (v * self.scale).round() as i32;
        let x = px(FRAME) + px(LIP) + px(22.0);
        let foot = h - px(FRONT) - px(7.0);
        let long = self.eraser.w + self.white.w + self.yellow.w + 2 * px(12.0);
        (x, foot - self.eraser.h, x + long + px(9.0), foot + px(2.0))
    }

    /// Draws the eraser and the chalks on the tray. They stick up over the board, so they go
    /// over the notes.
    pub fn draw_tray(&self, pen: &mut Pen, canvas: &mut Canvas, clip: Clip) {
        let s = self.scale;
        let place = self.tray_place(canvas.height as i32);
        let (mut x, foot) = (place.0, place.1 + self.eraser.h);
        for (piece, color) in [
            (&self.eraser, 0xff_ffff),
            (&self.white, 0xff_ffff),
            (&self.yellow, YELLOW_CHALK),
        ] {
            // A short shadow to its right, so it lies on the tray.
            let (right, low) = ((x + piece.w) as f32, foot as f32);
            let shadow = [
                (x as f32 + 4.0 * s, low + s),
                (right + 9.0 * s, low + s),
                (right - 2.0 * s, low - (piece.h / 3) as f32),
            ];
            pen.fill(canvas, clip, &shadow, rgb(0x2a, 0x2a, 0x2a));
            piece.draw(canvas, clip, (x, foot - piece.h), color);
            x += piece.w + (12.0 * s).round() as i32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(pixels: &mut [u32], width: u32) -> Canvas<'_> {
        let height = pixels.len() as u32 / width;
        Canvas::new(pixels, width, height)
    }

    #[test]
    fn shapes_cover_exactly_what_they_should() {
        let mut pixels = vec![0; 20 * 20];
        let mut c = canvas(&mut pixels, 20);
        let clip = c.full();
        let mut pen = Pen::default();
        // Half a pixel over on the left, drawn in either direction.
        let square = [(4.5, 5.0), (10.0, 5.0), (10.0, 12.0), (4.5, 12.0)];
        pen.fill(&mut c, clip, &square, 0xff_ffff);
        assert_eq!(pixels[8 * 20 + 6], 0xff_ffff);
        assert_eq!(pixels[8 * 20 + 4] & 0xff, 128);
        assert_eq!(pixels[8 * 20 + 3], 0);
        assert_eq!(pixels[8 * 20 + 10], 0);
        assert_eq!(pixels[4 * 20 + 6], 0);
        let mut other = vec![0; 20 * 20];
        let mut c = canvas(&mut other, 20);
        let back: Vec<Point> = square.iter().rev().copied().collect();
        pen.fill(&mut c, clip, &back, 0xff_ffff);
        assert_eq!(pixels, other);
    }

    #[test]
    fn paper_is_the_same_drawn_fast() {
        let mut pen = Pen::default();
        for (n, scale) in [1.0, 1.25, 1.5, 2.0]
            .into_iter()
            .cycle()
            .take(24)
            .enumerate()
        {
            let at = 14.0 * scale;
            let size = (
                [150.0, 233.0, 900.0][n % 3] * scale,
                (120.0 + 31.0 * n as f32) * scale,
            );
            let (w, h) = ((size.0 + 2.0 * at) as usize, (size.1 + 2.0 * at) as usize);
            let paper = Paper::new((at, at), size, scale, 0xff_f39e, n as u32);
            let mut slow = vec![BOARD; w * h];
            let mut c = canvas(&mut slow, w as u32);
            let full = c.full();
            pen.fill(&mut c, full, &paper.outline, paper.color);
            paper.draw_strip(&mut pen, &mut c);
            // Whatever was there before.
            let mut fast = vec![0x12_3456; w * h];
            paper.draw(&mut pen, &mut canvas(&mut fast, w as u32));
            for (i, (a, b)) in slow.iter().zip(&fast).enumerate() {
                let off = |shift: u32| ((a >> shift) & 0xff).abs_diff((b >> shift) & 0xff);
                let off = off(0).max(off(8)).max(off(16));
                assert!(off <= 4, "{n}: {},{} {a:x} {b:x}", i % w, i / w);
            }
        }
    }

    /// The rows that are drawn at once must look as if drawn pixel by pixel.
    #[test]
    fn the_empty_board_is_the_same_drawn_fast() {
        for (w, h, scale, top) in [
            (900, 500, 1.0, 18),
            (2300, 260, 1.25, 23),
            (330, 250, 1.0, 28),
            (90, 80, 2.0, 36),
            (20, 15, 1.5, 27),
        ] {
            let frame = Frame::new(scale);
            let mut pixels = vec![0; (w * h) as usize];
            let mut c = canvas(&mut pixels, w as u32);
            let whole = c.full();
            frame.draw(&mut c, whole, top);
            for y in 0..h {
                for x in 0..w {
                    let drawn = pixels[(y * w + x) as usize];
                    let slow = frame.pixel((x, y), (w, h), top);
                    assert_eq!(drawn, slow, "{x} {y} on {w}x{h}");
                }
            }
        }
    }

    #[test]
    fn drawing_off_the_edge_is_safe_and_stays_in_the_clip() {
        let mut pixels = vec![BOARD; 40 * 30];
        let mut c = canvas(&mut pixels, 40);
        let clip = Clip {
            x0: 5,
            y0: 5,
            x1: 20,
            y1: 20,
        };
        let mut pen = Pen::default();
        let paper = Paper::new((-60.0, -30.0), (90.0, 90.0), 1.0, 0xfff39e, 4);
        paper.finish(&mut pen, &mut c, clip);
        pin(&mut pen, &mut c, clip, (2.0, 1.0), 2.0);
        pen.chalk_box(&mut c, clip, [-9.0, -9.0, 90.0, 90.0], 1.0, CHALK);
        pen.chalk_ring(&mut c, clip, [10.0, 10.0, 300.0, 9.0], 1.0, YELLOW_CHALK);
        for (i, px) in pixels.iter().enumerate() {
            let (x, y) = (i % 40, i / 40);
            if !(5..20).contains(&x) || !(5..20).contains(&y) {
                assert_eq!(*px, BOARD, "{x},{y}");
            }
        }
        assert!(pixels.iter().any(|&p| p != BOARD));
    }

    #[test]
    fn pictures_load_and_keep_their_shape_when_resized() {
        let picture = &*STICKIER;
        let small = picture.sized(95.0);
        assert_eq!((small.h, small.w), (95, 76));
        let light =
            |p: &Picture| p.pixels.iter().map(|p| p.0 as f64).sum::<f64>() / p.pixels.len() as f64;
        assert!((light(picture) - light(&small)).abs() < 2.0);
        let large = picture.sized(500.0);
        assert!((light(picture) - light(&large)).abs() < 2.0);
    }

    #[test]
    fn a_part_of_the_frame_is_drawn_like_the_whole() {
        for scale in [1.0, 1.25, 2.0] {
            let frame = Frame::new(scale);
            let mut pen = Pen::default();
            let (w, h) = (500, 300);
            let mut whole = vec![0; w * h];
            let mut c = canvas(&mut whole, w as u32);
            let full = c.full();
            frame.draw(&mut c, full, 20);
            frame.draw_tray(&mut pen, &mut c, full);
            assert_eq!(whole[100 * w + 250], BOARD);
            let mut part = vec![0; w * h];
            let mut c = canvas(&mut part, w as u32);
            let clip = Clip {
                x0: 10,
                y0: 200,
                x1: 210,
                y1: 290,
            };
            frame.draw(&mut c, clip, 20);
            frame.draw_tray(&mut pen, &mut c, clip);
            for y in 200..290 {
                assert_eq!(
                    part[y * w + 10..y * w + 210],
                    whole[y * w + 10..y * w + 210]
                );
            }
        }
    }
}
