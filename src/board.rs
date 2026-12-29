//! The board: every note on one blackboard. This is what it knows, what it does with keys and
//! clicks, and how it draws. The window it shows in is elsewhere (`board_window`), so all of
//! this is tested without a screen.
//!
//! What makes it fast: a note is drawn once, as a finished picture, and from then on only
//! copied. Each frame lists what is on screen and compares that with the frame before; only
//! the places that changed are drawn again. When nothing moves, nothing runs.

use crate::format::Doc;
use crate::ink::{
    self, BOARD, CHALK, CRUMPLED, Frame, INK, Paper, Pen, Picture, STICKIER, YELLOW_CHALK,
};
use crate::layout;
use crate::note::Note;
use crate::render::{Canvas, Clip};
use crate::shelf::{self, Card, Shelf};
use crate::storage::{self, Expect, SaveResult, Saver, Written};
use crate::toolbar;
use crate::trash::{self, Fallen};
use crate::wall::{self, Grip, Limits, Put, Puts, Rect, Wall};
use crate::writer::Writer;
use cosmic_text::{Attrs, Buffer, Color, Edit, Family, FontSystem, Metrics, Shaping, SwashCache};
use std::collections::{BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

mod writing;

const CHALK_FONT: &str = "Kalam";
const STICK_BACK: &str = "Stick it back";
const TRAY_TEXT: f32 = 17.0;
/// Sizes in logical pixels.
const HEADER: f32 = 62.0;
const SIDE: f32 = 26.0;
const GAP: f32 = 26.0;
const MIN_CARD: f32 = 228.0;
const MAX_CARD: f32 = 280.0;
const TEXT_SIZE: f32 = 17.0;
const LINE_HEIGHT: f32 = 1.4;
const TEXT_SIDE: f32 = 17.0;
const TEXT_TOP: f32 = ink::STRIP + 9.0;
const TEXT_BOTTOM: f32 = 14.0;
const BUTTON: f32 = 26.0;
/// How far above the tray the last row stops, clear of what stands on it.
const LAST_ROW: f32 = 14.0;
/// How near to a note's edge the pointer takes hold of it, and how large the corner is that
/// curls up, which is the handle to resize by.
const NEAR: f32 = 9.0;
const CURL: f32 = 46.0;
/// How near a pulled edge stops at the lines of the others.
const MAGNET: f32 = 10.0;
/// Two clicks this close together, in time and in logical pixels, are a double click.
const DOUBLE: (Duration, f32) = (Duration::from_millis(400), 6.0);

/// How lit a note is that the search didn't find, out of 256.
const FADED: f32 = 42.0;
const LIT: f32 = 256.0;
const FADE: Duration = Duration::from_millis(110);
const STICK: Duration = Duration::from_millis(260);
const MESSAGE: Duration = Duration::from_millis(1800);
/// How long a note says that it was copied.
const COPIED: Duration = Duration::from_millis(1400);
/// How long a deleted note falls, and how long notes take to close the gap.
const FALL: Duration = Duration::from_millis(560);
const SLIDE: Duration = Duration::from_millis(200);
/// How long the tray offers to stick a deleted note back.
const OFFER: Duration = Duration::from_secs(9);
/// The most crumpled notes drawn on the tray.
const MOST_CRUMPLED: usize = 3;
/// The most threads that draw notes at the same time.
const ARTISTS: usize = 6;
/// How many pixels one thread draws at least; for fewer, starting another takes longer.
const PART: i64 = 200_000;
/// The most of a note's text that is laid out for its card, in bytes. Far more than fits.
const EXCERPT: usize = 3000;
/// The longest text that Ctrl+V turns into a note.
/// The longest that notes are drawn again with the system's fonts within one frame.
const WIDE_AT_ONCE: Duration = Duration::from_millis(2);
const LONGEST_PASTE: usize = 1 << 20;

/// What the board wants done that it can't do itself.
#[derive(Debug, PartialEq)]
pub enum Ask {
    /// Open this note in its own window.
    Open(PathBuf),
    Copy(String),
    /// Read the clipboard and hand its text to `stick`.
    Paste,
    /// Move the note of this name to the deleted ones, and tell `fell` how it went.
    Delete(String),
    /// Put this deleted note back, and tell `stuck_back` how it went.
    Restore(PathBuf),
    Close,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Press {
    Text(String),
    Backspace,
    /// Deletes the last word of the search.
    BackWord,
    Enter,
    Escape,
    Tab,
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    Copy,
    Paste,
    Pin,
    Delete,
    Undo,
    New,
    Close,
    // Only while writing.
    Cut,
    Redo,
    SelectAll,
    Bold,
    Italic,
    Underline,
    Strike,
}

/// What is held down along with a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Mods {
    pub shift: bool,
    /// Ctrl, or ⌘ on macOS.
    pub command: bool,
    /// Jumps by word: Ctrl, or Option on macOS.
    pub word: bool,
}

/// What Ctrl (⌘ on macOS) does with this letter.
pub fn with_command(letter: char, shift: bool) -> Option<Press> {
    Some(match letter {
        // The key that opened the board also closes it.
        'w' | 'q' | 'o' => Press::Close,
        'c' => Press::Copy,
        'v' => Press::Paste,
        'n' => Press::New,
        'p' => Press::Pin,
        'z' if shift => Press::Redo,
        'z' => Press::Undo,
        'y' if !cfg!(target_os = "macos") => Press::Redo,
        'x' if shift => Press::Strike,
        'x' => Press::Cut,
        'a' => Press::SelectAll,
        'b' => Press::Bold,
        'i' => Press::Italic,
        'u' => Press::Underline,
        _ => return None,
    })
}

/// What is under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Spot {
    /// The frame or the empty top of the board: a window is moved by it.
    Frame,
    Close,
    /// The plus that makes a new note.
    New,
    /// A note, by its place in the order shown.
    Note(usize),
    PinButton(usize),
    CopyButton(usize),
    DeleteButton(usize),
    /// Opens the note in a window of its own.
    OpenButton(usize),
    /// "Stick it back", on the tray.
    StickBack,
    /// The number of deleted notes on the tray: shows them, or the board again.
    Fallen,
    Wall,
}

/// When the board needs to be drawn again if nothing happens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Next {
    /// Something is moving: with the next frame.
    Frame,
    At(Instant),
    Idle,
}

/// A finished drawing of one note.
struct Sheet {
    pixels: Vec<u32>,
    cut: Cut,
    /// How much of the note's text was laid out at most, in bytes.
    excerpt: usize,
    /// There is room for more text than was laid out.
    short: bool,
    /// Goes up with every drawing made, so a changed picture is noticed.
    serial: u64,
    /// The note has a character none of the fonts have.
    missing_glyphs: bool,
    /// It was drawn with the system's fonts.
    wide: bool,
    /// The laid out text, unless someone writes on it: then the writer has it.
    note: Option<Note>,
    /// Where in the note's text the part that was laid out starts.
    from: usize,
    /// The search the rings belong to, and the rings, from the picture's corner.
    marked: String,
    rings: Vec<[f32; 4]>,
}

/// What a note is drawn with. Several can draw at the same time.
pub struct Artist {
    fonts: FontSystem,
    swash: SwashCache,
    pen: Pen,
}

impl Artist {
    fn new(fonts: FontSystem) -> Self {
        Self {
            fonts,
            swash: SwashCache::new(),
            pen: Pen::default(),
        }
    }
}

/// How large a note is drawn: its paper, and the picture with the space around it.
#[derive(Clone, Copy, PartialEq)]
struct Cut {
    scale: f32,
    margin: i32,
    paper: (i32, i32),
    size: (i32, i32),
}

impl Cut {
    /// Where the text starts, from the picture's corner.
    fn text_at(&self) -> (f32, f32) {
        (
            (self.margin as f32 + TEXT_SIDE * self.scale).round(),
            (self.margin as f32 + TEXT_TOP * self.scale).round(),
        )
    }

    /// The width and height a note has for text.
    fn text_room(&self) -> (f32, f32) {
        (
            (self.paper.0 as f32 - 2.0 * TEXT_SIDE * self.scale).max(1.0),
            (self.paper.1 as f32 - (TEXT_TOP + TEXT_BOTTOM) * self.scale).max(1.0),
        )
    }

    /// Lays out as much of `note` as is seen, and the line after that, to know there is one.
    fn fit(&self, note: &mut Note, fonts: &mut FontSystem) {
        let (width, height) = self.text_room();
        let height = height + TEXT_SIZE * LINE_HEIGHT * self.scale;
        note.editor().with_buffer_mut(|b| {
            b.set_size(Some(width), Some(height));
            b.shape_until_scroll(fonts, false);
        });
    }

    /// The most of a note's text that is laid out for it, in bytes. Far more than fits.
    fn excerpt(&self) -> usize {
        let (w, h) = self.text_room();
        let line = TEXT_SIZE * self.scale;
        // Narrow letters, in lines that are all full.
        let fits = (w / (line * 0.3)) * (h / line);
        (fits as usize * 2).max(EXCERPT)
    }
}

impl Sheet {
    /// The boxes around `found` (places in the note's text) that are in view.
    fn boxes(&mut self, found: &[Range<usize>], cut: Cut) -> Vec<[f32; 4]> {
        let (left, top) = cut.text_at();
        let room = cut.text_room().1;
        let mut boxes = Vec::new();
        let from = self.from;
        let Some(note) = &mut self.note else {
            return boxes;
        };
        note.editor().with_buffer(|buffer| {
            let mut starts = Vec::with_capacity(buffer.lines.len());
            let mut at = from;
            for line in &buffer.lines {
                starts.push(at);
                at += line.text().len() + line.ending().as_str().len();
            }
            for run in buffer.layout_runs() {
                if run.line_top + run.line_height > room {
                    break;
                }
                let start = starts[run.line_i];
                for range in found {
                    let (mut x0, mut x1) = (f32::MAX, f32::MIN);
                    for g in run.glyphs {
                        if start + g.start < range.end && start + g.end > range.start {
                            x0 = x0.min(g.x);
                            x1 = x1.max(g.x + g.w);
                        }
                    }
                    if x0 < x1 && boxes.len() < 5 {
                        boxes.push([left + x0, top + run.line_top, x1 - x0, run.line_height]);
                    }
                }
            }
        });
        boxes
    }
}

impl Artist {
    /// The drawing of `card` for the search `query`, made from its last drawing if that will do.
    /// When the words found are further down than the note shows, it is drawn from there.
    fn ready(&mut self, card: &Card, sheet: Option<Sheet>, query: &str, cut: Cut) -> Sheet {
        let found = shelf::matches(&card.doc.text, query);
        let mut sheet = match sheet {
            Some(sheet) if sheet.from == 0 && sheet.cut == cut => sheet,
            // Its paper has another size, but the text is laid out already.
            Some(Sheet {
                note: Some(note),
                from: 0,
                cut: before,
                excerpt,
                pixels,
                wide,
                ..
            }) if before.scale == cut.scale => {
                let mut sheet = self.draw_note(card, 0, cut, note, excerpt, pixels);
                if sheet.short {
                    sheet = self.draw(card, 0, cut);
                }
                sheet.wide = wide;
                sheet
            }
            _ => self.draw(card, 0, cut),
        };
        if let Some(first) = found.first()
            && sheet.boxes(std::slice::from_ref(first), cut).is_empty()
        {
            let from = line_start(&card.doc.text, first.start);
            if from > 0 {
                sheet = self.draw(card, from, cut);
            }
        }
        // Single letters are everywhere; rings around all of them would hide the note.
        sheet.rings = if query.trim().chars().count() > 1 {
            sheet.boxes(&found, cut)
        } else {
            Vec::new()
        };
        sheet.marked = query.to_string();
        sheet
    }

    fn lay_out(&mut self, doc: &Doc, cut: Cut) -> Note {
        let size = TEXT_SIZE * cut.scale;
        let metrics = Metrics::new(size, (size * LINE_HEIGHT).round());
        let mut note = Note::show(&mut self.fonts, metrics, doc);
        cut.fit(&mut note, &mut self.fonts);
        note
    }

    /// Draws `card`, with its text starting at byte `from`.
    fn draw(&mut self, card: &Card, from: usize, cut: Cut) -> Sheet {
        // Some more than needed, so a note that is being made larger is laid out only once.
        let excerpt = cut.excerpt() * 3 / 2;
        let note = self.lay_out(&card.doc.part(from, excerpt), cut);
        self.draw_note(card, from, cut, note, excerpt, Vec::new())
    }

    /// Draws the empty sheet of `card` in `color` on the bare board.
    fn lay_paper(&mut self, card: &Card, color: u32, cut: Cut, pixels: &mut Vec<u32>) -> Paper {
        pixels.resize((cut.size.0 * cut.size.1) as usize, BOARD);
        let mut canvas = Canvas::new(pixels, cut.size.0 as u32, cut.size.1 as u32);
        let mut hasher = DefaultHasher::new();
        card.name.hash(&mut hasher);
        let paper = Paper::new(
            (cut.margin as f32, cut.margin as f32),
            (cut.paper.0 as f32, cut.paper.1 as f32),
            cut.scale,
            color,
            hasher.finish() as u32,
        );
        paper.draw(&mut self.pen, &mut canvas);
        paper
    }

    /// Draws what goes over the text of `card`, its pin only if there is room for that.
    fn finish_paper(
        &mut self,
        card: &Card,
        cut: Cut,
        paper: &Paper,
        canvas: &mut Canvas,
        room: bool,
    ) {
        let (s, margin, full) = (cut.scale, cut.margin as f32, canvas.full());
        paper.finish(&mut self.pen, canvas, full);
        if card.pinned && room {
            let at = (margin + cut.paper.0 as f32 / 2.0, margin + 2.0 * s);
            ink::pin(&mut self.pen, canvas, full, at, s);
        }
        if let Some(days) = card.days_left {
            // A label on the strip.
            let text = match days {
                1 => "1 day left".to_string(),
                days => format!("{days} days left"),
            };
            let mut line = Writing::new(&mut self.fonts, &text, CHALK_FONT, 14.0 * s);
            let (x, y) = (margin + 9.0 * s, margin + 3.0 * s);
            let (w, h) = (line.width + 12.0 * s, (ink::STRIP - 5.0) * s);
            let ink = toolbar::rgb_color(INK);
            canvas.round_rect(x, y, w, h, 4.0 * s, toolbar::rgb_color(0xff_ffff), full);
            canvas.round_ring(x, y, w, h, 4.0 * s, 1.2 * s, ink, full);
            let left = (x + 6.0 * s) as i32;
            let top = (y + (h - line.height()) / 2.0).round() as i32;
            let (fonts, swash) = (&mut self.fonts, &mut self.swash);
            line.buffer.draw(fonts, swash, ink, |x, y, w, h, c| {
                canvas.blend_rect(left + x, top + y, w, h, c, full);
            });
        }
    }

    /// Draws `card` with its text as `note`, which holds `excerpt` bytes from byte `from` on.
    fn draw_note(
        &mut self,
        card: &Card,
        from: usize,
        cut: Cut,
        mut note: Note,
        excerpt: usize,
        mut pixels: Vec<u32>,
    ) -> Sheet {
        let color = card.doc.color.unwrap_or(toolbar::DEFAULT_NOTE);
        let paper = self.lay_paper(card, color, cut, &mut pixels);
        let mut canvas = Canvas::new(&mut pixels, cut.size.0 as u32, cut.size.1 as u32);
        let full = canvas.full();
        let s = cut.scale;

        let height = cut.text_room().1;
        cut.fit(&mut note, &mut self.fonts);
        let fs = &mut self.fonts;
        let (left, top) = cut.text_at();
        let (left, top) = (left as i32, top as i32);
        // Only whole lines: half a line of text at the bottom looks like a mistake.
        let mut end = 0.0f32;
        let rest = from + excerpt < card.doc.text.len();
        let (mut more, mut full_up) = (rest, false);
        let mut missing = false;
        note.editor().with_buffer(|b| {
            let mut last = 0;
            for run in b.layout_runs() {
                if run.line_top + run.line_height > height {
                    (more, full_up) = (true, true);
                    break;
                }
                end = run.line_top + run.line_height;
                last = run.line_i;
                missing |= run
                    .glyphs
                    .iter()
                    .any(|g| g.glyph_id == 0 && !run.text[g.start..g.end].is_ascii());
            }
            more |= last + 1 < b.lines.len();
        });
        let lines = Clip {
            x0: 0,
            y0: 0,
            x1: cut.margin + cut.paper.0 - (4.0 * s) as i32,
            y1: top + end.ceil() as i32,
        };
        note.highlights(|x, y, w, h, color| {
            let (x0, x1) = (x.floor() as i32, (x + w).ceil() as i32);
            canvas.blend_rect(
                left + x0,
                top + y as i32,
                (x1 - x0).max(0) as u32,
                h.ceil() as u32,
                toolbar::rgb_color(color),
                lines,
            );
        });
        let swash = &mut self.swash;
        note.editor().with_buffer(|b| {
            let ink = toolbar::rgb_color(toolbar::DEFAULT_TEXT);
            canvas.print(b, fs, swash, ink, (left, top), lines);
        });
        if more {
            // Three dots: there is more in the note than fits.
            let y = (cut.margin + cut.paper.1) as f32 - 10.0 * s;
            for n in 0..3 {
                let r = 1.7 * s;
                let x = left as f32 + n as f32 * 8.0 * s;
                let ink = toolbar::rgb_color(toolbar::DEFAULT_TEXT);
                canvas.round_rect(x, y - r, 2.0 * r, 2.0 * r, r, ink, full);
            }
        }
        self.finish_paper(card, cut, &paper, &mut canvas, true);
        Sheet {
            pixels,
            cut,
            excerpt,
            short: rest && !full_up,
            serial: 0,
            missing_glyphs: missing,
            wide: false,
            note: Some(note),
            from,
            marked: String::new(),
            rings: Vec::new(),
        }
    }
}

/// More of a long note's text, laid out on another thread while the note is made larger: that
/// takes longer than a frame.
struct Ahead {
    name: String,
    excerpt: usize,
    work: JoinHandle<(Artist, Note)>,
}

/// What the board keeps about each note besides the note itself.
#[derive(Default)]
struct View {
    sheet: Option<Sheet>,
    lit: bool,
    /// How lit it was when the last fade began.
    from: f32,
    /// When it was stuck up, if that was just now.
    stuck: Option<Instant>,
    /// How far from its place it was when it began to move there, and when.
    slide: Option<(i32, i32, Instant)>,
}

impl View {
    /// How far it still is from its place.
    fn on_the_way(&self, now: Instant) -> (i32, i32) {
        let Some((dx, dy, at)) = self.slide else {
            return (0, 0);
        };
        let t = now.saturating_duration_since(at).as_secs_f32() / SLIDE.as_secs_f32();
        let left = (1.0 - t).max(0.0).powi(3);
        (
            (dx as f32 * left).round() as i32,
            (dy as f32 * left).round() as i32,
        )
    }
}

/// For each note, by its name: its place, and where it is shown.
type Spread = HashMap<String, ((i32, i32), (i32, i32))>;

/// A note on its way down.
struct Falling {
    pixels: Vec<u32>,
    size: (i32, i32),
    /// Its middle when it came loose.
    from: (f32, f32),
    color: u32,
    /// Which way it turns.
    turn: f32,
    at: Instant,
}

/// Where the things on the tray are.
#[derive(Default)]
struct TrayPlaces {
    /// What fell, with "Stick it back" in it.
    offer: Option<(Clip4, Clip4)>,
    fallen: Option<Clip4>,
    /// Crumpled notes: where, and their colour.
    crumpled: Vec<(i32, i32, u32)>,
}

/// Where everything goes, in pixels.
#[derive(Clone, Copy, Default)]
struct Places {
    w: i32,
    h: i32,
    top: i32,
    header: Clip4,
    wall: Clip4,
    /// A note's side, the margin around it, and the distance from one note to the next.
    card: i32,
    margin: i32,
    pitch: i32,
    left: i32,
}

pub type Clip4 = (i32, i32, i32, i32);

fn clip((x0, y0, x1, y1): Clip4) -> Clip {
    Clip { x0, y0, x1, y1 }
}

fn both(a: Clip4, b: Clip4) -> Option<Clip4> {
    let c = (a.0.max(b.0), a.1.max(b.1), a.2.min(b.2), a.3.min(b.3));
    (c.0 < c.2 && c.1 < c.3).then_some(c)
}

#[derive(Clone, Copy)]
enum Thing {
    Header,
    Note {
        slot: usize,
        x: i32,
        y: i32,
        lit: u32,
    },
    Stickier {
        x: i32,
        y: i32,
    },
    Bar,
    Empty,
    Tray,
    Crumpled {
        x: i32,
        y: i32,
        color: u32,
    },
    Fallen,
    Offer,
    Falling(usize),
}

/// One thing on screen: where it is, and a number that changes when it would look different.
struct Item {
    place: Clip4,
    look: u64,
    thing: Thing,
}

/// One line of writing, laid out.
struct Writing {
    text: String,
    size: f32,
    buffer: Buffer,
    width: f32,
    /// It needs the system's fonts.
    wide: bool,
}

impl Writing {
    fn new(fs: &mut FontSystem, text: &str, family: &str, size: f32) -> Self {
        let mut buffer = Buffer::new(fs, Metrics::new(size, (size * 1.4).round()));
        buffer.set_size(None, None);
        let attrs = Attrs::new().family(Family::Name(family));
        buffer.set_text(text, &attrs, Shaping::Advanced, None);
        buffer.shape_until_scroll(fs, false);
        let width = buffer.layout_runs().map(|r| r.line_w).fold(0.0, f32::max);
        Self {
            text: text.to_string(),
            size,
            buffer,
            width,
            wide: false,
        }
    }

