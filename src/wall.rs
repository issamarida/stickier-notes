//! Where every note is on the board, and how large.
//!
//! A note someone moved or resized stays where they left it. All the others have one size and
//! flow around those, in order: each goes as far up as there is room, then as far left. Without
//! moved notes that is a plain grid.
//!
//! What was moved is kept on this machine only, one line per note, next to the windows' places
//! (see `layout`): `x y width height name`, in logical pixels. Lines that don't make sense are
//! left out, so a damaged file only means that notes are back in the grid.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// The smallest and largest a note's paper gets, in logical pixels.
pub const LEAST: (f32, f32) = (100.0, 84.0);
pub const MOST: (f32, f32) = (4000.0, 2400.0);
/// Nobody moves more notes than this; a file can't make the board slow.
const MOST_LINES: usize = 5000;
const HEADER: &str =
    "# Notes moved or resized on the board of Stickier Notes: x y width height file\n";

/// A note's place on the wall, in logical pixels from where the first note goes, and the size of
/// its paper.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Put {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The notes that were moved or resized, by their name.
pub type Puts = BTreeMap<String, Put>;

pub fn load(path: &Path) -> Puts {
    fs::read(path)
        .map(|bytes| parse(&String::from_utf8_lossy(&bytes)))
        .unwrap_or_default()
}

pub fn parse(text: &str) -> Puts {
    let line = |line: &str| {
        let mut words = line.splitn(5, ' ');
        let mut number = |most: f32| {
            let number: f32 = words.next()?.parse().ok()?;
            // Also leaves out NaN and infinity.
            (0.0..=most).contains(&number).then_some(number)
        };
        let (x, y) = (number(100_000.0)?, number(10_000_000.0)?);
        let (w, h) = (number(100_000.0)?, number(100_000.0)?);
        let name = words.next()?.trim_end_matches('\r');
        let put = Put {
            x,
            y,
            w: w.clamp(LEAST.0, MOST.0),
            h: h.clamp(LEAST.1, MOST.1),
        };
        (!name.is_empty()).then(|| (name.to_string(), put))
    };
    text.lines().filter_map(line).take(MOST_LINES).collect()
}

pub fn text(puts: &Puts) -> String {
    let mut text = String::from(HEADER);
    for (name, Put { x, y, w, h }) in puts {
        if !name.contains(['\n', '\r']) {
            text += &format!("{x:.1} {y:.1} {w:.1} {h:.1} {name}\n");
        }
    }
    text
}

/// A note with the space around it, in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    /// Whether the two share more than `slack` in both directions.
    fn hits(&self, other: &Self, slack: i32) -> bool {
        let over = |a: i32, long: i32, b: i32, other: i32| (a + long).min(b + other) - a.max(b);
        over(self.x, self.w, other.x, other.w) > slack
            && over(self.y, self.h, other.y, other.h) > slack
    }
}

/// The wall notes hang on, in pixels.
#[derive(Clone, Copy, Debug)]
pub struct Wall {
    pub width: i32,
    pub columns: usize,
    /// From one note of the grid to the next.
    pub pitch: i32,
    /// How far notes may reach into the space around each other.
    pub slack: i32,
}

/// Places the notes, given in order: the place of those that were moved, `None` for the others.
/// `held` is the one in someone's hand; it stays exactly where it is, and no empty space is
/// closed meanwhile. Returns every place, and how high they are together.
pub fn hang(wall: Wall, notes: &[Option<Rect>], held: Option<usize>) -> (Vec<Rect>, i32) {
    let Wall {
        width,
        columns,
        pitch,
        slack,
    } = wall;
    let mut places = vec![Rect::default(); notes.len()];
    // The moved ones first, from the top. When two are in each other's way, as on a board that
    // got narrower, the lower one goes further down.
    let mut moved: Vec<(usize, Rect)> = notes
        .iter()
        .enumerate()
        .filter_map(|(i, note)| note.map(|note| (i, note)))
        .collect();
    moved.sort_by_key(|&(i, r)| (held != Some(i), r.y, r.x, i));
    let mut fixed: Vec<Rect> = Vec::with_capacity(moved.len());
    for (i, mut place) in moved {
        place.w = place.w.min(width).max(1);
        place.x = place.x.clamp(0, width - place.w);
        place.y = place.y.max(0);
        while held != Some(i)
            && let Some(other) = fixed.iter().find(|other| other.hits(&place, slack))
        {
            place.y = other.y + other.h;
        }
        fixed.push(place);
        places[i] = place;
    }
    // In each column: how far down it is filled, and what is in the way, from the top.
    let mut in_the_way: Vec<Vec<(i32, i32)>> = Vec::with_capacity(columns);
    fixed.sort_by_key(|place| place.y);
    for column in 0..columns as i32 {
        let whole = Rect {
            x: column * pitch,
            y: 0,
            w: pitch,
            h: i32::MAX,
        };
        let there = fixed.iter().filter(|place| place.hits(&whole, slack));
        in_the_way.push(there.map(|place| (place.y, place.y + place.h)).collect());
    }
    let fit = |column: usize, from: i32| {
        let mut y = from;
        for &(top, end) in &in_the_way[column] {
            if top < y + pitch - slack && end > y + slack {
                y = end;
            }
        }
        y
    };
    let mut next: Vec<i32> = (0..columns).map(|column| fit(column, 0)).collect();
    for (i, _) in notes.iter().enumerate().filter(|(_, note)| note.is_none()) {
        let column = (0..columns).min_by_key(|&column| (next[column], column));
        let column = column.unwrap_or(0);
        let y = next[column];
        places[i] = Rect {
            x: column as i32 * pitch,
            y,
            w: pitch,
            h: pitch,
        };
        next[column] = fit(column, y + pitch);
    }
    if held.is_none() {
        close_gaps(&mut places);
    }
    let high = places.iter().map(|place| place.y + place.h).max();
    (places, high.unwrap_or(0))
}

