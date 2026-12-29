//! The board that slides down from the top of the screen, under the panel and over whatever is
//! open, ready to type in at once. Esc, a click outside or going to another window sends it back.
//!
//! winit can't place such a surface, so this talks to Wayland itself, through the layer shell
//! that KDE Plasma, Hyprland, Sway and COSMIC have. GNOME and X11 don't: there `run` hands back,
//! and the board opens in a window.
//!
//! One surface covers the screen: it darkens it a little and takes the keyboard and the pointer.
//! The board is a picture on top of it, so its place and size change together with what is drawn
//! on it, in one step, however fast its edges are pulled.
//!
//! Sliding draws nothing. The board is drawn once, and each frame only shows more of it: the
//! desktop's graphics card does the rest. When nothing moves, this sleeps in `poll`.

use crate::board::{Ask, Board, Clip4, Cursor, Kept, Mods, Next, Press, Spot};
use crate::errands::{Errands, Messenger, News, Then};
use crate::instance::Lock;
use crate::keyboard::Keyboard;
use crate::render::Canvas;
use crate::span::{Chosen, Edge, Span};
use crate::{activation, board_window, cli, fonts, ink, kde, layout};
use memmap2::MmapMut;
use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::io::Errno;
use std::error::Error;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_region, wl_registry,
    wl_seat, wl_shm, wl_shm_pool, wl_subcompositor, wl_subsurface, wl_surface,
};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::text_input::zv3::client::{
    zwp_text_input_manager_v3::ZwpTextInputManagerV3,
    zwp_text_input_v3::{self, ZwpTextInputV3},
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use wayland_protocols::xdg::activation::v1::client::{
    xdg_activation_token_v1::{self, XdgActivationTokenV1},
    xdg_activation_v1::XdgActivationV1,
};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{Layer, ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self, Anchor, KeyboardInteractivity, ZwlrLayerSurfaceV1},
};

/// How long the board takes to slide down, and back up.
const DOWN: Duration = Duration::from_millis(180);
const UP: Duration = Duration::from_millis(130);
/// How long it takes to get back to its own size.
const SETTLE: Duration = Duration::from_millis(180);
/// The most of the screen it covers by itself.
const TALLEST: f32 = 0.72;
/// How dark the rest of the screen gets, out of 255, and in how many steps.
const SHADE: u32 = 0x38;
const SHADES: u32 = 16;
/// What a floating Plasma panel leaves free around itself, in logical pixels.
const FLOATING_GAP: i32 = 8;
/// How long the keyboard may be elsewhere before the board goes: it leaves for a moment when
/// focus is handed around.
const AWAY: Duration = Duration::from_millis(60);
/// When to look again if something moves but nothing changed on screen, so no frame will come.
const SOON: Duration = Duration::from_millis(4);
/// How far beside the board, in logical pixels, its edges can still be pulled: a click there
/// was meant for the edge.
const NEAR: f32 = 8.0;
/// Two clicks this close together, in time and in pixels, are a double click.
const DOUBLE: (Duration, f32) = (Duration::from_millis(400), 6.0);
/// The left mouse button, as Linux numbers it.
const LEFT: u32 = 0x110;

/// Wakes the board up with news from another thread.
#[derive(Clone)]
pub struct Bell {
    news: Sender<News>,
    wake: Arc<OwnedFd>,
}

impl Bell {
    pub fn ring(&self, news: News) -> bool {
        self.news.send(news).is_ok() && rustix::io::write(&*self.wake, &1u64.to_ne_bytes()).is_ok()
    }
}

/// Shows the board until it is closed, and returns the exit code. Gives `lock` back if this
/// desktop has no way to drop it down.
pub fn run(
    started: Instant,
    measure: bool,
    dir: &Path,
    lock: Option<Lock>,
) -> Result<i32, Option<Lock>> {
    let Some((mut desk, queue)) = Desk::reach() else {
        return Err(lock);
    };
    let result = DropDown::open(started, measure, dir, lock.as_ref(), &mut desk, queue);
    let (errands, code) = match result {
        Ok(mut shown) => {
            let code = match shown.stay(&mut desk) {
                Ok(()) => 0,
                Err(err) => {
                    eprintln!("the board had to close: {err}");
                    1
                }
            };
            (shown.leave(), code)
        }
        Err(err) => {
            eprintln!("the board can't drop down here: {err}");
            return Err(lock);
        }
    };
    // Off the screen before the last things are finished.
    drop(desk);
    errands.finish(lock);
    Ok(code)
}

/// What the person did.
enum Input {
    Key(u32),
    KeyUp(u32),
    /// The keyboard came to the board, or left it.
    Focus(bool),
    /// Where the pointer is on the screen under the panel, in logical pixels.
    Point(Option<(f64, f64)>),
    /// The button that went down or up.
    Button(u32, bool),
    Wheel(f64),
    /// Two fingers on a touchpad, in logical pixels.
    Drag(f64),
    /// What an input method wrote.
    Text(String),
}

/// What the desktop offers, and what it said last. The handlers below only write things down;
/// `DropDown` acts on them.
struct Desk {
    connection: Connection,
    compositor: wl_compositor::WlCompositor,
    parts: wl_subcompositor::WlSubcompositor,
    shm: wl_shm::WlShm,
    shell: ZwlrLayerShellV1,
    viewporter: WpViewporter,
    scales: WpFractionalScaleManagerV1,
    seat: wl_seat::WlSeat,
    activation: Option<XdgActivationV1>,
    shapes: Option<WpCursorShapeManagerV1>,
    writing: Option<ZwpTextInputManagerV3>,

    keyboard: Option<wl_keyboard::WlKeyboard>,
    pointer: Option<wl_pointer::WlPointer>,
    shape: Option<WpCursorShapeDeviceV1>,
    text_input: Option<ZwpTextInputV3>,
    keys: Keyboard,
    inputs: Vec<Input>,
    /// The size of the screen without its panels, in logical pixels.
    screen: Option<(u32, u32)>,
    /// Where someone writes, in logical pixels, for the list of words an input method
    /// shows.
    writing_at: (i32, i32),
    /// An input method listens.
    writes: bool,
    /// Pixels in 120 logical pixels.
    scale: u32,
    /// The desktop is ready for the next frame.
    ready: bool,
    /// The desktop took the board away, such as with the screen it was on.
    gone: bool,
    /// Counts what the person did, to prove to the desktop that they did.
    serial: u32,
    pointer_serial: u32,
    /// Wheel turns and finger movement since the last whole pointer event.
    turned: f64,
    dragged: f64,
    by_finger: bool,
    /// Repeats a second and the delay in milliseconds.
    repeat: (i32, i32),
    /// An input method is putting a word together, and what it has written so far.
    composing: bool,
    preedit: bool,
    written: String,
    token: Option<String>,
}

impl Desk {
    /// `None` if there is no Wayland desktop that can place a board.
    fn reach() -> Option<(Self, EventQueue<Self>)> {
        let connection = Connection::connect_to_env().ok()?;
        let (globals, queue) = registry_queue_init::<Self>(&connection).ok()?;
        let on = queue.handle();
        let desk = Self {
            compositor: globals.bind(&on, 4..=6, ()).ok()?,
            parts: globals.bind(&on, 1..=1, ()).ok()?,
            shm: globals.bind(&on, 1..=1, ()).ok()?,
            shell: globals.bind(&on, 1..=4, ()).ok()?,
            viewporter: globals.bind(&on, 1..=1, ()).ok()?,
            scales: globals.bind(&on, 1..=1, ()).ok()?,
            seat: globals.bind(&on, 5..=8, ()).ok()?,
            activation: globals.bind(&on, 1..=1, ()).ok(),
            shapes: globals.bind(&on, 1..=1, ()).ok(),
            writing: globals.bind(&on, 1..=1, ()).ok(),
            connection,
            keyboard: None,
            pointer: None,
            shape: None,
            text_input: None,
            keys: Keyboard::new(),
            inputs: Vec::new(),
            screen: None,
            writing_at: (0, 0),
            writes: false,
            scale: 120,
            ready: false,
            gone: false,
            serial: 0,
            pointer_serial: 0,
            turned: 0.0,
            dragged: 0.0,
            by_finger: false,
            repeat: (25, 600),
            composing: false,
            preedit: false,
            written: String::new(),
            token: None,
        };
        Some((desk, queue))
    }

