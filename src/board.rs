//! The board: every note on one blackboard. This is what it knows, what it does with keys and
//! clicks, and how it draws. The window it shows in is elsewhere (`board_window`), so all of
//! this is tested without a screen.
//!
//! What makes it fast: a note is drawn once, as a finished picture, and from then on only
//! copied. Each frame lists what is on screen and compares that with the frame before; only
//! the places that changed are drawn again. When nothing moves, nothing runs.

use crate::format::Doc;
use crate::ink::{self, BOARD, CHALK, Frame, INK, Paper, Pen, Picture, YELLOW_CHALK};
use crate::layout;
use crate::note::Note;
use crate::render::{Canvas, Clip};
use crate::shelf::{self, Card, Shelf};
use crate::storage::{self, Expect, Saver, Written};
use crate::toolbar;
use cosmic_text::{Attrs, Buffer, Color, Edit, Family, FontSystem, Metrics, Shaping, SwashCache};
use std::collections::{BTreeSet, HashMap};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

const CHALK_FONT: &str = "Kalam";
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

/// How lit a note is that the search didn't find, out of 256.
const FADED: f32 = 42.0;
const LIT: f32 = 256.0;
const FADE: Duration = Duration::from_millis(110);
const STICK: Duration = Duration::from_millis(260);
const MESSAGE: Duration = Duration::from_millis(1800);
/// The most threads that draw notes at the same time.
const ARTISTS: usize = 6;
/// The most of a note's text that is laid out for its card, in bytes. Far more than fits.
const EXCERPT: usize = 3000;
/// The longest text that Ctrl+V turns into a note.
const LONGEST_PASTE: usize = 1 << 20;

/// What the board wants done that it can't do itself.
#[derive(Debug, PartialEq)]
pub enum Ask {
    /// Open this note in its own window.
    Open(PathBuf),
    /// Open a new, empty note.
    New,
    Copy(String),
    /// Read the clipboard and hand its text to `stick`.
    Paste,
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
    New,
}

/// What is under the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Spot {
    /// The frame or the empty top of the board: a window is moved by it.
    Frame,
    Close,
    /// A note, by its place in the order shown.
    Note(usize),
    PinButton(usize),
    CopyButton(usize),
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
    /// Goes up with every drawing made, so a changed picture is noticed.
    serial: u64,
    /// The note has a character none of the fonts have.
    missing_glyphs: bool,
    note: Note,
    /// Where in the note's text the part that was laid out starts.
    from: usize,
    /// The search the rings belong to, and the rings, from the picture's corner.
    marked: String,
    rings: Vec<[f32; 4]>,
}

/// What a note is drawn with. Several can draw at the same time.
struct Artist {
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

/// How large notes are drawn.
#[derive(Clone, Copy)]
struct Cut {
    scale: f32,
    card: i32,
    margin: i32,
    pitch: i32,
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
        let side = self.card as f32;
        (
            (side - 2.0 * TEXT_SIDE * self.scale).max(1.0),
            (side - (TEXT_TOP + TEXT_BOTTOM) * self.scale).max(1.0),
        )
    }
}