/// Moves notes up where nothing hangs across the whole wall.
fn close_gaps(places: &mut [Rect]) {
    let mut down: Vec<usize> = (0..places.len()).collect();
    down.sort_by_key(|&i| places[i].y);
    let (mut filled, mut up) = (0, 0);
    for i in down {
        let place = &mut places[i];
        up = up.max(place.y - filled);
        place.y -= up;
        filled = filled.max(place.y + place.h);
    }
}

/// Which edges of a note are pulled. With all four, the whole note moves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Grip {
    pub left: bool,
    pub top: bool,
    pub right: bool,
    pub bottom: bool,
}

impl Grip {
    pub const WHOLE: Self = Self {
        left: true,
        top: true,
        right: true,
        bottom: true,
    };

    /// What to pull at `(x, y)`, from the corner of a paper of size `(w, h)`: an edge `near`
    /// enough, or two at a corner. The lower right corner, which curls up, is a handle `curl`
    /// large. On the paper only little of its edges is, so a click there is still a click.
    pub fn at((x, y): (i32, i32), (w, h): (i32, i32), near: i32, curl: i32) -> Option<Self> {
        if x < -near || y < -near || x >= w + near || y >= h + near {
            return None;
        }
        // The curl is a triangle.
        if (w - x).max(0) + (h - y).max(0) < curl {
            return Some(Self {
                right: true,
                bottom: true,
                ..Self::default()
            });
        }
        let inside = near / 3;
        let on_edge = x < inside || x >= w - inside || y < 1 || y >= h - inside;
        // Corners reach further along the edges than these are wide.
        let reach = (2 * near).min(w / 3).min(h / 3);
        on_edge.then_some(Self {
            left: x < inside || (x < reach && (y < 1 || y >= h - inside)),
            top: y < 1 || (y < reach && (x < inside || x >= w - inside)),
            right: x >= w - inside || (x >= w - reach && (y < 1 || y >= h - inside)),
            bottom: y >= h - inside || (y >= h - reach && (x < inside || x >= w - inside)),
        })
    }
}

/// What limits a pull, in pixels.
#[derive(Clone, Debug, Default)]
pub struct Limits {
    pub width: i32,
    /// The smallest and largest size, with the space around.
    pub least: (i32, i32),
    pub most: (i32, i32),
    /// Lines that edges stop at when they come this near.
    pub near: i32,
    pub across: Vec<i32>,
    pub down: Vec<i32>,
}

impl Limits {
    /// The nearest of `lines` to `at`, if one is near.
    fn line(&self, lines: &[i32], at: i32) -> Option<i32> {
        let nearest = lines.iter().min_by_key(|&&line| (line - at).abs());
        nearest
            .copied()
            .filter(|line| (line - at).abs() <= self.near)
    }
}