    /// `logical` in pixels.
    fn pixels(&self, logical: u32) -> u32 {
        (logical * self.scale + 60) / 120
    }

    fn factor(&self) -> f32 {
        self.scale as f32 / 120.0
    }

    /// The board's height in logical pixels when it would like to have `wanted` pixels: at most
    /// what the screen has room for, and a whole number of pixels, so nothing is blurred.
    fn height(&self, wanted: u32) -> u32 {
        let (_, screen) = self.screen.unwrap_or((0, 800));
        let most = ((screen as f32 * TALLEST) as u32).max(1);
        let height = (wanted * 120).div_ceil(self.scale).clamp(1, most);
        // Rather a little higher: a little too low, and it would have to scroll.
        let whole = |h: &u32| (h * self.scale).is_multiple_of(120);
        (height..=most.min(height + 120))
            .find(whole)
            .or_else(|| (1..=height).rev().take(120).find(whole))
            .unwrap_or(height)
    }

    /// The fewest logical pixels that are a whole number of pixels, and that number.
    fn step(&self) -> (i32, i32) {
        let (mut a, mut b) = (self.scale, 120);
        while b > 0 {
            (a, b) = (b, a % b);
        }
        ((120 / a) as i32, (self.scale / a) as i32)
    }

    /// Tells the input method where the search is written.
    fn tell_writing_at(&self, input: &ZwpTextInputV3) {
        let (x, y) = self.writing_at;
        input.set_cursor_rectangle(x, y, 2, 44);
        input.commit();
    }

    fn set_shape(&self, shape: Shape) {
        if let Some(device) = &self.shape {
            device.set_shape(self.pointer_serial, shape);
        }
    }
}

/// Memory the desktop reads too, cut into pictures.
struct Shared {
    map: MmapMut,
    pool: wl_shm_pool::WlShmPool,
}

impl Shared {
    fn new(desk: &Desk, on: &QueueHandle<Desk>, long: usize) -> io::Result<Self> {
        let file = File::from(memfd_create("stickier-notes", MemfdFlags::CLOEXEC)?);
        file.set_len(long as u64)?;
        // SAFETY: only this process and the desktop have the file, and the desktop only reads.
        let map = unsafe { MmapMut::map_mut(&file)? };
        let size = i32::try_from(long).map_err(io::Error::other)?;
        let pool = desk.shm.create_pool(file.as_fd(), size, on, ());
        Ok(Self { map, pool })
    }

    fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: any four bytes are a pixel; memory maps start at a whole page.
        let (before, pixels, _) = unsafe { self.map.align_to_mut::<u32>() };
        debug_assert!(before.is_empty());
        pixels
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.pool.destroy();
    }
}

/// One picture of the board.
struct Sheet {
    memory: Shared,
    buffer: wl_buffer::WlBuffer,
    /// Whether the desktop is still reading it.
    busy: Arc<AtomicBool>,
    /// Which frame it holds; 0 is none.
    frame: u64,
    /// How large the board on it is. The rest is clear.
    board: (u32, u32),
}

/// The pictures of the board, all of one size, which may be more than the board needs. One will
/// do if the desktop is quick to let go of it, so the second is only made when needed.
struct Sheets {
    size: (u32, u32),
    /// How many clear pixels there are to the left of the board.
    margin: u32,
    sheets: Vec<Sheet>,
    frame: u64,
    /// The desktop shows none of these yet.
    new: bool,
}

impl Sheets {
    fn new(size: (u32, u32), margin: u32) -> Self {
        Self {
            size,
            margin,
            sheets: Vec::new(),
            frame: 0,
            new: true,
        }
    }

    fn add(&mut self, desk: &Desk, on: &QueueHandle<Desk>) -> io::Result<usize> {
        let (w, h) = self.size;
        let memory = Shared::new(desk, on, w as usize * h as usize * 4)?;
        let busy = Arc::new(AtomicBool::new(false));
        let (w, h) = (w as i32, h as i32);
        let format = wl_shm::Format::Argb8888;
        let buffer = memory
            .pool
            .create_buffer(0, w, h, w * 4, format, on, busy.clone());
        self.sheets.push(Sheet {
            memory,
            buffer,
            busy,
            frame: 0,
            board: (0, 0),
        });
        Ok(self.sheets.len() - 1)
    }

    /// A picture that may be drawn on, the newest there is: least has to be drawn again.
    fn free(&mut self, desk: &Desk, on: &QueueHandle<Desk>) -> io::Result<Option<usize>> {
        let free = |s: &(usize, &Sheet)| !s.1.busy.load(Ordering::Acquire);
        let newest = self.sheets.iter().enumerate().filter(free);
        if let Some((i, _)) = newest.max_by_key(|(_, s)| s.frame) {
            return Ok(Some(i));
        }
        if self.sheets.len() == 2 {
            return Ok(None);
        }
        self.add(desk, on).map(Some)
    }

    /// How many frames ago sheet `i` was drawn; 0 means its content is of no use.
    fn age(&self, i: usize) -> u8 {
        match self.sheets[i].frame {
            0 => 0,
            frame => u8::try_from(self.frame + 1 - frame).unwrap_or(0),
        }
    }

    /// Pictures of another size with the same board on them, so it isn't drawn again.
    fn of_size(
        &mut self,
        size: (u32, u32),
        desk: &Desk,
        on: &QueueHandle<Desk>,
    ) -> io::Result<Self> {
        let mut sheets = Self::new(size, self.margin);
        let drawn = self.sheets.iter_mut().filter(|s| s.frame > 0);
        let Some(last) = drawn.max_by_key(|s| s.frame) else {
            return Ok(sheets);
        };
        sheets.frame = self.frame;
        let i = sheets.add(desk, on)?;
        let copy = &mut sheets.sheets[i];
        let room = size.0.saturating_sub(self.margin);
        copy.board = (last.board.0.min(room), last.board.1.min(size.1));
        // A board that doesn't fit has to be drawn again in any case.
        if copy.board == last.board {
            copy.frame = last.frame;
        }
        let (margin, wide) = (self.margin as usize, copy.board.0 as usize);
        let from = last.memory.pixels().chunks_exact(self.size.0 as usize);
        let to = copy.memory.pixels().chunks_exact_mut(size.0 as usize);
        for (to, from) in to.zip(from).take(copy.board.1 as usize) {
            to[margin..margin + wide].copy_from_slice(&from[margin..margin + wide]);
        }
        Ok(sheets)
    }
}

impl Drop for Sheets {
    fn drop(&mut self) {
        for sheet in &self.sheets {
            sheet.buffer.destroy();
        }
    }
}

impl Sheet {
    /// Makes this the picture of a board of size `(w, h)`: clears what a smaller one leaves
    /// free, and returns where that was.
    fn make_room(&mut self, (w, h): (u32, u32), margin: u32, stride: u32) -> Vec<Clip4> {
        let (old_w, old_h) = std::mem::replace(&mut self.board, (w, h));
        let beside = (w, 0, old_w, old_h);
        let below = (0, h, old_w.min(w), old_h);
        let mut cleared = Vec::new();
        for (x0, y0, x1, y1) in [beside, below] {
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let rows = self.memory.pixels().chunks_exact_mut(stride as usize);
            for row in rows.take(y1 as usize).skip(y0 as usize) {
                row[(margin + x0) as usize..(margin + x1) as usize].fill(0);
            }
            cleared.push((x0 as i32, y0 as i32, x1 as i32, y1 as i32));
        }
        cleared
    }
}

