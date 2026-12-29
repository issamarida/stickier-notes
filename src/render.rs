//! Drawing into the window's pixel buffer, on the processor.
//!
//! A note is small enough that a full repaint takes well under a millisecond, and drawing on
//! the processor avoids the start-up cost of setting up the graphics card.

use cosmic_text::{
    Buffer, Color, FontSystem, PhysicalGlyph, Renderer, SwashCache, SwashContent, render_decoration,
};

/// A picture to draw on, which may be a part of a larger one.
pub struct Canvas<'a> {
    pub pixels: &'a mut [u32],
    pub width: u32,
    pub height: u32,
    /// How many pixels further the next row starts.
    pub stride: u32,
}

/// A rectangle that drawing is limited to.
#[derive(Clone, Copy)]
pub struct Clip {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

impl<'a> Canvas<'a> {
    pub fn new(pixels: &'a mut [u32], width: u32, height: u32) -> Self {
        Self {
            pixels,
            width,
            height,
            stride: width,
        }
    }

    pub fn full(&self) -> Clip {
        Clip {
            x0: 0,
            y0: 0,
            x1: self.width as i32,
            y1: self.height as i32,
        }
    }

    pub fn fill(&mut self, color: u32) {
        let full = self.full();
        let color = Color::rgb((color >> 16) as u8, (color >> 8) as u8, color as u8);
        self.blend_rect(0, 0, self.width, self.height, color, full);
    }

    /// Paints `color` over the rectangle, blending by its alpha, within `clip`.
    pub fn blend_rect(&mut self, x: i32, y: i32, w: u32, h: u32, color: Color, clip: Clip) {
        let alpha = color.a() as u32;
        if alpha == 0 {
            return;
        }
        let x0 = x.max(clip.x0).max(0);
        let y0 = y.max(clip.y0).max(0);
        let x1 = (x + w as i32).min(clip.x1).min(self.width as i32);
        let y1 = (y + h as i32).min(clip.y1).min(self.height as i32);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let src = rgb(color.r(), color.g(), color.b());
        let stride = self.stride as usize;
        for row in y0..y1 {
            let line = &mut self.pixels[row as usize * stride..][x0 as usize..x1 as usize];
            if alpha == 255 {
                line.fill(src);
            } else {
                for px in line {
                    *px = blend(*px, src, alpha);
                }
            }
        }
    }
}

/// Draws rectangles; letters are drawn row by row in `print`.
struct Lines<'a, 'b>(&'a mut Canvas<'b>, (i32, i32), Clip);

impl Renderer for Lines<'_, '_> {
    fn rectangle(&mut self, x: i32, y: i32, w: u32, h: u32, color: Color) {
        let (left, top) = self.1;
        self.0.blend_rect(left + x, top + y, w, h, color, self.2);
    }

