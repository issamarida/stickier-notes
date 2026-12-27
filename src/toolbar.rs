//! The formatting toolbar across the top of a note: bold, italic, lines (underline and cross
//! out), text size, text colour, highlight and the note's colour. Lines, sizes and colours open a
//! row of choices under the bar.
//!
//! The KDE widget offers the same choices (widget/package/contents/ui/main.qml); keep the
//! two lists in step.

use crate::format::{DEFAULT_HIGHLIGHT, Rgb, Style};
use crate::note::{self, Format};
use crate::render::{Canvas, Clip};
use cosmic_text::{
    Attrs, Buffer, Color, FontSystem, Metrics, Shaping, SwashCache, UnderlineStyle, Weight,
};
use winit::dpi::PhysicalPosition;

/// The note's colour when it has none of its own.
pub const DEFAULT_NOTE: Rgb = 0xfff39e;
/// The text colour when it has none of its own.
pub const DEFAULT_TEXT: Rgb = 0x202020;

pub const BAR_HEIGHT: f64 = 32.0;
const TOOL: f64 = 26.0;
const TOOL_STEP: f64 = 28.0;
const TOOL_LEFT: f64 = 4.0;
const CHOICE: f64 = 24.0;
const CHOICE_STEP: f64 = 28.0;
const POPUP_PAD: f64 = 6.0;

/// The choices of `Tool::Lines`: underline and cross out. Both can be on at once.
const UNDERLINE: u32 = 0;
const STRIKE: u32 = 1;
pub const LINES: [Option<u32>; 2] = [Some(UNDERLINE), Some(STRIKE)];
pub const SIZES: [Option<u32>; 4] = [Some(13), None, Some(20), Some(26)];
pub const TEXT_COLORS: [Option<u32>; 7] = [
    None,
    Some(0xc62828),
    Some(0xe65100),
    Some(0x2e7d32),
    Some(0x1565c0),
    Some(0x6a1b9a),
    Some(0x757575),
];
pub const HIGHLIGHTS: [Option<u32>; 6] = [
    None,
    Some(DEFAULT_HIGHLIGHT),
    Some(0xb9f6ca),
    Some(0xffb3d9),
    Some(0xb3e5fc),
    Some(0xe1bee7),
];
pub const NOTE_COLORS: [Option<u32>; 8] = [
    None,
    Some(0xffd6e7),
    Some(0xffe0b2),
    Some(0xd4f5c9),
    Some(0xd3ecff),
    Some(0xe8dcff),
    Some(0xeeeeee),
    Some(0xffffff),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Bold,
    Italic,
    Lines,
    Size,
    TextColor,
    Highlight,
    NoteColor,
}

pub const TOOLS: [Tool; 7] = [
    Tool::Bold,
    Tool::Italic,
    Tool::Lines,
    Tool::Size,
    Tool::TextColor,
    Tool::Highlight,
    Tool::NoteColor,
];

/// What a click on the toolbar asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Format(Format),
    NoteColor(Option<Rgb>),
}