/// The part of the screen that the board's picture takes, in logical pixels. Only there do these
/// and real pixels meet, so nothing is blurred; what is left over around the board is clear.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Pane {
    left: i32,
    width: i32,
    height: i32,
    /// The same size in pixels, and how many of them are clear before the board begins.
    pixels: (i32, i32),
    before: i32,
    /// The part of it the board fills completely: from, to and down to, in logical pixels.
    solid: (i32, i32, i32),
}

impl Pane {
    /// For a board at `span`, where `step` logical pixels are a whole number of pixels.
    fn new(span: Span, step: (i32, i32)) -> Self {
        let up = |v: i32| v.div_euclid(step.1) + i32::from(v.rem_euclid(step.1) > 0);
        let down = |v: i32| v.div_euclid(step.1);
        let right = span.left + span.width;
        let (first, last, low) = (down(span.left), up(right), up(span.height));
        Self {
            left: first * step.0,
            width: (last - first) * step.0,
            height: low * step.0,
            pixels: ((last - first) * step.1, low * step.1),
            before: span.left - first * step.1,
            solid: (
                (up(span.left) - first) * step.0,
                (down(right) - first) * step.0,
                down(span.height) * step.0,
            ),
        }
    }
}

/// How far the board is down, from 0 to 1.
#[derive(Clone, Copy)]
struct Slide {
    from: f32,
    /// When it began; it waits for the first frame to be on screen.
    at: Option<Instant>,
    down: bool,
}

impl Slide {
    fn time(&self, now: Instant) -> f32 {
        let long = if self.down { DOWN } else { UP };
        self.at.map_or(0.0, |at| {
            let passed = now.saturating_duration_since(at).as_secs_f32();
            (passed / long.as_secs_f32()).min(1.0)
        })
    }

    fn place(&self, now: Instant) -> f32 {
        let t = self.time(now);
        if self.down {
            // Quick at first, then it settles.
            self.from + (1.0 - self.from) * (1.0 - (1.0 - t).powi(3))
        } else {
            self.from * (1.0 - t * t)
        }
    }

    fn over(&self, now: Instant) -> bool {
        self.time(now) >= 1.0
    }
}

/// The dark layer over the screen, which holds the board. It is one pixel, stretched, and gets
/// the keyboard and the pointer.
struct Shade {
    surface: wl_surface::WlSurface,
    layer: ZwlrLayerSurfaceV1,
    /// How it gets the keyboard on this desktop.
    listens: KeyboardInteractivity,
    fraction: WpFractionalScaleV1,
    viewport: WpViewport,
    buffers: Vec<wl_buffer::WlBuffer>,
    _memory: Shared,
    /// The step and size shown now.
    shown: Option<(usize, (u32, u32))>,
}

/// An edge of the board being pulled.
struct Grab {
    edge: Edge,
    /// Where the pointer was when it took hold, in pixels, and the board.
    from: (f32, f32),
    start: Span,
}

/// How long the frames of one pull took, for `STICKIER_NOTES_TIMING`.
#[derive(Default)]
struct Pulled {
    last: Option<Instant>,
    gaps: Vec<Duration>,
    draws: Vec<Duration>,
}

struct DropDown {
    started: Instant,
    queue: EventQueue<Desk>,
    news: Receiver<News>,
    wake: Arc<OwnedFd>,
    errands: Errands,
    board: Board,

    shade: Shade,
    surface: wl_surface::WlSurface,
    /// Where the surface is on the shade.
    part: wl_subsurface::WlSubsurface,
    viewport: WpViewport,
    sheets: Sheets,
    /// The pictures shown before these, until the desktop has the new ones.
    outgoing: Option<Sheets>,
    /// How far the board hangs below the panel, in logical pixels.
    gap: i32,

    /// The screen this fits, and how large that is in pixels.
    fits: Option<((u32, u32), u32)>,
    room: (i32, i32),
    /// The board's place, and where it is about to be.
    span: Span,
    goal: Span,
    chosen: Chosen,
    chosen_path: PathBuf,
    grab: Option<Grab>,
    /// How many notes there were a moment ago.
    notes: usize,
    /// The pointer is at an edge, or pulls one.
    at_edge: bool,
    /// The edge taken hold of last, for double clicks: which, where and when.
    grabbed: Option<(Edge, (f32, f32), Instant)>,
    /// On its way to the goal by itself: from where, and since when.
    settle: Option<(Span, Instant)>,
    pulled: Pulled,

    /// Where on the screen its picture is, and how much of the height, in logical pixels.
    pane: Option<(Pane, i32)>,
    slide: Slide,
    /// Something may look different.
    stale: bool,

    /// Where the pointer is on the screen, in pixels, and on the board if it is there.
    pointer: Option<(f32, f32)>,
    on_board: Option<(f32, f32)>,
    pressed: Option<Spot>,
    cursor: Option<Shape>,
    held: Option<(u32, Instant)>,
    /// When the keyboard went elsewhere.
    away: Option<Instant>,
    input_at: Option<Instant>,
    timing: bool,
    measure: bool,
    frames: u32,
    /// The longest gap between two frames while sliding, for `STICKIER_NOTES_TIMING`.
    last_frame: Option<Instant>,
    gaps: Vec<Duration>,
}