    fn glyph(&mut self, _: PhysicalGlyph, _: Color) {}
}

impl Canvas<'_> {
    /// Draws text that is laid out already, with its corner at `at`. The same picture as
    /// `Buffer::draw` with `blend_rect` makes, but whole rows of a letter at a time, and nothing
    /// of the lines outside `clip`.
    pub fn print(
        &mut self,
        buffer: &Buffer,
        fonts: &mut FontSystem,
        swash: &mut SwashCache,
        color: Color,
        at: (i32, i32),
        clip: Clip,
    ) {
        let (x0, x1) = (clip.x0.max(0), clip.x1.min(self.width as i32));
        let (y0, y1) = (clip.y0.max(0), clip.y1.min(self.height as i32));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let stride = self.stride as usize;
        for run in buffer.layout_runs() {
            // Letters may reach a little out of their line.
            let (top, high) = (at.1 as f32 + run.line_top, run.line_height);
            if top - high > y1 as f32 {
                break;
            }
            if top + 2.0 * high < y0 as f32 {
                continue;
            }
            for glyph in run.glyphs {
                let place = glyph.physical((0.0, run.line_y), 1.0);
                let color = glyph.color_opt.unwrap_or(color);
                let Some(image) = swash.get_image(fonts, place.cache_key) else {
                    continue;
                };
                let (w, h) = (
                    image.placement.width as usize,
                    image.placement.height as i32,
                );
                let left = at.0 + place.x + image.placement.left;
                let top = at.1 + place.y - image.placement.top;
                let from = (x0 - left).clamp(0, w as i32) as usize;
                let to = (x1 - left).clamp(0, w as i32) as usize;
                if from >= to {
                    continue;
                }
                let src = rgb(color.r(), color.g(), color.b());
                for row in (y0 - top).max(0)..(y1 - top).min(h) {
                    let start = (top + row) as usize * stride + (left + from as i32) as usize;
                    let line = &mut self.pixels[start..][..to - from];
                    let row = row as usize * w;
                    match image.content {
                        SwashContent::Mask => {
                            let cover = &image.data[row + from..row + to];
                            for (px, &alpha) in line.iter_mut().zip(cover) {
                                match alpha {
                                    0 => {}
                                    255 => *px = src,
                                    _ => *px = blend(*px, src, u32::from(alpha)),
                                }
                            }
                        }
                        SwashContent::Color => {
                            let colors = image.data[4 * (row + from)..4 * (row + to)].as_chunks();
                            for (px, &[r, g, b, a]) in line.iter_mut().zip(colors.0) {
                                *px = blend(*px, rgb(r, g, b), u32::from(a));
                            }
                        }
                        SwashContent::SubpixelMask => {}
                    }
                }
            }
            render_decoration(&mut Lines(self, at, clip), &run, color);
        }
    }

    /// A filled rectangle with round corners, its edges smoothed. A circle is a square with a
    /// radius of half its side.
    #[allow(clippy::too_many_arguments)]
    pub fn round_rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, color: Color, clip: Clip) {
        self.round_ring(x, y, w, h, r, f32::INFINITY, color, clip);
    }

    /// Like `round_rect`, but only a border `thickness` wide.
    #[allow(clippy::too_many_arguments)]
    pub fn round_ring(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        thickness: f32,
        color: Color,
        clip: Clip,
    ) {
        let x0 = (x.floor() as i32).max(clip.x0).max(0);
        let y0 = (y.floor() as i32).max(clip.y0).max(0);
        let x1 = ((x + w).ceil() as i32).min(clip.x1).min(self.width as i32);
        let y1 = ((y + h).ceil() as i32).min(clip.y1).min(self.height as i32);
        let r = r.min(w / 2.0).min(h / 2.0);
        let (cx, cy) = (x + w / 2.0, y + h / 2.0);
        let (hx, hy) = (w / 2.0 - r, h / 2.0 - r);
        let src = rgb(color.r(), color.g(), color.b());
        let stride = self.stride as usize;
        for row in y0.max(0)..y1 {
            for col in x0.max(0)..x1 {
                // Signed distance from the pixel's centre to the shape's edge.
                let px = (col as f32 + 0.5 - cx).abs() - hx;
                let py = (row as f32 + 0.5 - cy).abs() - hy;
                let outside = (px.max(0.0).powi(2) + py.max(0.0).powi(2)).sqrt();
                let d = outside + px.max(py).min(0.0) - r;
                let cover = (0.5 - d).clamp(0.0, 1.0) * (0.5 + d + thickness).clamp(0.0, 1.0);
                let alpha = (color.a() as f32 * cover).round() as u32;
                if alpha > 0 {
                    let p = &mut self.pixels[row as usize * stride + col as usize];
                    *p = blend(*p, src, alpha);
                }
            }
        }
    }
}