impl Tool {
    /// The choices a tool's row offers; empty for the toggles.
    pub fn choices(self) -> &'static [Option<u32>] {
        match self {
            Tool::Bold | Tool::Italic => &[],
            Tool::Lines => &LINES,
            Tool::Size => &SIZES,
            Tool::TextColor => &TEXT_COLORS,
            Tool::Highlight => &HIGHLIGHTS,
            Tool::NoteColor => &NOTE_COLORS,
        }
    }

    pub fn command(self, choice: Option<u32>) -> Command {
        match self {
            Tool::Bold => Command::Format(Format::Bold),
            Tool::Italic => Command::Format(Format::Italic),
            Tool::Lines if choice == Some(UNDERLINE) => Command::Format(Format::Underline),
            Tool::Lines => Command::Format(Format::Strike),
            Tool::Size => Command::Format(Format::Size(choice.map(|s| s as u8))),
            Tool::TextColor => Command::Format(Format::Color(choice)),
            Tool::Highlight => Command::Format(Format::Highlight(choice)),
            Tool::NoteColor => Command::NoteColor(choice),
        }
    }

    /// Whether `choice` matches what is shown now, to mark it in the row.
    fn is_current(self, choice: Option<u32>, style: Style, note_color: Option<Rgb>) -> bool {
        choice
            == match self {
                Tool::Bold | Tool::Italic => return false,
                Tool::Lines if choice == Some(UNDERLINE) => return style.underline,
                Tool::Lines => return style.strike,
                Tool::Size => style.size.map(u32::from),
                Tool::TextColor => style.color,
                Tool::Highlight => style.highlight,
                Tool::NoteColor => note_color,
            }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn contains(&self, p: PhysicalPosition<f64>) -> bool {
        p.x >= self.x as f64
            && p.x < (self.x + self.w) as f64
            && p.y >= self.y as f64
            && p.y < (self.y + self.h) as f64
    }
}

/// Where the pointer is over the toolbar or an open row of choices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hover {
    Tool(Tool),
    Choice(usize),
}