impl DropDown {
    fn open(
        started: Instant,
        measure: bool,
        dir: &Path,
        lock: Option<&Lock>,
        desk: &mut Desk,
        mut queue: EventQueue<Desk>,
    ) -> Result<Self, Box<dyn Error>> {
        let on = queue.handle();
        // KDE fades and grows ordinary windows as they open, which would spoil the slide; it
        // leaves "utility" windows alone.
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        let on_kde = desktop.contains("KDE");
        let kind = if on_kde { "utility" } else { "stickier-notes" };

        // On KDE the board gets the keyboard and lets go of it for another window. Elsewhere
        // only `Exclusive` is sure to bring the keyboard over at once.
        let listens = if on_kde && desk.shell.version() >= 4 {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::Exclusive
        };
        let shade = Shade::new(desk, &on, kind, listens)?;
        let surface = desk.compositor.create_surface(&on, ());
        let part = desk.parts.get_subsurface(&surface, &shade.surface, &on, ());
        // The shade gets the pointer everywhere, so pulling an edge goes on beside the board.
        let nothing = desk.compositor.create_region(&on, ());
        surface.set_input_region(Some(&nothing));
        nothing.destroy();
        let viewport = desk.viewporter.get_viewport(&surface, &on, ());
        // The first answers bring the keyboard and the pointer, the size and the scale.
        queue.roundtrip(desk)?;
        while desk.screen.is_none() && !desk.gone {
            queue.blocking_dispatch(desk)?;
        }
        let Some(screen) = desk.screen.filter(|s| s.0 > 0 && s.1 > 0 && !desk.gone) else {
            return Err("the desktop has no place for it".into());
        };
        if let (Some(activation), Some(token)) = (&desk.activation, activation::from_launch()) {
            // Ends the bouncing cursor that says a program is starting.
            activation.activate(token, &shade.surface);
        }

        let (news_in, news) = mpsc::channel();
        let wake = Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?);
        let bell = Bell {
            news: news_in,
            wake: wake.clone(),
        };
        let messenger = Messenger::DropDown(bell);
        board_window::listen(lock, &messenger);
        let board = Board::new(
            dir.to_path_buf(),
            Kept::of(dir),
            fonts::bundled(),
            desk.factor(),
            (desk.pixels(screen.0), 1),
            ink::FRAME,
        );
        let errands = Errands::new(dir.to_path_buf(), messenger);
        errands.listen_to(&board);
        let chosen_path = layout::state_file(dir, "board");
        let floating = on_kde && kde::floating_panel_on_top();
        let mut shown = Self {
            started,
            queue,
            news,
            wake,
            errands,
            board,
            shade,
            surface,
            part,
            viewport,
            sheets: Sheets::new((1, 1), 0),
            outgoing: None,
            gap: if floating { FLOATING_GAP } else { 0 },
            fits: None,
            room: (1, 1),
            span: Span::default(),
            goal: Span::default(),
            chosen: Chosen::load(&chosen_path),
            chosen_path,
            grab: None,
            notes: usize::MAX,
            at_edge: false,
            grabbed: None,
            settle: None,
            pulled: Pulled::default(),
            pane: None,
            slide: Slide {
                from: 0.0,
                at: None,
                down: true,
            },
            stale: true,
            pointer: None,
            on_board: None,
            pressed: None,
            cursor: None,
            held: None,
            away: None,
            input_at: None,
            timing: std::env::var_os("STICKIER_NOTES_TIMING").is_some(),
            measure,
            frames: 0,
            last_frame: None,
            gaps: Vec::new(),
        };
        shown.fit(desk);
        Ok(shown)
    }

    /// Runs until the board has slid back up.
    fn stay(&mut self, desk: &mut Desk) -> Result<(), Box<dyn Error>> {
        desk.ready = true;
        loop {
            self.queue.dispatch_pending(desk)?;
            if desk.gone {
                return Ok(());
            }
            for input in std::mem::take(&mut desk.inputs) {
                self.input(desk, input)?;
            }
            let _ = rustix::io::read(&*self.wake, &mut [0u8; 8]);
            while let Ok(news) = self.news.try_recv() {
                let then = self.errands.hear(&mut self.board, news);
                self.then(desk, then);
                self.stale = true;
            }
            self.fit(desk);
            let now = Instant::now();
            self.repeat(desk, now)?;
            self.board.tend(now);
            self.grow(desk, now);
            if self.away.is_some_and(|at| now >= at + AWAY) {
                self.away = None;
                self.close(desk);
            }
            if !self.slide.down && self.slide.over(now) {
                return Ok(());
            }
            let mut again = None;
            if desk.ready {
                again = self.frame(desk, now)?;
            }
            if self.measure && self.frames > 0 {
                return Ok(());
            }
            self.wait(desk, again)?;
        }
    }

    /// Takes the board off the screen.
    fn leave(mut self) -> Errands {
        // The desktop may have taken it away while someone was writing.
        self.board.finish(Instant::now());
        self.viewport.destroy();
        self.part.destroy();
        self.surface.destroy();
        self.shade.leave();
        drop((self.sheets, self.outgoing));
        let _ = self.queue.flush();
        self.errands
    }

    /// Sleeps until something happens, or until `again`.
    fn wait(&self, desk: &Desk, again: Option<Instant>) -> Result<(), Box<dyn Error>> {
        let sliding_up = self.slide.at.filter(|_| !self.slide.down);
        let wakes = [
            again,
            self.away.map(|at| at + AWAY),
            self.held.map(|(_, at)| at),
            self.board.next_save(),
            // Frames may stop coming, such as when the screen locks: it still closes.
            sliding_up.map(|at| at + UP),
        ];
        let timeout = wakes.into_iter().flatten().min().map(|at| {
            let left = at.saturating_duration_since(Instant::now());
            Timespec {
                tv_sec: left.as_secs() as i64,
                tv_nsec: left.subsec_nanos().into(),
            }
        });
        // `None` means events are waiting already.
        let Some(reading) = self.queue.prepare_read() else {
            return Ok(());
        };
        let mut wanted = PollFlags::IN;
        match self.queue.flush() {
            Err(WaylandError::Io(err)) if err.kind() == io::ErrorKind::WouldBlock => {
                wanted |= PollFlags::OUT;
            }
            result => result?,
        }
        let mut ends = [
            PollFd::new(&desk.connection, wanted),
            PollFd::new(&*self.wake, PollFlags::IN),
        ];
        match poll(&mut ends, timeout.as_ref()) {
            Ok(_) | Err(Errno::INTR) => {}
            Err(err) => return Err(err.into()),
        }
        if ends[0]
            .revents()
            .intersects(PollFlags::IN | PollFlags::ERR | PollFlags::HUP)
        {
            match reading.read() {
                Err(WaylandError::Io(err)) if err.kind() == io::ErrorKind::WouldBlock => {}
                result => {
                    result?;
                }
            }
        }
        Ok(())
    }

    /// Follows the screen's size and scale.
    fn fit(&mut self, desk: &mut Desk) {
        let Some(screen) = desk.screen.filter(|s| s.0 > 0 && s.1 > 0) else {
            return;
        };
        if self.fits.replace((screen, desk.scale)) == Some((screen, desk.scale)) {
            return;
        }
        let height = screen.1.saturating_sub(self.gap as u32).max(1);
        self.room = (
            desk.pixels(screen.0).max(1) as i32,
            desk.pixels(height).max(1) as i32,
        );
        let scale = desk.factor();
        self.board.cut_for(self.room.0 as u32, scale);
        self.board.resize((self.room.0 as u32, 1), scale);
        (self.grab, self.settle) = (None, None);
        self.span = self.chosen_span(desk);
        self.goal = self.span;
        self.board.resize(self.span.size(), scale);
        self.board.redraw_all();
        self.sheets = Sheets::new(self.sheet_size(desk), desk.step().1 as u32 - 1);
        self.pane = None;
        self.stale = true;
        self.tell_place(desk);
    }

    /// A new note that begins a new row gets room for it, if the board's height is its own.
    fn grow(&mut self, desk: &Desk, now: Instant) {
        let notes = self.board.count();
        if std::mem::replace(&mut self.notes, notes) >= notes || self.grab.is_some() {
            return;
        }
        let goal = self.chosen_span(desk);
        if goal.height > self.goal.height {
            self.goal = goal;
            self.settle = Some((self.span, now));
        }
    }

    /// Where the board goes as chosen; what wasn't chosen it decides by its notes.
    fn chosen_span(&self, desk: &Desk) -> Span {
        let width = self.chosen.span(self.room, desk.factor(), 1).width;
        let own = desk.pixels(desk.height(self.board.full_height(width)));
        self.chosen.span(self.room, desk.factor(), own as i32)
    }

    /// How large the board's pictures have to be: as large as it gets while its size changes, so
    /// they are made only once. That is before a pull begins, when the pointer is at an edge.
    fn sheet_size(&self, desk: &Desk) -> (u32, u32) {
        let changes = self.at_edge || self.settle.is_some() || self.span != self.goal;
        let (w, h) = if changes {
            self.room
        } else {
            (self.span.width, self.span.height)
        };
        // Up to one step less one pixel stays clear on each side.
        let over = desk.step().1 - 1;
        ((w + 2 * over) as u32, (h + over) as u32)
    }

    /// Where the board is about to be at `now`.
    fn next_span(&mut self, now: Instant) -> Span {
        let Some((from, at)) = self.settle else {
            return self.goal;
        };
        let t = now.saturating_duration_since(at).as_secs_f32() / SETTLE.as_secs_f32();
        if t >= 1.0 || self.board.calm {
            self.settle = None;
            return self.goal;
        }
        from.toward(self.goal, 1.0 - (1.0 - t).powi(3))
    }

    /// Where someone writes, in logical pixels on the screen: the search, or a note.
    fn writing_at(&self, desk: &Desk) -> (i32, i32) {
        let logical = |pixels: i32| (pixels as f32 / desk.factor()) as i32;
        let left = self.span.left;
        match self.board.writing_at() {
            Some((x, y)) => (logical(left + x), self.gap + logical(y)),
            None => (logical(left) + 90, self.gap + 24),
        }
    }

    /// Lets the input method know where that is now.
    fn tell_place(&self, desk: &mut Desk) {
        desk.writing_at = self.writing_at(desk);
        if let Some(input) = desk.text_input.as_ref().filter(|_| desk.writes) {
            desk.tell_writing_at(input);
        }
    }

    /// Shows what changed. Returns when to look again, unless the next frame or something from
    /// outside comes first.
    fn frame(&mut self, desk: &mut Desk, now: Instant) -> Result<Option<Instant>, Box<dyn Error>> {
        let on = self.queue.handle();
        if self.frames == 1 && self.slide.at.is_none() {
            // The first frame is on screen, however long it took to draw: now it slides.
            self.slide.at = Some(now);
            if self.timing {
                eprintln!("shown by the desktop: {:?}", self.started.elapsed());
            }
        }
        if self.board.calm && self.slide.down {
            self.slide.from = 1.0;
        }
        // The desktop has shown the last frame, so it is done with the pictures before.
        self.outgoing = None;
        let next = self.board.next();
        let due = match next {
            Next::Frame => true,
            Next::At(at) => at <= now,
            Next::Idle => false,
        };
        let mut changed = false;
        let resizes = self.settle.is_some() || self.span != self.goal;
        if (self.stale || due || resizes || self.sheet_size(desk) != self.sheets.size)
            && let Some(mut i) = self.sheets.free(desk, &on)?
        {
            let before = Instant::now();
            let span = self.next_span(now);
            if span != self.span {
                self.span = span;
                self.board.resize(span.size(), desk.factor());
            }
            let size = self.sheet_size(desk);
            if size != self.sheets.size {
                let sheets = self.sheets.of_size(size, desk, &on)?;
                self.outgoing = Some(std::mem::replace(&mut self.sheets, sheets));
                i = self.sheets.free(desk, &on)?.unwrap_or(0);
                if self.grab.is_none() {
                    self.tell_place(desk);
                }
            }
            changed = self.draw(i);
            self.stale = false;
            if desk.writes && self.grab.is_none() && desk.writing_at != self.writing_at(desk) {
                self.tell_place(desk);
            }
            if self.timing && (resizes || self.board.holds()) {
                self.pulled.draws.push(before.elapsed());
                let last = self.pulled.last.replace(now);
                self.pulled.gaps.extend(last.map(|last| now - last));
            }
        }
        let held = self.grab.is_some() || self.board.holds();
        if !held && self.settle.is_none() && self.span == self.goal {
            self.pulled.tell();
        }

        let place = self.slide.place(now);
        let pane = Pane::new(self.span, desk.step());
        let shown = ((pane.height as f32 * place).round() as i32).clamp(1, pane.height);
        if self.pane != Some((pane, shown)) {
            self.pane = Some((pane, shown));
            self.show(desk, pane, shown);
            changed = true;
        }
        changed |= self.shade.show(desk, place);

        let moving = !self.slide.over(now)
            || self.settle.is_some()
            || self.span != self.goal
            || self.board.next() == Next::Frame;
        if !changed {
            return Ok(match self.board.next() {
                _ if moving || self.stale => Some(now + SOON),
                Next::At(at) => Some(at),
                _ => None,
            });
        }
        // What is new about the board is shown when the shade is, so all of it at once.
        self.surface.frame(&on, ());
        self.surface.commit();
        self.shade.surface.commit();
        self.queue.flush()?;
        desk.ready = false;
        self.frames += 1;
        self.tell_times(now);
        self.errands.fetch_fonts(&self.board);
        Ok(None)
    }

    /// Puts the lower end of the board's picture, `shown` high, at the top of the screen, as if
    /// it hung above it.
    fn show(&self, desk: &Desk, pane: Pane, shown: i32) {
        let (width, full) = (pane.pixels.0 as f64, pane.pixels.1 as f64);
        let seen = (shown as f64 * full / pane.height as f64).max(1.0);
        let left = self.sheets.margin as i32 - pane.before;
        self.viewport
            .set_source(left as f64, full - seen, width, seen);
        self.viewport.set_destination(pane.width, shown);
        self.part.set_position(pane.left, self.gap);
        // The desktop needn't draw what is behind this.
        let solid = desk.compositor.create_region(&self.queue.handle(), ());
        let (from, to, low) = pane.solid;
        solid.add(from, 0, to - from, shown - (pane.height - low));
        self.surface.set_opaque_region(Some(&solid));
        solid.destroy();
    }

    /// Draws the board on sheet `i` and hands that to the desktop, if anything changed.
    fn draw(&mut self, i: usize) -> bool {
        let age = self.sheets.age(i);
        let (stride, rows) = self.sheets.size;
        let margin = self.sheets.margin;
        let new = std::mem::take(&mut self.sheets.new);
        let sheet = &mut self.sheets.sheets[i];
        let mut changed = sheet.make_room(self.span.size(), margin, stride);
        let pixels = &mut sheet.memory.pixels()[margin as usize..];
        let mut canvas = Canvas::new(pixels, stride, rows);
        (canvas.width, canvas.height) = self.span.size();
        let drawn = self.board.draw(&mut canvas, age, Instant::now());
        if drawn.is_empty() && changed.is_empty() && !new {
            return false;
        }
        for &(x0, y0, x1, y1) in &drawn {
            let rows = pixels.chunks_mut(stride as usize);
            for row in rows.take(y1 as usize).skip(y0 as usize) {
                for pixel in &mut row[x0 as usize..x1 as usize] {
                    *pixel |= 0xff00_0000;
                }
            }
        }
        changed.extend(drawn);
        if new {
            changed = vec![(-(margin as i32), 0, stride as i32, rows as i32)];
        }
        self.sheets.frame += 1;
        sheet.frame = self.sheets.frame;
        sheet.busy.store(true, Ordering::Release);
        self.surface.attach(Some(&sheet.buffer), 0, 0);
        for (x0, y0, x1, y1) in changed {
            let x = x0 + margin as i32;
            self.surface.damage_buffer(x, y0, x1 - x0, y1 - y0);
        }
        true
    }

    fn tell_times(&mut self, now: Instant) {
        if self.frames == 1 && (self.timing || self.measure) {
            eprintln!("first frame on screen: {:?}", self.started.elapsed());
            if let Some(rss) = crate::resident_memory_kb() {
                eprintln!("memory in use: {rss} KB");
            }
        }
        if !self.timing {
            return;
        }
        // While something is pulled there is always something new; `Pulled` counts that.
        let held = self.grab.is_some() || self.board.holds();
        if let Some(at) = self.input_at.take().filter(|_| !held) {
            eprintln!("input to screen: {:?}", at.elapsed());
        }
        if self.slide.over(now) {
            if !self.gaps.is_empty() {
                self.gaps.sort();
                let (n, last) = (self.gaps.len(), self.gaps.len() - 1);
                let (middle, worst) = (self.gaps[n / 2], self.gaps[last]);
                eprintln!("slide: {n} frames, {middle:?} apart, at most {worst:?}");
                self.gaps.clear();
            }
            self.last_frame = None;
        } else if self.slide.at.is_some() {
            let last = self.last_frame.replace(now);
            self.gaps.extend(last.map(|last| now - last));
        }
    }

    /// Sends the board back up. The keyboard and the pointer go to what is under it at once.
    fn close(&mut self, desk: &Desk) {
        if !self.slide.down {
            return;
        }
        let now = Instant::now();
        self.let_go(desk);
        self.board.let_go(now);
        self.stale = true;
        if !self.board.finish(now) {
            // Something isn't saved: it stays, and says so.
            self.away = None;
            return;
        }
        let from = if self.board.calm {
            0.0
        } else {
            self.slide.place(now)
        };
        self.slide = Slide {
            from,
            at: Some(if from == 0.0 { now - UP } else { now }),
            down: false,
        };
        self.held = None;
        self.reach_through(desk, true);
    }

    /// The board was asked for again while it was on its way up.
    fn come_back(&mut self, desk: &Desk) {
        let now = Instant::now();
        self.slide = Slide {
            from: self.slide.place(now),
            at: Some(now),
            down: true,
        };
        self.away = None;
        self.reach_through(desk, false);
        self.stale = true;
    }

    /// Lets the keyboard and the pointer through to what is under the board, or not.
    fn reach_through(&self, desk: &Desk, through: bool) {
        let nothing = desk.compositor.create_region(&self.queue.handle(), ());
        let shade = &self.shade;
        shade.surface.set_input_region(through.then_some(&nothing));
        shade.layer.set_keyboard_interactivity(if through {
            KeyboardInteractivity::None
        } else {
            shade.listens
        });
        self.shade.surface.commit();
        nothing.destroy();
    }

    fn then(&mut self, desk: &Desk, then: Then) {
        match then {
            Then::Nothing => {}
            Then::Close => self.close(desk),
            Then::Show(answer) => {
                if answer.send(true).is_err() {
                } else if self.slide.down {
                    self.close(desk);
                } else {
                    self.come_back(desk);
                }
            }
        }
    }

    /// Does what the board asked for. A note that opens takes the board's place.
    fn act(&mut self, desk: &mut Desk, ask: Option<Ask>) -> Result<(), Box<dyn Error>> {
        let opens = matches!(ask, Some(Ask::Open(_)));
        let activation = if opens { self.token(desk)? } else { None };
        let then = self.errands.run(&mut self.board, ask, activation);
        self.then(desk, then);
        if opens {
            self.close(desk);
        }
        self.stale = true;
        Ok(())
    }

    /// Asks the desktop for the token that lets a note come forward.
    fn token(&mut self, desk: &mut Desk) -> Result<Option<String>, Box<dyn Error>> {
        let Some(activation) = &desk.activation else {
            return Ok(None);
        };
        let request = activation.get_activation_token(&self.queue.handle(), ());
        request.set_serial(desk.serial, &desk.seat);
        request.set_surface(&self.shade.surface);
        request.set_app_id(cli::APP_ID.into());
        request.commit();
        self.queue.roundtrip(desk)?;
        request.destroy();
        Ok(desk.token.take())
    }

    fn input(&mut self, desk: &mut Desk, input: Input) -> Result<(), Box<dyn Error>> {
        let now = Instant::now();
        if let Input::Focus(here) = input {
            self.away = (!here).then_some(now);
            self.held = None;
            return Ok(());
        }
        // On its way up it is no longer there for anyone.
        if !self.slide.down {
            return Ok(());
        }
        self.input_at.get_or_insert(now);
        self.stale = true;
        match input {
            Input::Key(key) => {
                let (rate, delay) = desk.repeat;
                self.held = (rate > 0 && desk.keys.repeats(key))
                    .then(|| (key, now + Duration::from_millis(delay.max(0) as u64)));
                let press = desk.keys.press(key).filter(|_| !desk.composing);
                if press == Some(Press::Escape)
                    && let Some(grab) = self.grab.take()
                {
                    self.goal = grab.start;
                    self.settle = Some((self.span, now));
                    self.point_cursor(desk);
                } else if let Some(press) = press {
                    if !self.board.repeats(&press) {
                        self.held = None;
                    }
                    let ask = self.board.stroke(press, desk.keys.mods(), now);
                    self.act(desk, ask)?;
                }
            }
            Input::KeyUp(key) => {
                self.held.take_if(|(held, _)| *held == key);
            }
            Input::Text(text) => {
                self.board.stroke(Press::Text(text), Mods::default(), now);
            }
            Input::Point(at) => {
                let scale = desk.factor();
                self.pointer = at.map(|(x, y)| (x as f32 * scale, y as f32 * scale));
                if at.is_none() {
                    // Such as when the screen locks: an edge stays where it was pulled to.
                    self.let_go(desk);
                    self.board.let_go(now);
                    self.pressed = None;
                    self.cursor = None;
                    self.at_edge = false;
                }
                if let (Some(grab), Some(at)) = (&self.grab, self.pointer) {
                    let by = (at.0 - grab.from.0, at.1 - grab.from.1);
                    let by = (by.0.round() as i32, by.1.round() as i32);
                    self.goal = grab.start.pulled(grab.edge, by, self.room, scale);
                    return Ok(());
                }
                self.on_board = self.pointer.and_then(|at| self.place_on_board(desk, at));
                // A note in someone's hand follows it past the edges of the board too.
                let beside = self.pointer.filter(|_| self.board.holds());
                let beside = beside.map(|at| self.on_the_picture(desk, at));
                self.board.point(self.on_board.or(beside));
                self.point_cursor(desk);
            }
            Input::Button(button, true) => {
                let handle = self.handle(desk);
                match (handle, self.on_board) {
                    (Some((edge, at)), _) if button == LEFT => self.take_hold(desk, edge, at, now),
                    (None, None) => self.close(desk),
                    (None, Some(at)) if button == LEFT => {
                        self.pressed = Some(self.board.spot(at));
                        self.board.hold(at, now);
                    }
                    _ => {}
                }
            }
            Input::Button(LEFT, false) => {
                if self.board.let_go(now) || self.grab.is_some() {
                    self.let_go(desk);
                    self.pressed = None;
                    self.on_board = self.pointer.and_then(|at| self.place_on_board(desk, at));
                    self.board.point(self.on_board);
                    self.point_cursor(desk);
                } else if let (Some(pressed), Some(at)) = (self.pressed.take(), self.on_board)
                    && pressed == self.board.spot(at)
                {
                    // A click counts when it is let go where it began.
                    let ask = self.board.click(at, now);
                    self.act(desk, ask)?;
                }
            }
            Input::Button(..) | Input::Focus(_) => {}
            Input::Wheel(turns) => {
                let step = self.board.wheel_step();
                self.board.wheel(turns as f32 * step, true);
            }
            Input::Drag(by) => self.board.wheel(by as f32 * desk.factor(), false),
        }
        Ok(())
    }

    /// The place on the board, in pixels, at `(x, y)` on the screen; `None` beside it.
    fn place_on_board(&self, desk: &Desk, at: (f32, f32)) -> Option<(f32, f32)> {
        let (x, y) = self.on_the_picture(desk, at);
        let (w, h) = (self.span.width as f32, self.span.height as f32);
        ((0.0..w).contains(&x) && (0.0..h).contains(&y)).then_some((x, y))
    }

    /// `(x, y)` on the screen from the board's corner, in pixels.
    fn on_the_picture(&self, desk: &Desk, (x, y): (f32, f32)) -> (f32, f32) {
        // While it slides, its top is above the screen.
        let above = self.pane.map_or(0, |(pane, shown)| pane.height - shown);
        let down = (above - self.gap) as f32 * desk.factor();
        (x - self.span.left as f32, y + down)
    }

    /// The edge the pointer can take hold of, and where the pointer is.
    fn handle(&self, desk: &Desk) -> Option<(Edge, (f32, f32))> {
        let pointer = self.pointer?;
        if !self.slide.over(Instant::now()) {
            return None;
        }
        let near = NEAR * desk.factor();
        let onto = |v: f32, long: i32| {
            let last = long as f32 - 1.0;
            if (-near..long as f32 + near).contains(&v) {
                v.clamp(0.0, last)
            } else {
                v
            }
        };
        let (x, y) = self.on_the_picture(desk, pointer);
        // Above the board is the panel.
        let y = if y < 0.0 {
            y
        } else {
            onto(y, self.span.height)
        };
        let at = (onto(x, self.span.width), y);
        self.board.edge(at).map(|edge| (edge, pointer))
    }

    /// Begins to pull an edge. Twice in a row gives the board its own size back.
    fn take_hold(&mut self, desk: &Desk, edge: Edge, at: (f32, f32), now: Instant) {
        self.pressed = None;
        self.on_board = None;
        self.board.point(None);
        let last = self.grabbed.replace((edge, at, now));
        let twice = last.is_some_and(|(e, p, then)| {
            let far = (p.0 - at.0).abs().max((p.1 - at.1).abs());
            e == edge && now - then < DOUBLE.0 && far < DOUBLE.1 * desk.factor()
        });
        if twice {
            self.grabbed = None;
            self.chosen.forget_span();
            self.goal = self.chosen_span(desk);
            self.settle = Some((self.span, now));
            self.keep_chosen();
            return;
        }
        (self.goal, self.settle) = (self.span, None);
        self.grab = Some(Grab {
            edge,
            from: at,
            start: self.span,
        });
    }

    /// Ends a pull: the board stays like this, also the next time.
    fn let_go(&mut self, desk: &Desk) {
        if let Some(grab) = self.grab.take()
            && self.goal != grab.start
        {
            self.chosen.choose(self.goal, self.room, desk.factor());
            self.keep_chosen();
        }
    }

    fn keep_chosen(&self) {
        let bytes = self.chosen.text().into_bytes();
        self.board.keep(self.chosen_path.clone(), bytes);
    }

    fn point_cursor(&mut self, desk: &Desk) {
        let edge = self.grab.as_ref().map(|grab| grab.edge);
        let free = !self.board.holds();
        let edge = edge.or_else(|| self.handle(desk).filter(|_| free).map(|(edge, _)| edge));
        self.at_edge = edge.is_some();
        let at = self.on_board.or(self.pointer.filter(|_| !free));
        let shape = match (edge, at.map(|at| self.board.cursor(at))) {
            (Some(edge), _) => match (edge.left, edge.right, edge.bottom) {
                (true, _, true) => Shape::NeswResize,
                (_, true, true) => Shape::NwseResize,
                (_, _, true) => Shape::NsResize,
                _ => Shape::EwResize,
            },
            (_, None | Some(Cursor::Arrow)) => Shape::Default,
            (_, Some(Cursor::Hand)) => Shape::Pointer,
            (_, Some(Cursor::Text)) => Shape::Text,
            (_, Some(Cursor::Grab)) => Shape::Grabbing,
            (_, Some(Cursor::Side)) => Shape::EwResize,
            (_, Some(Cursor::Down)) => Shape::NsResize,
            (_, Some(Cursor::Falling)) => Shape::NwseResize,
            (_, Some(Cursor::Rising)) => Shape::NeswResize,
        };
        if self.pointer.is_some() && self.cursor.replace(shape) != Some(shape) {
            desk.set_shape(shape);
        }
    }

    /// Types the key held down again, as often as is due.
    fn repeat(&mut self, desk: &mut Desk, now: Instant) -> Result<(), Box<dyn Error>> {
        while let Some((key, at)) = self.held
            && at <= now
        {
            let gap = Duration::from_secs(1) / desk.repeat.0.max(1) as u32;
            // After a stall, go on from now instead of catching up.
            self.held = Some((key, (at + gap).max(now)));
            if self.held.is_some_and(|(_, next)| next == now) {
                self.held = Some((key, now + gap));
            }
            let Some(press) = desk.keys.press(key) else {
                self.held = None;
                break;
            };
            self.input_at.get_or_insert(now);
            let ask = self.board.stroke(press, desk.keys.mods(), now);
            self.act(desk, ask)?;
        }
        Ok(())
    }
}

