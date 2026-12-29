//! `stickier-notes board`: the board, in a window of its own where it can't drop down from the
//! top of the screen (see `drop_down`).
//!
//! It is a separate, short-lived process, so nothing of it stays in memory while it is closed.
//! Notes open in the app: the board asks the running copy, or starts one.

use crate::board::{Ask, Board, Cursor, Kept, Mods, Next, Press, Spot, with_command};
use crate::errands::{Errands, Messenger, News, Then};
use crate::instance::{self, Instance, Lock, Request};
use crate::render::Canvas;
use crate::span::Chosen;
use crate::{fonts, ink, layout, storage};
use std::num::NonZeroU32;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Instant;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{CursorIcon, ResizeDirection, Window, WindowId};

const SIZE: (f64, f64) = (1180.0, 760.0);
const MIN_SIZE: (f64, f64) = (420.0, 380.0);
/// How wide the edge is that resizes the window, in logical pixels.
const EDGE: f64 = 12.0;
/// The frame is wider at the top on macOS, for the window's buttons.
const TOP: f32 = if cfg!(target_os = "macos") {
    28.0
} else {
    ink::FRAME
};

struct App {
    started: Instant,
    dir: PathBuf,
    shown: Option<Shown>,
    modifiers: ModifiersState,
    errands: Errands,
    composing: bool,
    timing: bool,
    measure: bool,
    first_frame_done: bool,
}

struct Shown {
    window: Rc<Window>,
    surface: softbuffer::Surface<Rc<Window>, Rc<Window>>,
    board: Board,
    mouse: PhysicalPosition<f64>,
    pressed: Option<Spot>,
    focused: bool,
    /// The desktop keeps what was drawn. X11 and Windows may lose parts of it, such as all of it
    /// before the window is on screen, and then ask for the window to be drawn again.
    kept: bool,
    input_at: Option<Instant>,
    /// Where the input method was told someone writes, in pixels.
    writing_at: Option<(i32, i32)>,
    /// The size it opened with, in logical pixels.
    opened: LogicalSize<f64>,
}

/// Shows the board until it is closed, and returns the exit code. When a board is open already,
/// it comes forward, or closes if it was in front: the same key opens and closes it.
pub fn run(started: Instant, measure: bool) -> i32 {
    ink::warm_up();
    let dir = storage::notes_dir();
    let state = instance::state_dir(&dir).join("board");
    let lock = match instance::claim(&state, &Request::Show) {
        Ok(Instance::First(lock)) => Some(lock),
        Ok(Instance::Shown) => return 0,
        Ok(Instance::Unreachable(_, err)) => {
            eprintln!("the board is open already, but doesn't answer: {err}");
            return 1;
        }
        Err(err) => {
            eprintln!("could not check for an open board: {err}");
            None
        }
    };
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    let lock = match crate::drop_down::run(started, measure, &dir, lock) {
        Ok(code) => return code,
        // Not on this desktop.
        Err(lock) => lock,
    };
    window(started, measure, dir, lock)
}

fn window(started: Instant, measure: bool, dir: PathBuf, lock: Option<Lock>) -> i32 {
    let event_loop = match EventLoop::<News>::with_user_event().build() {
        Ok(event_loop) => event_loop,
        Err(err) => {
            eprintln!("could not open a window: {err}");
            return 1;
        }
    };
    let messenger = Messenger::Window(event_loop.create_proxy());
    listen(lock.as_ref(), &messenger);
    let mut app = App {
        started,
        errands: Errands::new(dir.clone(), messenger),
        dir,
        shown: None,
        modifiers: ModifiersState::empty(),
        composing: false,
        timing: std::env::var_os("STICKIER_NOTES_TIMING").is_some(),
        measure,
        first_frame_done: false,
    };
    let result = event_loop.run_app(&mut app);
    if let Some(shown) = &mut app.shown {
        shown.board.let_go(Instant::now());
        // If the desktop ended it, what was written isn't saved yet.
        shown.board.finish(Instant::now());
    }
    app.keep_size();
    app.shown = None;
    app.errands.finish(lock);
    match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("{err}");
            1
        }
    }
}