pub fn rgb_color(c: Rgb) -> Color {
    Color::rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// Shaped once and kept: the toolbar's letters and the size samples.
pub struct Toolbar {
    scale: f64,
    bold: Buffer,
    italic: Buffer,
    lines: Buffer,
    underline: Buffer,
    strike: Buffer,
    size: Buffer,
    letter: Buffer,
    marker: Buffer,
    close: Buffer,
    samples: Vec<Buffer>,
}

fn label(fs: &mut FontSystem, text: &str, attrs: &Attrs, size: f32) -> Buffer {
    let mut buffer = Buffer::new(fs, Metrics::new(size, (size * 1.25).round()));
    buffer.set_size(None, None);
    buffer.set_text(text, attrs, Shaping::Advanced, None);
    buffer.shape_until_scroll(fs, false);
    buffer
}

/// Draws a shaped one-line label centred in `rect`.
fn draw_label(
    buffer: &mut Buffer,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    canvas: &mut Canvas,
    rect: Rect,
    color: Color,
    clip: Clip,
) {
    let (w, h) = buffer
        .layout_runs()
        .next()
        .map_or((0.0, 0.0), |r| (r.line_w, r.line_height));
    let x = rect.x + ((rect.w as f32 - w) / 2.0).round() as i32;
    let y = rect.y + ((rect.h as f32 - h) / 2.0).round() as i32;
    buffer.draw(fs, swash, color, |gx, gy, gw, gh, c| {
        canvas.blend_rect(x + gx, y + gy, gw, gh, c, clip);
    });
}

impl Toolbar {
    pub fn new(fs: &mut FontSystem, scale: f64) -> Self {
        let size = (15.0 * scale) as f32;
        let plain = note::attrs();
        let bold = note::attrs().weight(Weight::BOLD);
        let samples = SIZES
            .iter()
            .map(|s| {
                let px = s.unwrap_or(crate::format::BASE_SIZE as u32) as f32 * scale as f32;
                label(fs, "A", &plain, px)
            })
            .collect();
        Self {
            scale,
            bold: label(fs, "B", &bold, size),
            italic: label(
                fs,
                "I",
                &note::attrs()
                    .style(cosmic_text::Style::Italic)
                    .weight(Weight::BOLD),
                size,
            ),
            lines: label(
                fs,
                "S",
                &note::attrs()
                    .underline(UnderlineStyle::Single)
                    .strikethrough(),
                size,
            ),
            underline: label(
                fs,
                "U",
                &note::attrs().underline(UnderlineStyle::Single),
                size,
            ),
            strike: label(fs, "S", &note::attrs().strikethrough(), size),
            size: label(fs, "Aa", &plain, size),
            letter: label(fs, "A", &bold, size),
            marker: label(fs, "ab", &plain, size),
            close: label(fs, "×", &plain, (17.6 * scale) as f32),
            samples,
        }
    }

    fn px(&self, logical: f64) -> i32 {
        (logical * self.scale).round() as i32
    }

    pub fn height(&self) -> i32 {
        self.px(BAR_HEIGHT)
    }

    pub fn tool_rect(&self, i: usize) -> Rect {
        let top = (self.height() - self.px(TOOL)) / 2;
        Rect {
            x: self.px(TOOL_LEFT + TOOL_STEP * i as f64),
            y: top,
            w: self.px(TOOL),
            h: self.px(TOOL),
        }
    }

    pub fn tool_at(&self, p: PhysicalPosition<f64>) -> Option<Tool> {
        (0..TOOLS.len())
            .find(|&i| self.tool_rect(i).contains(p))
            .map(|i| TOOLS[i])
    }

    /// The row of choices under `tool`, kept inside a window `width` wide.
    pub fn popup_rect(&self, tool: Tool, width: i32) -> Rect {
        let i = TOOLS.iter().position(|&t| t == tool).unwrap_or(0);
        let n = tool.choices().len() as f64;
        let w = self.px(POPUP_PAD * 2.0 + CHOICE_STEP * n - (CHOICE_STEP - CHOICE));
        let x = self.tool_rect(i).x.min(width - w - self.px(4.0)).max(0);
        Rect {
            x,
            y: self.height() - self.px(2.0),
            w,
            h: self.px(CHOICE + POPUP_PAD * 2.0),
        }
    }

    pub fn choice_rect(&self, tool: Tool, width: i32, j: usize) -> Rect {
        let popup = self.popup_rect(tool, width);
        Rect {
            x: popup.x + self.px(POPUP_PAD + CHOICE_STEP * j as f64),
            y: popup.y + self.px(POPUP_PAD),
            w: self.px(CHOICE),
            h: self.px(CHOICE),
        }
    }

    pub fn choice_at(&self, tool: Tool, width: i32, p: PhysicalPosition<f64>) -> Option<usize> {
        (0..tool.choices().len()).find(|&j| self.choice_rect(tool, width, j).contains(p))
    }

    /// The tools, coloured to show the formatting at the cursor or selection.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &mut self,
        canvas: &mut Canvas,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        style: Style,
        note_color: Option<Rgb>,
        hover: Option<Hover>,
        open: Option<Tool>,
        ink: Color,
    ) {
        let clip = canvas.full();
        let radius = self.px(5.0) as f32;
        for (i, &tool) in TOOLS.iter().enumerate() {
            let r = self.tool_rect(i);
            let on = match tool {
                Tool::Bold => style.bold,
                Tool::Italic => style.italic,
                Tool::Lines => style.underline || style.strike || open == Some(tool),
                _ => open == Some(tool),
            };
            let shade = if on {
                Some(0x26)
            } else if hover == Some(Hover::Tool(tool)) {
                Some(0x14)
            } else {
                None
            };
            if let Some(a) = shade {
                let c = Color::rgba(0, 0, 0, a);
                canvas.round_rect(
                    r.x as f32, r.y as f32, r.w as f32, r.h as f32, radius, c, clip,
                );
            }
            let inset = self.px(6.0) as f32;
            match tool {
                Tool::Bold => draw_label(&mut self.bold, fs, swash, canvas, r, ink, clip),
                Tool::Italic => draw_label(&mut self.italic, fs, swash, canvas, r, ink, clip),
                Tool::Lines => draw_label(&mut self.lines, fs, swash, canvas, r, ink, clip),
                Tool::Size => draw_label(&mut self.size, fs, swash, canvas, r, ink, clip),
                Tool::TextColor => {
                    let up = Rect {
                        y: r.y - self.px(2.0),
                        ..r
                    };
                    draw_label(&mut self.letter, fs, swash, canvas, up, ink, clip);
                    let bar = rgb_color(style.color.unwrap_or(DEFAULT_TEXT));
                    canvas.round_rect(
                        r.x as f32 + inset,
                        (r.y + r.h - self.px(7.0)) as f32,
                        r.w as f32 - 2.0 * inset,
                        self.px(3.0) as f32,
                        self.px(1.0) as f32,
                        bar,
                        clip,
                    );
                }
                Tool::Highlight => {
                    let mark = rgb_color(style.highlight.unwrap_or(DEFAULT_HIGHLIGHT));
                    let pad = self.px(4.0) as f32;
                    canvas.round_rect(
                        r.x as f32 + pad,
                        r.y as f32 + pad + self.px(2.0) as f32,
                        r.w as f32 - 2.0 * pad,
                        r.h as f32 - 2.0 * pad - self.px(4.0) as f32,
                        self.px(3.0) as f32,
                        mark,
                        clip,
                    );
                    draw_label(&mut self.marker, fs, swash, canvas, r, ink, clip);
                }
                Tool::NoteColor => {
                    let d = self.px(16.0) as f32;
                    let (x, y) = (
                        r.x as f32 + (r.w as f32 - d) / 2.0,
                        r.y as f32 + (r.h as f32 - d) / 2.0,
                    );
                    let fill = rgb_color(note_color.unwrap_or(DEFAULT_NOTE));
                    canvas.round_rect(x, y, d, d, d / 2.0, fill, clip);
                    let ring = Color::rgba(0, 0, 0, 0x60);
                    let t = self.px(1.5) as f32;
                    canvas.round_ring(x, y, d, d, d / 2.0, t, ring, clip);
                }
            }
        }
    }

    /// The × that closes the note, in the bar's top-right corner.
    pub fn draw_close(
        &mut self,
        canvas: &mut Canvas,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        rect: Rect,
        ink: Color,
    ) {
        let clip = canvas.full();
        draw_label(&mut self.close, fs, swash, canvas, rect, ink, clip);
    }

    /// The open row of choices, drawn over the text.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_popup(
        &mut self,
        canvas: &mut Canvas,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        tool: Tool,
        style: Style,
        note_color: Option<Rgb>,
        hover: Option<Hover>,
    ) {
        let clip = canvas.full();
        let width = canvas.width as i32;
        let p = self.popup_rect(tool, width);
        let radius = self.px(8.0) as f32;
        let (x, y, w, h) = (p.x as f32, p.y as f32, p.w as f32, p.h as f32);
        // A soft shadow, then the panel.
        let s = self.px(2.0) as f32;
        canvas.round_rect(x, y + s, w, h, radius, Color::rgba(0, 0, 0, 0x22), clip);
        canvas.round_rect(x, y, w, h, radius, Color::rgb(0xfd, 0xfd, 0xfb), clip);
        canvas.round_ring(x, y, w, h, radius, 1.0, Color::rgba(0, 0, 0, 0x30), clip);
        let ink = rgb_color(DEFAULT_TEXT);
        for (j, &choice) in tool.choices().iter().enumerate() {
            let r = self.choice_rect(tool, width, j);
            let (cx, cy, cw, ch) = (r.x as f32, r.y as f32, r.w as f32, r.h as f32);
            if hover == Some(Hover::Choice(j)) {
                let g = self.px(2.0) as f32;
                canvas.round_rect(
                    cx - g,
                    cy - g,
                    cw + 2.0 * g,
                    ch + 2.0 * g,
                    self.px(6.0) as f32,
                    Color::rgba(0, 0, 0, 0x14),
                    clip,
                );
            }
            let current = tool.is_current(choice, style, note_color);
            match tool {
                Tool::Lines | Tool::Size => {
                    if current {
                        canvas.round_rect(
                            cx,
                            cy,
                            cw,
                            ch,
                            self.px(5.0) as f32,
                            Color::rgba(0, 0, 0, 0x20),
                            clip,
                        );
                    }
                    let sample = match (tool, choice) {
                        (Tool::Size, _) => &mut self.samples[j],
                        (_, Some(UNDERLINE)) => &mut self.underline,
                        _ => &mut self.strike,
                    };
                    draw_label(sample, fs, swash, canvas, r, ink, clip);
                }
                _ => {
                    let d = self.px(18.0) as f32;
                    let (sx, sy) = (cx + (cw - d) / 2.0, cy + (ch - d) / 2.0);
                    let fill = match (tool, choice) {
                        (_, Some(c)) => c,
                        (Tool::TextColor, None) => DEFAULT_TEXT,
                        (Tool::NoteColor, None) => DEFAULT_NOTE,
                        _ => 0xffffff,
                    };
                    canvas.round_rect(sx, sy, d, d, d / 2.0, rgb_color(fill), clip);
                    let t = self.px(1.0) as f32;
                    canvas.round_ring(sx, sy, d, d, d / 2.0, t, Color::rgba(0, 0, 0, 0x40), clip);
                    // "No highlight": a red slash through a white dot.
                    if tool == Tool::Highlight && choice.is_none() {
                        let n = d as i32;
                        for k in 2..n - 2 {
                            canvas.blend_rect(
                                sx as i32 + k,
                                sy as i32 + n - 1 - k,
                                t.max(1.0) as u32 + 1,
                                t.max(1.0) as u32 + 1,
                                Color::rgb(0xc6, 0x28, 0x28),
                                clip,
                            );
                        }
                    }
                    if current {
                        let g = self.px(3.0) as f32;
                        canvas.round_ring(
                            sx - g,
                            sy - g,
                            d + 2.0 * g,
                            d + 2.0 * g,
                            d / 2.0 + g,
                            self.px(2.0) as f32,
                            Color::rgba(0x20, 0x20, 0x20, 0xc0),
                            clip,
                        );
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tools_leave_room_for_the_close_button_in_the_smallest_note() {
        let bar = Toolbar::new(&mut crate::note::tests::font_system(), 1.0);
        let last = bar.tool_rect(TOOLS.len() - 1);
        assert!(last.x + last.w <= (crate::MIN_SIZE.0 - crate::CLOSE_WIDTH) as i32);
    }

    #[test]
    fn underline_and_cross_out_can_both_be_on() {
        let style = Style {
            underline: true,
            strike: true,
            ..Style::PLAIN
        };
        for choice in LINES {
            assert!(Tool::Lines.is_current(choice, style, None));
            assert!(!Tool::Lines.is_current(choice, Style::PLAIN, None));
        }
        assert_eq!(
            LINES.map(|choice| Tool::Lines.command(choice)),
            [Format::Underline, Format::Strike].map(Command::Format)
        );
    }

    #[test]
    fn every_tool_and_choice_can_be_hit_and_rows_stay_in_the_window() {
        let fs = &mut crate::note::tests::font_system();
        let bar = Toolbar::new(fs, 1.5);
        for (i, &tool) in TOOLS.iter().enumerate() {
            let r = bar.tool_rect(i);
            let mid = PhysicalPosition::new((r.x + r.w / 2) as f64, (r.y + r.h / 2) as f64);
            assert_eq!(bar.tool_at(mid), Some(tool));
            for width in [360, 400, 1000] {
                let popup = bar.popup_rect(tool, width);
                assert!(
                    popup.x >= 0 && popup.x + popup.w <= width,
                    "{tool:?} at {width}"
                );
                for j in 0..tool.choices().len() {
                    let c = bar.choice_rect(tool, width, j);
                    let mid = PhysicalPosition::new((c.x + 2) as f64, (c.y + 2) as f64);
                    assert_eq!(bar.choice_at(tool, width, mid), Some(j));
                }
            }
        }
    }
}