impl Pulled {
    /// Says how a pull went that is over.
    fn tell(&mut self) {
        let Self {
            mut gaps,
            mut draws,
            ..
        } = std::mem::take(self);
        if gaps.is_empty() {
            return;
        }
        gaps.sort();
        draws.sort();
        let middle = |times: &[Duration]| (times[times.len() / 2], times[times.len() - 1]);
        let ((gap, longest), (draw, slowest)) = (middle(&gaps), middle(&draws));
        eprintln!(
            "resize: {} frames, {gap:?} apart, at most {longest:?}; drawing {draw:?}, at most \
             {slowest:?}",
            draws.len()
        );
    }
}

impl Shade {
    fn new(
        desk: &Desk,
        on: &QueueHandle<Desk>,
        kind: &str,
        listens: KeyboardInteractivity,
    ) -> io::Result<Self> {
        let surface = desk.compositor.create_surface(on, ());
        let layer = desk
            .shell
            .get_layer_surface(&surface, None, Layer::Top, kind.into(), on, ());
        layer.set_anchor(Anchor::all());
        layer.set_keyboard_interactivity(listens);
        let viewport = desk.viewporter.get_viewport(&surface, on, ());
        let fraction = desk.scales.get_fractional_scale(&surface, on, ());
        surface.commit();
        let mut memory = Shared::new(desk, on, SHADES as usize * 4)?;
        let buffers = (0..SHADES)
            .map(|step| {
                // Black, more and more of it.
                memory.pixels()[step as usize] = (SHADE * (step + 1) / SHADES) << 24;
                let format = wl_shm::Format::Argb8888;
                let kept = Arc::new(AtomicBool::new(false));
                let at = step as i32 * 4;
                memory.pool.create_buffer(at, 1, 1, 4, format, on, kept)
            })
            .collect();
        Ok(Self {
            surface,
            layer,
            listens,
            fraction,
            viewport,
            buffers,
            _memory: memory,
            shown: None,
        })
    }