/// Lets the next launch of the board find this one.
pub fn listen(lock: Option<&Lock>, messenger: &Messenger) {
    let Some(lock) = lock else { return };
    let show = messenger.clone();
    if let Err(err) = lock.listen(move |_, answer| show.tell(News::Show(answer))) {
        eprintln!("opening the board again won't find this one: {err}");
    }
}

impl App {
    fn open_window(&mut self, event_loop: &ActiveEventLoop) -> Option<Shown> {
        let monitor = event_loop
            .primary_monitor()
            .or_else(|| event_loop.available_monitors().next());
        let fits = monitor.map(|m| m.size().to_logical::<f64>(m.scale_factor()));
        let chosen = Chosen::load(&layout::state_file(&self.dir, "board")).window;
        let chosen = chosen.map(|(w, h)| (w as f64, h as f64));
        let (w, h) = chosen.unwrap_or(SIZE);
        let size = fits.filter(|s| s.width > MIN_SIZE.0).map_or((w, h), |s| {
            // Large, but clearly a window, unless someone made it larger than that.
            let most = if chosen.is_some() {
                (1.0, 1.0)
            } else {
                (0.94, 0.86)
            };
            (w.min(s.width * most.0), h.min(s.height * most.1))
        });
        let attributes = Window::default_attributes()
            .with_title("Stickier Notes board")
            .with_inner_size(LogicalSize::new(size.0, size.1))
            .with_min_inner_size(LogicalSize::new(MIN_SIZE.0, MIN_SIZE.1));
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let attributes = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            attributes.with_name(crate::cli::APP_ID, "stickier-notes")
        };
        #[cfg(target_os = "macos")]
        let attributes = {
            use winit::platform::macos::WindowAttributesExtMacOS;
            attributes
                .with_titlebar_transparent(true)
                .with_title_hidden(true)
                .with_fullsize_content_view(true)
        };
        #[cfg(not(target_os = "macos"))]
        let attributes = attributes.with_decorations(false);
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Rc::new(window),
            Err(err) => {
                eprintln!("could not open a window: {err}");
                return None;
            }
        };
        window.set_ime_allowed(true);
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let kept = winit::platform::wayland::ActiveEventLoopExtWayland::is_wayland(event_loop);
        #[cfg(not(any(target_os = "linux", target_os = "freebsd")))]
        let kept = cfg!(target_os = "macos");
        let context = softbuffer::Context::new(window.clone()).expect("no drawing context");
        let surface = softbuffer::Surface::new(&context, window.clone()).expect("no surface");
        let size = window.inner_size();
        let scale = window.scale_factor();
        let board = Board::new(
            self.dir.clone(),
            Kept::of(&self.dir),
            fonts::bundled(),
            scale as f32,
            (size.width, size.height),
            TOP,
        );
        self.errands.listen_to(&board);
        window.request_redraw();
        Some(Shown {
            window,
            surface,
            board,
            mouse: PhysicalPosition::new(-1.0, -1.0),
            pressed: None,
            focused: false,
            kept,
            input_at: None,
            writing_at: None,
            opened: size.to_logical(scale),
        })
    }

    /// Remembers how large someone made the window.
    fn keep_size(&self) {
        let Some(shown) = &self.shown else { return };
        let window = &shown.window;
        let size: LogicalSize<f64> = window.inner_size().to_logical(window.scale_factor());
        let same = (size.width - shown.opened.width).abs() < 2.0
            && (size.height - shown.opened.height).abs() < 2.0;
        // A window the desktop fills the screen with has no size of its own.
        if same || window.is_maximized() || window.fullscreen().is_some() || size.width < 1.0 {
            return;
        }
        let path = layout::state_file(&self.dir, "board");
        let mut chosen = Chosen::load(&path);
        chosen.window = Some((size.width as f32, size.height as f32));
        shown.board.keep(path, chosen.text().into_bytes());
    }

    /// Does what the board asked for.
    fn act(&mut self, event_loop: &ActiveEventLoop, ask: Option<Ask>) {
        let Some(shown) = &mut self.shown else { return };
        if let Then::Close = self.errands.run(&mut shown.board, ask, None) {
            shown.close(event_loop);
        }
    }

    fn draw(&mut self) {
        let Some(shown) = &mut self.shown else { return };
        let size = shown.window.inner_size();
        let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height)) else {
            return;
        };
        if shown.surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut frame) = shown.surface.buffer_mut() else {
            return;
        };
        let age = frame.age();
        let started = Instant::now();
        let drawn = shown.board.draw(
            &mut Canvas::new(&mut frame, size.width, size.height),
            age,
            started,
        );
        let took = started.elapsed();
        // The buffer holds the whole board, so showing all of it again only copies it.
        let whole = [(0, 0, size.width as i32, size.height as i32)];
        let shows = if shown.kept { &drawn[..] } else { &whole };
        let damage: Vec<softbuffer::Rect> = shows
            .iter()
            .filter_map(|&(x0, y0, x1, y1)| {
                Some(softbuffer::Rect {
                    x: x0.max(0) as u32,
                    y: y0.max(0) as u32,
                    width: NonZeroU32::new((x1 - x0.max(0)) as u32)?,
                    height: NonZeroU32::new((y1 - y0.max(0)) as u32)?,
                })
            })
            .collect();
        if !damage.is_empty() {
            shown.window.pre_present_notify();
            if frame.present_with_damage(&damage).is_err() {
                shown.board.redraw_all();
                return;
            }
        }
        if self.timing
            && let Some(at) = shown.input_at.take()
        {
            eprintln!("input to screen: {:?}, drawing {took:?}", at.elapsed());
        }
        if !std::mem::replace(&mut self.first_frame_done, true) && (self.timing || self.measure) {
            eprintln!("first frame on screen: {:?}", self.started.elapsed());
            if let Some(rss) = crate::resident_memory_kb() {
                eprintln!("memory in use: {rss} KB");
            }
        }
        self.errands.fetch_fonts(&shown.board);
    }

    fn key(&mut self, event_loop: &ActiveEventLoop, event: KeyEvent) {
        if event.state != ElementState::Pressed || self.composing {
            return;
        }
        let mods = self.modifiers;
        let command = if cfg!(target_os = "macos") {
            mods.super_key()
        } else {
            mods.control_key()
        };
        let Some(shown) = &mut self.shown else { return };
        let now = Instant::now();
        let press = if command && let Key::Character(_) = &event.logical_key {
            crate::shortcut_letter(&event).and_then(|c| with_command(c, mods.shift_key()))
        } else {
            press_for(&event, command, command || mods.alt_key())
        };
        let Some(press) = press.filter(|p| !event.repeat || shown.board.repeats(p)) else {
            return;
        };
        let held = Mods {
            shift: mods.shift_key(),
            command,
            // The key that jumps by word: Option on macOS, Ctrl elsewhere.
            word: if cfg!(target_os = "macos") {
                mods.alt_key()
            } else {
                command
            },
        };
        let ask = shown.board.stroke(press, held, now);
        shown.input_at = Some(now);
        shown.window.request_redraw();
        self.act(event_loop, ask);
    }

    fn mouse_button(&mut self, event_loop: &ActiveEventLoop, state: ElementState) {
        let Some(shown) = &mut self.shown else { return };
        let at = (shown.mouse.x as f32, shown.mouse.y as f32);
        let now = Instant::now();
        if state == ElementState::Pressed {
            if let Some(edge) = shown.edge() {
                let _ = shown.window.drag_resize_window(edge);
                return;
            }
            let spot = shown.board.spot(at);
            if spot == Spot::Frame {
                let _ = shown.window.drag_window();
                return;
            }
            shown.pressed = Some(spot);
            shown.board.hold(at, now);
            return;
        }
        if shown.board.let_go(now) {
            shown.pressed = None;
            shown.board.point(Some(at));
            shown.window.set_cursor(shown.cursor());
            shown.window.request_redraw();
            return;
        }
        // A click counts when it is let go where it began.
        if shown.pressed.take() != Some(shown.board.spot(at)) {
            return;
        }
        let ask = shown.board.click(at, now);
        shown.input_at = Some(now);
        shown.window.request_redraw();
        self.act(event_loop, ask);
    }
}

