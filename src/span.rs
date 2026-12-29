//! How large the board is and where along the top of the screen it hangs: by itself, or as
//! someone pulled it.
//!
//! What was chosen is kept on this machine only, in a small text file next to the windows'
//! places (see `layout`). Lines that don't make sense are left out, so a damaged file only
//! means that the board has its own size again.

// Only Linux has the drop-down so far; elsewhere the desktop resizes the board's window.
#![cfg_attr(not(any(target_os = "linux", target_os = "freebsd")), allow(dead_code))]

use std::fs;
use std::path::Path;

/// The smallest the board gets, in logical pixels.
pub const LEAST: (f32, f32) = (330.0, 250.0);
/// How near to the edge of the screen a pulled edge goes all the way, in logical pixels.
const MAGNET: f32 = 8.0;
const HEADER: &str = "# How the board of Stickier Notes was resized, in logical pixels.\n";

/// The sizes someone chose, in logical pixels. What they didn't choose the board decides.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Chosen {
    /// The board's left edge and width, and how wide the screen was.
    pub across: Option<(f32, f32, f32)>,
    pub height: Option<f32>,
    /// The size of the board's window, where it opens in one.
    pub window: Option<(f32, f32)>,
}

impl Chosen {
    pub fn load(path: &Path) -> Self {
        fs::read(path)
            .map(|bytes| Self::parse(&String::from_utf8_lossy(&bytes)))
            .unwrap_or_default()
    }

    pub fn parse(text: &str) -> Self {
        let mut chosen = Self::default();
        for line in text.lines() {
            let mut words = line.split_whitespace();
            let what = words.next();
            let numbers: Option<Vec<f32>> = words.map(|w| w.parse().ok()).collect();
            // Also leaves out NaN and infinity.
            let sane = |n: &Vec<f32>| n.iter().all(|v| (0.0..100_000.0).contains(v));
            let Some(numbers) = numbers.filter(sane) else {
                continue;
            };
            match (what, &numbers[..]) {
                (Some("across"), &[left, width, screen]) if width >= 1.0 && screen >= 1.0 => {
                    chosen.across = Some((left, width, screen));
                }
                (Some("height"), &[height]) if height >= 1.0 => chosen.height = Some(height),
                (Some("window"), &[w, h]) if w >= 1.0 && h >= 1.0 => chosen.window = Some((w, h)),
                _ => {}
            }
        }
        chosen
    }

    pub fn text(&self) -> String {
        let mut text = String::from(HEADER);
        if let Some((left, width, screen)) = self.across {
            text += &format!("across {left:.1} {width:.1} {screen:.1}\n");
        }
        if let Some(height) = self.height {
            text += &format!("height {height:.1}\n");
        }
        if let Some((w, h)) = self.window {
            text += &format!("window {w:.1} {h:.1}\n");
        }
        text
    }

    /// Where the board goes on a screen with this much `room`, in pixels: as chosen, as far as
    /// it fits. `own` is the height it takes by itself.
    pub fn span(&self, room: (i32, i32), scale: f32, own: i32) -> Span {
        let px = |v: f32| (v * scale).round() as i32;
        let least = least(room, scale);
        let (left, width) = match self.across {
            None => (0, room.0),
            Some((left, width, screen)) => {
                let width = px(width).clamp(least.0, room.0);
                // On a wider or narrower screen it hangs as far to the side as before.
                let free = (screen - self.across.map_or(0.0, |a| a.1)).max(0.0);
                let share = if free < 1.0 { 0.5 } else { left / free };
                let left = if px(screen) == room.0 {
                    px(left)
                } else {
                    ((room.0 - width) as f32 * share).round() as i32
                };
                (left.clamp(0, room.0 - width), width)
            }
        };
        let height = self.height.map_or(own, px).clamp(least.1, room.1);
        Span {
            left,
            width,
            height,
        }
    }

    /// Remembers `span`: the board looks the same the next time.
    pub fn choose(&mut self, span: Span, room: (i32, i32), scale: f32) {
        let logical = |v: i32| v as f32 / scale;
        // All the way across is what it does by itself, on any screen.
        self.across = (span.width < room.0)
            .then(|| (logical(span.left), logical(span.width), logical(room.0)));
        self.height = Some(logical(span.height));
    }