    /// Gets as dark as fits a board that is this far down. Whether that changed anything.
    fn show(&mut self, desk: &Desk, place: f32) -> bool {
        let Some(size) = desk.screen else {
            return false;
        };
        let step = ((place * SHADES as f32) as usize).min(self.buffers.len() - 1);
        if self.shown.replace((step, size)) == Some((step, size)) {
            return false;
        }
        self.surface.attach(Some(&self.buffers[step]), 0, 0);
        self.surface.damage_buffer(0, 0, 1, 1);
        self.viewport.set_destination(size.0 as i32, size.1 as i32);
        true
    }

    fn leave(self) {
        self.viewport.destroy();
        self.fraction.destroy();
        self.layer.destroy();
        self.surface.destroy();
        for buffer in &self.buffers {
            buffer.destroy();
        }
    }
}

/// Handlers all take the same arguments; most need only a few of them.
macro_rules! on {
    ($proxy:ty, $data:ty, |$desk:ident, $object:pat_param, $event:ident, $about:pat_param, $queue:pat_param| $body:block) => {
        impl Dispatch<$proxy, $data> for Desk {
            fn event(
                $desk: &mut Self,
                $object: &$proxy,
                $event: <$proxy as Proxy>::Event,
                $about: &$data,
                _: &Connection,
                $queue: &QueueHandle<Self>,
            ) $body
        }
    };
}