impl Shown {
    /// Closes the board, unless something written on it can't be saved: then it says so.
    fn close(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        self.board.let_go(now);
        if self.board.finish(now) {
            event_loop.exit();
        }
        self.window.request_redraw();
    }

    /// Tells the input method where someone writes.
    fn tell_place(&mut self) {
        let scale = self.window.scale_factor();
        let search = ((90.0 * scale) as i32, (24.0 * scale) as i32);
        let at = self.board.writing_at().unwrap_or(search);
        if self.writing_at.replace(at) != Some(at) {
            let size = LogicalSize::new(2.0, 24.0);
            self.window
                .set_ime_cursor_area(PhysicalPosition::new(at.0, at.1), size);
        }
    }

    /// The window edge under the pointer, if any.
    fn edge(&self) -> Option<ResizeDirection> {
        if cfg!(target_os = "macos") {
            return None;
        }
        let size = self.window.inner_size();
        let edge = EDGE * self.window.scale_factor();
        let left = self.mouse.x < edge;
        let right = self.mouse.x >= size.width as f64 - edge;
        let top = self.mouse.y < edge;
        let bottom = self.mouse.y >= size.height as f64 - edge;
        Some(match (left, right, top, bottom) {
            (true, _, true, _) => ResizeDirection::NorthWest,
            (_, true, true, _) => ResizeDirection::NorthEast,
            (true, _, _, true) => ResizeDirection::SouthWest,
            (_, true, _, true) => ResizeDirection::SouthEast,
            (true, ..) => ResizeDirection::West,
            (_, true, ..) => ResizeDirection::East,
            (_, _, true, _) => ResizeDirection::North,
            (_, _, _, true) => ResizeDirection::South,
            _ => return None,
        })
    }