    /// Lets the board decide again.
    pub fn forget_span(&mut self) {
        (self.across, self.height) = (None, None);
    }
}

fn least(room: (i32, i32), scale: f32) -> (i32, i32) {
    let px = |v: f32| (v * scale).round() as i32;
    (
        px(LEAST.0).min(room.0).max(1),
        px(LEAST.1).min(room.1).max(1),
    )
}

/// The board's place in pixels, from the left end of the room under the panel. It hangs from
/// the top, so it has no `top`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub left: i32,
    pub width: i32,
    pub height: i32,
}

/// Which edges are pulled: one, or two at a corner.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Edge {
    pub left: bool,
    pub right: bool,
    pub bottom: bool,
}

impl Edge {
    /// The edge at `(x, y)` of a board of size `(w, h)` whose frame is `side` wide and, along
    /// the bottom, `front` high. A corner reaches further than the frame is wide.
    pub fn at((x, y): (i32, i32), (w, h): (i32, i32), side: i32, front: i32) -> Option<Self> {
        if x < 0 || y < 0 || x >= w || y >= h {
            return None;
        }
        let on_frame = x < side || x >= w - side || y >= h - front;
        let reach = 2 * side.max(front);
        let low = y >= h - reach;
        let edge = Self {
            left: x < side || (low && x < reach),
            right: x >= w - side || (low && x >= w - reach),
            bottom: y >= h - front || (y >= h - reach && (x < side || x >= w - side)),
        };
        on_frame.then_some(edge)
    }
}

impl Span {
    pub fn size(self) -> (u32, u32) {
        (self.width.max(1) as u32, self.height.max(1) as u32)
    }

    /// The board on its way to `to`, `share` of it done.
    pub fn toward(self, to: Self, share: f32) -> Self {
        let mix = |a: i32, b: i32| a + ((b - a) as f32 * share).round() as i32;
        let left = mix(self.left, to.left);
        Self {
            left,
            width: mix(self.left + self.width, to.left + to.width) - left,
            height: mix(self.height, to.height),
        }
    }

    /// The board after pulling its `edge` by `by` pixels. It never leaves the `room`, never
    /// gets too small, and the edges not pulled stay exactly where they are.
    pub fn pulled(self, edge: Edge, by: (i32, i32), room: (i32, i32), scale: f32) -> Self {
        let least = least(room, scale);
        let near = (MAGNET * scale) as i32;
        let (mut left, mut right) = (self.left, self.left + self.width);
        if edge.left {
            let to = left.saturating_add(by.0);
            left = if to < near { 0 } else { to }.min(right - least.0).max(0);
        } else if edge.right {
            let to = right.saturating_add(by.0);
            right = if to > room.0 - near { room.0 } else { to }
                .max(left + least.0)
                .min(room.0);
        }
        let mut height = self.height;
        if edge.bottom {
            let to = height.saturating_add(by.1);
            height = if to > room.1 - near { room.1 } else { to }.clamp(least.1, room.1);
        }
        Self {
            left,
            width: right - left,
            height,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM: (i32, i32) = (2560, 1540);
    const FULL: Span = Span {
        left: 0,
        width: 2560,
        height: 880,
    };

    fn edge(left: bool, right: bool, bottom: bool) -> Edge {
        Edge {
            left,
            right,
            bottom,
        }
    }

    #[test]
    fn pulling_moves_only_the_edges_that_are_pulled() {
        let s = FULL.pulled(edge(true, false, false), (300, 50), ROOM, 1.25);
        assert_eq!((s.left, s.width, s.height), (300, 2260, 880));
        let s = s.pulled(edge(false, true, true), (-500, 77), ROOM, 1.25);
        assert_eq!((s.left, s.width, s.height), (300, 1760, 957));
        // Back to the edge of the screen, or almost.
        let s = s.pulled(edge(true, false, true), (-294, 9999), ROOM, 1.25);
        assert_eq!((s.left, s.width, s.height), (0, 2060, 1540));
    }

    #[test]
    fn whatever_is_pulled_the_board_stays_on_the_screen_and_usable() {
        let mut seed = 1u32;
        let mut dice = |n: i32| {
            seed = crate::ink::scatter(seed as i32, 5, 9);
            (seed % n as u32) as i32
        };
        for _ in 0..20_000 {
            let room = (1 + dice(4000), 1 + dice(3000));
            let scale = [0.5, 1.0, 1.25, 2.0, 3.0][dice(5) as usize];
            let chosen = Chosen {
                across: Some((dice(5000) as f32, dice(5000) as f32, dice(5000) as f32)),
                height: Some(dice(5000) as f32),
                window: None,
            };
            let mut span = chosen.span(room, scale, dice(3000));
            for _ in 0..4 {
                let pull = edge(dice(2) == 0, dice(2) == 0, dice(2) == 0);
                let far = [10, 5000, i32::MAX][dice(3) as usize];
                let by = (dice(far) - far / 2, dice(far) - far / 2);
                let next = span.pulled(pull, by, room, scale);
                let least = least(room, scale);
                assert!(next.left >= 0 && next.left + next.width <= room.0);
                assert!(next.width >= least.0 && next.height >= least.1);
                assert!(next.height <= room.1);
                if !pull.left {
                    assert_eq!(next.left, span.left);
                }
                if !pull.right || pull.left {
                    assert_eq!(next.left + next.width, span.left + span.width);
                }
                span = next;
            }
        }
    }

    #[test]
    fn a_chosen_size_comes_back() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            for (left, width, height) in [(300, 1111, 777), (0, 2559, 1540), (1, 1200, 640)] {
                let span = Span {
                    left,
                    width,
                    height,
                };
                let mut chosen = Chosen::default();
                chosen.choose(span, ROOM, scale);
                let read = Chosen::parse(&chosen.text());
                assert_eq!(read.span(ROOM, scale, 5), span, "at {scale}");
            }
        }
        // All the way across means that on every screen.
        let mut chosen = Chosen::default();
        chosen.choose(FULL, ROOM, 1.25);
        assert_eq!(chosen.span((1920, 1000), 1.0, 700).width, 1920);
        assert_eq!(chosen.span((1920, 1000), 1.0, 700).height, 704);
        chosen.forget_span();
        assert_eq!(chosen, Chosen::default());
        assert_eq!(chosen.span((1920, 1000), 1.0, 700).height, 700);
    }