on!(
    wl_registry::WlRegistry,
    GlobalListContents,
    |_desk, _, _event, _, _| {}
);
delegate_noop!(Desk: wl_compositor::WlCompositor);
delegate_noop!(Desk: wl_region::WlRegion);
delegate_noop!(Desk: wl_subcompositor::WlSubcompositor);
delegate_noop!(Desk: wl_subsurface::WlSubsurface);
delegate_noop!(Desk: wl_shm_pool::WlShmPool);
delegate_noop!(Desk: ignore wl_shm::WlShm);
delegate_noop!(Desk: ignore wl_surface::WlSurface);
delegate_noop!(Desk: ZwlrLayerShellV1);
delegate_noop!(Desk: WpViewporter);
delegate_noop!(Desk: WpViewport);
delegate_noop!(Desk: WpFractionalScaleManagerV1);
delegate_noop!(Desk: WpCursorShapeManagerV1);
delegate_noop!(Desk: WpCursorShapeDeviceV1);
delegate_noop!(Desk: ZwpTextInputManagerV3);
delegate_noop!(Desk: XdgActivationV1);

on!(wl_callback::WlCallback, (), |desk, _, _event, _, _| {
    desk.ready = true;
});

on!(
    wl_buffer::WlBuffer,
    Arc<AtomicBool>,
    |_desk, _, event, busy, _| {
        if let wl_buffer::Event::Release = event {
            busy.store(false, Ordering::Release);
        }
    }
);

