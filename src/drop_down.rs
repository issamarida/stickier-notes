//! The board that slides down from the top of the screen, under the panel and over whatever is
//! open, ready to type in at once. Esc, a click outside or going to another window sends it back.
//!
//! winit can't place such a surface, so this talks to Wayland itself, through the layer shell
//! that KDE Plasma, Hyprland, Sway and COSMIC have. GNOME and X11 don't: there `run` hands back,
//! and the board opens in a window.
//!
//! Sliding draws nothing. The board is drawn once, and each frame only shows more of it: the
//! desktop's graphics card does the rest. When nothing moves, this sleeps in `poll`.

use crate::board::{Ask, Board, Next, Press, Spot, pins_path};
use crate::errands::{Errands, Messenger, News, Then};
use crate::instance::Lock;
use crate::keyboard::Keyboard;
use crate::render::Canvas;
use crate::{activation, board_window, cli, fonts, ink, kde};
use memmap2::MmapMut;
use rustix::event::{EventfdFlags, PollFd, PollFlags, Timespec, eventfd, poll};
use rustix::fs::{MemfdFlags, memfd_create};
use rustix::io::Errno;
use std::error::Error;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_region, wl_registry,
    wl_seat, wl_shm, wl_shm_pool, wl_surface,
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
/// The most of the screen it covers.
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
    /// Where the pointer is on the board, in logical pixels.
    Point(Option<(f64, f64)>),
    /// The button that went down or up, and whether that was on the board.
    Button(u32, bool, bool),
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
    board: Option<wl_surface::WlSurface>,
    /// The size of the screen without its panels, and of the board, in logical pixels.
    screen: Option<(u32, u32)>,
    room: Option<(u32, u32)>,
    /// Pixels in 120 logical pixels.
    scale: u32,
    /// The desktop is ready for the next frame.
    ready: bool,
    /// The desktop took the board away, such as with the screen it was on.
    gone: bool,
    /// Counts what the person did, to prove to the desktop that they did.
    serial: u32,
    pointer_serial: u32,
    pointer_on_board: bool,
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
            board: None,
            screen: None,
            room: None,
            scale: 120,
            ready: false,
            gone: false,
            serial: 0,
            pointer_serial: 0,
            pointer_on_board: false,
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
        (1..=height)
            .rev()
            .take(120)
            .find(|h| (h * self.scale).is_multiple_of(120))
            .unwrap_or(height)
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
    busy: Arc<std::sync::atomic::AtomicBool>,
    /// Which frame it holds; 0 is none.
    frame: u64,
}

/// The pictures of the board, all of one size. One will do if the desktop is quick to let go
/// of it, so the second is only made when needed.
struct Sheets {
    size: (u32, u32),
    sheets: Vec<Sheet>,
    frame: u64,
}

impl Sheets {
    /// A picture that may be drawn on, the newest there is: least has to be drawn again.
    fn free(&mut self, desk: &Desk, on: &QueueHandle<Desk>) -> io::Result<Option<usize>> {
        use std::sync::atomic::{AtomicBool, Ordering};
        let free = |s: &(usize, &Sheet)| !s.1.busy.load(Ordering::Acquire);
        let newest = self.sheets.iter().enumerate().filter(free);
        if let Some((i, _)) = newest.max_by_key(|(_, s)| s.frame) {
            return Ok(Some(i));
        }
        if self.sheets.len() == 2 {
            return Ok(None);
        }
        let (w, h) = self.size;
        let memory = Shared::new(desk, on, w as usize * h as usize * 4)?;
        let busy = Arc::new(AtomicBool::new(false));
        let (w, h) = (w as i32, h as i32);
        let format = wl_shm::Format::Xrgb8888;
        let buffer = memory
            .pool
            .create_buffer(0, w, h, w * 4, format, on, busy.clone());
        self.sheets.push(Sheet {
            memory,
            buffer,
            busy,
            frame: 0,
        });
        Ok(Some(self.sheets.len() - 1))
    }

    /// How many frames ago sheet `i` was drawn; 0 means its content is of no use.
    fn age(&self, i: usize) -> u8 {
        match self.sheets[i].frame {
            0 => 0,
            frame => u8::try_from(self.frame + 1 - frame).unwrap_or(0),
        }
    }
}