    #[test]
    fn on_another_screen_it_hangs_the_same_way() {
        let chosen = Chosen::parse("across 1000 500 1500\nheight 900");
        // At the right end of a wider screen, and as large as a small one allows.
        let span = chosen.span((3000, 2000), 1.0, 5);
        assert_eq!((span.left, span.width, span.height), (2500, 500, 900));
        let span = chosen.span((400, 300), 1.0, 5);
        assert_eq!((span.left, span.width, span.height), (0, 400, 300));
    }

    #[test]
    fn a_damaged_file_means_its_own_size() {
        for text in [
            "",
            "across\nheight\nwindow 3",
            "across 1 2\nheight -5",
            "across NaN 5 5\nheight inf\nwindow 1e40 2",
            "height 0\nacross 5 0 100",
            "\u{0}\u{ff}garbage 1 2 3",
        ] {
            assert_eq!(Chosen::parse(text), Chosen::default(), "{text:?}");
        }
        // One bad line doesn't spoil the others.
        let chosen = Chosen::parse("across x\nheight 500\r\nwindow 900 600");
        assert_eq!(
            (chosen.height, chosen.window),
            (Some(500.0), Some((900.0, 600.0)))
        );
        assert_eq!(
            Chosen::load(Path::new("/nowhere/at/all")),
            Chosen::default()
        );
    }

    #[test]
    fn every_part_of_the_frame_is_a_handle_and_nothing_else() {
        let at = |x, y| Edge::at((x, y), (1000, 600), 18, 16);
        assert_eq!(at(5, 200), Some(edge(true, false, false)));
        assert_eq!(at(990, 200), Some(edge(false, true, false)));
        assert_eq!(at(500, 590), Some(edge(false, false, true)));
        assert_eq!(at(10, 590), Some(edge(true, false, true)));
        assert_eq!(at(30, 590), Some(edge(true, false, true)));
        assert_eq!(at(995, 570), Some(edge(false, true, true)));
        assert_eq!(at(500, 300), None);
        assert_eq!(at(500, 5), None);
        assert_eq!(at(-1, 300), None);
        assert_eq!(at(500, 600), None);
    }
}