    /// Whether the fonts it was laid out with lack one of its characters.
    fn lacks_glyphs(&self) -> bool {
        !self.text.is_ascii()
            && self.buffer.layout_runs().any(|run| {
                run.glyphs
                    .iter()
                    .any(|g| g.glyph_id == 0 && !run.text[g.start..g.end].is_ascii())
            })
    }

    fn height(&self) -> f32 {
        self.buffer.metrics().line_height
    }
}

/// What the save thread calls when it has news.
type Wake = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

pub struct Board {
    dir: PathBuf,
    kept: Kept,
    pins: BTreeSet<String>,
    /// The notes that were moved or resized.
    puts: Puts,
    saver: Saver,
    shelf: Shelf,
    /// One for each of the shelf's cards, in the same order.
    views: Vec<View>,
    /// Which card is in which place.
    order: Vec<usize>,
    /// Where the note in each place is, from the corner of the first, and how high all of them
    /// are together.
    hung: Vec<Rect>,
    high: i32,
    /// Those the search found came to the front, so no note is where it was put.
    mixed: bool,
    held: Option<Held>,
    /// The edge taken hold of last, for double clicks: of which note, where and when.
    last_grip: Option<(String, (f32, f32), Instant)>,
    ahead: Option<Ahead>,
    query: String,
    /// The note that Enter, the arrow keys and Ctrl+C mean, by its place.
    current: Option<usize>,
    hover: Option<Spot>,
    pointer: Option<(f32, f32)>,
    message: Option<(String, Instant)>,
    /// The note that is written on, and those written on before whose text isn't saved yet.
    writer: Option<Writer>,
    waiting: Vec<Writer>,
    /// What the save thread did, and what it wakes the board with.
    saves: Arc<Mutex<Vec<SaveResult>>>,
    wake: Wake,
    /// Something about the note that is written on that has to be seen.
    notice: Option<String>,
    /// When closing was refused because something couldn't be saved.
    refused: Option<Instant>,
    /// The button is down on text or a tool, so that is no click.
    taken: bool,
    /// Where the cursor in the text is, from the corner of the note's picture, and whether the
    /// board has to scroll there.
    caret: Option<Clip4>,
    to_caret: bool,
    /// The last click on the bare board, for double clicks.
    wall_click: Option<(Instant, (f32, f32))>,
    /// How copying went: said on the note itself, by its name, where the eyes are.
    copied: Option<(String, bool, Instant)>,
    /// Shows the deleted notes instead of the board.
    fallen_view: bool,
    /// The deleted notes, the last one first, and the colours of the first few.
    fallen: Vec<Fallen>,
    colors: Vec<u32>,
    falling: Vec<Falling>,
    /// Notes whose files are being moved to the deleted ones right now.
    leaving: BTreeSet<String>,
    /// What was deleted since the board opened, for undo, and whether undo waits for a file
    /// that is still being moved.
    undo: Vec<Fallen>,
    undo_waits: bool,
    /// The last note that fell, and when, while the tray offers to stick it back.
    offer: Option<(String, Instant)>,
    crumpled: Picture,
    tray: TrayPlaces,
    fade: Option<Instant>,
    scroll: f32,
    scroll_to: f32,
    last_frame: Option<Instant>,
    /// Leave out every movement: the system asks for less of it.
    pub calm: bool,
    scale: f32,
    /// The board's width that its notes are cut for, in logical pixels: as many as fit fill it.
    /// They keep that size when the board is resized, so nothing on them has to be drawn again.
    cut_for: f32,
    /// How wide the frame is above the board, in logical pixels.
    top: f32,
    places: Places,
    /// The first draws everything but notes; all of them draw notes.
    artists: Vec<Artist>,
    frame: Arc<Frame>,
    stickier: Picture,
    stickier_large: Option<Picture>,
    writings: Vec<Writing>,
    serial: u64,
    /// A character no font here has was met, so the system's fonts are needed.
    missing_glyphs: bool,
    /// Draws what only the system's fonts have.
    wide: Option<Artist>,
    /// Some notes still wait for `wide`.
    unfinished: bool,
    items: Vec<Item>,
    /// What the last two frames drew again, newest first. `None` stands for everything.
    drawn: [Option<Vec<Clip4>>; 2],
    /// The parts of the frame that moved since the last frame, because the board was resized.
    moved: Vec<Clip4>,
}

/// The files on this machine that keep what isn't in the notes.
#[derive(Clone)]
pub struct Kept {
    pub pins: PathBuf,
    pub places: PathBuf,
}

impl Kept {
    /// Those of the notes folder `notes`.
    pub fn of(notes: &Path) -> Self {
        Self {
            pins: layout::state_file(notes, "pins"),
            places: layout::state_file(notes, "places"),
        }
    }
}

/// A note in someone's hand: moved, or pulled at an edge.
struct Held {
    name: String,
    grip: Grip,
    /// Where it was taken hold of and where the pointer is, in pixels on the board, and how far
    /// the board was scrolled.
    from: (f32, f32),
    at: (f32, f32),
    scroll: f32,
    start: Rect,
    place: Rect,
    limits: Limits,
    /// What was kept about it before.
    before: Option<Put>,
    /// The pointer went far enough that this isn't a click.
    moves: bool,
}

/// What the pointer looks like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cursor {
    Arrow,
    Hand,
    /// Over text that is written on.
    Text,
    /// Holds a note.
    Grab,
    /// Pulls sideways, up and down, or at a corner.
    Side,
    Down,
    /// The corners from the upper left to the lower right.
    Falling,
    Rising,
}

impl Cursor {
    fn of(grip: Grip) -> Self {
        match (grip.left, grip.top, grip.right, grip.bottom) {
            (true, true, true, true) => Self::Grab,
            (true, true, ..) | (_, _, true, true) => Self::Falling,
            (true, _, _, true) | (_, true, true, _) => Self::Rising,
            (true, ..) | (_, _, true, _) => Self::Side,
            _ => Self::Down,
        }
    }
}

impl Board {
    pub fn new(
        dir: PathBuf,
        kept: Kept,
        font_system: FontSystem,
        scale: f32,
        size: (u32, u32),
        top: f32,
    ) -> Self {
        let pins = shelf::load_pins(&kept.pins);
        let puts = wall::load(&kept.places);
        // The pictures at their size, while the notes are read.
        let (shelf, frame, (stickier, crumpled)) = thread::scope(|scope| {
            let frame = scope.spawn(|| Frame::new(scale));
            let others = scope.spawn(|| pictures(scale));
            let shelf = Shelf::load(&dir, &pins);
            let frame = frame.join().expect("the frame's pictures");
            (shelf, frame, others.join().expect("the pictures"))
        });
        let saves = Arc::new(Mutex::new(Vec::new()));
        let heard = saves.clone();
        let wake = Wake::default();
        let bell = wake.clone();
        let saver = Saver::spawn(move |result| {
            locked(&heard).push(result);
            if let Some(wake) = &*locked(&bell) {
                wake();
            }
        });
        let mut board = Self {
            dir,
            kept,
            pins,
            puts,
            saver,
            writer: None,
            waiting: Vec::new(),
            saves,
            wake,
            notice: None,
            refused: None,
            taken: false,
            caret: None,
            to_caret: false,
            wall_click: None,
            views: Vec::new(),
            order: Vec::new(),
            hung: Vec::new(),
            high: 0,
            mixed: false,
            held: None,
            last_grip: None,
            ahead: None,
            shelf: Shelf {
                cards: Vec::new(),
                unreadable: 0,
            },
            query: String::new(),
            current: None,
            hover: None,
            pointer: None,
            message: None,
            copied: None,
            fallen_view: false,
            fallen: Vec::new(),
            colors: Vec::new(),
            falling: Vec::new(),
            leaving: BTreeSet::new(),
            undo: Vec::new(),
            undo_waits: false,
            offer: None,
            crumpled,
            tray: TrayPlaces::default(),
            fade: None,
            scroll: 0.0,
            scroll_to: 0.0,
            last_frame: None,
            calm: false,
            scale,
            cut_for: size.0 as f32 / scale,
            top,
            places: Places::default(),
            artists: vec![Artist::new(font_system)],
            frame: Arc::new(frame),
            stickier,
            stickier_large: None,
            writings: Vec::new(),
            serial: 0,
            missing_glyphs: false,
            wide: None,
            unfinished: false,
            items: Vec::new(),
            drawn: [None, None],
            moved: Vec::new(),
        };
        board.replace_shelf(shelf);
        board.read_fallen();
        board.resize(size, scale);
        board
    }

    fn px(&self, logical: f32) -> i32 {
        (logical * self.scale).round() as i32
    }