impl Drop for Sheets {
    fn drop(&mut self) {
        for sheet in &self.sheets {
            sheet.buffer.destroy();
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

/// The dark layer over the rest of the screen. It is one pixel, stretched, and catches clicks.
struct Shade {
    surface: wl_surface::WlSurface,
    layer: ZwlrLayerSurfaceV1,
    viewport: WpViewport,
    buffers: Vec<wl_buffer::WlBuffer>,
    _memory: Shared,
    /// The step and size shown now.
    shown: Option<(usize, (u32, u32))>,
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
    layer: ZwlrLayerSurfaceV1,
    /// How the board gets the keyboard on this desktop.
    listens: KeyboardInteractivity,
    viewport: WpViewport,
    fraction: WpFractionalScaleV1,
    sheets: Sheets,
    /// The board's size in logical pixels, and how much of its height is shown.
    size: (u32, u32),
    shown: u32,
    slide: Slide,
    /// Something may look different.
    stale: bool,

    pointer: Option<(f32, f32)>,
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

        let shade = Shade::new(desk, &on, kind)?;
        let surface = desk.compositor.create_surface(&on, ());
        let layer =
            desk.shell
                .get_layer_surface(&surface, None, Layer::Top, kind.into(), &on, Part::Board);
        layer.set_anchor(Anchor::Top | Anchor::Left | Anchor::Right);
        // On KDE the board gets the keyboard and lets go of it for another window. Elsewhere
        // only `Exclusive` is sure to bring the keyboard over at once.
        let listens = if on_kde && layer.version() >= 4 {
            KeyboardInteractivity::OnDemand
        } else {
            KeyboardInteractivity::Exclusive
        };
        layer.set_keyboard_interactivity(listens);
        layer.set_size(0, 1);
        if on_kde && kde::floating_panel_on_top() {
            layer.set_margin(FLOATING_GAP, 0, 0, 0);
        }
        let viewport = desk.viewporter.get_viewport(&surface, &on, ());
        let fraction = desk.scales.get_fractional_scale(&surface, &on, ());
        surface.commit();
        desk.board = Some(surface.clone());
        // The first answers bring the keyboard and the pointer, the sizes and the scale.
        queue.roundtrip(desk)?;
        while (desk.screen.is_none() || desk.room.is_none()) && !desk.gone {
            queue.blocking_dispatch(desk)?;
        }
        let Some((width, _)) = desk.room.filter(|room| room.0 > 0 && !desk.gone) else {
            return Err("the desktop has no place for it".into());
        };
        if let (Some(activation), Some(token)) = (&desk.activation, activation::from_launch()) {
            // Ends the bouncing cursor that says a program is starting.
            activation.activate(token, &surface);
        }

        let (news_in, news) = mpsc::channel();
        let wake = Arc::new(eventfd(0, EventfdFlags::CLOEXEC | EventfdFlags::NONBLOCK)?);
        let bell = Bell {
            news: news_in,
            wake: wake.clone(),
        };
        let messenger = Messenger::DropDown(bell);
        board_window::listen(lock, &messenger);
        let mut board = Board::new(
            dir.to_path_buf(),
            pins_path(dir),
            fonts::bundled(),
            desk.factor(),
            (desk.pixels(width), 1),
            ink::FRAME,
        );
        let height = desk.height(board.full_height());
        let size = (desk.pixels(width), desk.pixels(height));
        board.resize(size, desk.factor());
        Ok(Self {
            started,
            queue,
            news,
            wake,
            errands: Errands::new(dir.to_path_buf(), messenger),
            board,
            shade,
            surface,
            layer,
            listens,
            viewport,
            fraction,
            sheets: Sheets {
                size,
                sheets: Vec::new(),
                frame: 0,
            },
            size: (width, height),
            shown: 0,
            slide: Slide {
                from: 0.0,
                at: None,
                down: true,
            },
            stale: true,
            pointer: None,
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
        })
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
    fn leave(self) -> Errands {
        self.shade.leave();
        self.viewport.destroy();
        self.fraction.destroy();
        self.layer.destroy();
        self.surface.destroy();
        drop(self.sheets);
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
    fn fit(&mut self, desk: &Desk) {
        let Some((width, _)) = desk.room.filter(|room| room.0 > 0) else {
            return;
        };
        let pixels = (desk.pixels(width), desk.pixels(self.size.1));
        if pixels == self.sheets.size && width == self.size.0 {
            return;
        }
        self.board.resize((desk.pixels(width), 1), desk.factor());
        let height = desk.height(self.board.full_height());
        let pixels = (desk.pixels(width), desk.pixels(height));
        self.board.resize(pixels, desk.factor());
        self.sheets = Sheets {
            size: pixels,
            sheets: Vec::new(),
            frame: 0,
        };
        self.size = (width, height);
        self.shown = 0;
        self.stale = true;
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
        let next = self.board.next();
        let due = match next {
            Next::Frame => true,
            Next::At(at) => at <= now,
            Next::Idle => false,
        };
        let mut changed = false;
        if (self.stale || due)
            && let Some(i) = self.sheets.free(desk, &on)?
        {
            changed = self.draw(i);
            self.stale = false;
        }

        let place = self.slide.place(now);
        let height = self.size.1;
        let shown = ((height as f32 * place).round() as u32).clamp(1, height);
        if shown != self.shown {
            self.shown = shown;
            let (width, full) = (self.sheets.size.0 as f64, self.sheets.size.1 as f64);
            let seen = (shown as f64 * full / height as f64).max(1.0);
            // Its lower end comes first, as if the board hung above the screen.
            self.viewport.set_source(0.0, full - seen, width, seen);
            self.viewport
                .set_destination(self.size.0 as i32, shown as i32);
            self.layer.set_size(0, shown);
            changed = true;
        }
        self.shade.show(desk, place);

        let moving = !self.slide.over(now) || self.board.next() == Next::Frame;
        if !changed {
            return Ok(match self.board.next() {
                _ if moving || self.stale => Some(now + SOON),
                Next::At(at) => Some(at),
                _ => None,
            });
        }
        self.surface.frame(&on, ());
        self.surface.commit();
        self.queue.flush()?;
        desk.ready = false;
        self.frames += 1;
        self.tell_times(now);
        self.errands.fetch_fonts(&self.board);
        Ok(None)
    }

    /// Draws the board on sheet `i` and hands that to the desktop, if anything changed.
    fn draw(&mut self, i: usize) -> bool {
        let age = self.sheets.age(i);
        let (width, height) = self.sheets.size;
        let sheet = &mut self.sheets.sheets[i];
        let mut canvas = Canvas {
            pixels: &mut sheet.memory.pixels()[..width as usize * height as usize],
            width,
            height,
        };
        let drawn = self.board.draw(&mut canvas, age, Instant::now());
        if drawn.is_empty() {
            return false;
        }
        self.sheets.frame += 1;
        sheet.frame = self.sheets.frame;
        sheet.busy.store(true, std::sync::atomic::Ordering::Release);
        self.surface.attach(Some(&sheet.buffer), 0, 0);
        for (x0, y0, x1, y1) in drawn {
            self.surface.damage_buffer(x0, y0, x1 - x0, y1 - y0);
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
        if let Some(at) = self.input_at.take() {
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
        self.stale = true;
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
        for surface in [&self.surface, &self.shade.surface] {
            surface.set_input_region(through.then_some(&nothing));
        }
        self.layer.set_keyboard_interactivity(if through {
            KeyboardInteractivity::None
        } else {
            self.listens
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
        let opens = matches!(ask, Some(Ask::Open(_) | Ask::New));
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
        request.set_surface(&self.surface);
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
                if let Some(press) = desk.keys.press(key).filter(|_| !desk.composing) {
                    if !again_and_again(&press) {
                        self.held = None;
                    }
                    let ask = self.board.press(press, now);
                    self.act(desk, ask)?;
                }
            }
            Input::KeyUp(key) => {
                self.held.take_if(|(held, _)| *held == key);
            }
            Input::Text(text) => {
                self.board.press(Press::Text(text), now);
            }
            Input::Point(at) => {
                let scale = desk.factor();
                self.pointer = at.map(|(x, y)| (x as f32 * scale, y as f32 * scale));
                if at.is_none() {
                    self.pressed = None;
                    self.cursor = None;
                }
                self.board.point(self.pointer);
                self.point_cursor(desk);
            }
            Input::Button(_, true, false) => self.close(desk),
            Input::Button(LEFT, down, _) => {
                let Some(at) = self.pointer else {
                    return Ok(());
                };
                let spot = self.board.spot(at);
                if down {
                    self.pressed = Some(spot);
                } else if self.pressed.take() == Some(spot) {
                    // A click counts when it is let go where it began.
                    let ask = self.board.click(at, now);
                    self.act(desk, ask)?;
                }
            }
            Input::Button(..) | Input::Focus(_) => {}
            Input::Wheel(turns) => {
                let step = self.board.wheel_step();
                self.board.scroll_by(turns as f32 * step, true);
            }
            Input::Drag(by) => self.board.scroll_by(by as f32 * desk.factor(), false),
        }
        Ok(())
    }

    fn point_cursor(&mut self, desk: &Desk) {
        let shape = match self.pointer.map(|at| self.board.spot(at)) {
            None | Some(Spot::Frame | Spot::Wall) => Shape::Default,
            _ => Shape::Pointer,
        };
        if self.cursor.replace(shape) != Some(shape) {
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
            let ask = self.board.press(press, now);
            self.act(desk, ask)?;
        }
        Ok(())
    }
}

/// Whether holding the key down does it again: typing and moving do. The others would act on
/// one note after another.
fn again_and_again(press: &Press) -> bool {
    !matches!(
        press,
        Press::Enter
            | Press::Escape
            | Press::Delete
            | Press::Copy
            | Press::Paste
            | Press::Pin
            | Press::Undo
            | Press::New
            | Press::Close
    )
}

impl Shade {
    fn new(desk: &Desk, on: &QueueHandle<Desk>, kind: &str) -> io::Result<Self> {
        let surface = desk.compositor.create_surface(on, ());
        let layer =
            desk.shell
                .get_layer_surface(&surface, None, Layer::Top, kind.into(), on, Part::Shade);
        layer.set_anchor(Anchor::all());
        let viewport = desk.viewporter.get_viewport(&surface, on, ());
        surface.commit();
        let mut memory = Shared::new(desk, on, SHADES as usize * 4)?;
        let buffers = (0..SHADES)
            .map(|step| {
                // Black, more and more of it.
                memory.pixels()[step as usize] = (SHADE * (step + 1) / SHADES) << 24;
                let format = wl_shm::Format::Argb8888;
                let kept = Arc::new(std::sync::atomic::AtomicBool::new(false));
                let at = step as i32 * 4;
                memory.pool.create_buffer(at, 1, 1, 4, format, on, kept)
            })
            .collect();
        Ok(Self {
            surface,
            layer,
            viewport,
            buffers,
            _memory: memory,
            shown: None,
        })
    }

    /// Gets as dark as fits a board that is this far down.
    fn show(&mut self, desk: &Desk, place: f32) {
        let Some(size) = desk.screen else { return };
        let step = ((place * SHADES as f32) as usize).min(self.buffers.len() - 1);
        if self.shown.replace((step, size)) == Some((step, size)) {
            return;
        }
        self.surface.attach(Some(&self.buffers[step]), 0, 0);
        self.surface.damage_buffer(0, 0, 1, 1);
        self.viewport.set_destination(size.0 as i32, size.1 as i32);
        self.surface.commit();
    }

    fn leave(self) {
        self.viewport.destroy();
        self.layer.destroy();
        self.surface.destroy();
        for buffer in &self.buffers {
            buffer.destroy();
        }
    }
}

/// Which of the two surfaces an event is about.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    Shade,
    Board,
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
    Arc<std::sync::atomic::AtomicBool>,
    |_desk, _, event, busy, _| {
        if let wl_buffer::Event::Release = event {
            busy.store(false, std::sync::atomic::Ordering::Release);
        }
    }
);

on!(WpFractionalScaleV1, (), |desk, _, event, _, _| {
    if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
        // Nothing sensible is outside of this, and 0 would divide by zero.
        desk.scale = scale.clamp(60, 1200);
    }
});

on!(ZwlrLayerSurfaceV1, Part, |desk, layer, event, part, _| {
    match event {
        zwlr_layer_surface_v1::Event::Configure {
            serial,
            width,
            height,
        } => {
            layer.ack_configure(serial);
            match part {
                Part::Shade => desk.screen = Some((width, height)),
                Part::Board => desk.room = Some((width, height)),
            }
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
            surface,
            surface_x,
            surface_y,
        } => {
            desk.pointer_serial = serial;
            desk.pointer_on_board = desk.board.as_ref() == Some(&surface);
            if desk.pointer_on_board {
                desk.inputs.push(Input::Point(Some((surface_x, surface_y))));
            } else {
                desk.set_shape(Shape::Default);
            }
        }
        wl_pointer::Event::Leave { .. } => {
            if std::mem::take(&mut desk.pointer_on_board) {
                desk.inputs.push(Input::Point(None));
            }
        }
        wl_pointer::Event::Motion {
            surface_x,
            surface_y,
            ..
        } if desk.pointer_on_board => {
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
            desk.inputs
                .push(Input::Button(button, down, desk.pointer_on_board));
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
            // Where the search is written, for the list of words an input method shows.
            input.set_cursor_rectangle(90, 24, 2, 44);
            input.commit();
        }
        Event::Leave { .. } => {
            input.disable();
            input.commit();
            desk.composing = false;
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