    fn cursor(&self) -> CursorIcon {
        if let Some(edge) = self.edge().filter(|_| !self.board.holds()) {
            return edge.into();
        }
        match self
            .board
            .cursor((self.mouse.x as f32, self.mouse.y as f32))
        {
            Cursor::Arrow => CursorIcon::Default,
            Cursor::Hand => CursorIcon::Pointer,
            Cursor::Text => CursorIcon::Text,
            Cursor::Grab => CursorIcon::Grabbing,
            Cursor::Side => CursorIcon::EwResize,
            Cursor::Down => CursorIcon::NsResize,
            Cursor::Falling => CursorIcon::NwseResize,
            Cursor::Rising => CursorIcon::NeswResize,
        }
    }
}

/// What a key means to the board, apart from the Ctrl and Cmd shortcuts.
fn press_for(event: &KeyEvent, command: bool, word: bool) -> Option<Press> {
    Some(match &event.logical_key {
        Key::Named(named) => match named {
            // A Mac's own key for deleting a file; Option+Backspace deletes a word there.
            NamedKey::Backspace if cfg!(target_os = "macos") && command => Press::Delete,
            NamedKey::Backspace if word => Press::BackWord,
            NamedKey::Delete => Press::Delete,
            NamedKey::Backspace => Press::Backspace,
            NamedKey::Enter => Press::Enter,
            NamedKey::Escape => Press::Escape,
            NamedKey::ArrowLeft => Press::Left,
            NamedKey::ArrowRight => Press::Right,
            NamedKey::Tab => Press::Tab,
            NamedKey::ArrowUp => Press::Up,
            NamedKey::ArrowDown => Press::Down,
            NamedKey::PageUp => Press::PageUp,
            NamedKey::PageDown => Press::PageDown,
            NamedKey::Home => Press::Home,
            NamedKey::End => Press::End,
            NamedKey::Space => Press::Text(" ".into()),
            _ => return None,
        },
        _ => {
            let text = event.text.as_deref()?;
            if text.is_empty() || text.chars().any(char::is_control) {
                return None;
            }
            Press::Text(text.to_string())
        }
    })
}