on!(WpFractionalScaleV1, (), |desk, _, event, _, _| {
    if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
        // Nothing sensible is outside of this, and 0 would divide by zero.
        desk.scale = scale.clamp(60, 1200);
    }
});

on!(ZwlrLayerSurfaceV1, (), |desk, layer, event, _, _| {
    match event {
        zwlr_layer_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } => {
            layer.ack_configure(serial);
            desk.screen = Some((width, height));
        }
        zwlr_layer_surface_v1::Event::Closed => desk.gone = true,
        _ => {}
    }
});

on!(wl_seat::WlSeat, (), |desk, seat, event, _, queue| {
    let wl_seat::Event::Capabilities {
        capabilities: WEnum::Value(has),
    } = event
    else {
        return;
    };
    if has.contains(wl_seat::Capability::Keyboard) && desk.keyboard.is_none() {
        desk.keyboard = Some(seat.get_keyboard(queue, ()));
        desk.text_input = desk
            .writing
            .as_ref()
            .map(|writing| writing.get_text_input(seat, queue, ()));
    }
    if has.contains(wl_seat::Capability::Pointer) && desk.pointer.is_none() {
        let pointer = seat.get_pointer(queue, ());
        desk.shape = desk
            .shapes
            .as_ref()
            .map(|shapes| shapes.get_pointer(&pointer, queue, ()));
        desk.pointer = Some(pointer);
    }
});

on!(wl_keyboard::WlKeyboard, (), |desk, _, event, _, _| {
    match event {
        wl_keyboard::Event::Keymap {
            format: WEnum::Value(wl_keyboard::KeymapFormat::XkbV1),
            fd,
            size,
        } => desk.keys.set_layout(&File::from(fd), size as usize),
        wl_keyboard::Event::Enter { serial, .. } => {
            desk.serial = serial;
            desk.inputs.push(Input::Focus(true));
        }
        wl_keyboard::Event::Leave { .. } => desk.inputs.push(Input::Focus(false)),
        wl_keyboard::Event::Key {
            serial, key, state, ..
        } => match state {
            WEnum::Value(wl_keyboard::KeyState::Pressed) => {
                desk.serial = serial;
                desk.inputs.push(Input::Key(key));
            }
            WEnum::Value(wl_keyboard::KeyState::Released) => desk.inputs.push(Input::KeyUp(key)),
            _ => {}
        },
        wl_keyboard::Event::Modifiers {
            mods_depressed,
            mods_latched,
            mods_locked,
            group,
            ..
        } => desk
            .keys
            .set_modifiers(mods_depressed, mods_latched, mods_locked, group),
        wl_keyboard::Event::RepeatInfo { rate, delay } => desk.repeat = (rate, delay),
        _ => {}
    }
});

on!(wl_pointer::WlPointer, (), |desk, _, event, _, _| {
    match event {
        wl_pointer::Event::Enter {
            serial,
            surface_x,
            surface_y,
            ..
        } => {
            desk.pointer_serial = serial;
            desk.inputs.push(Input::Point(Some((surface_x, surface_y))));
        }
        wl_pointer::Event::Leave { .. } => desk.inputs.push(Input::Point(None)),
        wl_pointer::Event::Motion {
            surface_x,
            surface_y,
            ..
        } => {
            // Only the last place counts.
            if let Some(Input::Point(Some(_))) = desk.inputs.last() {
                desk.inputs.pop();
            }
            desk.inputs.push(Input::Point(Some((surface_x, surface_y))));
        }
        wl_pointer::Event::Button {
            serial,
            button,
            state,
            ..
        } => {
            let down = state == WEnum::Value(wl_pointer::ButtonState::Pressed);
            if down {
                desk.serial = serial;
            }
            desk.inputs.push(Input::Button(button, down));
        }
        wl_pointer::Event::AxisSource {
            axis_source: WEnum::Value(source),
        } => desk.by_finger = source != wl_pointer::AxisSource::Wheel,
        wl_pointer::Event::Axis {
            axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
            value,
            ..
        } => desk.dragged += value,
        wl_pointer::Event::AxisDiscrete {
            axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
            discrete,
        } => desk.turned += discrete as f64,
        wl_pointer::Event::AxisValue120 {
            axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
            value120,
        } => desk.turned += value120 as f64 / 120.0,
        wl_pointer::Event::Frame => {
            let turned = std::mem::take(&mut desk.turned);
            let dragged = std::mem::take(&mut desk.dragged);
            if turned != 0.0 {
                desk.inputs.push(Input::Wheel(turned));
            } else if dragged != 0.0 && desk.by_finger {
                desk.inputs.push(Input::Drag(dragged));
            }
        }
        _ => {}
    }
});

on!(ZwpTextInputV3, (), |desk, input, event, _, _| {
    use zwp_text_input_v3::Event;
    match event {
        Event::Enter { .. } => {
            input.enable();
            desk.writes = true;
            desk.tell_writing_at(input);
        }
        Event::Leave { .. } => {
            input.disable();
            input.commit();
            (desk.composing, desk.writes) = (false, false);
        }
        Event::PreeditString { text, .. } => {
            desk.preedit = text.is_some_and(|text| !text.is_empty());
        }
        Event::CommitString { text } => desk.written = text.unwrap_or_default(),
        Event::Done { .. } => {
            desk.composing = std::mem::take(&mut desk.preedit);
            let written = std::mem::take(&mut desk.written);
            if !written.is_empty() {
                desk.inputs.push(Input::Text(written));
            }
        }
        _ => {}
    }
});

on!(XdgActivationTokenV1, (), |desk, _, event, _, _| {
    if let xdg_activation_token_v1::Event::Done { token } = event {
        desk.token = Some(token);
    }
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_board_is_never_blurred_or_cut_off() {
        for scale in [60u32, 120, 132, 150, 160, 180, 210, 240, 121] {
            let common = (1..=scale)
                .rev()
                .find(|v| scale % v == 0 && 120 % v == 0)
                .unwrap() as i32;
            let step = (120 / common, scale as i32 / common);
            for n in 0..2000 {
                let span = Span {
                    left: n * 7 % 911,
                    width: 300 + n * 13 % 1700,
                    height: 200 + n * 11 % 1300,
                };
                let pane = Pane::new(span, step);
                // Whole pixels, all of the board, and less than a step more.
                let px = |logical: i32| logical * scale as i32 / 120;
                assert_eq!(pane.left * scale as i32 % 120, 0);
                assert_eq!(pane.pixels, (px(pane.width), px(pane.height)));
                assert_eq!(px(pane.left) + pane.before, span.left);
                assert!((0..step.1).contains(&pane.before));
                let after = pane.pixels.0 - pane.before - span.width;
                assert!((0..step.1).contains(&after), "{span:?} {pane:?}");
                assert!((0..step.1).contains(&(pane.pixels.1 - span.height)));
                let (from, to, low) = pane.solid;
                assert!(px(from) >= pane.before && px(to) <= pane.before + span.width);
                assert!(px(low) <= span.height);
            }
        }
    }
}