impl Sheet {
    /// The boxes around `found` (places in the note's text) that are in view.
    fn boxes(&mut self, found: &[Range<usize>], cut: Cut) -> Vec<[f32; 4]> {
        let (left, top) = cut.text_at();
        let room = cut.text_room().1;
        let mut boxes = Vec::new();
        let from = self.from;
        self.note.editor().with_buffer(|buffer| {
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
            Some(sheet) if sheet.from == 0 => sheet,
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

    /// Draws `card`, with its text starting at byte `from`.
    fn draw(&mut self, card: &Card, from: usize, cut: Cut) -> Sheet {
        let s = cut.scale;
        let (margin, side, square) = (cut.margin as f32, cut.pitch, cut.card as f32);
        let mut pixels = vec![BOARD; (side * side) as usize];
        let mut canvas = Canvas {
            pixels: &mut pixels,
            width: side as u32,
            height: side as u32,
        };
        let full = canvas.full();
        let mut hasher = DefaultHasher::new();
        card.name.hash(&mut hasher);
        let color = card.doc.color.unwrap_or(toolbar::DEFAULT_NOTE);
        let paper = Paper::new(margin, margin, square, s, color, hasher.finish() as u32);
        paper.draw(&mut self.pen, &mut canvas, full);

        let doc = card.doc.part(from, EXCERPT);
        let size = TEXT_SIZE * s;
        let metrics = Metrics::new(size, (size * LINE_HEIGHT).round());
        let (width, height) = cut.text_room();
        let fs = &mut self.fonts;
        let mut note = Note::show(fs, metrics, &doc);
        note.editor().with_buffer_mut(|b| {
            b.set_size(Some(width), Some(height));
            b.shape_until_scroll(fs, false);
        });
        let (left, top) = cut.text_at();
        let (left, top) = (left as i32, top as i32);
        // Only whole lines: half a line of text at the bottom looks like a mistake.
        let mut end = 0.0f32;
        let mut more = from + doc.text.len() < card.doc.text.len();
        let mut missing = false;
        note.editor().with_buffer(|b| {
            let mut last = 0;
            for run in b.layout_runs() {
                if run.line_top + run.line_height > height {
                    more = true;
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
            x1: side - margin as i32 - (4.0 * s) as i32,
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
        note.editor().with_buffer_mut(|b| {
            let ink = toolbar::rgb_color(toolbar::DEFAULT_TEXT);
            b.draw(fs, swash, ink, |x, y, w, h, c| {
                canvas.blend_rect(left + x, top + y, w, h, c, lines);
            });
        });
        if more {
            // Three dots: there is more in the note than fits.
            let y = margin + square - 10.0 * s;
            for n in 0..3 {
                let r = 1.7 * s;
                let x = left as f32 + n as f32 * 8.0 * s;
                let ink = toolbar::rgb_color(toolbar::DEFAULT_TEXT);
                canvas.round_rect(x, y - r, 2.0 * r, 2.0 * r, r, ink, full);
            }
        }
        paper.finish(&mut self.pen, &mut canvas, full);
        if card.pinned {
            let at = (margin + square / 2.0, margin + 2.0 * s);
            ink::pin(&mut self.pen, &mut canvas, full, at, s);
        }
        Sheet {
            pixels,
            serial: 0,
            missing_glyphs: missing,
            note,
            from,
            marked: String::new(),
            rings: Vec::new(),
        }
    }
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
}

/// Where everything goes, in pixels.
#[derive(Clone, Copy, Default)]
struct Places {
    w: i32,
    h: i32,
    top: i32,
    header: Clip4,
    wall: Clip4,
    columns: usize,
    /// A note's side, the margin around it, and the distance from one note to the next.
    card: i32,
    margin: i32,
    pitch: i32,
    left: i32,
}

type Clip4 = (i32, i32, i32, i32);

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
        }
    }

    fn height(&self) -> f32 {
        self.buffer.metrics().line_height
    }
}

pub struct Board {
    dir: PathBuf,
    pins_path: PathBuf,
    pins: BTreeSet<String>,
    saver: Saver,
    shelf: Shelf,
    /// One for each of the shelf's cards, in the same order.
    views: Vec<View>,
    /// Which card is in which place.
    order: Vec<usize>,
    query: String,
    /// The note that Enter, the arrow keys and Ctrl+C mean, by its place.
    current: Option<usize>,
    hover: Option<Spot>,
    pointer: Option<(f32, f32)>,
    message: Option<(String, Instant)>,
    fade: Option<Instant>,
    scroll: f32,
    scroll_to: f32,
    last_frame: Option<Instant>,
    /// Leave out every movement: the system asks for less of it.
    pub calm: bool,
    scale: f32,
    /// How wide the frame is above the board, in logical pixels.
    top: f32,
    places: Places,
    /// The first draws everything but notes; all of them draw notes.
    artists: Vec<Artist>,
    frame: Frame,
    stickier: Picture,
    stickier_large: Option<Picture>,
    writings: Vec<Writing>,
    serial: u64,
    /// A character no font here has was met, so the system's fonts are needed.
    missing_glyphs: bool,
    system_fonts: bool,
    items: Vec<Item>,
    /// What the last two frames drew again, newest first. `None` stands for everything.
    drawn: [Option<Vec<Clip4>>; 2],
}

static STICKIER: &[u8] = include_bytes!("../assets/board/stickier.png");

impl Board {
    pub fn new(
        dir: PathBuf,
        pins_path: PathBuf,
        font_system: FontSystem,
        scale: f32,
        size: (u32, u32),
        top: f32,
    ) -> Self {
        let pins = shelf::load_pins(&pins_path);
        let shelf = Shelf::load(&dir, &pins);
        let mut board = Self {
            dir,
            pins_path,
            pins,
            saver: Saver::spawn(|_| {}),
            views: Vec::new(),
            order: Vec::new(),
            shelf: Shelf {
                cards: Vec::new(),
                unreadable: 0,
            },
            query: String::new(),
            current: None,
            hover: None,
            pointer: None,
            message: None,
            fade: None,
            scroll: 0.0,
            scroll_to: 0.0,
            last_frame: None,
            calm: false,
            scale,
            top,
            places: Places::default(),
            artists: vec![Artist::new(font_system)],
            frame: Frame::new(scale),
            stickier: Picture::load(STICKIER).sized(132.0 * scale),
            stickier_large: None,
            writings: Vec::new(),
            serial: 0,
            missing_glyphs: false,
            system_fonts: false,
            items: Vec::new(),
            drawn: [None, None],
        };
        board.replace_shelf(shelf);
        board.resize(size, scale);
        board
    }

    fn px(&self, logical: f32) -> i32 {
        (logical * self.scale).round() as i32
    }

    pub fn resize(&mut self, (w, h): (u32, u32), scale: f32) {
        if scale != self.scale {
            self.scale = scale;
            self.frame = Frame::new(scale);
            self.stickier = Picture::load(STICKIER).sized(132.0 * scale);
            self.stickier_large = None;
            self.writings.clear();
            self.forget_sheets();
        }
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
        let room = (wall.2 - wall.0 - 2 * self.px(SIDE) + gap).max(1);
        let columns = (room / (self.px(MIN_CARD) + gap)).max(1);
        let card = (room / columns - gap)
            .min(self.px(MAX_CARD))
            .max(self.px(60.0));
        if card != self.places.card {
            self.forget_sheets();
        }
        self.places = Places {
            w,
            h,
            top,
            header: (edge, inner, w - edge, wall.1),
            wall,
            columns: columns as usize,
            card,
            margin: gap / 2,
            pitch: card + gap,
            left: wall.0 + self.px(SIDE) - gap / 2,
        };
        self.drawn = [None, None];
        self.scroll_to = self.scroll_to.min(self.max_scroll());
        self.scroll = self.scroll.min(self.max_scroll());
        self.arrange();
    }

    /// Draws everything again: the window lost its picture.
    pub fn redraw_all(&mut self) {
        self.drawn = [None, None];
    }

    fn forget_sheets(&mut self) {
        for view in &mut self.views {
            view.sheet = None;
        }
    }

    /// Whether a note needs a character only the system's fonts have. They are slow to load,
    /// so that happens only then, and only once.
    pub fn wants_system_fonts(&self) -> bool {
        self.missing_glyphs && !self.system_fonts
    }

    pub fn set_fonts(&mut self, font_system: FontSystem) {
        self.artists = vec![Artist::new(font_system)];
        self.system_fonts = true;
        self.writings.clear();
        self.forget_sheets();
        self.drawn = [None, None];
    }

    /// Reads the notes again, keeping the drawings of those that didn't change.
    pub fn reload(&mut self, now: Instant) {
        let current = self.current_name();
        let shelf = Shelf::load(&self.dir, &self.pins);
        self.replace_shelf(shelf);
        self.find(now);
        self.current = current.and_then(|name| self.place_of(&name));
    }

    fn replace_shelf(&mut self, shelf: Shelf) {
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
        self.hover = None;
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
        self.order = (0..self.shelf.cards.len()).collect();
        if self.searching() && self.max_scroll() > 0.0 {
            let views = &self.views;
            self.order.sort_by_key(|&i| !views[i].lit);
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
        let p = &self.places;
        let rows = self.shelf.cards.len().div_ceil(p.columns.max(1)) as i32;
        // The last row may stop a little above the tray, clear of what stands on it.
        let content = rows * p.pitch + self.px(14.0);
        (content - (p.wall.3 - p.wall.1)).max(0) as f32
    }

    /// The top left corner of the square, margin included, that the note in `slot` gets.
    fn corner(&self, slot: usize) -> (i32, i32) {
        let p = &self.places;
        let (row, column) = (slot / p.columns, slot % p.columns);
        (
            p.left + column as i32 * p.pitch,
            p.wall.1 + row as i32 * p.pitch - self.scroll.round() as i32,
        )
    }

    fn say(&mut self, text: &str, now: Instant) {
        self.message = Some((text.to_string(), now));
    }

    pub fn press(&mut self, key: Press, now: Instant) -> Option<Ask> {
        match key {
            Press::Text(text) => {
                let text: String = text.chars().filter(|c| !c.is_control()).collect();
                if text.is_empty() || (self.query.is_empty() && text.trim().is_empty()) {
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
                if self.query.is_empty() {
                    return Some(Ask::Close);
                }
                self.query.clear();
                self.query_changed(now);
            }
            Press::Enter => {
                let slot = self.current?;
                return self.open(slot, now);
            }
            Press::Left => self.step(-1),
            Press::Right => self.step(1),
            Press::Up => self.step(-(self.places.columns as isize)),
            Press::Down => self.step(self.places.columns as isize),
            Press::PageUp | Press::PageDown => {
                let wall = self.places.wall;
                let rows = ((wall.3 - wall.1) / self.places.pitch).max(1) as isize;
                let by = rows * self.places.columns as isize;
                self.step(if key == Press::PageUp { -by } else { by });
            }
            Press::Home => self.go(self.lit_from(0, 1)),
            Press::End => {
                let last = self.order.len() as isize - 1;
                self.go(self.lit_from(last, -1));
            }
            Press::Copy => {
                let slot = self.current?;
                return Some(self.copy(slot));
            }
            Press::Paste => return Some(Ask::Paste),
            Press::Pin => {
                let slot = self.current?;
                self.toggle_pin(slot, now);
            }
            Press::New => return Some(Ask::New),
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

    fn open(&mut self, slot: usize, now: Instant) -> Option<Ask> {
        let path = self.card(slot).path.clone();
        if path.is_file() {
            return Some(Ask::Open(path));
        }
        // Deleted or renamed since the board was opened.
        self.reload(now);
        self.say("That note is gone", now);
        None
    }

    fn copy(&self, slot: usize) -> Ask {
        Ask::Copy(self.card(slot).doc.text.clone())
    }

    /// Says how a copy went.
    pub fn copied(&mut self, worked: bool, now: Instant) {
        self.say(
            if worked {
                "Copied!"
            } else {
                "Couldn't use the clipboard"
            },
            now,
        );
    }

    fn toggle_pin(&mut self, slot: usize, now: Instant) {
        let name = self.card(slot).name.clone();
        let pinned = !self.pins.remove(&name);
        if pinned {
            self.pins.insert(name.clone());
        }
        self.saver.write(
            self.pins_path.clone(),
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
        self.hover = None;
        self.current = self.place_of(&name);
        if let Some(slot) = self.current {
            self.show(slot);
        }
        self.say(if pinned { "Pinned" } else { "Unpinned" }, now);
    }

    /// Makes a note of `text` (what was copied) and sticks it on the board.
    pub fn stick(&mut self, text: Option<String>, now: Instant) {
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
        // A search would hide what was just stuck up.
        self.query.clear();
        self.reload(now);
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

    fn step(&mut self, by: isize) {
        let to = match self.current {
            None => self.lit_from(0, 1),
            Some(at) => {
                let to = at as isize + by;
                let last = self.order.len() as isize - 1;
                self.lit_from(to, by).or_else(|| {
                    // Down from the row above a short last row goes to the last note.
                    let rows = self.places.columns;
                    let below = at / rows < last.max(0) as usize / rows;
                    (by > 1 && below)
                        .then(|| self.lit_from(last, -1))
                        .flatten()
                        .filter(|&s| s > at)
                })
            }
        };
        self.go(to);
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
        let top = ((slot / p.columns) as i32 * p.pitch) as f32;
        let bottom = top + (p.pitch + self.px(14.0)) as f32;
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

    fn button_place(&self, slot: usize, number: i32) -> Clip4 {
        let (x, y) = self.corner(slot);
        let p = &self.places;
        let side = self.px(BUTTON);
        let right = x + p.margin + p.card - self.px(5.0) - number * side;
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

    pub fn spot(&self, (x, y): (f32, f32)) -> Spot {
        let (x, y) = (x as i32, y as i32);
        let within = |c: Clip4| x >= c.0 && x < c.2 && y >= c.1 && y < c.3;
        if within(self.close_place()) {
            return Spot::Close;
        }
        let p = &self.places;
        if !within(p.wall) {
            return Spot::Frame;
        }
        let (dx, dy) = (x - p.left, y - p.wall.1 + self.scroll.round() as i32);
        let column = dx.div_euclid(p.pitch);
        if column < 0 || column >= p.columns as i32 {
            return Spot::Wall;
        }
        let slot = dy.div_euclid(p.pitch) as usize * p.columns + column as usize;
        let inside = |d: i32| {
            let d = d.rem_euclid(p.pitch) - p.margin;
            d >= 0 && d < p.card
        };
        if slot >= self.order.len() || !inside(dx) || !inside(dy) {
            return Spot::Wall;
        }
        if within(self.button_place(slot, 0)) {
            Spot::CopyButton(slot)
        } else if within(self.button_place(slot, 1)) {
            Spot::PinButton(slot)
        } else {
            Spot::Note(slot)
        }
    }

    /// The pointer moved to `at`, or left.
    pub fn point(&mut self, at: Option<(f32, f32)>) {
        self.pointer = at;
        self.hover = at.map(|at| self.spot(at));
        match self.hover {
            Some(Spot::Note(slot) | Spot::PinButton(slot) | Spot::CopyButton(slot)) => {
                self.current = Some(slot)
            }
            _ if !self.searching() => self.current = None,
            _ => {}
        }
    }

    pub fn click(&mut self, at: (f32, f32), now: Instant) -> Option<Ask> {
        match self.spot(at) {
            Spot::Close => Some(Ask::Close),
            Spot::Note(slot) => self.open(slot, now),
            Spot::CopyButton(slot) => Some(self.copy(slot)),
            Spot::PinButton(slot) => {
                self.toggle_pin(slot, now);
                None
            }
            Spot::Frame | Spot::Wall => None,
        }
    }

    pub fn next(&self) -> Next {
        let sticking = self.views.iter().any(|v| v.stuck.is_some());
        if self.fade.is_some() || sticking || self.scroll != self.scroll_to {
            return Next::Frame;
        }
        match &self.message {
            Some((_, at)) => Next::At(*at + MESSAGE),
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
        for view in &mut self.views {
            if view
                .stuck
                .is_some_and(|at| now.saturating_duration_since(at) >= STICK)
            {
                view.stuck = None;
            }
        }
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
        self.prepare();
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
        let whole = (0, 0, self.places.w, self.places.h);
        let first = self.drawn == [None, None];
        let changed = if first { vec![whole] } else { join(changed) };
        let mut again = changed.clone();
        if age == 0 || age > 2 {
            again = vec![whole];
        } else if age == 2 {
            match &self.drawn[0] {
                Some(before) => {
                    again.extend(before);
                    again = join(again);
                }
                None => again = vec![whole],
            }
        }
        // Nothing to draw means nothing to show: the picture on screen stays the last one.
        if !again.is_empty() {
            self.drawn = [Some(changed), self.drawn[0].take()];
        }
        for &place in &again {
            self.paint(canvas, place);
        }
        again
    }

    /// Makes the drawings this frame needs that don't exist yet, and lets go of those far away.
    fn prepare(&mut self) {
        struct Job<'a> {
            i: usize,
            card: &'a Card,
            query: &'a str,
            sheet: Option<Sheet>,
        }
        let Places { wall, pitch, .. } = self.places;
        let mut jobs = Vec::new();
        for slot in 0..self.order.len() {
            let (_, y) = self.corner(slot);
            let i = self.order[slot];
            let view = &mut self.views[i];
            if y + pitch <= wall.1 - pitch || y >= wall.3 + pitch {
                view.sheet = None;
                continue;
            }
            if y + pitch <= wall.1 || y >= wall.3 {
                continue;
            }
            let query = if view.lit { self.query.as_str() } else { "" };
            if view.sheet.as_ref().is_none_or(|s| s.marked != query) {
                jobs.push(Job {
                    i,
                    card: &self.shelf.cards[i],
                    query,
                    sheet: view.sheet.take(),
                });
            }
        }
        let cut = Cut {
            scale: self.scale,
            card: self.places.card,
            margin: self.places.margin,
            pitch,
        };
        let work = |artist: &mut Artist, jobs: &mut [Job]| {
            for job in jobs {
                job.sheet = Some(artist.ready(job.card, job.sheet.take(), job.query, cut));
            }
        };
        // Starting threads takes about as long as drawing a quarter of a note.
        let new = jobs.iter().filter(|j| j.sheet.is_none()).count();
        let cores = thread::available_parallelism().map_or(1, |n| n.get());
        let hands = new.div_ceil(2).min(cores).clamp(1, ARTISTS);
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
    }

    /// Everything on screen, from back to front.
    fn list(&self, now: Instant) -> Vec<Item> {
        let look = |parts: &dyn Fn(&mut DefaultHasher)| {
            let mut h = DefaultHasher::new();
            parts(&mut h);
            h.finish()
        };
        let p = &self.places;
        let mut items = vec![Item {
            place: p.header,
            look: look(&|h| {
                self.query.hash(h);
                self.tally().hash(h);
                (self.hover == Some(Spot::Close)).hash(h);
                self.system_fonts.hash(h);
            }),
            thing: Thing::Header,
        }];
        let mut free_from = p.wall.1;
        for slot in 0..self.order.len() {
            let i = self.order[slot];
            let (x, mut y) = self.corner(slot);
            if slot % p.columns == p.columns - 1 || slot + 2 > self.order.len() {
                free_from = free_from.max(
                    y + if slot % p.columns == p.columns - 1 {
                        p.pitch
                    } else {
                        0
                    },
                );
            }
            let view = &self.views[i];
            let mut landed = 0;
            if let Some(at) = view.stuck {
                let t = now.saturating_duration_since(at).as_secs_f32() / STICK.as_secs_f32();
                // It drops into place in the first third, then the ticks around it fade.
                let left = (1.0 - t * 3.0).max(0.0);
                y -= (left * left * p.margin as f32) as i32;
                landed = 1 + (t * 8.0) as u32;
            }
            let Some(place) = both((x, y, x + p.pitch, y + p.pitch), p.wall) else {
                continue;
            };
            let Some(sheet) = &view.sheet else { continue };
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
                        _ => 0,
                    };
                    (button, self.hover_on(slot)).hash(h);
                }),
                thing: Thing::Note { slot, x, y, lit },
            });
        }
        if self.shelf.cards.is_empty() {
            items.push(Item {
                place: p.wall,
                look: look(&|h| (0, self.system_fonts).hash(h)),
                thing: Thing::Empty,
            });
        } else if self.max_scroll() > 0.0 {
            let place = (p.wall.2 - self.px(12.0), p.wall.1, p.wall.2, p.wall.3);
            items.push(Item {
                place,
                look: look(&|h| (self.scroll.round() as i32).hash(h)),
                thing: Thing::Bar,
            });
        } else {
            // Stickier stands on the tray at the right, when no note is in his way.
            let (x, y) = (
                p.wall.2 - self.px(22.0) - self.stickier.w,
                p.wall.3 - self.px(3.0) - self.stickier.h,
            );
            if y >= free_from {
                items.push(Item {
                    place: (x, y, x + self.stickier.w, y + self.stickier.h),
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
        items
    }

    fn hover_on(&self, slot: usize) -> bool {
        matches!(
            self.hover,
            Some(Spot::Note(s) | Spot::PinButton(s) | Spot::CopyButton(s)) if s == slot
        )
    }

    /// What the top right corner says.
    fn tally(&self) -> String {
        match self.hover {
            Some(Spot::PinButton(slot)) if self.message.is_none() => {
                return if self.card(slot).pinned {
                    "Take the pin out".into()
                } else {
                    "Pin it in front".into()
                };
            }
            Some(Spot::CopyButton(_)) if self.message.is_none() => return "Copy the text".into(),
            _ => {}
        }
        if let Some((text, _)) = &self.message {
            return text.clone();
        }
        let all = self.shelf.cards.len();
        let notes = if all == 1 { "note" } else { "notes" };
        if self.searching() {
            format!("{} of {all} {notes}", self.found())
        } else if self.shelf.unreadable > 0 {
            format!("{all} {notes}, {} unreadable", self.shelf.unreadable)
        } else if all == 0 {
            String::new()
        } else {
            format!("{all} {notes}")
        }
    }

    /// Draws one place again: the bare board, then all that lies over it.
    fn paint(&mut self, canvas: &mut Canvas, place: Clip4) {
        self.frame.draw(canvas, clip(place), self.places.top);
        for n in 0..self.items.len() {
            let Some(part) = both(self.items[n].place, place) else {
                continue;
            };
            let part = clip(part);
            match self.items[n].thing {
                Thing::Header => self.paint_header(canvas, part),
                Thing::Note { slot, x, y, lit } => self.paint_note(canvas, part, slot, (x, y), lit),
                Thing::Stickier { x, y } => {
                    self.stickier.draw_chalk(canvas, part, (x, y), CHALK);
                }
                Thing::Bar => self.paint_bar(canvas, part),
                Thing::Empty => self.paint_empty(canvas, part),
                Thing::Tray => self.frame.draw_tray(&mut self.artists[0].pen, canvas, part),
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
        let buttons = [
            (
                1,
                self.button_place(slot, 1),
                self.hover == Some(Spot::PinButton(slot)),
            ),
            (
                2,
                self.button_place(slot, 0),
                self.hover == Some(Spot::CopyButton(slot)),
            ),
        ];
        let show_buttons = self.hover_on(slot);
        let view = &self.views[i];
        let Some(sheet) = &view.sheet else { return };
        copy_faded(canvas, part, (x, y), &sheet.pixels, p.pitch, lit);
        let pen = &mut self.artists[0].pen;
        for &[rx, ry, w, h] in &sheet.rings {
            let ring = [x as f32 + rx, y as f32 + ry, w, h];
            pen.chalk_ring(canvas, part, ring, s, YELLOW_CHALK);
        }
        let around = [
            (x + p.margin) as f32 - 5.0 * s,
            (y + p.margin) as f32 - 5.0 * s,
            p.card as f32 + 10.0 * s,
            p.card as f32 + 10.0 * s,
        ];
        if current {
            let color = if searching { YELLOW_CHALK } else { CHALK };
            pen.chalk_box(canvas, part, around, s, color);
        } else if searching && view.lit {
            pen.chalk_box(canvas, part, around, s, CHALK);
        }
        if self.shelf.cards[i].pinned && (current || view.lit && searching) {
            // The pin goes through the paper, over the chalk.
            let at = (
                (x + p.margin) as f32 + p.card as f32 / 2.0,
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
                if kind == 1 {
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
        let writing = Writing::new(&mut self.artists[0].fonts, text, CHALK_FONT, size);
        if !text.is_ascii() {
            self.missing_glyphs |= writing.buffer.layout_runs().any(|run| {
                run.glyphs
                    .iter()
                    .any(|g| g.glyph_id == 0 && !run.text[g.start..g.end].is_ascii())
            });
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
        let artist = &mut self.artists[0];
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
            let n = self.writing("Type to search", 23.0);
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
            .unwrap_or_else(|| Picture::load(STICKIER).sized(tall));
        let top = (wall.1 + wall.3) as f32 / 2.0 - tall / 2.0 - 40.0 * s;
        let at = ((middle - picture.w as f32 / 2.0) as i32, top as i32);
        picture.draw_chalk(canvas, part, at, CHALK);
        self.stickier_large = Some(picture);
        let keys = if cfg!(target_os = "macos") {
            "⌘N makes a note. ⌘V sticks up what you copied."
        } else {
            "Ctrl+N makes a note. Ctrl+V sticks up what you copied."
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

/// Copies a square drawing onto the canvas, mixed with the board: `lit` is 256 for the drawing
/// as it is, 0 for the bare board.
fn copy_faded(
    canvas: &mut Canvas,
    part: Clip,
    (x, y): (i32, i32),
    from: &[u32],
    side: i32,
    lit: u32,
) {
    let x0 = part.x0.max(x).max(0);
    let x1 = part.x1.min(x + side).min(canvas.width as i32);
    let y0 = part.y0.max(y).max(0);
    let y1 = part.y1.min(y + side).min(canvas.height as i32);
    if x0 >= x1 {
        return;
    }
    let n = (x1 - x0) as usize;
    let rest = 256 - lit.min(256);
    let lit = (256 - rest) as u16;
    let bare = (BOARD & 0xff) as u16 * rest as u16 + 0x80;
    for row in y0..y1 {
        let from = &from[((row - y) * side + x0 - x) as usize..][..n];
        let to = &mut canvas.pixels[(row * canvas.width as i32 + x0) as usize..][..n];
        if rest == 0 {
            to.copy_from_slice(from);
        } else {
            // Channel by channel in 16 bits, which every processor does for many at once. The
            // board is grey, so all its channels are the same.
            // SAFETY: four bytes are as good as one u32, and bytes have no alignment to break.
            let (from, to_bytes) = unsafe { (from.align_to::<u8>().1, to.align_to_mut::<u8>().1) };
            for (to, &from) in to_bytes.iter_mut().zip(from) {
                *to = ((from as u16 * lit + bare) >> 8) as u8;
            }
            to.iter_mut().for_each(|px| *px &= 0xff_ffff);
        }
    }
}

/// Fewer, larger places to draw: many small ones (a scroll, a fade) become the box around them.
fn join(places: Vec<Clip4>) -> Vec<Clip4> {
    if places.len() <= 6 {
        return places;
    }
    let around = |a: Clip4, b: Clip4| (a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3));
    places.into_iter().reduce(around).into_iter().collect()
}

/// Where the pins of the notes folder `notes` are kept.
pub fn pins_path(notes: &Path) -> PathBuf {
    layout::state_file(notes, "pins")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const SIZE: (u32, u32) = (1100, 700);

    struct Desk {
        dir: PathBuf,
        board: Board,
        now: Instant,
        pixels: Vec<u32>,
        size: (u32, u32),
    }

    impl Desk {
        fn new(name: &str, notes: &[(&str, &str)], size: (u32, u32), scale: f32) -> Self {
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
            let pins = dir.join("pins.txt");
            let board = Board::new(dir.clone(), pins, fonts, scale, size, ink::FRAME);
            Self {
                dir,
                board,
                now: Instant::now(),
                pixels: vec![0; (size.0 * size.1) as usize],
                size,
            }
        }

        fn draw(&mut self, age: u8) -> Vec<Clip4> {
            let mut canvas = Canvas {
                pixels: &mut self.pixels,
                width: self.size.0,
                height: self.size.1,
            };
            self.board.draw(&mut canvas, age, self.now)
        }

        fn wait(&mut self, millis: u64) {
            self.now += Duration::from_millis(millis);
        }

        fn press(&mut self, key: Press) -> Option<Ask> {
            self.board.press(key, self.now)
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

    const NOTES: [(&str, &str); 12] = [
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

    fn desk(name: &str) -> Desk {
        let mut desk = Desk::new(name, &NOTES, SIZE, 1.0);
        desk.draw(0);
        desk
    }

    fn text(t: &str) -> Press {
        Press::Text(t.into())
    }

    #[test]
    fn typing_finds_notes_and_enter_opens_the_first() {
        let mut desk = desk("find");
        for c in ["e", "g", "g", "s"] {
            desk.press(text(c));
        }
        assert_eq!(desk.board.tally(), "2 of 12 notes");
        let asked = desk.press(Press::Enter);
        assert_eq!(asked, Some(Ask::Open(desk.dir.join("c.md"))));
        // The arrow keys go from one found note to the next.
        desk.press(Press::Right);
        let asked = desk.press(Press::Enter);
        assert_eq!(asked, Some(Ask::Open(desk.dir.join("j.md"))));
        // Escape clears the search first, then closes.
        assert_eq!(desk.press(Press::Escape), None);
        assert_eq!(desk.board.tally(), "12 notes");
        assert_eq!(desk.press(Press::Escape), Some(Ask::Close));
    }

    #[test]
    fn a_search_without_a_match_opens_and_copies_nothing() {
        let mut desk = desk("nothing");
        desk.press(text("xylophone"));
        assert_eq!(desk.board.tally(), "0 of 12 notes");
        for key in [Press::Enter, Press::Copy, Press::Pin, Press::Down] {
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
        let asked = desk.board.click(at, now);
        assert_eq!(asked, Some(Ask::Open(desk.dir.join("b.md"))));
        let copy = middle(desk.board.button_place(1, 0));
        let Some(Ask::Copy(copied)) = desk.board.click(copy, now) else {
            panic!("copies");
        };
        assert_eq!(
            copied,
            "Trip to Lisbon\n- book the train\n- renew passport\n- pack light\n"
        );
        let pin = middle(desk.board.button_place(1, 1));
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
        assert_eq!(
            desk.board.current.unwrap() / desk.board.places.columns,
            11 / 4
        );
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
        desk.board.copied(true, desk.now);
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
            for step in 0..100u32 {
                let at = (dice(SIZE.0) as f32, dice(SIZE.1) as f32);
                match dice(9) {
                    0 => drop(desk.press(text(["e", "g", " ", "o"][dice(4) as usize]))),
                    1 => drop(desk.press(Press::Backspace)),
                    2 => desk.board.point(Some(at)),
                    3 => desk.board.scroll_by(dice(600) as f32 - 300.0, dice(2) == 0),
                    4 => drop(desk.press(Press::Right)),
                    5 => drop(desk.press(Press::Pin)),
                    6 => desk.board.point(None),
                    7 => drop(desk.press(Press::Escape)),
                    _ => desk.board.copied(true, desk.now),
                }
                desk.wait(dice(90) as u64);
                let turn = (step % 2) as usize;
                desk.pixels = std::mem::take(&mut buffers[turn]);
                let drawn = desk.draw(if step < 2 { 0 } else { 2 });
                let mut whole = vec![0; desk.pixels.len()];
                let mut canvas = Canvas {
                    pixels: &mut whole,
                    width: SIZE.0,
                    height: SIZE.1,
                };
                desk.board
                    .paint(&mut canvas, (0, 0, SIZE.0 as i32, SIZE.1 as i32));
                let wrong = (0..whole.len()).find(|&i| whole[i] != desk.pixels[i]);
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
    fn any_size_can_be_drawn() {
        let mut desk = desk("sizes");
        desk.press(text("eggs"));
        for size in [(1, 1), (60, 40), (200, 2000), (420, 380), (3000, 90)] {
            for scale in [0.5, 1.0, 3.0] {
                desk.size = size;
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