impl ApplicationHandler<News> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.shown.is_none() {
            self.shown = self.open_window(event_loop);
            if self.shown.is_none() {
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(shown) = &mut self.shown else { return };
        let now = Instant::now();
        match event {
            WindowEvent::CloseRequested => shown.close(event_loop),
            WindowEvent::Resized(size) => {
                let scale = shown.window.scale_factor() as f32;
                if size.width > 0 && size.height > 0 {
                    shown.board.resize((size.width, size.height), scale);
                }
                shown.window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                let size = shown.window.inner_size();
                shown
                    .board
                    .resize((size.width.max(1), size.height.max(1)), scale_factor as f32);
                shown.window.request_redraw();
            }
            WindowEvent::Focused(focused) => {
                // Notes may have changed while another window was in front.
                if focused && !shown.focused && self.first_frame_done {
                    shown.board.reload(now);
                    shown.window.request_redraw();
                }
                shown.focused = focused;
            }
            WindowEvent::ModifiersChanged(mods) => self.modifiers = mods.state(),
            WindowEvent::KeyboardInput { event, .. } => self.key(event_loop, event),
            WindowEvent::Ime(ime) => match ime {
                Ime::Preedit(text, _) => self.composing = !text.is_empty(),
                Ime::Commit(text) => {
                    self.composing = false;
                    let none = Mods::default();
                    shown.board.stroke(Press::Text(text), none, now);
                    shown.window.request_redraw();
                }
                Ime::Enabled | Ime::Disabled => self.composing = false,
            },
            WindowEvent::CursorMoved { position, .. } => {
                shown.mouse = position;
                shown
                    .board
                    .point(Some((position.x as f32, position.y as f32)));
                shown.window.set_cursor(shown.cursor());
                shown.window.request_redraw();
            }
            WindowEvent::CursorLeft { .. } => {
                shown.pressed = None;
                shown.board.let_go(now);
                shown.board.point(None);
                shown.window.request_redraw();
            }
            WindowEvent::MouseInput {
                state,
                button: MouseButton::Left,
                ..
            } => self.mouse_button(event_loop, state),
            WindowEvent::MouseWheel { delta, .. } => {
                match delta {
                    MouseScrollDelta::LineDelta(_, y) => {
                        let step = shown.board.wheel_step();
                        shown.board.wheel(-y * step, true);
                    }
                    MouseScrollDelta::PixelDelta(p) => {
                        shown.board.wheel(-p.y as f32, false);
                    }
                }
                shown.input_at = Some(now);
                shown.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                self.draw();
                if self.measure {
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, news: News) {
        let Some(shown) = &mut self.shown else { return };
        match self.errands.hear(&mut shown.board, news) {
            Then::Nothing => {}
            Then::Close => shown.close(event_loop),
            Then::Show(answer) => {
                if answer.send(true).is_err() {
                    return;
                }
                if shown.focused {
                    shown.close(event_loop);
                    return;
                }
                shown.window.set_minimized(false);
                shown.window.focus_window();
                #[cfg(any(target_os = "linux", target_os = "freebsd"))]
                shown
                    .window
                    .request_user_attention(Some(winit::window::UserAttentionType::Informational));
            }
        }
        shown.window.request_redraw();
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(shown) = &mut self.shown else { return };
        shown.board.tend(Instant::now());
        shown.tell_place();
        event_loop.set_control_flow(match shown.board.next() {
            Next::Frame => {
                shown.window.request_redraw();
                ControlFlow::Wait
            }
            Next::At(at) if at <= Instant::now() => {
                shown.window.request_redraw();
                ControlFlow::Wait
            }
            Next::At(at) => ControlFlow::WaitUntil(at),
            // Nothing moves: sleep until the next input, using no processor time.
            Next::Idle => ControlFlow::Wait,
        });
    }
}