impl Rect {
    /// The note after pulling at `grip` by `by`. It stays on the wall, the edges that aren't
    /// pulled stay where they are, and it never gets too small to use.
    pub fn pulled(self, grip: Grip, by: (i32, i32), limits: &Limits) -> Self {
        let whole = grip == Grip::WHOLE;
        let one = |from: i32, long: i32, by: i32, (low, high): (bool, bool), across: bool| {
            let (lines, least, most, end) = if across {
                let most = limits.most.0.min(limits.width);
                (&limits.across, limits.least.0.min(most), most, limits.width)
            } else {
                (&limits.down, limits.least.1, limits.most.1, i32::MAX / 4)
            };
            let to = from + long;
            if whole {
                let moved = from.saturating_add(by).clamp(-long, end);
                let low = limits.line(lines, moved);
                let high = limits.line(lines, moved + long).map(|line| line - long);
                let from = low.or(high).unwrap_or(moved);
                return (from.min(end - long).max(0), long);
            }
            if low {
                let moved = from.saturating_add(by).max(0);
                let from = limits.line(lines, moved).unwrap_or(moved);
                let from = from.clamp((to - most).max(0), (to - least).max(0));
                return (from, to - from);
            }
            if high {
                let moved = to.saturating_add(by).min(end);
                let to = limits.line(lines, moved).unwrap_or(moved);
                let to = to.clamp(from + least, from + most).min(end.max(from + 1));
                return (from, to - from);
            }
            (from, long)
        };
        let (x, w) = one(self.x, self.w, by.0, (grip.left, grip.right), true);
        let (y, h) = one(self.y, self.h, by.1, (grip.top, grip.bottom), false);
        Self { x, y, w, h }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WALL: Wall = Wall {
        width: 1000,
        columns: 4,
        pitch: 250,
        slack: 8,
    };

    fn rect(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn notes_nobody_moved_hang_in_a_grid() {
        let (places, high) = hang(WALL, &[None; 6], None);
        assert_eq!(places[0], rect(0, 0, 250, 250));
        assert_eq!(places[3], rect(750, 0, 250, 250));
        assert_eq!(places[5], rect(250, 250, 250, 250));
        assert_eq!(high, 500);
        assert_eq!(hang(WALL, &[], None), (vec![], 0));
    }

    #[test]
    fn the_others_flow_around_a_note_that_was_resized() {
        let mut notes = [None; 7];
        // The second, two columns wide and a little higher.
        notes[1] = Some(rect(250, 0, 500, 290));
        let (places, high) = hang(WALL, &notes, None);
        assert_eq!(places[1], rect(250, 0, 500, 290));
        assert_eq!(places[0], rect(0, 0, 250, 250));
        assert_eq!(places[2], rect(750, 0, 250, 250));
        // The next row starts where there is room, column by column.
        assert_eq!(places[3], rect(0, 250, 250, 250));
        assert_eq!(places[4], rect(750, 250, 250, 250));
        assert_eq!(places[5], rect(250, 290, 250, 250));
        assert_eq!(places[6], rect(500, 290, 250, 250));
        assert_eq!(high, 540);
    }

    #[test]
    fn a_wall_without_notes_in_between_closes_up() {
        let notes = [None, Some(rect(100, 3000, 300, 200))];
        let (places, high) = hang(WALL, &notes, None);
        assert_eq!(places[1], rect(100, 250, 300, 200));
        assert_eq!(high, 450);
        // But not under someone's hand.
        assert_eq!(hang(WALL, &notes, Some(1)).0[1].y, 3000);
    }

    #[test]
    fn notes_never_hide_each_other() {
        let mut seed = 1u32;
        let mut dice = |n: i32| {
            seed = crate::ink::scatter(seed as i32, 3, 4);
            (seed % n as u32) as i32
        };
        for _ in 0..3000 {
            let pitch = 60 + dice(300);
            let columns = 1 + dice(8) as usize;
            let wall = Wall {
                width: pitch * columns as i32 + dice(pitch),
                columns,
                pitch,
                slack: 8,
            };
            let notes: Vec<Option<Rect>> = (0..dice(30))
                .map(|_| {
                    let place = rect(dice(3000), dice(3000), 40 + dice(900), 40 + dice(900));
                    (dice(3) == 0).then_some(place)
                })
                .collect();
            let held = (0..notes.len()).find(|&i| notes[i].is_some() && dice(2) == 0);
            let (places, high) = hang(wall, &notes, held);
            for (i, a) in places.iter().enumerate() {
                assert!(a.x >= 0 && a.y >= 0 && a.x + a.w <= wall.width);
                assert!(a.y + a.h <= high);
                for b in &places[..i] {
                    assert!(!a.hits(b, wall.slack), "{a:?} {b:?} in {wall:?}");
                }
            }
            if let Some(held) = held {
                assert_eq!(places[held].y, notes[held].unwrap().y);
            }
            // The same again changes nothing.
            if held.is_none() {
                let again: Vec<Option<Rect>> = notes
                    .iter()
                    .zip(&places)
                    .map(|(note, place)| note.map(|_| *place))
                    .collect();
                assert_eq!(hang(wall, &again, None).0, places);
            }
        }
    }

    #[test]
    fn pulling_moves_only_the_edges_that_are_pulled() {
        let limits = Limits {
            width: 1000,
            least: (120, 100),
            most: (3000, 2000),
            near: 6,
            across: vec![0, 250, 500, 750, 1000],
            down: vec![0, 250],
        };
        let note = rect(250, 250, 250, 250);
        let grip = |left, top, right, bottom| Grip {
            left,
            top,
            right,
            bottom,
        };
        let corner = grip(false, false, true, true);
        assert_eq!(
            note.pulled(corner, (100, 33), &limits),
            rect(250, 250, 350, 283)
        );
        // It stops at the lines of the grid and at the end of the wall.
        assert_eq!(note.pulled(corner, (253, 0), &limits).w, 500);
        assert_eq!(note.pulled(corner, (9000, -9000), &limits).w, 750);
        assert_eq!(note.pulled(corner, (9000, -9000), &limits).h, 100);
        let left = grip(true, true, false, false);
        assert_eq!(
            note.pulled(left, (-100, 40), &limits),
            rect(150, 290, 350, 210)
        );
        assert_eq!(
            note.pulled(left, (-900, 999), &limits),
            rect(0, 400, 500, 100)
        );
        // The whole note moves and keeps its size.
        assert_eq!(
            note.pulled(Grip::WHOLE, (77, -20), &limits),
            rect(327, 230, 250, 250)
        );
        assert_eq!(
            note.pulled(Grip::WHOLE, (9999, -9999), &limits),
            rect(750, 0, 250, 250)
        );
    }

    #[test]
    fn whatever_is_pulled_the_note_stays_usable() {
        let mut seed = 9u32;
        let mut dice = |n: i32| {
            seed = crate::ink::scatter(seed as i32, 3, 4);
            (seed % n as u32) as i32
        };
        for _ in 0..20_000 {
            let limits = Limits {
                width: 100 + dice(3000),
                least: (120, 100),
                most: (3000, 2000),
                near: 6,
                across: (0..dice(5)).map(|_| dice(3000)).collect(),
                down: (0..dice(5)).map(|_| dice(3000)).collect(),
            };
            let w = (120 + dice(2880)).min(limits.width);
            let note = rect(dice(limits.width - w + 1), dice(4000), w, 100 + dice(1900));
            let grip = Grip {
                left: dice(2) == 0,
                top: dice(2) == 0,
                right: dice(2) == 0,
                bottom: dice(2) == 0,
            };
            let far = [20, 9000, i32::MAX][dice(3) as usize];
            let by = (dice(far) - far / 2, dice(far) - far / 2);
            let to = note.pulled(grip, by, &limits);
            assert!(to.x >= 0 && to.y >= 0 && to.x + to.w <= limits.width);
            assert!(to.w >= 120.min(limits.width) && to.h >= 100, "{to:?}");
            assert!(to.w <= 3000 && to.h <= 2000);
            if grip == Grip::WHOLE {
                assert_eq!((to.w, to.h), (note.w, note.h));
            } else {
                assert!(grip.left || to.x == note.x);
                assert!(grip.top || to.y == note.y);
                assert!(grip.right && !grip.left || to.x + to.w == note.x + note.w);
                assert!(grip.bottom && !grip.top || to.y + to.h == note.y + note.h);
            }
        }
    }

    #[test]
    fn every_edge_is_a_handle_and_the_paper_is_not() {
        let at = |x, y| Grip::at((x, y), (270, 270), 9, 46);
        let grip = |left, top, right, bottom| {
            Some(Grip {
                left,
                top,
                right,
                bottom,
            })
        };
        assert_eq!(at(-5, 130), grip(true, false, false, false));
        assert_eq!(at(274, 130), grip(false, false, true, false));
        assert_eq!(at(130, -4), grip(false, true, false, false));
        assert_eq!(at(130, 275), grip(false, false, false, true));
        assert_eq!(at(-4, -4), grip(true, true, false, false));
        assert_eq!(at(260, 250), grip(false, false, true, true));
        assert_eq!(at(130, 130), None);
        // The buttons on the strip stay buttons.
        assert_eq!(at(255, 5), None);
        assert_eq!(at(130, 290), None);
    }

    #[test]
    fn places_come_back_and_damage_does_no_harm() {
        let mut puts = Puts::new();
        let put = Put {
            x: 12.5,
            y: 800.0,
            w: 333.3,
            h: 200.0,
        };
        puts.insert("widgets/a note.md".into(), put);
        assert_eq!(parse(&text(&puts)), puts);
        for bad in [
            "",
            "1 2 3",
            "1 2 3 4",
            "1 2 3 4 ",
            "a 2 300 400 x.md",
            "NaN 2 300 400 x.md",
            "1 inf 300 400 x.md",
            "-1 2 300 400 x.md",
            "\u{0}\u{fffd} 1 2 3 4",
        ] {
            assert!(parse(bad).is_empty(), "{bad:?}");
        }
        // A size that is out of bounds is brought back.
        let tiny = parse("1 2 1 99999 x.md\r\nrubbish")["x.md"];
        assert_eq!((tiny.w, tiny.h), (LEAST.0, MOST.1));
        let many = "1 2 300 400 x.md\n".repeat(100_000);
        assert_eq!(parse(&many).len(), 1);
    }
}