#[inline]
pub fn blend(dst: u32, src: u32, alpha: u32) -> u32 {
    let inv = 255 - alpha;
    let channel = |shift: u32| {
        let d = (dst >> shift) & 0xff;
        let s = (src >> shift) & 0xff;
        ((s * alpha + d * inv + 127) / 255) << shift
    };
    channel(16) | channel(8) | channel(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opaque_and_half_transparent_rectangles() {
        let mut pixels = vec![rgb(255, 255, 255); 4 * 4];
        let mut canvas = Canvas::new(&mut pixels, 4, 4);
        let clip = canvas.full();
        canvas.blend_rect(0, 0, 2, 2, Color::rgba(0, 0, 0, 255), clip);
        canvas.blend_rect(2, 2, 9, 9, Color::rgba(0, 0, 0, 128), clip);
        assert_eq!(pixels[0], rgb(0, 0, 0));
        assert_eq!(pixels[2 * 4 + 2], rgb(127, 127, 127));
        assert_eq!(pixels[3], rgb(255, 255, 255));
    }

    #[test]
    fn printed_text_is_the_same_as_the_library_draws() {
        use cosmic_text::{Attrs, Family, Metrics, Shaping, UnderlineStyle};
        let mut fonts = crate::fonts::bundled();
        let mut swash = SwashCache::new();
        let mut buffer = Buffer::new(&mut fonts, Metrics::new(17.3, 21.0));
        buffer.set_size(Some(150.0), Some(400.0));
        let plain = Attrs::new().family(Family::Name("Inter"));
        let lined = plain
            .clone()
            .underline(UnderlineStyle::Single)
            .strikethrough()
            .color(Color::rgb(200, 10, 90));
        let parts = [
            ("Milk, jam & eggs. ", plain.clone()),
            ("Fjørd Ångström ", lined),
            ("the lazy dog\njumps over it all", plain.clone()),
        ];
        buffer.set_rich_text(parts, &plain, Shaping::Advanced, None);
        buffer.shape_until_scroll(&mut fonts, false);
        let ink = Color::rgb(20, 20, 30);
        let whole = Clip {
            x0: 0,
            y0: 0,
            x1: 160,
            y1: 140,
        };
        let part = Clip {
            x0: 21,
            y0: 17,
            x1: 97,
            y1: 71,
        };
        for (clip, at) in [(whole, (9, 5)), (part, (9, 5)), (whole, (-20, -13))] {
            let mut theirs = vec![0xff_ee88; 160 * 140];
            let mut ours = theirs.clone();
            let mut canvas = Canvas::new(&mut theirs, 160, 140);
            buffer.draw(&mut fonts, &mut swash, ink, |x, y, w, h, c| {
                canvas.blend_rect(at.0 + x, at.1 + y, w, h, c, clip);
            });
            Canvas::new(&mut ours, 160, 140).print(&buffer, &mut fonts, &mut swash, ink, at, clip);
            assert!(theirs.iter().any(|&p| p != 0xff_ee88));
            assert!(theirs == ours);
        }
    }

    #[test]
    fn a_circle_fills_its_middle_and_not_its_corners() {
        let mut pixels = vec![rgb(255, 255, 255); 20 * 20];
        let mut canvas = Canvas::new(&mut pixels, 20, 20);
        let clip = canvas.full();
        canvas.round_rect(0.0, 0.0, 20.0, 20.0, 10.0, Color::rgb(0, 0, 0), clip);
        assert_eq!(pixels[10 * 20 + 10], rgb(0, 0, 0));
        assert_eq!(pixels[0], rgb(255, 255, 255));
    }

    #[test]
    fn drawing_on_a_part_leaves_the_rest_alone() {
        let mut pixels = vec![7; 10 * 6];
        // Three by two pixels, from (4, 3).
        let mut canvas = Canvas {
            pixels: &mut pixels[34..],
            width: 3,
            height: 2,
            stride: 10,
        };
        canvas.fill(1);
        let clip = canvas.full();
        canvas.blend_rect(-9, -9, 99, 99, Color::rgb(0, 0, 2), clip);
        for (i, &p) in pixels.iter().enumerate() {
            let inside = (4..7).contains(&(i % 10)) && (3..5).contains(&(i / 10));
            assert_eq!(p, if inside { 2 } else { 7 }, "at {i}");
        }
    }

    #[test]
    fn drawing_outside_the_clip_does_nothing() {
        let mut pixels = vec![0; 4 * 4];
        let mut canvas = Canvas::new(&mut pixels, 4, 4);
        let clip = Clip {
            x0: 0,
            y0: 2,
            x1: 4,
            y1: 4,
        };
        canvas.blend_rect(-5, -5, 20, 6, Color::rgba(255, 255, 255, 255), clip);
        assert!(pixels.iter().all(|&p| p == 0));
    }
}