    /// Cuts the notes to fill a board `width` pixels wide at `scale`.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    pub fn cut_for(&mut self, width: u32, scale: f32) {
        self.cut_for = width as f32 / scale;
    }

    /// How wide the space for notes is on a board `w` pixels wide, with one gap too many.
    fn room(&self, w: i32) -> i32 {
        let edge = self.px(ink::FRAME) + self.px(ink::LIP);
        (w - 2 * edge - 2 * self.px(SIDE) + self.px(GAP)).max(1)
    }

    /// Gives the board another size. The notes stay where they are, at the top left, as long as
    /// they fit; those that don't glide to their new places.
    pub fn resize(&mut self, (w, h): (u32, u32), scale: f32) {
        let same_scale = scale == self.scale;
        if !same_scale {
            self.scale = scale;
            self.frame = Arc::new(Frame::new(scale));
            (self.stickier, self.crumpled) = pictures(scale);
            self.stickier_large = None;
            self.writings.clear();
            self.rescale_writers();
            self.forget_sheets();
        }
        let old = self.places;
        // When the last frame was drawn; before the first there is nothing to glide from.
        let shown = self.last_frame.filter(|_| same_scale);
        let before = shown.map(|now| (self.spread(now), now));
        let (w, h) = (w as i32, h as i32);
        let edge = self.px(ink::FRAME) + self.px(ink::LIP);
        let top = self.px(self.top);
        let ledge = h - self.px(ink::FRONT) - self.px(ink::LEDGE);
        let inner = top + self.px(ink::LIP);
        let wall = (
            edge,
            (inner + self.px(HEADER)).min(ledge),
            (w - edge).max(edge + 1),
            ledge.max(inner + 1),
        );
        let gap = self.px(GAP);
        let full = self.room(self.px(self.cut_for));
        let columns = (full / (self.px(MIN_CARD) + gap)).max(1);
        let room = self.room(w);
        let card = (full / columns - gap)
            .min(self.px(MAX_CARD))
            .min(room - gap)
            .max(self.px(60.0));
        if card != old.card {
            self.forget_sheets();
        }
        self.places = Places {
            w,
            h,
            top,
            header: (edge, inner, w - edge, wall.1),
            wall,
            card,
            margin: gap / 2,
            pitch: card + gap,
            left: wall.0 + self.px(SIDE) - gap / 2,
        };
        if same_scale && old.w > 0 {
            // Only the frame's right side and its bottom move along with the edges; the things
            // on the board are compared one by one anyway.
            if w != old.w {
                self.moved.push((w.min(old.w) - edge - 1, 0, w, h));
            }
            if h != old.h {
                let low = self.px(ink::FRONT) + self.px(ink::LEDGE) + 1;
                self.moved.push((0, h.min(old.h) - low, w, h));
            }
        } else {
            self.redraw_all();
        }
        self.arrange();
        self.scroll_to = self.scroll_to.min(self.max_scroll());
        self.scroll = self.scroll.min(self.max_scroll());
        if let Some((before, now)) = before {
            self.slide_from(&before, now);
        }
        if let Some(at) = self.pointer {
            self.hover = Some(self.spot(at));
        }
    }

    /// How high the board is, in pixels, when it is `width` pixels wide and all its notes fit:
    /// two rows at least.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    pub fn full_height(&self, width: i32) -> u32 {
        let p = &self.places;
        let order: Vec<usize> = (0..self.shelf.cards.len()).collect();
        let (_, high) = self.hang(&order, self.room(width), true);
        let around = p.top + self.px(ink::LIP) + self.px(HEADER);
        let below = self.px(LAST_ROW) + self.px(ink::LEDGE) + self.px(ink::FRONT);
        (around + high.max(2 * p.pitch) + below) as u32
    }

    /// Writes a file about the board in the background. It is written before the board is gone.
    pub fn keep(&self, path: PathBuf, bytes: Vec<u8>) {
        self.saver.write(path, bytes);
    }

    /// Draws everything again: the window lost its picture.
    pub fn redraw_all(&mut self) {
        self.drawn = [None, None];
        self.moved.clear();
    }

    /// The edge of the frame at a place on the board, to resize it by.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    pub fn edge(&self, (x, y): (f32, f32)) -> Option<crate::span::Edge> {
        let p = &self.places;
        let (side, front) = (self.px(ink::FRAME), self.px(ink::FRONT));
        crate::span::Edge::at((x as i32, y as i32), (p.w, p.h), side, front)
    }

    fn forget_sheets(&mut self) {
        self.ahead = None;
        for view in &mut self.views {
            view.sheet = None;
        }
    }

    /// Whether a note needs a character only the system's fonts have. They are slow to load,
    /// so that happens only then, and only once.
    pub fn wants_system_fonts(&self) -> bool {
        self.missing_glyphs && self.wide.is_none()
    }

    /// What another thread does with the system's fonts before the board gets them: it draws the
    /// first notes that need them. That takes 15 ms the first time, while the fonts that have
    /// their characters are looked up and read, and only 1 ms on the way to the screen.
    pub fn practice(&self) -> impl FnOnce(FontSystem) -> Artist + Send + 'static {
        let missing = (0..self.order.len()).filter(|&slot| {
            let sheet = &self.views[self.order[slot]].sheet;
            sheet.as_ref().is_some_and(|s| s.missing_glyphs)
        });
        let cards: Vec<(Card, Cut)> = missing
            .take(4)
            .map(|slot| (self.card(slot).clone(), self.cut(slot)))
            .collect();
        move |fonts| {
            let mut artist = Artist::new(fonts);
            for (card, cut) in &cards {
                artist.draw(card, 0, *cut);
            }
            artist
        }
    }

    pub fn set_fonts(&mut self, artist: Artist) {
        self.wide = Some(artist);
        if let Some(writer) = &mut self.writer {
            writer.stale = true;
        }
        self.writings.clear();
    }

    fn cut(&self, slot: usize) -> Cut {
        let (Rect { w, h, .. }, margin) = (self.hung[slot], self.places.margin);
        let around = self.places.pitch - self.places.card;
        Cut {
            scale: self.scale,
            margin,
            paper: (w - around, h - around),
            size: (w, h),
        }
    }

    /// Reads the notes again, keeping the drawings of those that didn't change.
    pub fn reload(&mut self, now: Instant) {
        let current = self.current_name();
        let mut shelf = if self.fallen_view {
            Shelf::fallen(&self.dir, SystemTime::now())
        } else {
            Shelf::load(&self.dir, &self.pins)
        };
        shelf.cards.retain(|c| !self.leaving.contains(&c.name));
        self.keep_written(&mut shelf);
        self.replace_shelf(shelf);
        self.read_fallen();
        self.find(now);
        self.scroll_by(0.0, true);
        self.current = current.and_then(|name| self.place_of(&name));
    }

    fn replace_shelf(&mut self, shelf: Shelf) {
        // It may be of a text that is no longer the note's.
        self.ahead = None;
        let old = std::mem::replace(&mut self.shelf, shelf);
        let mut known: HashMap<String, (Card, View)> = old
            .cards
            .into_iter()
            .zip(std::mem::take(&mut self.views))
            .map(|(card, view)| (card.name.clone(), (card, view)))
            .collect();
        self.views = self
            .shelf
            .cards
            .iter()
            .map(|card| match known.remove(&card.name) {
                Some((old, mut view)) => {
                    if old.doc != card.doc || old.pinned != card.pinned {
                        view.sheet = None;
                    }
                    view
                }
                None => View {
                    lit: true,
                    from: LIT,
                    ..View::default()
                },
            })
            .collect();
        self.order = (0..self.shelf.cards.len()).collect();
        // Until they are put in their places.
        self.hung = vec![Rect::default(); self.order.len()];
        self.hover = None;
    }

    /// Finds out which deleted notes there are, for the tray.
    fn read_fallen(&mut self) {
        self.fallen = trash::list(&self.dir);
        self.colors = self
            .fallen
            .iter()
            .take(MOST_CRUMPLED)
            .map(|note| {
                let text = shelf::read_note(&note.path).unwrap_or_default();
                let color = crate::format::parse(&text).color;
                color.unwrap_or(toolbar::DEFAULT_NOTE)
            })
            .collect();
    }

    /// Where every note is, from the top of the first row: its place, and where it is on the
    /// way there.
    fn spread(&self, now: Instant) -> Spread {
        let scroll = self.scroll.round() as i32;
        (0..self.order.len())
            .map(|slot| {
                let (x, y) = self.corner(slot);
                let place = (x, y + scroll);
                let (dx, dy) = self.views[self.order[slot]].on_the_way(now);
                let shown = (place.0 + dx, place.1 + dy);
                (self.card(slot).name.clone(), (place, shown))
            })
            .collect()
    }

    /// Has every note whose place changed move there from where it was `before`.
    fn slide_from(&mut self, before: &Spread, now: Instant) {
        if self.calm {
            return;
        }
        let after = self.spread(now);
        let held = self.held.as_ref().filter(|held| held.moves);
        for (card, view) in self.shelf.cards.iter().zip(&mut self.views) {
            if held.is_some_and(|held| held.name == card.name) {
                // It is wherever the hand is.
                view.slide = None;
                continue;
            }
            if let (Some((old, from)), Some((to, _))) =
                (before.get(&card.name), after.get(&card.name))
                && old != to
            {
                view.slide = Some((from.0 - to.0, from.1 - to.1, now));
            }
        }
    }

    /// Takes the note in `slot` off the board. It falls into the tray while its file is moved.
    fn take_down(&mut self, slot: usize, now: Instant) -> Option<Ask> {
        let slot = if self.fallen_view {
            slot
        } else {
            self.settled(slot, now)?
        };
        if self.fallen_view {
            return None;
        }
        let before = self.spread(now);
        let (x, y) = self.corner(slot);
        let i = self.order[slot];
        let card = self.shelf.cards.remove(i);
        let view = self.views.remove(i);
        let color = card.doc.color.unwrap_or(toolbar::DEFAULT_NOTE);
        let Rect { w, h, .. } = self.hung[slot];
        if !self.calm
            && let Some(sheet) = view.sheet
        {
            self.falling.push(Falling {
                pixels: sheet.pixels,
                size: sheet.cut.size,
                from: ((x + w / 2) as f32, (y + h / 2) as f32),
                color,
                turn: if slot.is_multiple_of(2) { 1.0 } else { -1.0 },
                at: now,
            });
        }
        self.colors.insert(0, color);
        self.offer = Some((title(&card.doc.text), now));
        self.message = None;
        self.leaving.insert(card.name.clone());
        self.arrange();
        self.scroll_by(0.0, true);
        self.slide_from(&before, now);
        self.hover = None;
        // The next note, or the one before; never one that the search didn't find.
        self.current = self
            .lit_from(slot as isize, 1)
            .or_else(|| self.lit_from(slot as isize - 1, -1));
        Some(Ask::Delete(card.name))
    }

    /// Says how deleting the note `name` went.
    pub fn fell(
        &mut self,
        name: &str,
        result: std::io::Result<Fallen>,
        now: Instant,
    ) -> Option<Ask> {
        self.leaving.remove(name);
        match result {
            Ok(note) => {
                // Unless the notes were read again since.
                if !self.fallen.contains(&note) {
                    self.fallen.insert(0, note.clone());
                }
                self.undo.push(note);
                if std::mem::take(&mut self.undo_waits) {
                    return self.undo();
                }
            }
            Err(err) => {
                eprintln!("could not delete {name}: {err}");
                self.undo_waits = false;
                self.offer = None;
                self.falling.clear();
                let before = self.spread(now);
                self.reload(now);
                self.slide_from(&before, now);
                self.say("Couldn't take it down", now);
            }
        }
        None
    }

    /// Sticks the note that was deleted last back up.
    fn undo(&mut self) -> Option<Ask> {
        if !self.leaving.is_empty() {
            self.undo_waits = true;
            return None;
        }
        Some(Ask::Restore(self.undo.last()?.path.clone()))
    }

    /// Says how putting the deleted note `from` back went.
    pub fn stuck_back(&mut self, from: &Path, result: std::io::Result<PathBuf>, now: Instant) {
        self.undo.retain(|note| note.path != from);
        self.offer = None;
        self.falling.clear();
        let before = self.spread(now);
        let path = match result {
            Ok(path) => path,
            Err(err) => {
                eprintln!("could not restore {}: {err}", from.display());
                self.reload(now);
                return self.say("Couldn't stick it back", now);
            }
        };
        self.reload(now);
        if self.fallen_view && self.shelf.cards.is_empty() {
            // That was the last one.
            self.show_fallen(false, now);
        }
        self.slide_from(&before, now);
        self.say("Stuck back up", now);
        if self.fallen_view {
            return;
        }
        // A search must not hide what was just stuck up.
        let Some(i) = self.shelf.cards.iter().position(|c| c.path == path) else {
            return;
        };
        if !self.views[i].lit {
            self.query.clear();
            self.find(now);
        }
        self.views[i].stuck = (!self.calm).then_some(now);
        self.current = self.order.iter().position(|&n| n == i);
        if let Some(slot) = self.current {
            self.show(slot);
        }
    }

    /// Shows the deleted notes, or the board again.
    fn show_fallen(&mut self, fallen: bool, now: Instant) {
        self.stop_writing(now);
        self.fallen_view = fallen;
        self.query.clear();
        self.message = None;
        self.offer = None;
        self.current = None;
        (self.scroll, self.scroll_to) = (0.0, 0.0);
        self.reload(now);
    }

    fn card(&self, slot: usize) -> &Card {
        &self.shelf.cards[self.order[slot]]
    }

    fn place_of(&self, name: &str) -> Option<usize> {
        self.order
            .iter()
            .position(|&i| self.shelf.cards[i].name == name)
    }

    fn current_name(&self) -> Option<String> {
        self.current.map(|slot| self.card(slot).name.clone())
    }

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    fn found(&self) -> usize {
        self.views.iter().filter(|v| v.lit).count()
    }

    /// Looks for the search again after it or the notes changed.
    fn find(&mut self, now: Instant) {
        let lit = self.shelf.search(&self.query);
        if self.views.iter().zip(&lit).any(|(v, lit)| v.lit != *lit) {
            for (i, lit) in lit.iter().enumerate() {
                self.views[i].from = self.level(i, now);
                self.views[i].lit = *lit;
            }
            self.fade = (!self.calm).then_some(now);
        }
        self.arrange();
    }

    /// Puts every note in its place. Notes stay where they are while searching, unless the
    /// board is too full to show them all: then those found come first.
    fn arrange(&mut self) {
        let count = self.shelf.cards.len();
        // The current note stays the same one, if these are still the same notes.
        let current = self.current.filter(|_| self.order.len() == count);
        let current = current.and_then(|slot| self.order.get(slot).copied());
        let mut order: Vec<usize> = (0..count).collect();
        let room = self.room(self.places.w);
        let (mut hung, mut high) = self.hang(&order, room, !self.fallen_view);
        let seen = self.places.wall.3 - self.places.wall.1;
        self.mixed = self.searching() && high + self.px(LAST_ROW) > seen;
        if self.mixed {
            order.sort_by_key(|&i| !self.views[i].lit);
            (hung, high) = self.hang(&order, room, false);
        }
        // From here on in the order they are seen, row by row.
        let mut places: Vec<(usize, Rect)> = order.into_iter().zip(hung).collect();
        let row = (self.places.pitch / 2).max(1);
        places.sort_by_key(|&(_, r)| ((r.y + row / 2) / row, r.x));
        (self.order, self.hung) = places.into_iter().unzip();
        self.high = high;
        if let Some(i) = current {
            self.current = self.order.iter().position(|&n| n == i);
        }
    }

    /// The places for the notes in this `order` on a wall `room` pixels wide, and how high they
    /// are together. Those that were moved or resized are where they were put, if `put`.
    fn hang(&self, order: &[usize], room: i32, put: bool) -> (Vec<Rect>, i32) {
        let p = &self.places;
        let held = self.held.as_ref().filter(|held| held.moves);
        let notes: Vec<Option<Rect>> = order
            .iter()
            .map(|&i| {
                let name = &self.shelf.cards[i].name;
                match held {
                    Some(held) if held.name == *name => Some(held.place),
                    _ if put => self.puts.get(name).map(|put| self.rect_of(put)),
                    _ => None,
                }
            })
            .collect();
        let held = held.and_then(|held| {
            let mut names = order.iter().map(|&i| &self.shelf.cards[i].name);
            names.position(|name| *name == held.name)
        });
        let wall = Wall {
            width: room,
            columns: (room / p.pitch.max(1)).max(1) as usize,
            pitch: p.pitch.max(1),
            slack: (p.pitch - p.card) / 3,
        };
        wall::hang(wall, &notes, held)
    }

    /// A kept place in pixels, with the space around the note.
    fn rect_of(&self, put: &Put) -> Rect {
        let around = self.places.pitch - self.places.card;
        Rect {
            x: self.px(put.x),
            y: self.px(put.y),
            w: self.px(put.w) + around,
            h: self.px(put.h) + around,
        }
    }

    fn put_of(&self, place: Rect) -> Put {
        let around = self.places.pitch - self.places.card;
        Put {
            x: place.x as f32 / self.scale,
            y: place.y as f32 / self.scale,
            w: (place.w - around) as f32 / self.scale,
            h: (place.h - around) as f32 / self.scale,
        }
    }

    /// Takes hold of what is at `at`: an edge of a note to resize it, or a note to move it.
    /// Whether that is a note at all.
    pub fn hold(&mut self, at: (f32, f32), now: Instant) -> bool {
        self.let_go(now);
        if self.press_written(at, now) {
            self.taken = true;
            return true;
        }
        let Some((slot, grip)) = self.grip(at) else {
            return false;
        };
        let name = self.card(slot).name.clone();
        if grip != Grip::WHOLE {
            let last = self.last_grip.replace((name.clone(), at, now));
            let twice = last.is_some_and(|(n, p, then)| {
                let far = (p.0 - at.0).abs().max((p.1 - at.1).abs());
                n == name && now - then < DOUBLE.0 && far < DOUBLE.1 * self.scale
            });
            if twice {
                // Twice on an edge: back in line with the others.
                self.last_grip = None;
                let before = self.spread(now);
                if self.puts.remove(&name).is_some() {
                    self.arrange();
                    self.scroll_by(0.0, true);
                    self.slide_from(&before, now);
                    self.keep_puts();
                }
            }
        }
        let slot = self.place_of(&name).unwrap_or(slot);
        let start = self.hung[slot];
        let around = self.places.pitch - self.places.card;
        let px = |v: f32| self.px(v) + around;
        let room = self.room(self.places.w);
        let mut limits = Limits {
            width: room,
            least: (px(wall::LEAST.0), px(wall::LEAST.1)),
            most: (px(wall::MOST.0), px(wall::MOST.1)),
            near: self.px(MAGNET),
            across: (0..=room / self.places.pitch)
                .map(|column| column * self.places.pitch)
                .collect(),
            down: vec![0],
        };
        for (_, other) in self.hung.iter().enumerate().filter(|(i, _)| *i != slot) {
            limits.across.extend([other.x, other.x + other.w]);
            limits.down.extend([other.y, other.y + other.h]);
        }
        self.held = Some(Held {
            before: self.puts.get(&name).copied(),
            name,
            grip,
            from: at,
            at,
            scroll: self.scroll,
            start,
            place: start,
            limits,
            moves: false,
        });
        true
    }

    /// How many notes are shown.
    pub fn count(&self) -> usize {
        self.shelf.cards.len()
    }

    /// Whether a note is in someone's hand.
    pub fn holds(&self) -> bool {
        self.held.is_some() || self.taken
    }

    /// The hand moved to `at`.
    fn drag(&mut self, at: (f32, f32)) {
        let Some(held) = &mut self.held else { return };
        held.at = at;
        let far = (at.0 - held.from.0).abs().max((at.1 - held.from.1).abs());
        // A hand is never quite still while it clicks.
        let still = if held.grip == Grip::WHOLE { 6.0 } else { 2.0 };
        if !held.moves && far > still * self.scale {
            held.moves = true;
            self.hover = None;
            self.settle_puts();
        }
    }

    /// Has the note in someone's hand follow it, and the others make room.
    fn follow(&mut self, passed: Duration, now: Instant) {
        let Some(held) = self.held.as_ref().filter(|held| held.moves) else {
            return;
        };
        // Near the upper and lower end, the board moves on.
        let push = self.push();
        if push != 0.0 {
            let most = self.held_scroll(held).max(self.scroll);
            let by = push * passed.min(Duration::from_millis(50)).as_secs_f32();
            self.scroll = (self.scroll + by).clamp(0.0, most);
            self.scroll_to = self.scroll;
        }
        // It stays in sight, however far off the board the hand is.
        let wall = self.places.wall;
        let at = (
            held.at.0.clamp(wall.0 as f32, wall.2 as f32),
            held.at.1.clamp(wall.1 as f32, wall.3 as f32),
        );
        let by = (
            (at.0 - held.from.0).round() as i32,
            (at.1 - held.from.1 + self.scroll - held.scroll).round() as i32,
        );
        let place = held.start.pulled(held.grip, by, &held.limits);
        if place == held.place && self.puts.contains_key(&held.name) {
            return;
        }
        let before = self.spread(now);
        let (name, put) = (held.name.clone(), self.put_of(place));
        self.puts.insert(name, put);
        if let Some(held) = &mut self.held {
            held.place = place;
        }
        self.arrange();
        self.slide_from(&before, now);
    }

    /// How fast the board scrolls because a held note is near its upper or lower end, in pixels
    /// a second.
    fn push(&self) -> f32 {
        let Some(held) = self.held.as_ref().filter(|held| held.moves) else {
            return 0.0;
        };
        let wall = self.places.wall;
        let zone = 36.0 * self.scale;
        let above = (wall.1 as f32 + zone - held.at.1).clamp(0.0, zone) / zone;
        let below = (held.at.1 - (wall.3 as f32 - zone)).clamp(0.0, zone) / zone;
        // Slower while the note itself grows with it, so it can be stopped where it should end.
        let speed = if held.grip == Grip::WHOLE {
            1400.0
        } else {
            400.0
        };
        let push = (below - above) * speed * self.scale;
        let ends =
            push < 0.0 && self.scroll <= 0.0 || push > 0.0 && self.scroll >= self.held_scroll(held);
        if ends { 0.0 } else { push }
    }

    /// How far the board scrolls while a note is held: until there is room below all the others
    /// for a note that is moved, and as far as one that is made longer can go.
    fn held_scroll(&self, held: &Held) -> f32 {
        let slot = self.place_of(&held.name);
        let others = (0..self.hung.len()).filter(|&other| Some(other) != slot);
        let end = others.map(|other| self.hung[other].y + self.hung[other].h);
        let end = end.max().unwrap_or(0);
        let end = match held.grip {
            Grip::WHOLE => (end + held.place.h).max(held.start.y + held.start.h),
            grip if grip.bottom => end.max(held.start.y + held.limits.most.1),
            _ => end.max(held.place.y + held.place.h),
        };
        let wall = self.places.wall;
        (end + self.px(LAST_ROW) - (wall.3 - wall.1)).max(0) as f32
    }

    /// Lets go of the note. Whether it was moved or resized, or taken by an edge: that is no
    /// click.
    pub fn let_go(&mut self, now: Instant) -> bool {
        if std::mem::take(&mut self.taken) {
            if let Some(writer) = &mut self.writer {
                writer.selecting = false;
            }
            return true;
        }
        self.follow(Duration::ZERO, now);
        let Some(held) = self.held.take() else {
            return false;
        };
        if held.moves {
            // What it left empty closes up.
            let before = self.spread(now);
            self.arrange();
            self.scroll_by(0.0, true);
            self.slide_from(&before, now);
            self.settle_puts();
            self.keep_puts();
        }
        held.moves || held.grip != Grip::WHOLE
    }

    /// Puts the note in someone's hand back where it was. Whether there was one.
    fn put_back(&mut self, now: Instant) -> bool {
        let Some(held) = self.held.take_if(|held| held.moves) else {
            return false;
        };
        let before = self.spread(now);
        match held.before {
            Some(put) => self.puts.insert(held.name, put),
            None => self.puts.remove(&held.name),
        };
        self.arrange();
        self.scroll_by(0.0, true);
        self.slide_from(&before, now);
        true
    }

    /// Remembers how far down the moved notes are now that empty space was closed.
    fn settle_puts(&mut self) {
        if self.mixed || self.fallen_view {
            return;
        }
        for (slot, place) in self.hung.iter().enumerate() {
            if let Some(put) = self.puts.get_mut(&self.shelf.cards[self.order[slot]].name) {
                put.y = place.y as f32 / self.scale;
            }
        }
    }

    fn keep_puts(&mut self) {
        // Of notes that are gone only so many, in case they are stuck back.
        if self.puts.len() > 2 * self.shelf.cards.len() + 200 {
            let there: BTreeSet<&String> = self.shelf.cards.iter().map(|c| &c.name).collect();
            self.puts.retain(|name, _| there.contains(name));
        }
        let text = wall::text(&self.puts);
        self.saver
            .write(self.kept.places.clone(), text.into_bytes());
    }

    /// What can be taken hold of at `at`: the note, and its edges or the whole of it.
    fn grip(&self, at: (f32, f32)) -> Option<(usize, Grip)> {
        if self.mixed || self.fallen_view {
            return None;
        }
        let (x, y) = (at.0 as i32, at.1 as i32);
        let spot = self.spot(at);
        if !matches!(spot, Spot::Note(_) | Spot::Wall) {
            return None;
        }
        let near = self.px(NEAR);
        for slot in 0..self.order.len() {
            let (left, top) = self.corner(slot);
            let Cut { margin, paper, .. } = self.cut(slot);
            let from = (x - left - margin, y - top - margin);
            if let Some(grip) = Grip::at(from, paper, near, self.px(CURL)) {
                return Some((slot, grip));
            }
        }
        match spot {
            Spot::Note(slot) => Some((slot, Grip::WHOLE)),
            _ => None,
        }
    }

    /// What the pointer looks like at `at`.
    pub fn cursor(&self, at: (f32, f32)) -> Cursor {
        if let Some(held) = self.held.as_ref().filter(|held| held.moves) {
            return Cursor::of(held.grip);
        }
        if let Some(cursor) = self.text_cursor(at) {
            return cursor;
        }
        match self.grip(at) {
            Some((_, grip)) if grip != Grip::WHOLE => Cursor::of(grip),
            _ => match self.spot(at) {
                Spot::Frame | Spot::Wall => Cursor::Arrow,
                _ => Cursor::Hand,
            },
        }
    }

    /// How lit card `i` is right now.
    fn level(&self, i: usize, now: Instant) -> f32 {
        let view = &self.views[i];
        let to = if view.lit { LIT } else { FADED };
        match self.fade {
            Some(at) => {
                let t = now.saturating_duration_since(at).as_secs_f32() / FADE.as_secs_f32();
                view.from + (to - view.from) * t.min(1.0)
            }
            None => to,
        }
    }

    fn max_scroll(&self) -> f32 {
        let wall = self.places.wall;
        let content = self.high + self.px(LAST_ROW);
        (content - (wall.3 - wall.1)).max(0) as f32
    }

    /// The top left corner of the picture, space around it included, of the note in `slot`.
    fn corner(&self, slot: usize) -> (i32, i32) {
        let (p, place) = (&self.places, self.hung[slot]);
        (
            p.left + place.x,
            p.wall.1 + place.y - self.scroll.round() as i32,
        )
    }

    fn say(&mut self, text: &str, now: Instant) {
        self.message = Some((text.to_string(), now));
    }

    /// Does what `key` does by itself.
    #[cfg(test)]
    pub fn press(&mut self, key: Press, now: Instant) -> Option<Ask> {
        self.stroke(key, Mods::default(), now)
    }

    /// Does what `key` does, with `mods` held down.
    pub fn stroke(&mut self, key: Press, mods: Mods, now: Instant) -> Option<Ask> {
        if self.held.as_ref().is_some_and(|held| held.moves) {
            // One thing at a time; Escape undoes this one.
            if key == Press::Escape {
                self.put_back(now);
            }
            return None;
        }
        if let Some(answer) = self.write_key(&key, mods, now) {
            return answer;
        }
        match key {
            Press::Text(text) => {
                let text: String = text.chars().filter(|c| !c.is_control()).collect();
                if text.is_empty() || (self.query.is_empty() && text.trim().is_empty()) {
                    return None;
                }
                if self.shelf.cards.is_empty() && !self.fallen_view {
                    // Nothing to search in: it is the first note.
                    self.new_note(&text, None, now);
                    return None;
                }
                // Nobody searches for more than this; a stuck key can't grow it forever.
                if self.query.len() + text.len() <= 200 {
                    self.query += &text;
                    self.query_changed(now);
                }
            }
            Press::Backspace => {
                if self.query.pop().is_some() {
                    self.query_changed(now);
                }
            }
            Press::BackWord => {
                let kept = self.query.trim_end();
                let cut = kept
                    .char_indices()
                    .rev()
                    .find(|(_, c)| c.is_whitespace())
                    .map_or(0, |(i, c)| i + c.len_utf8());
                self.query.truncate(cut);
                self.query_changed(now);
            }
            Press::Escape => {
                if self.query.is_empty() && self.fallen_view {
                    self.show_fallen(false, now);
                    return None;
                }
                if self.query.is_empty() {
                    return Some(Ask::Close);
                }
                self.query.clear();
                self.query_changed(now);
            }
            Press::Enter => match self.current {
                Some(slot) if mods.command => return self.pop_out(slot, now),
                Some(slot) => return self.open(slot, None, now),
                // What wasn't found is written down.
                None if self.searching() && self.found() == 0 && !self.fallen_view => {
                    let text = self.query.trim().to_string();
                    self.new_note(&text, None, now);
                }
                None => {}
            },
            Press::Tab => self.step(if mods.shift { -1 } else { 1 }),
            Press::Left => self.step(-1),
            Press::Right => self.step(1),
            Press::Up => self.climb(-1, 0),
            Press::Down => self.climb(1, 0),
            Press::PageUp | Press::PageDown => {
                let wall = self.places.wall;
                let page = (wall.3 - wall.1 - self.places.pitch).max(0);
                self.climb(if key == Press::PageUp { -1 } else { 1 }, page);
            }
            Press::Home => self.go(self.lit_from(0, 1)),
            Press::End => {
                let last = self.order.len() as isize - 1;
                self.go(self.lit_from(last, -1));
            }
            Press::Copy => {
                let slot = self.current?;
                return Some(self.copy(slot, now));
            }
            Press::Paste => return Some(Ask::Paste),
            Press::Pin => {
                let slot = self.current?;
                self.toggle_pin(slot, now);
            }
            Press::Delete => {
                let slot = self.current?;
                return self.take_down(slot, now);
            }
            Press::Undo => return self.undo(),
            Press::New => self.new_note("", None, now),
            Press::Close => return Some(Ask::Close),
            Press::Cut
            | Press::Redo
            | Press::SelectAll
            | Press::Bold
            | Press::Italic
            | Press::Underline
            | Press::Strike => {}
        }
        None
    }

    fn query_changed(&mut self, now: Instant) {
        self.message = None;
        self.find(now);
        self.scroll_to = 0.0;
        self.current = if self.searching() {
            self.lit_from(0, 1)
        } else {
            None
        };
        self.hover = None;
        if let Some(slot) = self.current {
            self.show(slot);
        }
    }

    /// Begins to write on the note in `slot`, where it was clicked, or sticks a deleted one back.
    fn open(&mut self, slot: usize, at: Option<(f32, f32)>, now: Instant) -> Option<Ask> {
        let path = self.card(slot).path.clone();
        if path.is_file() || !self.fallen_view && self.is_written(&self.card(slot).name) {
            if self.fallen_view {
                return Some(Ask::Restore(path));
            }
            self.write_on(slot, at, now);
            return None;
        }
        // Deleted or renamed since the board was opened.
        self.reload(now);
        self.say("That note is gone", now);
        None
    }

    /// Asks for the text of the note in `slot` to be copied. `copied` then says on that note how
    /// it went.
    fn copy(&mut self, slot: usize, now: Instant) -> Ask {
        let card = self.card(slot);
        let (name, text) = (card.name.clone(), self.text_of(card));
        self.copied = Some((name, false, now));
        Ask::Copy(text)
    }

    /// Says how a copy went, on the note that was copied.
    pub fn copied(&mut self, worked: bool, now: Instant) {
        if let Some(writer) = &mut self.writer {
            writer.copied(worked, now);
        }
        let Some((name, went, at)) = &mut self.copied else {
            return;
        };
        (*went, *at) = (worked, now);
        // It hops, like a note that was just stuck up.
        let i = self.shelf.cards.iter().position(|c| c.name == *name);
        if let Some(i) = i.filter(|_| worked && !self.calm) {
            self.views[i].stuck = Some(now);
        }
    }

    /// How copying the note in `slot` went, if that was just now.
    fn copied_here(&self, slot: usize) -> Option<bool> {
        let (name, worked, _) = self.copied.as_ref()?;
        (*name == self.card(slot).name).then_some(*worked)
    }

    fn toggle_pin(&mut self, slot: usize, now: Instant) {
        if self.fallen_view {
            return;
        }
        let before = self.spread(now);
        let name = self.card(slot).name.clone();
        let pinned = !self.pins.remove(&name);
        if pinned {
            self.pins.insert(name.clone());
        }
        self.saver.write(
            self.kept.pins.clone(),
            shelf::pins_text(&self.pins).into_bytes(),
        );
        let i = self.order[slot];
        self.shelf.cards[i].pinned = pinned;
        self.views[i].sheet = None;
        self.views[i].stuck = (!self.calm).then_some(now);
        // The cards and what is kept about them move together.
        let mut pairs: Vec<(Card, View)> = std::mem::take(&mut self.shelf.cards)
            .into_iter()
            .zip(std::mem::take(&mut self.views))
            .collect();
        pairs.sort_by(|a, b| shelf::by_place(&a.0, &b.0));
        (self.shelf.cards, self.views) = pairs.into_iter().unzip();
        self.arrange();
        self.slide_from(&before, now);
        self.hover = None;
        self.current = self.place_of(&name);
        if let Some(slot) = self.current {
            self.show(slot);
        }
        self.say(if pinned { "Pinned" } else { "Unpinned" }, now);
    }

    /// Makes a note of `text` (what was copied) and sticks it on the board.
    pub fn stick(&mut self, text: Option<String>, now: Instant) {
        if let Some(writer) = &mut self.writer {
            if let Some(text) = text {
                writer.change(now, |note| note.paste(&text));
                self.to_caret = true;
            }
            return;
        }
        let text = match text {
            Some(text) if !text.trim().is_empty() => text,
            _ => return self.say("Nothing to stick up", now),
        };
        if text.len() > LONGEST_PASTE {
            return self.say("That's too long for a note", now);
        }
        let mut doc = Doc::default();
        doc.push(&text, crate::format::Style::PLAIN);
        let path = storage::unused_note_path(&self.dir, |_| false);
        let markdown = crate::format::to_markdown(&doc);
        match storage::write_checked(&path, markdown.as_bytes(), Expect::Missing) {
            Ok(Written::Saved(_) | Written::ConflictCopy(..)) => {}
            Err(err) => {
                eprintln!("could not write {}: {err}", path.display());
                return self.say("Couldn't save the note", now);
            }
        }
        let before = self.spread(now);
        // A search would hide what was just stuck up.
        self.query.clear();
        self.fallen_view = false;
        self.reload(now);
        self.slide_from(&before, now);
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        self.current = self.place_of(&name);
        if let Some(slot) = self.current {
            let i = self.order[slot];
            self.views[i].stuck = (!self.calm).then_some(now);
            self.show(slot);
        }
        self.say("Stuck!", now);
    }

    /// The first lit place from `slot` on, going up or down.
    fn lit_from(&self, slot: isize, by: isize) -> Option<usize> {
        let mut slot = slot;
        while slot >= 0 && (slot as usize) < self.order.len() {
            if self.views[self.order[slot as usize]].lit {
                return Some(slot as usize);
            }
            slot += by;
        }
        None
    }

    /// The next note, or the one before.
    fn step(&mut self, by: isize) {
        let to = match self.current {
            None => self.lit_from(0, 1),
            Some(at) => self.lit_from(at as isize + by, by),
        };
        self.go(to);
    }

    /// The note below, or above for a `way` of -1, that is at least `far` pixels away, or the
    /// last one that way.
    fn climb(&mut self, way: i32, far: i32) {
        let Some(at) = self.current else {
            return self.go(self.lit_from(0, 1));
        };
        let here = self.hung[at];
        let middle = |r: Rect| (2 * r.x + r.w, 2 * r.y + r.h);
        let away = |r: Rect| way * (middle(r).1 - middle(here).1) / 2;
        let lit = |slot: &usize| self.views[self.order[*slot]].lit;
        let others = (0..self.order.len()).filter(lit).filter(|&slot| {
            // Clearly in another row.
            let r = self.hung[slot];
            away(r) > (here.h.min(r.h) / 2).max(1)
        });
        let to = others.min_by_key(|&slot| {
            let r = self.hung[slot];
            let aside = (middle(r).0 - middle(here).0).abs() / 2;
            // A note right below comes before one that is nearer but off to the side.
            let short = (far - away(r)).max(0);
            (short, (away(r) - far).max(0) + 2 * aside, slot)
        });
        if to.is_some() {
            self.go(to);
        }
    }

    fn go(&mut self, slot: Option<usize>) {
        if let Some(slot) = slot {
            self.current = Some(slot);
            self.hover = None;
            self.show(slot);
        }
    }

    /// Scrolls just far enough to show the note in `slot` whole.
    fn show(&mut self, slot: usize) {
        let p = &self.places;
        let place = self.hung[slot];
        let top = place.y as f32;
        let bottom = top + (place.h + self.px(14.0)) as f32;
        let seen = (p.wall.3 - p.wall.1) as f32;
        let mut to = self.scroll_to;
        if bottom > to + seen {
            to = bottom - seen;
        }
        to = to.min(top);
        self.scroll_by(to - self.scroll_to, true);
    }

    /// Scrolls by `pixels`; `glide` smooths the steps of a mouse wheel.
    pub fn scroll_by(&mut self, pixels: f32, glide: bool) {
        self.scroll_to = (self.scroll_to + pixels).clamp(0.0, self.max_scroll());
        if !glide || self.calm {
            self.scroll = self.scroll_to;
        }
        if let Some(at) = self.pointer {
            self.hover = Some(self.spot(at));
        }
    }

    /// One step of a mouse wheel, in pixels.
    pub fn wheel_step(&self) -> f32 {
        self.places.pitch as f32 / 2.0
    }

    /// Where a button of the note in `slot` is, counted from the right.
    fn button_of(&self, slot: usize, number: i32) -> Clip4 {
        self.button_place(self.corner(slot), slot, number)
    }

    /// The same if the note's corner were at `(x, y)`.
    fn button_place(&self, (x, y): (i32, i32), slot: usize, number: i32) -> Clip4 {
        let p = &self.places;
        let side = self.px(BUTTON);
        let right = x + p.margin + self.cut(slot).paper.0 - self.px(5.0) - number * side;
        let top = y + p.margin + self.px(1.0);
        (right - side, top, right, top + self.px(ink::STRIP))
    }

    fn close_place(&self) -> Clip4 {
        let h = self.places.header;
        let side = self.px(34.0);
        let right = h.2 - self.px(12.0);
        let top = h.1 + self.px(12.0);
        (right - side, top, right, top + side)
    }

    /// The plus left of the close cross.
    fn plus_place(&self) -> Clip4 {
        let c = self.close_place();
        let by = c.2 - c.0 + self.px(4.0);
        (c.0 - by, c.1, c.2 - by, c.3)
    }

    pub fn spot(&self, (x, y): (f32, f32)) -> Spot {
        let (x, y) = (x as i32, y as i32);
        let within = |c: Clip4| x >= c.0 && x < c.2 && y >= c.1 && y < c.3;
        if within(self.close_place()) {
            return Spot::Close;
        }
        if within(self.plus_place()) {
            return Spot::New;
        }
        if self.tray.offer.is_some_and(|(_, button)| within(button)) {
            return Spot::StickBack;
        }
        if self.tray.fallen.is_some_and(within) {
            return Spot::Fallen;
        }
        let p = &self.places;
        if !within(p.wall) {
            return Spot::Frame;
        }
        let on = |slot: &usize| {
            let (left, top) = self.corner(*slot);
            let Cut { margin, paper, .. } = self.cut(*slot);
            let (dx, dy) = (x - left - margin, y - top - margin);
            dx >= 0 && dx < paper.0 && dy >= 0 && dy < paper.1
        };
        let Some(slot) = (0..self.order.len()).find(on) else {
            return Spot::Wall;
        };
        let buttons = self.buttons(slot);
        let button = buttons
            .into_iter()
            .zip(0..)
            .find(|&(_, n)| within(self.button_of(slot, n)));
        button.map_or(Spot::Note(slot), |(spot, _)| spot)
    }

    /// The buttons of the note in `slot`, from the right: those there is room for.
    fn buttons(&self, slot: usize) -> Vec<Spot> {
        if self.fallen_view {
            return vec![Spot::CopyButton(slot)];
        }
        let left = self.tools_end(slot);
        let room = self.cut(slot).paper.0 - self.px(5.0) - left;
        let mut buttons = vec![
            Spot::DeleteButton(slot),
            Spot::CopyButton(slot),
            Spot::PinButton(slot),
            Spot::OpenButton(slot),
        ];
        buttons.truncate((room / self.px(BUTTON).max(1)).max(0) as usize);
        buttons
    }

    /// The pointer moved to `at`, or left.
    pub fn point(&mut self, at: Option<(f32, f32)>) {
        if let (Some(_), Some(at)) = (&self.held, at) {
            self.pointer = Some(at);
            self.drag(at);
            return;
        }
        self.pointer = at;
        if self.point_written(at, Instant::now()) {
            return;
        }
        self.hover = at.map(|at| self.spot(at));
        if self.writer.is_some() {
            return;
        }
        match self.hover.and_then(on_note) {
            Some(slot) => self.current = Some(slot),
            _ if !self.searching() => self.current = None,
            _ => {}
        }
    }

    pub fn click(&mut self, at: (f32, f32), now: Instant) -> Option<Ask> {
        match self.spot(at) {
            Spot::Close => Some(Ask::Close),
            Spot::New => {
                self.new_note("", None, now);
                None
            }
            Spot::Note(slot) => self.open(slot, Some(at), now),
            Spot::OpenButton(slot) => self.pop_out(slot, now),
            Spot::CopyButton(slot) => Some(self.copy(slot, now)),
            Spot::PinButton(slot) => {
                self.toggle_pin(slot, now);
                None
            }
            Spot::DeleteButton(slot) => {
                // The next note has just moved under the pointer: a double click takes down
                // one note, not two.
                let falls = |at: Instant| now.saturating_duration_since(at) < FALL;
                if self.offer.as_ref().is_some_and(|(_, at)| falls(*at)) {
                    return None;
                }
                let ask = self.take_down(slot, now);
                if self.writer.is_none() {
                    self.current = None;
                }
                ask
            }
            Spot::StickBack => self.undo(),
            Spot::Fallen => {
                self.show_fallen(!self.fallen_view, now);
                None
            }
            Spot::Wall => {
                self.click_wall(at, now);
                None
            }
            Spot::Frame => {
                self.stop_writing(now);
                None
            }
        }
    }

    pub fn next(&self) -> Next {
        let moving = |v: &View| v.stuck.is_some() || v.slide.is_some();
        if self.fade.is_some()
            || !self.falling.is_empty()
            || self.unfinished
            || self.scroll != self.scroll_to
            || self.push() != 0.0
            || self.views.iter().any(moving)
        {
            return Next::Frame;
        }
        let message = self.message.as_ref().map(|(_, at)| *at + MESSAGE);
        let copied = self.copied.as_ref().map(|(_, _, at)| *at + COPIED);
        let offer = self.offer.as_ref().map(|(_, at)| *at + OFFER);
        let saves = self.next_save();
        match message
            .into_iter()
            .chain(copied)
            .chain(offer)
            .chain(saves)
            .min()
        {
            Some(at) => Next::At(at),
            None => Next::Idle,
        }
    }

    /// Moves everything that moves to where it is at `now`.
    fn advance(&mut self, now: Instant) {
        let passed = self
            .last_frame
            .map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
        self.last_frame = Some(now);
        if self
            .fade
            .is_some_and(|at| now.saturating_duration_since(at) >= FADE)
        {
            self.fade = None;
        }
        let over = |at: Instant, time: Duration| now.saturating_duration_since(at) >= time;
        for view in &mut self.views {
            view.stuck.take_if(|at| over(*at, STICK));
            view.slide.take_if(|(_, _, at)| over(*at, SLIDE));
        }
        self.follow(passed.max(Duration::from_millis(4)), now);
        self.tend(now);
        self.falling.retain(|f| !over(f.at, FALL));
        self.offer.take_if(|(_, at)| over(*at, OFFER));
        self.copied.take_if(|(_, _, at)| over(*at, COPIED));
        if self
            .message
            .as_ref()
            .is_some_and(|(_, at)| now.saturating_duration_since(*at) >= MESSAGE)
        {
            self.message = None;
        }
        if self.scroll != self.scroll_to {
            // At least one 240 Hz frame, so the first one after a rest already moves.
            let passed = passed.clamp(Duration::from_millis(4), Duration::from_millis(50));
            let left = (self.scroll_to - self.scroll) * (-passed.as_secs_f32() / 0.035).exp();
            self.scroll = self.scroll_to - if left.abs() < 0.6 { 0.0 } else { left };
        }
    }

    /// Draws the board into `canvas`, whose picture is `age` frames old (0: not ours), and
    /// returns the places that were drawn again.
    pub fn draw(&mut self, canvas: &mut Canvas, age: u8, now: Instant) -> Vec<Clip4> {
        if (canvas.width as i32, canvas.height as i32) != (self.places.w, self.places.h) {
            self.resize((canvas.width, canvas.height), self.scale);
        }
        self.advance(now);
        let first = self.drawn == [None, None];
        let all = first || age == 0 || age > 2 || (age == 2 && self.drawn[0].is_none());
        if all {
            // The empty board gets drawn while the notes are.
            let (frame, top) = (self.frame.clone(), self.places.top);
            thread::scope(|scope| {
                frame.draw_beside(scope, canvas, top);
                self.prepare();
            });
        } else {
            self.prepare();
        }
        self.lay_tray();
        let items = self.list(now);
        // What looks different from the last frame, where it was and where it is.
        let mut changed: Vec<Clip4> = Vec::new();
        for (these, others) in [(&items, &self.items), (&self.items, &items)] {
            for item in these {
                let same = |o: &Item| o.look == item.look && o.place == item.place;
                if !others.iter().any(same) && !changed.contains(&item.place) {
                    changed.push(item.place);
                }
            }
        }
        self.items = items;
        changed.append(&mut self.moved);
        let whole = (0, 0, self.places.w, self.places.h);
        // The board may have been larger before.
        let on_board = |places: Vec<Clip4>| places.into_iter().filter_map(|p| both(p, whole));
        let changed = if first {
            vec![whole]
        } else {
            join(on_board(changed).collect())
        };
        let mut again = changed.clone();
        if all {
            again = vec![whole];
        } else if age == 2 {
            again.extend(on_board(self.drawn[0].clone().unwrap_or_default()));
            again = join(again);
        }
        // Nothing to draw means nothing to show: the picture on screen stays the last one.
        if !again.is_empty() {
            self.drawn = [Some(changed), self.drawn[0].take()];
        }
        self.paint(canvas, &apart(&again), !all);
        again
    }

    /// Has more text ready for the note that is being made larger than it needs now.
    fn lay_ahead(&mut self) {
        if let Some(Ahead {
            name,
            excerpt,
            work,
        }) = self.ahead.take_if(|ahead| ahead.work.is_finished())
            && let Ok((artist, note)) = work.join()
        {
            self.artists.push(artist);
            let slot = self.place_of(&name);
            let sheet = slot.and_then(|slot| self.views[self.order[slot]].sheet.as_mut());
            if let Some(sheet) = sheet
                && sheet.from == 0
                && !sheet.wide
                && sheet.excerpt < excerpt
            {
                (sheet.note, sheet.excerpt) = (Some(note), excerpt);
            }
        }
        let held = self.held.as_ref();
        let held = held.filter(|held| held.moves && held.grip != Grip::WHOLE);
        let Some(slot) = held.and_then(|held| self.place_of(&held.name)) else {
            return;
        };
        let (card, cut) = (self.card(slot), self.cut(slot));
        let sheet = self.views[self.order[slot]].sheet.as_ref();
        let runs_out = |s: &Sheet| {
            s.from == 0
                && !s.wide
                && s.excerpt < card.doc.text.len()
                && s.excerpt < cut.excerpt() * 5 / 4
        };
        if self.ahead.is_some() || !sheet.is_some_and(runs_out) {
            return;
        }
        let excerpt = cut.excerpt() * 2;
        let (name, doc) = (card.name.clone(), card.doc.part(0, excerpt));
        let fonts = &self.artists[0].fonts;
        let (locale, db) = (fonts.locale().to_string(), fonts.db().clone());
        let artist = (self.artists.len() > 1).then(|| self.artists.pop());
        let work = thread::spawn(move || {
            let fresh = || Artist::new(FontSystem::new_with_locale_and_db(locale, db));
            let mut artist = artist.flatten().unwrap_or_else(fresh);
            let note = artist.lay_out(&doc, cut);
            (artist, note)
        });
        self.ahead = Some(Ahead {
            name,
            excerpt,
            work,
        });
    }

    /// Makes the drawings this frame needs that don't exist yet, and lets go of those far away.
    fn prepare(&mut self) {
        self.lay_ahead();
        struct Job<'a> {
            i: usize,
            card: &'a Card,
            query: &'a str,
            cut: Cut,
            sheet: Option<Sheet>,
        }
        let Places { wall, pitch, .. } = self.places;
        let mut jobs = Vec::new();
        // Notes that come into view while something moves: no more in a frame than are drawn
        // at the same time, so no frame is late. The others follow in the next.
        let first = self.drawn == [None, None];
        let (mut new, mut later) = (0, false);
        let written = self.written();
        for slot in 0..self.order.len() {
            let (_, y) = self.corner(slot);
            let (i, cut) = (self.order[slot], self.cut(slot));
            let high = cut.size.1;
            let view = &mut self.views[i];
            if y + high <= wall.1 - pitch || y >= wall.3 + pitch {
                view.sheet = None;
                continue;
            }
            if y + high <= wall.1 || y >= wall.3 || written == Some(slot) {
                continue;
            }
            let query = if view.lit { self.query.as_str() } else { "" };
            let same = |s: &Sheet| s.marked == query && s.cut == cut;
            if !view.sheet.as_ref().is_some_and(same) {
                new += usize::from(view.sheet.is_none());
                if new > ARTISTS && !first && view.sheet.is_none() {
                    later = true;
                    continue;
                }
                // One with an emoji is drawn again with the fonts that have it.
                if let Some(wide) = &mut self.wide
                    && let Some(sheet) = view.sheet.take_if(|s| s.wide)
                {
                    let mut sheet = wide.ready(&self.shelf.cards[i], Some(sheet), query, cut);
                    sheet.wide = true;
                    self.serial += 1;
                    sheet.serial = self.serial;
                    view.sheet = Some(sheet);
                    continue;
                }
                jobs.push(Job {
                    i,
                    card: &self.shelf.cards[i],
                    query,
                    cut,
                    sheet: view.sheet.take(),
                });
            }
        }
        let work = |artist: &mut Artist, jobs: &mut [Job]| {
            for job in jobs {
                job.sheet = Some(artist.ready(job.card, job.sheet.take(), job.query, job.cut));
            }
        };
        // Starting threads takes about as long as drawing a quarter of a note.
        let new = new.min(jobs.len());
        let cores = thread::available_parallelism().map_or(1, |n| n.get());
        let hands = if first { new.div_ceil(2) } else { new };
        let hands = hands.min(cores).clamp(1, ARTISTS);
        if hands == 1 {
            work(&mut self.artists[0], &mut jobs);
        } else {
            let db = self.artists[0].fonts.db().clone();
            let locale = self.artists[0].fonts.locale().to_string();
            let (mine, others) = self.artists.split_at_mut(1);
            let mut fresh: Vec<Option<Artist>> = Vec::new();
            fresh.resize_with(hands - 1 - others.len().min(hands - 1), || None);
            let share = jobs.len().div_ceil(hands);
            let mut shares = jobs.chunks_mut(share);
            let first = shares.next().unwrap_or_default();
            thread::scope(|scope| {
                for (artist, jobs) in others.iter_mut().zip(&mut shares) {
                    scope.spawn(move || work(artist, jobs));
                }
                for (artist, jobs) in fresh.iter_mut().zip(&mut shares) {
                    let (db, locale) = (db.clone(), locale.clone());
                    scope.spawn(move || {
                        let fonts = FontSystem::new_with_locale_and_db(locale, db);
                        work(artist.insert(Artist::new(fonts)), jobs)
                    });
                }
                work(&mut mine[0], first);
            });
            self.artists.extend(fresh.into_iter().flatten());
        }
        for Job { i, sheet, .. } in jobs {
            let mut sheet = sheet.expect("a drawn note");
            self.missing_glyphs |= sheet.missing_glyphs;
            if sheet.serial == 0 {
                self.serial += 1;
                sheet.serial = self.serial;
            }
            self.views[i].sheet = Some(sheet);
        }
        self.unfinished = later;
        self.draw_writer();
        let Some(wide) = &mut self.wide else { return };
        // The first emoji of a kind takes a while: never so many at once that a frame is late.
        let started = Instant::now();
        for (view, card) in self.views.iter_mut().zip(&self.shelf.cards) {
            let Some(sheet) = view.sheet.take_if(|s| s.missing_glyphs && !s.wide) else {
                continue;
            };
            if started.elapsed() > WIDE_AT_ONCE {
                self.unfinished = true;
                view.sheet = Some(sheet);
                continue;
            }
            let cut = sheet.cut;
            let mut better = wide.draw(card, sheet.from, cut);
            let found = shelf::matches(&card.doc.text, &sheet.marked);
            better.wide = true;
            better.rings = if sheet.rings.is_empty() {
                Vec::new()
            } else {
                better.boxes(&found, cut)
            };
            better.marked = sheet.marked;
            self.serial += 1;
            better.serial = self.serial;
            view.sheet = Some(better);
        }
    }

    /// Everything on screen, from back to front.
    fn list(&self, now: Instant) -> Vec<Item> {
        let look = |parts: &dyn Fn(&mut DefaultHasher)| {
            let mut h = DefaultHasher::new();
            parts(&mut h);
            h.finish()
        };
        let p = &self.places;
        let mut items = Vec::new();
        // The note in someone's hand is over the others.
        let held = self.held.as_ref().filter(|held| held.moves);
        let held = held.and_then(|held| self.place_of(&held.name));
        let slots = (0..self.order.len()).filter(|slot| Some(*slot) != held);
        for slot in slots.chain(held) {
            let i = self.order[slot];
            let (mut x, mut y) = self.corner(slot);
            let view = &self.views[i];
            let (dx, dy) = view.on_the_way(now);
            (x, y) = (x + dx, y + dy);
            let mut landed = 0;
            if let Some(at) = view.stuck {
                let t = now.saturating_duration_since(at).as_secs_f32() / STICK.as_secs_f32();
                // It drops into place in the first third, then the ticks around it fade.
                let left = (1.0 - t * 3.0).max(0.0);
                y -= (left * left * p.margin as f32) as i32;
                landed = 1 + (t * 8.0) as u32;
            }
            let Some(sheet) = &view.sheet else { continue };
            let size = sheet.cut.size;
            let Some(place) = both((x, y, x + size.0, y + size.1), p.wall) else {
                continue;
            };
            let lit = self.level(i, now).round() as u32;
            items.push(Item {
                place,
                look: look(&|h| {
                    (x, y, lit, sheet.serial, landed).hash(h);
                    sheet.marked.hash(h);
                    (self.current == Some(slot), self.searching() && view.lit).hash(h);
                    let button = match self.hover {
                        Some(Spot::PinButton(s)) if s == slot => 1,
                        Some(Spot::CopyButton(s)) if s == slot => 2,
                        Some(Spot::DeleteButton(s)) if s == slot => 3,
                        Some(Spot::OpenButton(s)) if s == slot => 4,
                        _ => 0,
                    };
                    (button, self.hover_on(slot), self.copied_here(slot)).hash(h);
                }),
                thing: Thing::Note { slot, x, y, lit },
            });
        }
        items.push(Item {
            place: p.header,
            look: look(&|h| {
                self.query.hash(h);
                self.tally().hash(h);
                (self.hover == Some(Spot::Close)).hash(h);
                (self.hover == Some(Spot::New)).hash(h);
                self.wide.is_some().hash(h);
            }),
            thing: Thing::Header,
        });
        if self.shelf.cards.is_empty() {
            items.push(Item {
                place: p.wall,
                look: look(&|h| (0, self.wide.is_some()).hash(h)),
                thing: Thing::Empty,
            });
        } else if self.max_scroll() > 0.0 {
            let place = (p.wall.2 - self.px(12.0), p.wall.1, p.wall.2, p.wall.3);
            items.push(Item {
                place,
                look: look(&|h| (self.scroll.round() as i32, self.high).hash(h)),
                thing: Thing::Bar,
            });
        } else {
            // Stickier stands on the tray at the right, when no note is in his way.
            let (x, y) = (
                p.wall.2 - self.px(22.0) - self.stickier.w,
                p.wall.3 - self.px(3.0) - self.stickier.h,
            );
            let place = (x, y, x + self.stickier.w, y + self.stickier.h);
            let free = |slot| {
                let ((x, y), Rect { w, h, .. }) = (self.corner(slot), self.hung[slot]);
                both(place, (x, y, x + w, y + h)).is_none()
            };
            if y >= p.wall.1 && (0..self.order.len()).all(free) {
                items.push(Item {
                    place,
                    look: 1,
                    thing: Thing::Stickier { x, y },
                });
            }
        }
        items.push(Item {
            place: self.frame.tray_place(p.h),
            look: 2,
            thing: Thing::Tray,
        });
        for &(x, y, color) in &self.tray.crumpled {
            items.push(Item {
                place: (x, y, x + self.crumpled.w, y + self.crumpled.h),
                look: look(&|h| (3, color).hash(h)),
                thing: Thing::Crumpled { x, y, color },
            });
        }
        if let Some(place) = self.tray.fallen {
            items.push(Item {
                place,
                look: look(&|h| {
                    let hovered = self.hover == Some(Spot::Fallen);
                    (4, self.fallen_line(), hovered).hash(h);
                }),
                thing: Thing::Fallen,
            });
        }
        if let (Some((place, _)), Some((what, _))) = (self.tray.offer, &self.offer) {
            items.push(Item {
                place,
                look: look(&|h| {
                    let hovered = self.hover == Some(Spot::StickBack);
                    (5, what, hovered, self.wide.is_some()).hash(h);
                }),
                thing: Thing::Offer,
            });
        }
        // From the header down to the tray, but never over the frame.
        let room = (p.header.0, p.header.1, p.header.2, p.h - self.px(3.0));
        for (n, note) in self.falling.iter().enumerate() {
            let place = match self.fall_of(note, now) {
                (fall, false) => fall.place(note.size),
                (fall, true) => {
                    let (x, y) = (fall.x as i32, fall.y as i32);
                    (x, y, x + self.crumpled.w, y + self.crumpled.h)
                }
            };
            if let Some(place) = both(place, room) {
                items.push(Item {
                    place,
                    look: look(&|h| now.saturating_duration_since(note.at).hash(h)),
                    thing: Thing::Falling(n),
                });
            }
        }
        items
    }

    /// Where a falling note is now. At the end it is a crumpled one, given by its corner.
    fn fall_of(&self, note: &Falling, now: Instant) -> (ink::Fall, bool) {
        let t = now.saturating_duration_since(note.at).as_secs_f32() / FALL.as_secs_f32();
        let t = t.min(1.0);
        let to = self.crumple_corner(0);
        let middle = (
            to.0 as f32 + self.crumpled.w as f32 / 2.0,
            to.1 as f32 + self.crumpled.h as f32 / 2.0,
        );
        let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
        // The glue gives way on one side, it hangs for a moment, then it drops.
        let loose = smooth((t / 0.28).min(1.0));
        let down = ((t - 0.16) / 0.68).clamp(0.0, 1.0);
        let shrunk = smooth(((down - 0.35) / 0.65).clamp(0.0, 1.0));
        if t > 0.84 {
            // One small hop on the tray.
            let hop = ((t - 0.84) / 0.16 * std::f32::consts::PI).sin() * 7.0 * self.scale;
            let fall = ink::Fall {
                x: to.0 as f32,
                y: to.1 as f32 - hop,
                size: 1.0,
                turn: 0.0,
                limp: 0.0,
            };
            return (fall, true);
        }
        let small = self.crumpled.w as f32 / note.size.0.max(note.size.1) as f32;
        let fall = ink::Fall {
            x: note.from.0 + (middle.0 - note.from.0) * smooth(down),
            y: note.from.1 + (middle.1 - note.from.1) * down * down,
            size: 1.0 + (small - 1.0) * shrunk,
            turn: note.turn * (0.3 * loose + 0.9 * down * down),
            limp: loose + 0.6 * down,
        };
        (fall, false)
    }

    /// The corner of the crumpled note number `n` on the tray, from the right.
    fn crumple_corner(&self, n: usize) -> (i32, i32) {
        let p = &self.places;
        let right = self.tray.fallen.map_or(p.wall.2, |place| place.0) - self.px(10.0);
        let step = self.crumpled.w - self.px(6.0);
        let x = right - self.crumpled.w - n as i32 * step;
        // Not all on one line, as they fell.
        let y = p.h - self.px(ink::FRONT) - self.px(6.0) - self.crumpled.h;
        (x, y + if n % 2 == 1 { self.px(3.0) } else { 0 })
    }

    fn fallen_count(&self) -> usize {
        self.fallen.len() + self.leaving.len()
    }

    fn fallen_line(&self) -> String {
        match self.fallen_count() {
            _ if self.fallen_view => "Back to the board".into(),
            1 => "1 fallen note".into(),
            n => format!("{n} fallen notes"),
        }
    }

    /// Decides where the things on the tray go. What doesn't fit is left out.
    fn lay_tray(&mut self) {
        let old = std::mem::take(&mut self.tray);
        let count = self.fallen_count();
        let p = self.places;
        let left = self.frame.tray_place(p.h).2 + self.px(14.0);
        let mut right = p.wall.2 - self.px(10.0);
        let high = self.px(28.0);
        let top = p.h - self.px(ink::FRONT) - self.px(ink::LEDGE) + self.px(2.0);
        let pad = self.px(12.0);
        if count > 0 || self.fallen_view {
            let n = self.writing(&self.fallen_line(), TRAY_TEXT);
            let wide = self.writings[n].width.ceil() as i32 + 2 * pad;
            if right - wide >= left {
                self.tray.fallen = Some((right - wide, top, right, top + high));
                right -= wide + self.px(10.0);
            }
        }
        if let Some((what, _)) = &self.offer {
            let what = format!("{what} fell off");
            let n = self.writing(&what, TRAY_TEXT);
            let told = self.writings[n].width.ceil() as i32;
            let n = self.writing(STICK_BACK, TRAY_TEXT);
            let button = self.writings[n].width.ceil() as i32;
            let wide = pad + told + self.px(18.0) + button + pad;
            if left + wide > right {
                // On a narrow board, what can be done now matters more than the count.
                self.tray.fallen = None;
                right = p.wall.2 - self.px(10.0);
            }
            let end = (left + wide).min(right);
            let place = (left, top, end, top + high);
            let from = (end - pad - button - self.px(9.0)).max(left);
            self.tray.offer = Some((place, (from, top, end, top + high)));
        }
        if self.tray.fallen.is_some() {
            let first = self.tray.offer.map_or(left, |(place, _)| place.2);
            // Those still in the air aren't on the tray yet.
            let shown = count.min(MOST_CRUMPLED).min(self.colors.len());
            for n in self.falling.len()..shown {
                let (x, y) = self.crumple_corner(n);
                if x >= first + self.px(4.0) {
                    self.tray.crumpled.push((x, y, self.colors[n]));
                }
            }
        }
        // What is under a pointer that didn't move may have changed.
        let same = old.fallen == self.tray.fallen && old.offer == self.tray.offer;
        if !same && let Some(at) = self.pointer {
            self.hover = Some(self.spot(at));
        }
    }

    fn paint_pill(&mut self, canvas: &mut Canvas, part: Clip, place: Clip4, hovered: bool) {
        let s = self.scale;
        let (x, y) = (place.0 as f32, place.1 as f32);
        let (w, h) = ((place.2 - place.0) as f32, (place.3 - place.1) as f32);
        let (r, ring) = (9.0 * s, if hovered { YELLOW_CHALK } else { CHALK });
        canvas.round_rect(x, y, w, h, r, toolbar::rgb_color(INK), part);
        canvas.round_ring(x, y, w, h, r, 1.6 * s, toolbar::rgb_color(ring), part);
    }

    fn paint_fallen(&mut self, canvas: &mut Canvas, part: Clip) {
        let Some(place) = self.tray.fallen else {
            return;
        };
        let hovered = self.hover == Some(Spot::Fallen);
        self.paint_pill(canvas, part, place, hovered);
        let n = self.writing(&self.fallen_line(), TRAY_TEXT);
        let y = (place.1 + place.3) as f32 / 2.0 - self.writings[n].height() / 2.0;
        let color = if hovered { YELLOW_CHALK } else { CHALK };
        let at = ((place.0 + self.px(12.0)) as f32, y);
        self.write(canvas, part, n, at, color);
    }

    fn paint_offer(&mut self, canvas: &mut Canvas, part: Clip) {
        let (Some((place, button)), Some((what, _))) = (self.tray.offer, &self.offer) else {
            return;
        };
        let what = format!("{what} fell off");
        let s = self.scale;
        self.paint_pill(canvas, part, place, false);
        let n = self.writing(&what, TRAY_TEXT);
        let middle = (place.1 + place.3) as f32 / 2.0;
        let y = middle - self.writings[n].height() / 2.0;
        let told = Clip {
            x1: part.x1.min(button.0),
            ..part
        };
        self.write(
            canvas,
            told,
            n,
            ((place.0 + self.px(12.0)) as f32, y),
            CHALK,
        );
        let n = self.writing(STICK_BACK, TRAY_TEXT);
        let x = (button.0 + self.px(9.0)) as f32;
        self.write(canvas, part, n, (x, y), YELLOW_CHALK);
        let end = x + self.writings[n].width;
        let low = middle + 9.0 * s;
        let width = if self.hover == Some(Spot::StickBack) {
            2.6 * s
        } else {
            1.4 * s
        };
        let line = [(x, low), (end, low - 1.0 * s)];
        let pen = &mut self.artists[0].pen;
        pen.chalk_line(canvas, part, &line, width, YELLOW_CHALK);
    }

    fn hover_on(&self, slot: usize) -> bool {
        self.hover.and_then(on_note) == Some(slot)
    }

    /// What the thing under the pointer does, said beside the buttons of the note in `slot`.
    fn hint(&self, slot: usize) -> Option<&'static str> {
        Some(match self.hover? {
            Spot::PinButton(s) if s == slot && self.card(slot).pinned => "Unpin",
            Spot::PinButton(s) if s == slot => "Pin in front",
            Spot::CopyButton(s) if s == slot => "Copy",
            Spot::DeleteButton(s) if s == slot => "Take down",
            Spot::OpenButton(s) if s == slot => "Own window",
            Spot::Note(s) if s == slot && self.fallen_view => STICK_BACK,
            _ => return None,
        })
    }

    /// What the top right corner says.
    fn tally(&self) -> String {
        if let Some(trouble) = self.trouble() {
            return trouble;
        }
        if let Some((text, _)) = &self.message {
            return text.clone();
        }
        if self.hover == Some(Spot::New) {
            return "New note".to_string();
        }
        let all = self.count();
        let notes = match (self.fallen_view, all) {
            (true, 1) => "fallen note",
            (true, _) => "fallen notes",
            (_, 1) => "note",
            _ => "notes",
        };
        if self.searching() && self.found() == 0 && !self.fallen_view {
            "Not found. Enter makes it a note".to_string()
        } else if self.searching() {
            format!("{} of {all} {notes}", self.found())
        } else if self.shelf.unreadable > 0 {
            format!("{all} {notes}, {} unreadable", self.shelf.unreadable)
        } else if all == 0 {
            String::new()
        } else {
            format!("{all} {notes}")
        }
    }

    /// Draws these places again, of which no two share a pixel: the bare board, if that isn't
    /// there yet, then all that lies over it.
    fn paint(&mut self, canvas: &mut Canvas, places: &[Clip4], mut bare: bool) {
        let mut n = 0;
        while n < self.items.len() {
            let rest = &self.items[n..];
            let plain = rest.iter().take_while(|item| self.is_plain(item)).count();
            if bare || plain > 0 {
                self.paint_plain(canvas, places, n..n + plain, bare);
                bare = false;
                n += plain;
                continue;
            }
            for &place in places {
                if let Some(part) = both(self.items[n].place, place) {
                    self.paint_item(canvas, clip(part), n);
                }
            }
            n += 1;
        }
    }

    /// Whether a note may be over another one right now.
    fn notes_pass(&self) -> bool {
        self.held.is_some() || self.views.iter().any(|v| v.slide.is_some())
    }

    /// Whether this is a note with nothing drawn on it: only its picture has to be copied.
    fn is_plain(&self, item: &Item) -> bool {
        let Thing::Note { slot, .. } = item.thing else {
            return false;
        };
        let view = &self.views[self.order[slot]];
        let bare = view.stuck.is_none() && view.sheet.as_ref().is_some_and(|s| s.rings.is_empty());
        let marked = self.current == Some(slot) || self.searching() && view.lit;
        bare && !marked && !self.hover_on(slot) && self.copied_here(slot).is_none()
    }

    /// Draws plain notes, and the board under them if it is `bare`. That is most of what there
    /// is to draw, so several threads share a large part.
    fn paint_plain(&self, canvas: &mut Canvas, places: &[Clip4], notes: Range<usize>, bare: bool) {
        let top = places.iter().map(|p| p.1).min().unwrap_or(0).max(0);
        let end = places.iter().map(|p| p.3).max().unwrap_or(0);
        let end = end.min(canvas.height as i32);
        if top >= end {
            return;
        }
        let size = (canvas.width, canvas.height);
        let stride = canvas.stride;
        let over = self.notes_pass();
        let work = |pixels: &mut [u32], from: i32, to: i32| {
            for &(x0, y0, x1, y1) in places {
                let Some(place) = both((x0, y0, x1, y1), (0, from, size.0 as i32, to)) else {
                    continue;
                };
                if bare {
                    let top = self.places.top;
                    let part = clip(place);
                    self.frame.draw_rows(pixels, stride, from, size, part, top);
                }
                for item in &self.items[notes.clone()] {
                    let (Some(part), Thing::Note { slot, x, y, lit }) =
                        (both(item.place, place), &item.thing)
                    else {
                        continue;
                    };
                    let view = &self.views[self.order[*slot]];
                    let Some(sheet) = &view.sheet else { continue };
                    let picture = (&sheet.pixels[..], sheet.cut.size);
                    let onto = (&mut *pixels, stride, from);
                    copy_note(onto, part, (*x, *y), picture, *lit, over);
                }
            }
        };
        let area = |p: &Clip4| (p.2 - p.0) as i64 * (p.3 - p.1) as i64;
        let much = places.iter().map(area).sum::<i64>() / PART;
        let cores = thread::available_parallelism().map_or(1, |n| n.get() as i64);
        let hands = much.min(cores).clamp(1, ARTISTS as i64) as i32;
        let long = (end - top + hands - 1) / hands;
        let stop = canvas.pixels.len().min((end * stride as i32) as usize);
        let pixels = &mut canvas.pixels[(top * stride as i32) as usize..stop];
        thread::scope(|scope| {
            let mut bands = pixels.chunks_mut((long * stride as i32) as usize).zip(0..);
            let mine = bands.next();
            for (band, n) in bands {
                let from = top + n * long;
                let work = &work;
                scope.spawn(move || work(band, from, (from + long).min(end)));
            }
            if let Some((band, _)) = mine {
                work(band, top, (top + long).min(end));
            }
        });
    }

    fn paint_item(&mut self, canvas: &mut Canvas, part: Clip, n: usize) {
        match self.items[n].thing {
            Thing::Header => self.paint_header(canvas, part),
            Thing::Note { slot, x, y, lit } => self.paint_note(canvas, part, slot, (x, y), lit),
            Thing::Stickier { x, y } => {
                self.stickier.draw_chalk(canvas, part, (x, y), CHALK);
            }
            Thing::Bar => self.paint_bar(canvas, part),
            Thing::Empty => self.paint_empty(canvas, part),
            Thing::Tray => self.frame.draw_tray(&mut self.artists[0].pen, canvas, part),
            Thing::Crumpled { x, y, color } => self.crumpled.draw(canvas, part, (x, y), color),
            Thing::Fallen => self.paint_fallen(canvas, part),
            Thing::Offer => self.paint_offer(canvas, part),
            Thing::Falling(n) => {
                let note = &self.falling[n];
                let now = self.last_frame.unwrap_or(note.at);
                match self.fall_of(note, now) {
                    (fall, false) => ink::limp_note(canvas, part, &note.pixels, note.size, fall),
                    (fall, true) => {
                        let at = (fall.x as i32, fall.y as i32);
                        self.crumpled.draw(canvas, part, at, note.color);
                    }
                }
            }
        }
    }

    fn paint_note(
        &mut self,
        canvas: &mut Canvas,
        part: Clip,
        slot: usize,
        (x, y): (i32, i32),
        lit: u32,
    ) {
        let i = self.order[slot];
        let s = self.scale;
        let p = self.places;
        let current = self.current == Some(slot);
        let searching = self.searching();
        let buttons: Vec<(i32, Clip4, bool)> = self
            .buttons(slot)
            .into_iter()
            .zip(0..)
            .map(|(spot, n)| {
                let kind = match spot {
                    Spot::OpenButton(_) => 4,
                    Spot::DeleteButton(_) => 3,
                    Spot::CopyButton(_) => 2,
                    _ => 1,
                };
                let place = self.button_place((x, y), slot, n);
                (kind, place, self.hover == Some(spot))
            })
            .collect();
        let show_buttons = self.hover_on(slot);
        let copied = self.copied_here(slot);
        let tools = self.tools_end(slot) > 0;
        let hint = self.hint(slot).filter(|_| copied.is_none() && !tools);
        let first_button = buttons.iter().map(|(_, place, _)| place.0).min();
        let view = &self.views[i];
        let Some(sheet) = &view.sheet else { return };
        let onto = (&mut *canvas.pixels, canvas.stride, 0);
        let picture = (&sheet.pixels[..], sheet.cut.size);
        let paper = sheet.cut.paper;
        let over = self.notes_pass();
        copy_note(
            onto,
            (part.x0, part.y0, part.x1, part.y1),
            (x, y),
            picture,
            lit,
            over,
        );
        let pen = &mut self.artists[0].pen;
        for &[rx, ry, w, h] in &sheet.rings {
            let ring = [x as f32 + rx, y as f32 + ry, w, h];
            pen.chalk_ring(canvas, part, ring, s, YELLOW_CHALK);
        }
        let around = [
            (x + p.margin) as f32 - 5.0 * s,
            (y + p.margin) as f32 - 5.0 * s,
            paper.0 as f32 + 10.0 * s,
            paper.1 as f32 + 10.0 * s,
        ];
        if current {
            let color = if searching { YELLOW_CHALK } else { CHALK };
            pen.chalk_box(canvas, part, around, s, color);
        } else if searching && view.lit {
            pen.chalk_box(canvas, part, around, s, CHALK);
        }
        let pinned = self.shelf.cards[i].pinned && !tools;
        if pinned && (current || view.lit && searching) {
            // The pin goes through the paper, over the chalk.
            let at = (
                (x + p.margin) as f32 + paper.0 as f32 / 2.0,
                (y + p.margin) as f32 + 2.0 * s,
            );
            ink::pin(pen, canvas, part, at, s);
        }
        if let Some(at) = view.stuck {
            // Short chalk strokes at the corners, as the note lands.
            let now = self.last_frame.unwrap_or(at);
            let t = now.saturating_duration_since(at).as_secs_f32() / STICK.as_secs_f32();
            if t > 0.3 {
                let [ax, ay, w, h] = around;
                let reach = 7.0 * s;
                for (cx, cy, dx, dy) in [
                    (ax, ay, -1.0, -1.0),
                    (ax + w, ay, 1.0, -1.0),
                    (ax, ay + h, -1.0, 1.0),
                    (ax + w, ay + h, 1.0, 1.0),
                ] {
                    for (a, b) in [(1.0f32, 0.25f32), (0.8, 0.8), (0.25, 1.0)] {
                        let from = (cx + dx * a * reach * 0.3, cy + dy * b * reach * 0.3);
                        let to = (cx + dx * a * reach, cy + dy * b * reach);
                        pen.chalk_line(canvas, part, &[from, to], 2.0 * s, CHALK);
                    }
                }
            }
        }
        if show_buttons {
            let color = self.shelf.cards[i]
                .doc
                .color
                .unwrap_or(toolbar::DEFAULT_NOTE);
            for (kind, b, hovered) in buttons {
                let base = if hovered {
                    0xff_ffff
                } else {
                    ink::mix(color, 0xff_ffff, 0.55)
                };
                let pad = 1.5 * s;
                let (w, h) = ((b.2 - b.0) as f32, (b.3 - b.1) as f32);
                let (bx, by) = (b.0 as f32, b.1 as f32);
                let r = 5.0 * s;
                let ink_color = toolbar::rgb_color(INK);
                let (iw, ih) = (w - 2.0 * pad, h - 2.0 * pad);
                canvas.round_rect(
                    bx + pad,
                    by + pad,
                    iw,
                    ih,
                    r,
                    toolbar::rgb_color(base),
                    part,
                );
                canvas.round_ring(bx + pad, by + pad, iw, ih, r, 1.2 * s, ink_color, part);
                let (cx, cy) = (bx + w / 2.0, by + h / 2.0);
                if kind == 2 && copied == Some(true) {
                    // A tick: it worked.
                    let tick = [
                        (cx - 5.0 * s, cy + 0.5 * s),
                        (cx - 1.5 * s, cy + 4.5 * s),
                        (cx + 5.5 * s, cy - 5.0 * s),
                    ];
                    pen.ink_line(canvas, part, &tick, 2.6 * s, INK);
                } else if kind == 3 {
                    // A cross.
                    for d in [-1.0, 1.0] {
                        let arm = 4.6 * s;
                        let line = [(cx - arm, cy - d * arm), (cx + arm, cy + d * arm)];
                        pen.ink_line(canvas, part, &line, 2.4 * s, INK);
                    }
                } else if kind == 4 {
                    // An arrow out of a corner.
                    let (a, b) = ((cx - 4.5 * s, cy + 4.5 * s), (cx + 4.5 * s, cy - 4.5 * s));
                    pen.ink_line(canvas, part, &[a, b], 1.8 * s, INK);
                    let head = [
                        (cx - 1.5 * s, cy - 5.0 * s),
                        (cx + 5.0 * s, cy - 5.0 * s),
                        (cx + 5.0 * s, cy + 1.5 * s),
                    ];
                    pen.ink_line(canvas, part, &head, 1.8 * s, INK);
                } else if kind == 1 {
                    // A small pin, on a slant.
                    let line = [(cx + 1.0 * s, cy + 0.5 * s), (cx - 4.5 * s, cy + 6.0 * s)];
                    pen.ink_line(canvas, part, &line, 1.6 * s, INK);
                    let head = [
                        (cx + 0.5 * s, cy - 6.5 * s),
                        (cx + 6.0 * s, cy - 1.0 * s),
                        (cx + 2.0 * s, cy + 3.0 * s),
                        (cx - 3.5 * s, cy - 2.5 * s),
                    ];
                    pen.fill(canvas, part, &head, INK);
                } else {
                    // Two sheets, one over the other.
                    let sheet = |x: f32, y: f32| (cx + x * s, cy + y * s, 7.5 * s, 9.0 * s);
                    let (x, y, w, h) = sheet(-5.5, -6.5);
                    canvas.round_ring(x, y, w, h, 1.5 * s, 1.4 * s, ink_color, part);
                    let (x, y, w, h) = sheet(-2.0, -3.0);
                    canvas.round_rect(x, y, w, h, 1.5 * s, toolbar::rgb_color(base), part);
                    canvas.round_ring(x, y, w, h, 1.5 * s, 1.4 * s, ink_color, part);
                }
            }
        }
        if let (Some(hint), Some(right)) = (hint, first_button) {
            let (left, top) = (x + p.margin + self.px(6.0), y + p.margin + self.px(3.0));
            let room = (
                left,
                top,
                right - self.px(3.0),
                top + self.px(ink::STRIP - 5.0),
            );
            self.paint_label(canvas, part, hint, 14.0, room, 1.0);
        }
        if let Some(worked) = copied {
            let text = if worked { "Copied!" } else { "Couldn't copy" };
            let middle = y + p.margin + paper.1 / 2;
            let half = self.px(21.0);
            let room = (
                x + p.margin,
                middle - half,
                x + p.margin + paper.0,
                middle + half,
            );
            self.paint_label(canvas, part, text, 25.0, room, 0.5);
        }
    }

    /// A white paper label with `text`, as high as `room`. `side` is where in `room` it goes,
    /// from 0 (left) to 1 (right). What doesn't fit is left out.
    fn paint_label(
        &mut self,
        canvas: &mut Canvas,
        part: Clip,
        text: &str,
        size: f32,
        room: Clip4,
        side: f32,
    ) {
        let s = self.scale;
        let n = self.writing(text, size);
        let writing = &self.writings[n];
        let (wide, high) = (writing.width + size * 0.9 * s, writing.height());
        let (w, h) = ((room.2 - room.0) as f32, (room.3 - room.1) as f32);
        if wide > w {
            return;
        }
        let (x, y) = (room.0 as f32 + (w - wide) * side, room.1 as f32);
        let r = (h * 0.25).min(9.0 * s);
        let ink = toolbar::rgb_color(INK);
        canvas.round_rect(x, y, wide, h, r, toolbar::rgb_color(0xff_ffff), part);
        canvas.round_ring(x, y, wide, h, r, (size * 0.08).max(1.2) * s, ink, part);
        let at = (x + size * 0.45 * s, y + (h - high) / 2.0);
        self.write(canvas, part, n, at, INK);
    }

    /// Lays out a line of writing, or finds it as it was laid out before.
    fn writing(&mut self, text: &str, size: f32) -> usize {
        let size = size * self.scale;
        let known = |w: &Writing| w.text == text && w.size == size;
        if let Some(at) = self.writings.iter().position(known) {
            return at;
        }
        if self.writings.len() > 12 {
            self.writings.clear();
        }
        let mut writing = Writing::new(&mut self.artists[0].fonts, text, CHALK_FONT, size);
        if writing.lacks_glyphs() {
            self.missing_glyphs = true;
            if let Some(wide) = &mut self.wide {
                writing = Writing::new(&mut wide.fonts, text, CHALK_FONT, size);
                writing.wide = true;
            }
        }
        self.writings.push(writing);
        self.writings.len() - 1
    }

    fn write(&mut self, canvas: &mut Canvas, part: Clip, n: usize, at: (f32, f32), color: u32) {
        let (left, top) = (at.0.round() as i32, at.1.round() as i32);
        let writing = &mut self.writings[n];
        let base = toolbar::rgb_color(color);
        let draw = |x: i32, y: i32, w: u32, h: u32, c: Color| {
            let (x, y) = (left + x, top + y);
            let alpha = c.a() as u32 * ink::grain(x, y) / 255;
            let c = Color::rgba(c.r(), c.g(), c.b(), alpha as u8);
            canvas.blend_rect(x, y, w, h, c, part);
        };
        let artist = match &mut self.wide {
            Some(wide) if writing.wide => wide,
            _ => &mut self.artists[0],
        };
        writing
            .buffer
            .draw(&mut artist.fonts, &mut artist.swash, base, draw);
    }

    fn paint_header(&mut self, canvas: &mut Canvas, part: Clip) {
        let s = self.scale;
        let (x0, y0, _, y1) = self.places.header;
        let middle = (y0 + y1) as f32 / 2.0 - 1.0 * s;
        // The magnifying glass.
        let left = (x0 + self.px(SIDE)) as f32;
        let (cx, cy, r) = (left + 17.0 * s, middle - 4.0 * s, 9.5 * s);
        let ring: Vec<ink::Point> = (0..=25)
            .map(|i| {
                let a = i as f32 / 24.0 * std::f32::consts::TAU + 0.6;
                let r = r * (0.97 + 0.05 * i as f32 / 25.0);
                (cx + a.cos() * r, cy + a.sin() * r)
            })
            .collect();
        self.artists[0]
            .pen
            .chalk_line(canvas, part, &ring, 2.2 * s, CHALK);
        let handle = [(cx - 7.0 * s, cy + 7.0 * s), (left, middle + 13.0 * s)];
        self.artists[0]
            .pen
            .chalk_line(canvas, part, &handle, 2.8 * s, CHALK);

        // The close cross.
        let c = self.close_place();
        let (mx, my) = ((c.0 + c.2) as f32 / 2.0, (c.1 + c.3) as f32 / 2.0);
        let hovered = self.hover == Some(Spot::Close);
        let (arm, width) = if hovered { (8.0, 3.2) } else { (7.0, 2.4) };
        for d in [-1.0, 1.0] {
            let cross = [
                (mx - arm * s, my - d * arm * s),
                (mx + arm * s, my + d * arm * s),
            ];
            let color = if hovered { YELLOW_CHALK } else { CHALK };
            self.artists[0]
                .pen
                .chalk_line(canvas, part, &cross, width * s, color);
        }

        // The plus.
        let c = self.plus_place();
        let (mx, my) = ((c.0 + c.2) as f32 / 2.0, (c.1 + c.3) as f32 / 2.0);
        let hovered = self.hover == Some(Spot::New);
        let (arm, width) = if hovered { (10.0, 3.2) } else { (9.0, 2.4) };
        let color = if hovered { YELLOW_CHALK } else { CHALK };
        let (across, down) = (
            [(mx - arm * s, my + 0.6 * s), (mx + arm * s, my - 0.6 * s)],
            [(mx + 0.6 * s, my - arm * s), (mx - 0.6 * s, my + arm * s)],
        );
        for line in [across, down] {
            self.artists[0]
                .pen
                .chalk_line(canvas, part, &line, width * s, color);
        }

        let tally = self.tally();
        let mut right = c.0 as f32 - 14.0 * s;
        if !tally.is_empty() {
            let n = self.writing(&tally, 21.0);
            let (w, h) = (self.writings[n].width, self.writings[n].height());
            right -= w;
            self.write(canvas, part, n, (right, middle - h / 2.0), CHALK);
        }

        let from = left + 42.0 * s;
        let area = Clip {
            x0: part.x0.max(from as i32 - self.px(2.0)),
            x1: part.x1.min((right - 20.0 * s) as i32),
            ..part
        };
        if self.query.is_empty() {
            let hint = if self.fallen_view {
                "Fallen notes. Click one to stick it back."
            } else {
                "Type to search"
            };
            let n = self.writing(hint, 23.0);
            let h = self.writings[n].height();
            let hint = ink::mix(CHALK, BOARD, 0.18);
            self.write(canvas, area, n, (from, middle - h / 2.0), hint);
            return;
        }
        let query = self.query.clone();
        let n = self.writing(&query, 31.0);
        let (mut w, h) = (self.writings[n].width, self.writings[n].height());
        // The laid out width leaves out spaces at the end, but the cursor shows them.
        let spaces = query.len() - query.trim_end_matches(' ').len();
        w += spaces as f32 * 8.0 * s;
        // A search too long for its place shows its end.
        let room = area.x1 as f32 - from - 10.0 * s;
        let x = from - (w - room).max(0.0);
        let y = middle - h / 2.0;
        // Twice, a hair apart: pressed harder.
        self.write(canvas, area, n, (x, y), CHALK);
        self.write(canvas, area, n, (x + 1.0 * s, y), CHALK);
        let caret = x + w + 6.0 * s;
        let line = [
            (caret, middle - 17.0 * s),
            (caret - 1.0 * s, middle + 16.0 * s),
        ];
        self.artists[0]
            .pen
            .chalk_line(canvas, area, &line, 2.2 * s, YELLOW_CHALK);
    }

    fn paint_bar(&mut self, canvas: &mut Canvas, part: Clip) {
        let s = self.scale;
        let wall = self.places.wall;
        let seen = (wall.3 - wall.1) as f32;
        let track = seen - 16.0 * s;
        let long = (track * seen / (seen + self.max_scroll())).max(24.0 * s);
        let top = wall.1 as f32 + 4.0 * s + (track - long) * self.scroll / self.max_scroll();
        let x = wall.2 as f32 - 6.0 * s;
        let color = ink::mix(CHALK, BOARD, 0.35);
        self.artists[0]
            .pen
            .chalk_line(canvas, part, &[(x, top), (x, top + long)], 3.0 * s, color);
    }

    /// The board without any notes: Stickier, and what to do.
    fn paint_empty(&mut self, canvas: &mut Canvas, part: Clip) {
        let s = self.scale;
        let wall = self.places.wall;
        let middle = (wall.0 + wall.2) as f32 / 2.0;
        let tall = ((wall.3 - wall.1) as f32 * 0.5).min(260.0 * s);
        let picture = self
            .stickier_large
            .take()
            .filter(|p| p.h == tall.round().max(1.0) as i32)
            .unwrap_or_else(|| STICKIER.sized(tall));
        let top = (wall.1 + wall.3) as f32 / 2.0 - tall / 2.0 - 40.0 * s;
        let at = ((middle - picture.w as f32 / 2.0) as i32, top as i32);
        picture.draw_chalk(canvas, part, at, CHALK);
        self.stickier_large = Some(picture);
        let keys = if cfg!(target_os = "macos") {
            "Just type. ⌘V sticks up what you copied."
        } else {
            "Just type. Ctrl+V sticks up what you copied."
        };
        let mut y = top + tall + 14.0 * s;
        for (text, size) in [("Nothing on the board yet!", 28.0), (keys, 18.0)] {
            let n = self.writing(text, size);
            let (w, h) = (self.writings[n].width, self.writings[n].height());
            self.write(canvas, part, n, (middle - w / 2.0, y), CHALK);
            y += h;
        }
    }
}

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Stickier and a crumpled note, as large as the board shows them.
fn pictures(scale: f32) -> (Picture, Picture) {
    (STICKIER.sized(132.0 * scale), CRUMPLED.sized(37.0 * scale))
}

/// The place of the note that `spot` is on, if it is on one.
fn on_note(spot: Spot) -> Option<usize> {
    match spot {
        Spot::Note(slot)
        | Spot::OpenButton(slot)
        | Spot::PinButton(slot)
        | Spot::CopyButton(slot)
        | Spot::DeleteButton(slot) => Some(slot),
        _ => None,
    }
}

/// What a note is called on the tray: its first line, shortened.
fn title(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = line
        .unwrap_or("A note")
        .trim_start_matches(['-', '*', '#', ' ']);
    let mut short: String = line.chars().take(22).collect();
    if line.chars().nth(22).is_some() {
        short = format!("{}…", short.trim_end());
    }
    short
}

/// The start of the line that byte `at` of `text` is on; within a very long line, a little
/// before `at`.
fn line_start(text: &str, at: usize) -> usize {
    let start = text[..at].rfind(['\n', '\r']).map_or(0, |i| i + 1);
    if at - start <= 120 {
        return start;
    }
    let mut near = at - 40;
    while !text.is_char_boundary(near) {
        near -= 1;
    }
    near
}

/// Draws the part of a note's `picture`, with this size, that is within `part`, which is on the
/// board. Its corner is at `(x, y)`, and `lit` how much it stands out of the dark, out of 256.
/// The pixels start at the board's row `from`. A note that passes `over` others leaves the board
/// around it as it is.
fn copy_note(
    (pixels, stride, from): (&mut [u32], u32, i32),
    part: Clip4,
    (x, y): (i32, i32),
    (picture, (wide, high)): (&[u32], (i32, i32)),
    lit: u32,
    over: bool,
) {
    let Some((x0, y0, x1, y1)) = both(part, (x, y, x + wide, y + high)) else {
        return;
    };
    let n = (x1 - x0) as usize;
    let rest = 256 - lit.min(256);
    let lit = (256 - rest) as u16;
    let bare = (BOARD & 0xff) as u16 * rest as u16 + 0x80;
    let faded = |px: u32| {
        let part = |shift: u32| (((px >> shift & 0xff) as u16 * lit + bare) >> 8) as u32;
        part(16) << 16 | part(8) << 8 | part(0)
    };
    for row in y0..y1 {
        let line = &picture[((row - y) * wide + x0 - x) as usize..][..n];
        let to = &mut pixels[((row - from) * stride as i32 + x0) as usize..][..n];
        // Written so that the processor does many pixels at once.
        match (over, rest) {
            (false, 0) => to.copy_from_slice(line),
            (true, 0) => {
                for (to, &from) in to.iter_mut().zip(line) {
                    *to = if from == BOARD { *to } else { from };
                }
            }
            (false, _) => {
                for (to, &from) in to.iter_mut().zip(line) {
                    *to = faded(from);
                }
            }
            (true, _) => {
                for (to, &from) in to.iter_mut().zip(line) {
                    *to = if from == BOARD { *to } else { faded(from) };
                }
            }
        }
    }
}

/// The same pixels in places that don't overlap, so nothing see-through is drawn twice.
fn apart(places: &[Clip4]) -> Vec<Clip4> {
    let mut done: Vec<Clip4> = Vec::with_capacity(places.len());
    for &place in places {
        let mut left = vec![place];
        for &other in &done {
            let mut pieces = Vec::with_capacity(left.len());
            for (x0, y0, x1, y1) in left {
                let Some((a, b, c, d)) = both((x0, y0, x1, y1), other) else {
                    pieces.push((x0, y0, x1, y1));
                    continue;
                };
                let around = [
                    (x0, y0, x1, b),
                    (x0, b, a, d),
                    (c, b, x1, d),
                    (x0, d, x1, y1),
                ];
                pieces.extend(around.into_iter().filter(|p| p.0 < p.2 && p.1 < p.3));
            }
            left = pieces;
        }
        done.append(&mut left);
    }
    done
}

/// Fewer places to draw: two whose box is no larger than both together become that box, since
/// what they share would be drawn twice. Many small ones (a scroll, a fade) become one.
fn join(places: Vec<Clip4>) -> Vec<Clip4> {
    let around = |a: Clip4, b: Clip4| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3));
    let size = |a: Clip4| (a.2 - a.0) as i64 * (a.3 - a.1) as i64;
    let mut joined: Vec<Clip4> = Vec::with_capacity(places.len());
    for mut place in places {
        while let Some(at) = joined
            .iter()
            .position(|&other| size(around(place, other)) <= size(place) + size(other))
        {
            place = around(place, joined.swap_remove(at));
        }
        joined.push(place);
    }
    if joined.len() > 6 {
        joined = joined.into_iter().reduce(around).into_iter().collect();
    }
    joined
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    pub(super) const SIZE: (u32, u32) = (1100, 700);

    pub(super) struct Desk {
        pub(super) dir: PathBuf,
        pub(super) board: Board,
        pub(super) now: Instant,
        pub(super) pixels: Vec<u32>,
        pub(super) size: (u32, u32),
        stride: u32,
    }

    impl Desk {
        pub(super) fn new(
            name: &str,
            notes: &[(&str, &str)],
            size: (u32, u32),
            scale: f32,
        ) -> Self {
            let dir = std::env::temp_dir().join(format!("board-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("widgets")).unwrap();
            for (i, (name, text)) in notes.iter().enumerate() {
                let path = dir.join(name);
                fs::write(&path, text).unwrap();
                let at = std::time::SystemTime::now() - Duration::from_secs(60 + i as u64);
                let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
                file.set_modified(at).unwrap();
            }
            let fonts = crate::fonts::bundled();
            let kept = Kept {
                pins: dir.join("pins.txt"),
                places: dir.join("places.txt"),
            };
            let board = Board::new(dir.clone(), kept, fonts, scale, size, ink::FRAME);
            Self {
                dir,
                board,
                now: Instant::now(),
                pixels: vec![0; (size.0 * size.1) as usize],
                size,
                stride: size.0,
            }
        }

        pub(super) fn draw(&mut self, age: u8) -> Vec<Clip4> {
            // A smaller board is drawn in the corner of the picture the first one had.
            let height = (self.pixels.len() / self.stride as usize) as u32;
            let mut canvas = Canvas::new(&mut self.pixels, self.stride, height);
            (canvas.width, canvas.height) = self.size;
            self.board.draw(&mut canvas, age, self.now)
        }

        /// Does what the window does with the board's wishes about files.
        pub(super) fn act(&mut self, ask: Option<Ask>) {
            let more = match ask {
                Some(Ask::Delete(name)) => {
                    let result = trash::delete(&self.dir, &name);
                    self.board.fell(&name, result, self.now)
                }
                Some(Ask::Restore(path)) => {
                    let result = trash::restore(&self.dir, &path);
                    self.board.stuck_back(&path, result, self.now);
                    None
                }
                _ => None,
            };
            if more.is_some() {
                self.act(more);
            }
        }

        pub(super) fn delete(&mut self, name: &str) {
            let slot = self.board.place_of(name).unwrap();
            let ask = self.board.take_down(slot, self.now);
            self.act(ask);
        }

        pub(super) fn names(&self) -> Vec<String> {
            let cards = &self.board.shelf.cards;
            cards.iter().map(|c| c.name.clone()).collect()
        }

        pub(super) fn wait(&mut self, millis: u64) {
            self.now += Duration::from_millis(millis);
        }

        pub(super) fn press(&mut self, key: Press) -> Option<Ask> {
            self.board.press(key, self.now)
        }

        /// Presses the button and lets go of it, as the window does.
        pub(super) fn click(&mut self, at: (f32, f32)) -> Option<Ask> {
            self.board.point(Some(at));
            self.board.hold(at, self.now);
            if self.board.let_go(self.now) {
                return None;
            }
            self.board.click(at, self.now)
        }

        fn save(&self, path: &str) {
            let file = fs::File::create(path).unwrap();
            let mut encoder = png::Encoder::new(file, self.size.0, self.size.1);
            encoder.set_color(png::ColorType::Rgb);
            let bytes: Vec<u8> = self
                .pixels
                .iter()
                .flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8])
                .collect();
            let mut writer = encoder.write_header().unwrap();
            writer.write_image_data(&bytes).unwrap();
        }
    }

    impl Drop for Desk {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    pub(super) const NOTES: [(&str, &str); 12] = [
        (
            "a.md",
            "---\ncolor: \"#fff39e\"\n---\n<span style=\"font-size: 20px\">**Today**</span>\n- reply to Lina\n- ~~back up photos~~\n- water the ==basil==\n",
        ),
        (
            "b.md",
            "---\ncolor: \"#d9f8d4\"\n---\n<span style=\"font-size: 20px\">**Trip to Lisbon**</span>\n- ~~book the train~~\n- renew <u>passport</u>\n- *pack light*\n",
        ),
        (
            "c.md",
            "---\ncolor: \"#ffd6e7\"\n---\n<span style=\"font-size: 20px\">**Groceries**</span>\n- eggs\n- lemons\n- good bread\n",
        ),
        (
            "d.md",
            "---\ncolor: \"#cfe8ff\"\n---\n<span style=\"font-size: 20px\">**Talk ideas**</span>\n- start with a demo\n- end with a joke\n",
        ),
        (
            "e.md",
            "---\ncolor: \"#ffd9b8\"\n---\n<span style=\"font-size: 20px\">**Books**</span>\n- *Dune*\n- *The Hobbit*\n",
        ),
        (
            "widgets/f.md",
            "---\ncolor: \"#e6d6ff\"\n---\n<span style=\"font-size: 20px\">**Wi-Fi**</span>\nask Sam for\nthe new code\n",
        ),
        (
            "g.md",
            "<span style=\"font-size: 20px\">**Gift for Mum**</span>\n- the blue scarf\n",
        ),
        ("h.md", "**Film night**\nFriday, 8 pm\n"),
        ("i.md", "**Bike**\n- fix the brake\n- new bell\n"),
        (
            "j.md",
            "---\ncolor: \"#cfe8ff\"\n---\n**Recipe**\n200 g flour\n2 eggs\npinch of salt\n",
        ),
        (
            "k.md",
            "**Call**\n- dentist\n- landlord\nA longer note, to see where the text stops when there is more of it than one card can show at once. It goes on for a while: about the landlord, the dentist, the bike, the brake, the bell and all the other things that nobody remembers without a note.\nAnd then the last line says pineapple.\n",
        ),
        ("l.md", "Done is better than perfect.\n"),
    ];

    pub(super) fn desk(name: &str) -> Desk {
        let mut desk = Desk::new(name, &NOTES, SIZE, 1.0);
        desk.draw(0);
        desk
    }

    pub(super) fn text(t: &str) -> Press {
        Press::Text(t.into())
    }

    #[test]
    fn typing_finds_notes_and_enter_opens_the_first() {
        let mut desk = desk("find");
        for c in ["e", "g", "g", "s"] {
            desk.press(text(c));
        }
        assert_eq!(desk.board.tally(), "2 of 12 notes");
        let open = |desk: &mut Desk, name: &str| {
            assert_eq!(desk.press(Press::Enter), None);
            assert!(desk.board.writes() && desk.board.is_written(name), "{name}");
            desk.press(Press::Escape);
            let command = Mods {
                command: true,
                ..Mods::default()
            };
            let asked = desk.board.stroke(Press::Enter, command, desk.now);
            assert_eq!(asked, Some(Ask::Open(desk.dir.join(name))));
        };
        open(&mut desk, "c.md");
        // The arrow keys go from one found note to the next.
        desk.press(Press::Right);
        open(&mut desk, "j.md");
        // Escape clears the search first, then closes.
        assert_eq!(desk.press(Press::Escape), None);
        assert_eq!(desk.board.tally(), "12 notes");
        assert_eq!(desk.press(Press::Escape), Some(Ask::Close));
    }

    #[test]
    fn a_search_without_a_match_opens_and_copies_nothing() {
        let mut desk = desk("nothing");
        desk.press(text("xylophone"));
        assert_eq!(desk.board.tally(), "Not found. Enter makes it a note");
        for key in [Press::Copy, Press::Pin, Press::Down, Press::Delete] {
            assert_eq!(desk.press(key), None);
        }
        desk.draw(1);
        desk.press(Press::BackWord);
        assert_eq!(desk.board.tally(), "12 notes");
    }

    #[test]
    fn found_words_are_ringed_even_far_down_in_a_note() {
        let mut desk = desk("rings");
        desk.press(text("pineapple"));
        desk.draw(1);
        let i = desk.board.order[desk.board.current.unwrap()];
        assert_eq!(desk.board.shelf.cards[i].name, "k.md");
        let sheet = desk.board.views[i].sheet.as_ref().unwrap();
        assert!(sheet.from > 0);
        assert_eq!(sheet.rings.len(), 1);
        // Without the search the note shows its beginning again.
        desk.press(Press::Escape);
        desk.draw(1);
        let i = desk.board.order[desk.board.place_of("k.md").unwrap()];
        let sheet = desk.board.views[i].sheet.as_ref().unwrap();
        assert_eq!((sheet.from, sheet.rings.len()), (0, 0));
    }

    #[test]
    fn a_full_board_brings_found_notes_to_the_front() {
        let mut desk = desk("front");
        assert!(desk.board.max_scroll() > 0.0);
        desk.press(text("perfect"));
        assert_eq!(desk.board.card(0).name, "l.md");
        assert_eq!(desk.board.current, Some(0));
        desk.press(Press::Escape);
        assert_eq!(desk.board.card(0).name, "a.md");
    }

    #[test]
    fn clicks_open_copy_and_pin() {
        let mut desk = desk("clicks");
        let middle = |c: Clip4| ((c.0 + c.2) as f32 / 2.0, (c.1 + c.3) as f32 / 2.0);
        let now = desk.now;
        let (x, y) = desk.board.corner(1);
        let at = ((x + 100) as f32, (y + 100) as f32);
        assert_eq!(desk.board.spot(at), Spot::Note(1));
        assert_eq!(desk.board.click(at, now), None);
        assert!(desk.board.is_written("b.md"));
        desk.press(Press::Escape);
        let window = middle(desk.board.button_of(1, 3));
        let asked = desk.board.click(window, now);
        assert_eq!(asked, Some(Ask::Open(desk.dir.join("b.md"))));
        let copy = middle(desk.board.button_of(1, 1));
        let Some(Ask::Copy(copied)) = desk.board.click(copy, now) else {
            panic!("copies");
        };
        assert_eq!(
            copied,
            "Trip to Lisbon\n- book the train\n- renew passport\n- pack light\n"
        );
        let pin = middle(desk.board.button_of(1, 2));
        assert_eq!(desk.board.click(pin, now), None);
        assert_eq!(desk.board.card(0).name, "b.md");
        assert!(desk.board.card(0).pinned);
        let close = middle(desk.board.close_place());
        assert_eq!(desk.board.click(close, now), Some(Ask::Close));
        assert_eq!(desk.board.spot((3.0, 300.0)), Spot::Frame);
        assert_eq!(desk.board.spot((500.0, 40.0)), Spot::Frame);
        // Pins outlive the board.
        desk.board.saver.flush_all();
        let pins = shelf::load_pins(&desk.dir.join("pins.txt"));
        assert_eq!(pins, BTreeSet::from(["b.md".to_string()]));
    }

    /// The button seemed to do nothing: all that said it worked was in the far corner.
    #[test]
    fn a_copied_note_says_so_itself() {
        let mut desk = desk("copied");
        let middle = |c: Clip4| ((c.0 + c.2) as f32 / 2.0, (c.1 + c.3) as f32 / 2.0);
        let (x, y) = desk.board.corner(2);
        let at = middle(desk.board.button_of(2, 1));
        desk.board.point(Some(at));
        assert_eq!(desk.board.hint(2), Some("Copy"));
        desk.draw(1);
        for worked in [true, false] {
            assert!(matches!(desk.board.click(at, desk.now), Some(Ask::Copy(_))));
            desk.board.copied(worked, desk.now);
            assert_eq!(desk.board.copied_here(2), Some(worked));
            assert_eq!(desk.board.copied_here(1), None);
            let pitch = desk.board.places.pitch;
            let drawn = desk.draw(1);
            let (cx, cy) = (x + pitch / 2, y + pitch / 2);
            let hit = |c: &Clip4| c.0 < cx && cx < c.2 && c.1 < cy && cy < c.3;
            assert!(drawn.iter().any(hit), "the note itself changes: {drawn:?}");
            desk.wait(1500);
            assert!(!desk.draw(1).is_empty());
            assert_eq!(desk.board.copied_here(2), None);
            assert_eq!(desk.board.next(), Next::Idle);
        }
    }

    #[test]
    fn a_deleted_note_falls_and_is_stuck_back() {
        let mut desk = desk("delete");
        let middle = |c: Clip4| ((c.0 + c.2) as f32 / 2.0, (c.1 + c.3) as f32 / 2.0);
        desk.draw(0);
        assert!(desk.board.tray.fallen.is_none(), "nothing on the tray yet");
        let before = desk.names();
        let cross = middle(desk.board.button_of(1, 0));
        desk.board.point(Some(cross));
        assert_eq!(desk.board.hint(1), Some("Take down"));
        let ask = desk.board.click(cross, desk.now);
        assert_eq!(ask, Some(Ask::Delete("b.md".into())));
        // The other half of a double click doesn't take down the next note.
        assert_eq!(desk.board.click(cross, desk.now), None);
        assert_eq!(desk.board.shelf.cards.len(), 11);
        desk.act(ask);
        assert!(!desk.dir.join("b.md").exists());
        desk.draw(1);
        assert_eq!(desk.board.falling.len(), 1);
        assert_eq!(desk.board.offer.as_ref().unwrap().0, "Trip to Lisbon");
        assert_eq!(desk.board.fallen_line(), "1 fallen note");
        desk.wait(1000);
        desk.draw(1);
        assert_eq!(desk.board.falling.len(), 0);
        assert_eq!(desk.board.tray.crumpled.len(), 1);
        assert!(matches!(desk.board.next(), Next::At(_)), "nothing moves");

        let back = middle(desk.board.tray.offer.unwrap().1);
        let ask = desk.board.click(back, desk.now);
        desk.act(ask);
        assert_eq!(desk.names(), before);
        assert_eq!(desk.board.current, Some(1));
        desk.draw(1);
        assert!(desk.board.tray.fallen.is_none());
        assert_eq!(desk.press(Press::Undo), None, "nothing left to undo");
    }

    #[test]
    fn undo_goes_back_one_note_at_a_time() {
        let mut desk = desk("undo");
        let before = desk.names();
        for name in ["c.md", "a.md", "widgets/f.md"] {
            desk.delete(name);
        }
        assert_eq!(desk.names().len(), 9);
        for left in [10, 11, 12] {
            let ask = desk.press(Press::Undo);
            desk.act(ask);
            assert_eq!(desk.names().len(), left);
        }
        assert_eq!(desk.names(), before);
        // Undo pressed while the file is still being moved happens right after.
        let ask = desk.board.take_down(0, desk.now);
        assert_eq!(desk.press(Press::Undo), None);
        desk.act(ask);
        assert_eq!(desk.names(), before);
    }

    #[test]
    fn deleting_while_searching_goes_on_to_the_next_note_found() {
        let mut desk = desk("found");
        desk.press(text("eggs"));
        assert_eq!(desk.board.found(), 2);
        for left in [1, 0] {
            assert!(desk.board.current.is_some());
            let ask = desk.press(Press::Delete);
            desk.act(ask);
            assert_eq!(desk.board.found(), left);
        }
        assert_eq!(desk.board.current, None);
        assert_eq!(desk.press(Press::Delete), None);
        assert_eq!(desk.board.shelf.cards.len(), 10);
    }

    #[test]
    fn a_note_that_cannot_be_deleted_stays() {
        let mut desk = desk("refused");
        let before = desk.names();
        let _ = desk.board.take_down(2, desk.now);
        assert_eq!(desk.names().len(), 11);
        // Reading the notes again meanwhile doesn't bring it back for a moment.
        desk.board.reload(desk.now);
        assert_eq!(desk.names().len(), 11);
        let refused = Err(std::io::Error::other("the app kept the note"));
        assert_eq!(desk.board.fell("c.md", refused, desk.now), None);
        assert_eq!(desk.names(), before);
        assert_eq!(desk.board.tally(), "Couldn't take it down");
        assert_eq!(desk.board.fallen_count(), 0);
    }

    #[test]
    fn the_fallen_notes_are_shown_and_go_back_one_by_one() {
        let mut desk = desk("fallen");
        desk.delete("a.md");
        desk.wait(5);
        desk.delete("widgets/f.md");
        // They are still there for a board opened later.
        let fonts = crate::fonts::bundled();
        let kept = desk.board.kept.clone();
        desk.board = Board::new(desk.dir.clone(), kept, fonts, 1.0, SIZE, ink::FRAME);
        desk.draw(0);
        assert_eq!(desk.press(Press::Undo), None);
        let place = desk.board.tray.fallen.expect("on the tray");
        let at = ((place.0 + 5) as f32, (place.1 + 5) as f32);
        assert_eq!(desk.board.click(at, desk.now), None);
        assert!(desk.board.fallen_view);
        assert_eq!(desk.board.shelf.cards.len(), 2);
        assert_eq!(desk.board.shelf.cards[1].days_left, Some(30));
        assert_eq!(desk.board.tally(), "2 fallen notes");
        // They can't be deleted, pinned or opened there.
        desk.press(Press::Home);
        assert_eq!(desk.press(Press::Delete), None);
        assert_eq!(desk.press(Press::Pin), None);
        assert_eq!(desk.board.shelf.cards.len(), 2);
        let ask = desk.press(Press::Enter);
        desk.act(ask);
        assert!(desk.dir.join("widgets/f.md").exists());
        assert!(desk.board.fallen_view, "one is left");
        desk.press(Press::Home);
        let ask = desk.press(Press::Enter);
        desk.act(ask);
        assert!(
            !desk.board.fallen_view,
            "back to the board after the last one"
        );
        assert_eq!(desk.board.shelf.cards.len(), 12);
        // Escape leaves the fallen notes before it closes the board.
        desk.delete("a.md");
        desk.board.show_fallen(true, desk.now);
        assert_eq!(desk.press(Press::Escape), None);
        assert!(!desk.board.fallen_view);
        assert_eq!(desk.press(Press::Escape), Some(Ask::Close));
    }

    #[test]
    fn titles_on_the_tray_are_short() {
        assert_eq!(title("\n  - eggs\nmilk"), "eggs");
        assert_eq!(title("  "), "A note");
        assert_eq!(title(&"é".repeat(40)), format!("{}…", "é".repeat(22)));
        assert_eq!(title(&"é".repeat(22)), "é".repeat(22));
    }

    #[test]
    fn pasting_sticks_up_a_note_with_exactly_that_text() {
        let mut desk = desk("paste");
        let now = desk.now;
        desk.press(text("eggs"));
        let copied = "# not a *title*\n<b>just</b> text & more";
        desk.board.stick(Some(copied.into()), now);
        assert_eq!(desk.board.tally(), "Stuck!");
        let slot = desk.board.current.unwrap();
        assert_eq!(desk.board.card(slot).doc.text, copied);
        let path = desk.board.card(slot).path.clone();
        assert_eq!(path.parent(), Some(desk.dir.as_path()));
        let (text, _) = storage::load(&path).unwrap();
        assert_eq!(crate::format::parse(&text).text, copied);
        // Nothing worth a note makes no note.
        for text in [
            None,
            Some(" \n".to_string()),
            Some("x".repeat((1 << 20) + 1)),
        ] {
            desk.board.stick(text, now);
        }
        assert_eq!(storage::list_notes(&desk.dir).len(), 12);
    }

    #[test]
    fn notes_changed_elsewhere_show_after_a_reload() {
        let mut desk = desk("reload");
        fs::write(desk.dir.join("c.md"), "oat milk").unwrap();
        fs::remove_file(desk.dir.join("d.md")).unwrap();
        let now = desk.now;
        desk.board.reload(now);
        assert_eq!(desk.board.tally(), "11 notes");
        assert_eq!(desk.board.card(0).doc.text, "oat milk");
        assert!(desk.board.views[0].sheet.is_none(), "drawn again");
        assert!(desk.board.views[1].sheet.is_some(), "kept");
        // One that went away while the board was open doesn't open as an empty note.
        fs::remove_file(desk.dir.join("c.md")).unwrap();
        desk.press(Press::Home);
        assert_eq!(desk.press(Press::Enter), None);
        assert_eq!(desk.board.tally(), "That note is gone");
        assert_eq!(desk.board.shelf.cards.len(), 10);
    }

    #[test]
    fn arrows_reach_every_note_and_scroll_to_it() {
        let mut desk = desk("arrows");
        desk.board.calm = true;
        for _ in 0..30 {
            desk.press(Press::Right);
            let (_, y) = desk.board.corner(desk.board.current.unwrap());
            let wall = desk.board.places.wall;
            assert!(y >= wall.1 && y + desk.board.places.pitch <= wall.3);
        }
        assert_eq!(desk.board.current, Some(11));
        desk.press(Press::Home);
        assert_eq!(desk.board.current, Some(0));
        for _ in 0..12 {
            desk.press(Press::Down);
        }
        assert_eq!(desk.board.current.unwrap() / columns(&desk), 11 / 4);
        desk.press(Press::End);
        assert_eq!(desk.board.current, Some(11));
    }

    #[test]
    fn nothing_runs_when_nothing_moves() {
        let mut desk = desk("idle");
        assert_eq!(desk.board.next(), Next::Idle);
        assert!(desk.draw(1).is_empty());
        desk.press(text("eggs"));
        assert_eq!(desk.board.next(), Next::Frame);
        for _ in 0..3 {
            desk.wait(100);
            desk.draw(1);
        }
        assert_eq!(desk.board.next(), Next::Idle);
        // A message goes away by itself, once.
        desk.board.say("Pinned", desk.now);
        desk.draw(1);
        assert_eq!(desk.board.next(), Next::At(desk.now + MESSAGE));
        desk.wait(2000);
        assert!(!desk.draw(1).is_empty());
        assert_eq!(desk.board.next(), Next::Idle);
    }

    #[test]
    fn less_motion_means_no_motion() {
        let mut desk = desk("calm");
        desk.board.calm = true;
        desk.press(text("eggs"));
        desk.board.scroll_by(200.0, true);
        desk.board.stick(Some("hello".into()), desk.now);
        assert!(!matches!(desk.board.next(), Next::Frame));
    }

    /// Whatever happens, drawing only what changed gives the same picture as drawing it all.
    #[test]
    fn drawing_only_the_changes_draws_the_same_picture() {
        for scale in [1.0, 1.25] {
            let mut desk = Desk::new(&format!("same-{scale}"), &NOTES, SIZE, scale);
            let mut seed = 7u32;
            let mut dice = |n: u32| {
                seed = ink::scatter(seed as i32, 1, 2);
                seed % n
            };
            // Two buffers in turn, as a window system gives them.
            let mut buffers = [desk.pixels.clone(), desk.pixels.clone()];
            for step in 0..240u32 {
                let at = (dice(SIZE.0) as f32, dice(SIZE.1) as f32);
                match dice(26) {
                    // Writes somewhere, or uses the tools there.
                    20 | 21 => {
                        let ask = desk.click(at);
                        if !matches!(ask, Some(Ask::Close)) {
                            desk.act(ask);
                        }
                    }
                    22 => drop(desk.press(Press::New)),
                    23 => drop(desk.press(text("new words "))),
                    24 => drop(desk.press(Press::SelectAll)),
                    25 => drop(desk.press(Press::Enter)),
                    0 => drop(desk.press(text(["e", "g", " ", "o"][dice(4) as usize]))),
                    1 => drop(desk.press(Press::Backspace)),
                    2 => desk.board.point(Some(at)),
                    3 => desk.board.scroll_by(dice(600) as f32 - 300.0, dice(2) == 0),
                    4 => drop(desk.press(Press::Right)),
                    5 => drop(desk.press(Press::Pin)),
                    6 => desk.board.point(None),
                    7 => drop(desk.press(Press::Escape)),
                    8 if desk.board.order.len() > 3 => {
                        let ask = desk.press(Press::Delete);
                        desk.act(ask);
                    }
                    9 => {
                        let ask = desk.press(Press::Undo);
                        desk.act(ask);
                    }
                    10 => desk.board.show_fallen(!desk.board.fallen_view, desk.now),
                    14 | 15 => {
                        // Takes hold of a note or its edge, and maybe doesn't let go at once.
                        desk.board.hold(at, desk.now);
                    }
                    16 | 17 => desk.board.point(Some(at)),
                    18 => _ = desk.board.let_go(desk.now),
                    11..=13 => {
                        // Pulled a little, or all at once.
                        let near = |v: u32, by: u32, most: u32| (v + by).clamp(330, most + 30) - 30;
                        desk.size = if dice(3) > 0 {
                            let (w, h) = desk.size;
                            (near(w, dice(60), SIZE.0), near(h, dice(60), SIZE.1))
                        } else {
                            (300 + dice(SIZE.0 - 299), 200 + dice(SIZE.1 - 199))
                        };
                        desk.board.resize(desk.size, scale);
                    }
                    _ => {
                        desk.press(Press::Copy);
                        desk.board.copied(dice(3) > 0, desk.now);
                    }
                }
                desk.wait(dice(90) as u64);
                let turn = (step % 2) as usize;
                desk.pixels = std::mem::take(&mut buffers[turn]);
                let drawn = desk.draw(if step < 2 { 0 } else { 2 });
                let mut whole = vec![0; desk.pixels.len()];
                let mut canvas = Canvas::new(&mut whole, SIZE.0, SIZE.1);
                (canvas.width, canvas.height) = desk.size;
                let all = (0, 0, desk.size.0 as i32, desk.size.1 as i32);
                let top = desk.board.places.top;
                desk.board.frame.draw(&mut canvas, clip(all), top);
                desk.board.paint(&mut canvas, &[all], false);
                let on_board = |i: &usize| {
                    let (x, y) = (i % SIZE.0 as usize, i / SIZE.0 as usize);
                    x < desk.size.0 as usize && y < desk.size.1 as usize
                };
                let mut there = (0..whole.len()).filter(on_board);
                let wrong = there.find(|&i| whole[i] != desk.pixels[i]);
                let wrong = wrong.map(|i| (i % SIZE.0 as usize, i / SIZE.0 as usize));
                assert_eq!(wrong, None, "step {step}, scale {scale}, drew {drawn:?}");
                // A frame that drew nothing isn't shown, so the buffers don't change places.
                buffers[turn] = std::mem::take(&mut desk.pixels);
                if drawn.is_empty() {
                    buffers.swap(0, 1);
                }
            }
        }
    }

    #[test]
    fn places_to_draw_are_taken_apart_without_losing_any() {
        let mut seed = 3u32;
        let mut dice = |n: i32| {
            seed = ink::scatter(seed as i32, 2, 8);
            (seed % n as u32) as i32
        };
        for _ in 0..300 {
            let places: Vec<Clip4> = (0..1 + dice(7))
                .map(|_| {
                    let (x, y) = (dice(30), dice(30));
                    (x, y, x + 1 + dice(20), y + 1 + dice(20))
                })
                .collect();
            let mut times = [0i32; 50 * 50];
            for (x0, y0, x1, y1) in apart(&places) {
                for y in y0..y1 {
                    for x in x0..x1 {
                        times[(y * 50 + x) as usize] += 1;
                    }
                }
            }
            for (at, &drawn) in (0..).zip(&times) {
                let (x, y) = (at % 50, at / 50);
                let wanted = |p: &Clip4| x >= p.0 && x < p.2 && y >= p.1 && y < p.3;
                assert_eq!(drawn, i32::from(places.iter().any(wanted)), "{places:?}");
            }
        }
    }

    /// Pulls the note `name` by its curled corner, in small steps.
    pub(super) fn pull(desk: &mut Desk, name: &str, by: (i32, i32)) {
        let at = curl(desk, name);
        assert!(desk.board.hold(at, desk.now));
        for step in 1..=10 {
            let far = |by: i32| (by * step / 10) as f32;
            desk.board.point(Some((at.0 + far(by.0), at.1 + far(by.1))));
            desk.wait(4);
            desk.draw(1);
        }
    }

    fn columns(desk: &Desk) -> usize {
        desk.board.hung.iter().filter(|place| place.y == 0).count()
    }

    pub(super) fn curl(desk: &Desk, name: &str) -> (f32, f32) {
        let slot = desk.board.place_of(name).unwrap();
        let ((x, y), cut) = (desk.board.corner(slot), desk.board.cut(slot));
        (
            (x + cut.margin + cut.paper.0 - 9) as f32,
            (y + cut.margin + cut.paper.1 - 9) as f32,
        )
    }

    pub(super) fn hung(desk: &Desk, name: &str) -> Rect {
        desk.board.hung[desk.board.place_of(name).unwrap()]
    }

    #[test]
    fn a_note_is_resized_by_its_corner_and_stays_that_way() {
        let mut desk = desk("size");
        desk.press(Press::Home);
        let (old, next) = (hung(&desk, "b.md"), hung(&desk, "c.md"));
        assert_eq!(desk.board.cursor(curl(&desk, "b.md")), Cursor::Falling);
        pull(&mut desk, "b.md", (123, 77));
        let new = hung(&desk, "b.md");
        assert_eq!((new.x, new.y), (old.x, old.y));
        assert_eq!((new.w, new.h), (old.w + 123, old.h + 77));
        assert_ne!(hung(&desk, "c.md"), next, "it makes room");
        assert_eq!(hung(&desk, "a.md").x, 0);
        // The current note is still the same one, wherever that is now.
        assert_eq!(desk.board.current_name().as_deref(), Some("a.md"));
        assert_eq!(desk.board.next(), Next::Frame, "the others glide");
        // Letting go is no click.
        assert!(desk.board.let_go(desk.now));
        assert!(!desk.board.holds());
        desk.wait(500);
        desk.draw(1);
        assert_eq!(desk.board.next(), Next::Idle);
        // The next board has it the same way.
        desk.board.saver.flush_all();
        let (fonts, kept) = (crate::fonts::bundled(), desk.board.kept.clone());
        desk.board = Board::new(desk.dir.clone(), kept, fonts, 1.0, SIZE, ink::FRAME);
        desk.draw(0);
        assert_eq!(hung(&desk, "b.md"), new);
        // And so it does after a stay in the tray.
        desk.delete("b.md");
        desk.wait(700);
        desk.draw(1);
        let ask = desk.press(Press::Undo);
        desk.act(ask);
        assert_eq!(hung(&desk, "b.md"), new);
        // Escape undoes a pull that goes on.
        pull(&mut desk, "b.md", (-90, -40));
        assert_eq!(hung(&desk, "b.md").w, new.w - 90);
        assert_eq!(desk.press(Press::Escape), None);
        assert_eq!(hung(&desk, "b.md"), new);
        assert!(!desk.board.let_go(desk.now));
        // Twice on the corner, and it is in line again.
        desk.wait(1000);
        for _ in 0..2 {
            assert!(desk.board.hold(curl(&desk, "b.md"), desk.now));
            desk.wait(80);
            assert!(desk.board.let_go(desk.now), "no click either");
        }
        assert_eq!(hung(&desk, "b.md"), old);
        assert_eq!(hung(&desk, "c.md"), next);
        assert!(desk.board.puts.is_empty());
    }

    #[test]
    fn a_note_is_moved_by_its_paper_and_the_others_make_room() {
        let mut desk = desk("move");
        let before = hung(&desk, "a.md");
        let (x, y) = desk.board.corner(0);
        let at = ((x + 100) as f32, (y + 100) as f32);
        // A click with a hand that isn't quite still opens it.
        assert!(desk.board.hold(at, desk.now));
        desk.board.point(Some((at.0 + 3.0, at.1 - 2.0)));
        desk.draw(1);
        assert!(!desk.board.let_go(desk.now));
        assert_eq!(hung(&desk, "a.md"), before);
        assert!(desk.board.hold(at, desk.now));
        desk.board.point(Some((at.0 + 400.0, at.1 + 60.0)));
        desk.draw(1);
        assert_eq!(desk.board.cursor(at), Cursor::Grab);
        let place = hung(&desk, "a.md");
        assert_eq!((place.x, place.y), (before.x + 400, before.y + 60));
        assert_eq!(hung(&desk, "b.md").x, 0, "the next one takes its place");
        // Far beyond the edges it stays on the board.
        desk.board.point(Some((9000.0, -9000.0)));
        desk.draw(1);
        assert_eq!(hung(&desk, "a.md").y, 0);
        assert!(desk.board.let_go(desk.now));
        // While the notes are sorted for a search, or fallen, they aren't moved.
        desk.press(text("perfect"));
        assert!(desk.board.mixed);
        let (x, y) = desk.board.corner(0);
        assert!(
            !desk
                .board
                .hold(((x + 100) as f32, (y + 100) as f32), desk.now)
        );
    }

    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    #[test]
    fn as_high_as_it_wants_to_be_the_board_never_scrolls() {
        for scale in [1.0, 1.25, 1.5, 1.7] {
            let mut desk = Desk::new("own", &NOTES, (2560, 1), scale);
            desk.draw(0);
            for y in [0.0, 199.7, 476.0, 481.3] {
                let put = Put {
                    x: 847.2,
                    y,
                    w: 256.0,
                    h: 256.0,
                };
                desk.board.puts.insert("a.md".into(), put);
                desk.board.arrange();
                desk.size.1 = desk.board.full_height(2560);
                desk.board.resize(desk.size, scale);
                assert_eq!(desk.board.max_scroll(), 0.0, "{scale} {y}");
            }
        }
    }

    #[test]
    fn the_board_moves_along_with_a_held_note_but_not_past_its_end() {
        let mut desk = desk("along");
        desk.size.1 = 500;
        desk.board.resize(desk.size, 1.0);
        for resized in [false, true] {
            let slot = desk.board.place_of("a.md").unwrap();
            let (x, y) = desk.board.corner(slot);
            let at = if resized {
                curl(&desk, "a.md")
            } else {
                ((x + 100) as f32, (y + 100) as f32)
            };
            assert!(desk.board.hold(at, desk.now));
            // Far below the board, for a long time.
            desk.board.point(Some((at.0, 5000.0)));
            for _ in 0..400 {
                desk.wait(16);
                desk.draw(1);
                let slot = desk.board.place_of("a.md").unwrap();
                let place = desk.board.hung[slot];
                let seen = place.y as f32 - desk.board.scroll;
                let wall = desk.board.places.wall;
                assert!(seen < (wall.3 - wall.1) as f32 && seen + place.h as f32 > 0.0);
            }
            assert_eq!(desk.board.push(), 0.0, "there is an end to it");
            let place = hung(&desk, "a.md");
            if resized {
                assert_eq!(place.h, wall::MOST.1 as i32 + GAP as i32);
            } else {
                let others = desk.board.hung.iter().filter(|other| **other != place);
                let end = others.map(|other| other.y + other.h).max().unwrap();
                assert!(place.y <= end + place.h);
            }
            desk.board.let_go(desk.now);
            desk.wait(1000);
            desk.draw(1);
            desk.press(Press::Home);
            assert!(desk.board.puts.remove("a.md").is_some());
            desk.board.arrange();
            desk.wait(1000);
            desk.draw(1);
        }
    }

    #[test]
    fn a_note_pulled_past_the_end_of_the_board_grows_slowly() {
        let mut desk = desk("slowly");
        desk.size.1 = 500;
        desk.board.resize(desk.size, 1.0);
        let at = curl(&desk, "a.md");
        assert!(desk.board.hold(at, desk.now));
        desk.board.point(Some((at.0, 5000.0)));
        desk.wait(16);
        desk.draw(1);
        let before = hung(&desk, "a.md").h;
        for _ in 0..60 {
            desk.wait(16);
            desk.draw(1);
        }
        let grown = hung(&desk, "a.md").h - before;
        assert!((300..=420).contains(&grown), "{grown} in a second");
    }

    #[test]
    fn a_narrower_board_shows_moved_notes_too_and_forgets_nothing() {
        let mut desk = desk("narrow");
        pull(&mut desk, "d.md", (-60, 200));
        desk.board.let_go(desk.now);
        let place = hung(&desk, "d.md");
        for (w, h) in [(600, 700), (330, 300), (1100, 700)] {
            desk.size = (w, h);
            desk.board.resize(desk.size, 1.0);
            desk.wait(300);
            desk.draw(1);
            let room = desk.board.room(w as i32);
            let here = hung(&desk, "d.md");
            assert!(here.x >= 0 && here.x + here.w <= room.max(here.w));
        }
        assert_eq!(hung(&desk, "d.md"), place);
    }

    #[test]
    fn arrows_go_by_where_the_notes_are() {
        let mut desk = desk("around");
        desk.board.calm = true;
        pull(&mut desk, "a.md", (0, 300));
        desk.board.let_go(desk.now);
        let mut seen = BTreeSet::new();
        desk.press(Press::Home);
        for _ in 0..12 {
            seen.insert(desk.board.current_name());
            desk.press(Press::Right);
        }
        assert_eq!(seen.len(), 12);
        // Down and up, and never stuck before the end.
        desk.press(Press::Home);
        for _ in 0..12 {
            desk.press(Press::Down);
        }
        let last = desk.board.hung[desk.board.current.unwrap()];
        assert!(last.y + last.h + 20 >= desk.board.high);
        for _ in 0..12 {
            desk.press(Press::Up);
        }
        assert_eq!(desk.board.hung[desk.board.current.unwrap()].y, 0);
    }

    /// How long a frame takes while a note is resized, on a large screen.
    /// `cargo test --release -- --ignored --nocapture note_times`
    #[test]
    #[ignore = "measures"]
    fn note_times() {
        const SCREEN: (u32, u32) = (2560, 1500);
        let long = "All the words of a long note, one after the other. ".repeat(400);
        for (count, what) in [(12, "short"), (500, "short"), (60, "long")] {
            let names: Vec<String> = (0..count).map(|i| format!("{i}.md")).collect();
            let notes = names.iter().zip(NOTES.iter().cycle());
            let mut notes: Vec<(&str, &str)> =
                notes.map(|(n, note)| (n.as_str(), note.1)).collect();
            if what == "long" {
                notes[1].1 = &long;
            }
            for (how, reach) in [("corner", (900.0, 700.0)), ("moving", (1500.0, 800.0))] {
                // The best of a few rounds for each step, or other programs are measured too.
                let mut times = vec![Duration::MAX; 240];
                for _ in 0..4 {
                    let mut desk = Desk::new("times", &notes, SCREEN, 1.25);
                    desk.draw(0);
                    let mut at = curl(&desk, "1.md");
                    if how == "moving" {
                        at = (at.0 - 100.0, at.1 - 100.0);
                    }
                    assert!(desk.board.hold(at, desk.now));
                    for (step, best) in times.iter_mut().enumerate() {
                        let far = 0.5 - (step as f32 / 120.0 * std::f32::consts::TAU).cos() * 0.5;
                        desk.wait(4);
                        let now = Instant::now();
                        desk.board
                            .point(Some((at.0 + reach.0 * far, at.1 + reach.1 * far)));
                        desk.draw(1);
                        *best = now.elapsed().min(*best);
                    }
                }
                times.sort();
                println!(
                    "{count} notes, {what}, {how}: median {:?}, 95 % under {:?}, slowest {:?}",
                    times[120], times[228], times[239]
                );
            }
        }
    }

    /// Pulling an edge must not move the notes about, nor draw them again.
    #[test]
    fn notes_stay_where_they_are_while_the_board_is_resized() {
        let mut desk = desk("resize");
        let serials = |desk: &Desk| -> Vec<u64> {
            let sheets = desk.board.views.iter().flat_map(|v| &v.sheet);
            sheets.map(|s| s.serial).collect()
        };
        desk.size = (1060, 700);
        desk.board.resize(desk.size, 1.0);
        desk.wait(300);
        desk.draw(1);
        let (before, first) = (serials(&desk), desk.board.corner(5));
        for (w, h) in [(1059, 699), (1000, 690), (1030, 650), (1060, 700)] {
            desk.size = (w, h);
            desk.board.resize(desk.size, 1.0);
            assert_eq!(desk.board.corner(5), first);
            assert_eq!(desk.board.next(), Next::Idle, "nothing glides");
            let drawn = desk.draw(1);
            let size = |c: &Clip4| (c.2 - c.0) as i64 * (c.3 - c.1) as i64;
            let area: i64 = drawn.iter().map(size).sum();
            assert!(area < (w * h) as i64 / 2, "{w}x{h} drew {drawn:?}");
        }
        assert_eq!(serials(&desk), before);
        // One column less: the notes glide from where they were to their new places, and turning
        // back halfway goes on from there.
        let shown = |desk: &Desk| {
            let i = desk.board.order[3];
            let (x, y) = desk.board.corner(3);
            let (dx, dy) = desk.board.views[i].on_the_way(desk.now);
            (x + dx, y + dy)
        };
        let at = shown(&desk);
        desk.board.resize((700, 700), 1.0);
        assert_eq!(columns(&desk), 2);
        assert_eq!(shown(&desk), at);
        desk.wait(60);
        desk.size = (700, 700);
        desk.draw(1);
        let halfway = shown(&desk);
        assert_ne!(halfway, at);
        desk.board.resize((1060, 700), 1.0);
        assert_eq!(shown(&desk), halfway);
        desk.size = (1060, 700);
        desk.wait(300);
        desk.draw(1);
        assert_eq!(shown(&desk), at);
    }

    #[test]
    fn any_size_can_be_drawn() {
        let mut desk = desk("sizes");
        desk.press(text("eggs"));
        for size in [(1, 1), (60, 40), (200, 2000), (420, 380), (3000, 90)] {
            for scale in [0.5, 1.0, 3.0] {
                (desk.size, desk.stride) = (size, size.0);
                desk.pixels = vec![0; (size.0 * size.1) as usize];
                desk.board.resize(size, scale);
                desk.draw(0);
                desk.board
                    .point(Some((size.0 as f32 / 2.0, size.1 as f32 / 2.0)));
                desk.press(Press::Down);
                desk.draw(1);
            }
        }
    }

    /// Draws the board to files, to look at, and says how long everything takes:
    /// `BOARD_PNG=<folder> cargo test --release -- --ignored --nocapture draw_to_files`
    /// How long a frame takes while the edges are pulled, on a large screen.
    /// `cargo test --release -- --ignored --nocapture resizing_times`
    #[test]
    #[ignore = "measures"]
    fn resizing_times() {
        const SCREEN: (u32, u32) = (2560, 1500);
        for count in [12, 500] {
            let names: Vec<String> = (0..count).map(|i| format!("{i}.md")).collect();
            let notes = names.iter().zip(NOTES.iter().cycle());
            let notes: Vec<(&str, &str)> = notes.map(|(n, note)| (n.as_str(), note.1)).collect();
            for (what, wide, high) in [("side", 1, 0), ("bottom", 0, 1), ("corner", 1, 1)] {
                let mut desk = Desk::new("times", &notes, SCREEN, 1.25);
                desk.draw(0);
                let mut times = Vec::new();
                for step in 0..480 {
                    // There and back, quickly, on a screen that shows 240 pictures a second.
                    let far = (step as f32 / 240.0 * std::f32::consts::TAU).cos() * 0.5 + 0.5;
                    let cut =
                        |full: u32, on: u32| full - on * ((1.0 - far) * full as f32 * 0.6) as u32;
                    desk.size = (cut(SCREEN.0, wide), cut(SCREEN.1, high));
                    desk.wait(4);
                    let at = Instant::now();
                    desk.board.resize(desk.size, 1.25);
                    desk.draw(1);
                    times.push(at.elapsed());
                }
                times.sort();
                println!(
                    "{count} notes, {what}: median {:?}, 95 % under {:?}, slowest {:?}",
                    times[240], times[456], times[479]
                );
            }
        }
    }

    #[test]
    #[ignore = "writes pictures to look at"]
    fn draw_to_files() {
        let folder = std::env::var("BOARD_PNG").expect("BOARD_PNG=<folder>");
        let mut desk = Desk::new("files", &NOTES, (2560, 1150), 1.25);
        desk.board.set_pin_for_test("a.md");
        desk.board.set_pin_for_test("b.md");
        desk.wait(5000);
        let at = Instant::now();
        desk.draw(0);
        println!("first frame {:?}", at.elapsed());
        desk.save(&format!("{folder}/1.png"));
        desk.board.point(Some((950.0, 300.0)));
        desk.draw(1);
        desk.save(&format!("{folder}/2.png"));
        let copy = desk.board.button_of(1, 1);
        let copy = ((copy.0 + 8) as f32, (copy.1 + 8) as f32);
        desk.board.point(Some(copy));
        desk.draw(1);
        desk.save(&format!("{folder}/2-hint.png"));
        desk.board.click(copy, desk.now);
        desk.board.copied(true, desk.now);
        desk.wait(150);
        desk.draw(1);
        desk.save(&format!("{folder}/2-copied.png"));
        desk.wait(1500);
        desk.board.point(None);
        for c in "eggs".chars() {
            let at = Instant::now();
            desk.press(Press::Text(c.to_string()));
            desk.draw(1);
            println!("typed {c}: {:?}", at.elapsed());
        }
        desk.wait(500);
        desk.draw(1);
        desk.save(&format!("{folder}/3.png"));
        desk.press(Press::Escape);
        desk.press(Press::Text("pineapple".into()));
        desk.wait(500);
        desk.draw(1);
        desk.save(&format!("{folder}/4.png"));
        desk.press(Press::Escape);
        desk.wait(500);
        desk.draw(1);
        for name in ["a.md", "e.md"] {
            desk.delete(name);
            desk.wait(700);
            desk.draw(1);
        }
        desk.delete("i.md");
        desk.board.current = None;
        let mut times = Vec::new();
        for step in 0..14 {
            let at = Instant::now();
            desk.draw(1);
            times.push(at.elapsed());
            desk.save(&format!("{folder}/fall-{step:02}.png"));
            desk.wait(40);
        }
        println!("falling frames {times:?}");
        for _ in 0..6 {
            let ask = desk.press(Press::Undo);
            desk.act(ask);
            desk.wait(700);
            desk.draw(1);
            desk.delete("c.md");
            let mut times = Vec::new();
            for _ in 0..140 {
                let at = Instant::now();
                desk.draw(1);
                times.push(at.elapsed());
                desk.wait(4);
            }
            let first = times.remove(0);
            times.sort();
            println!(
                "a fall: first {first:?}, median {:?}, slowest {:?}",
                times[69], times[138]
            );
        }
        desk.draw(1);
        desk.board.point(Some((950.0, 300.0)));
        desk.draw(1);
        desk.save(&format!("{folder}/7.png"));
        desk.board.point(None);
        desk.board.show_fallen(true, desk.now);
        desk.wait(500);
        desk.draw(1);
        desk.save(&format!("{folder}/8.png"));
        let mut empty = Desk::new("none", &[], (1180, 760), 1.0);
        empty.draw(0);
        empty.save(&format!("{folder}/5.png"));
        let names: Vec<String> = (0..500).map(|i| format!("{i}.md")).collect();
        let many: Vec<(&str, &str)> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.as_str(), NOTES[i % 12].1))
            .collect();
        let mut many = Desk::new("lots", &many, (2560, 1150), 1.25);
        let at = Instant::now();
        many.draw(0);
        println!("500 notes, first frame {:?}", at.elapsed());
        let mut times = Vec::new();
        for i in 0..400 {
            many.board
                .scroll_by(if i < 200 { 60.0 } else { -60.0 }, false);
            many.wait(4);
            let at = Instant::now();
            many.draw(1);
            times.push(at.elapsed());
        }
        times.sort();
        println!(
            "scroll frame: median {:?}, slowest {:?}",
            times[200], times[399]
        );
        many.board.scroll_by(137.0, false);
        many.draw(1);
        many.save(&format!("{folder}/6.png"));
        for c in "eggs".chars() {
            let at = Instant::now();
            many.press(Press::Text(c.to_string()));
            many.draw(1);
            println!("500 notes, typed {c}: {:?}", at.elapsed());
        }
        let mut times = Vec::new();
        for _ in 0..25 {
            many.wait(4);
            let at = Instant::now();
            many.draw(1);
            times.push(at.elapsed());
        }
        times.sort();
        println!(
            "fade frame: median {:?}, slowest {:?}",
            times[12], times[24]
        );
    }

    impl Board {
        fn set_pin_for_test(&mut self, name: &str) {
            let slot = self.place_of(name).unwrap();
            self.toggle_pin(slot, Instant::now());
        }
    }
}
