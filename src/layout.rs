//! Where each note's window goes, and which notes are open.
//!
//! This is kept per machine, apart from the notes: a notes folder synced between computers
//! would otherwise change (and could split into conflict copies) every time a window moved.
//! The file is plain text, replaced in one step by the save thread (`Saver::write`), one line
//! per note:
//!
//! ```text
//! shown 120 80 320 320 1734000000000.md
//! hidden - - 400 280 shopping.md
//! ```
//!
//! That is whether the window is open, its position on screen in physical pixels (`-` where the
//! system doesn't say, as on Wayland), its size in logical pixels, and the note's file name.
//! The name comes last, so it may hold spaces. A missing, unreadable or damaged file never
//! keeps a note from opening: lines that don't parse are skipped.
//!
//! A file name that isn't valid UTF-8 (possible on Linux, made by another program) can't be
//! written here, so such a note never gets a line: it stays hidden, except when it is the newest
//! note and nothing else would open.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const HEADER: &str =
    "# Stickier Notes windows. One line per note: shown|hidden x y width height file\n";

/// A note's window, as last seen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry {
    pub visible: bool,
    /// The window's outer position in physical pixels, where the system reports it.
    pub position: Option<(i32, i32)>,
    /// The window's inner size in logical pixels.
    pub size: (f64, f64),
}

/// Every note's window, keyed by the note's file name.
pub type Layout = BTreeMap<String, Entry>;

/// The state file for the notes folder `notes`: under the system's per-user state folder,
/// named after the notes folder, so another notes folder (`STICKIER_NOTES_DATA_DIR`) keeps its
/// own windows.
pub fn path(notes: &Path) -> PathBuf {
    state_file(notes, "windows")
}

/// The file on this machine that keeps `what` about the notes folder `notes`.
pub fn state_file(notes: &Path, what: &str) -> PathBuf {
    let id = crate::storage::folder_id(notes);
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(std::env::temp_dir)
        .join("stickier-notes")
        .join(format!("{what}-{id:08x}.txt"))
}

/// Reads the state file. Missing or unreadable means no windows are known yet.
pub fn load(path: &Path) -> Layout {
    match fs::read(path) {
        Ok(bytes) => parse(&String::from_utf8_lossy(&bytes)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Layout::new(),
        Err(err) => {
            eprintln!("could not read {}: {err}", path.display());
            Layout::new()
        }
    }
}

pub fn parse(text: &str) -> Layout {
    text.lines().filter_map(parse_line).collect()
}

fn parse_line(line: &str) -> Option<(String, Entry)> {
    let line = line.strip_suffix('\r').unwrap_or(line);
    let mut rest = line;
    let mut field = || {
        let (word, tail) = rest.split_once(' ')?;
        rest = tail;
        Some(word)
    };
    let visible = match field()? {
        "shown" => true,
        "hidden" => false,
        _ => return None,
    };
    let (x, y) = (field()?, field()?);
    let position = match (x, y) {
        ("-", "-") => None,
        (x, y) => Some((x.parse().ok()?, y.parse().ok()?)),
    };
    let w: f64 = field()?.parse().ok()?;
    let h: f64 = field()?.parse().ok()?;
    let usable = |v: f64| v.is_finite() && v > 0.0 && v < 100_000.0;
    let name = rest;
    if !usable(w) || !usable(h) || !plain_name(name) {
        return None;
    }
    Some((
        name.to_string(),
        Entry {
            visible,
            position,
            size: (w, h),
        },
    ))
}

/// A file name the state file can hold, and that names a note directly in the notes folder.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name.ends_with(".md")
        && !name.contains(['/', '\\', '\n', '\r'])
        && name != ".."
}

pub fn serialize(layout: &Layout) -> String {
    let mut out = String::from(HEADER);
    for (name, entry) in layout {
        if !plain_name(name) {
            continue;
        }
        let (x, y) = match entry.position {
            Some((x, y)) => (x.to_string(), y.to_string()),
            None => ("-".into(), "-".into()),
        };
        out += &format!(
            "{} {x} {y} {} {} {name}\n",
            if entry.visible { "shown" } else { "hidden" },
            entry.size.0.round(),
            entry.size.1.round(),
        );
    }
    out
}

/// The notes to open at launch, oldest first so the newest ends up in front: every note marked
/// shown. Notes the state doesn't know (from before many notes, from sync or another editor,
/// conflict copies) stay hidden. When nothing would open, the most recently changed note
/// opens; `None` then means the folder has no notes and a new one should open.
///
/// `notes` are the files directly in the notes folder, with when each last changed.
pub fn notes_to_open(notes: &[(PathBuf, SystemTime)], layout: &Layout) -> Option<Vec<PathBuf>> {
    let shown_in = |path: &Path| {
        let name = path.file_name().and_then(|n| n.to_str());
        name.and_then(|n| layout.get(n)).is_some_and(|e| e.visible)
    };
    let mut shown: Vec<&(PathBuf, SystemTime)> =
        notes.iter().filter(|(path, _)| shown_in(path)).collect();
    if shown.is_empty() {
        let newest = notes.iter().max_by_key(|(_, modified)| *modified)?;
        return Some(vec![newest.0.clone()]);
    }
    shown.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    Some(shown.into_iter().map(|(path, _)| path.clone()).collect())
}

/// An open note's window, for `current`.
pub struct Open<'a> {
    /// The note's file name, if the state file can hold it.
    pub name: Option<&'a str>,
    /// Whether the note has a file yet: an empty new note has none, and gets no line.
    pub has_file: bool,
    pub entry: Entry,
}

/// The layout to write: what is known of every note (`known`), with the open windows over it.
/// `files` are the names of the notes in the folder: lines of hidden notes that are gone
/// (deleted, renamed, synced away) are dropped. A shown line stays even when its file is
/// missing (a folder mounted late, a synced note the system evicted for now): it does no harm,
/// since a missing note isn't opened, and the note reopens once its file is back. Without
/// `files` (the folder couldn't be listed, or had no notes, as when a synced folder isn't
/// mounted) every line is kept.
pub fn current(known: &Layout, open: &[Open], files: Option<&HashSet<String>>) -> Layout {
    let mut layout = known.clone();
    if let Some(files) = files {
        layout.retain(|name, entry| entry.visible || files.contains(name));
    }
    for window in open {
        let Some(name) = window.name else { continue };
        if window.has_file {
            layout.insert(name.to_string(), window.entry);
        } else {
            layout.remove(name);
        }
    }
    layout
}

/// Records a closed window: its note stays, hidden, where the window was. A note that never got
/// a file leaves nothing behind.
pub fn closed(layout: &mut Layout, name: Option<&str>, has_file: bool, entry: Entry) {
    let Some(name) = name else { return };
    if has_file {
        layout.insert(
            name.to_string(),
            Entry {
                visible: false,
                ..entry
            },
        );
    } else {
        layout.remove(name);
    }
}

/// Records that a window moved from note `from` to its conflict copy: the window's line
/// follows it (as an open window, through `current`), and `from` keeps the other version,
/// hidden, with no line.
pub fn moved(layout: &mut Layout, from: Option<&str>) {
    if let Some(from) = from {
        layout.remove(from);
    }
}

/// The largest a restored window may be, in logical pixels, whatever the state file says.
pub const MAX_SIZE: (f64, f64) = (4096.0, 4096.0);

/// A saved size made to fit: no smaller than `min`, no larger than `max` (the monitor) or
/// `MAX_SIZE`.
pub fn fit_size(size: (f64, f64), min: (f64, f64), max: Option<(f64, f64)>) -> (f64, f64) {
    let max = max.unwrap_or(MAX_SIZE);
    let max = (max.0.min(MAX_SIZE.0), max.1.min(MAX_SIZE.1));
    (size.0.min(max.0).max(min.0), size.1.min(max.1).max(min.1))
}

/// A monitor's area in physical pixels: x, y, width, height.
pub type Area = (i32, i32, u32, u32);

/// Whether a window placed at `position` with `size` (physical pixels) can be reached: the top
/// strip that moves it must be on some monitor, by at least `grab` pixels across and fully in
/// height. With no monitors listed there's nothing to check against, so it counts as reachable.
pub fn reachable(position: (i32, i32), size: (u32, u32), monitors: &[Area], grab: u32) -> bool {
    if monitors.is_empty() {
        return true;
    }
    let (x, y) = (position.0 as i64, position.1 as i64);
    let (w, strip) = (size.0 as i64, grab as i64);
    monitors.iter().any(|&(mx, my, mw, mh)| {
        let (mx, my, mw, mh) = (mx as i64, my as i64, mw as i64, mh as i64);
        let across = (x + w).min(mx + mw) - x.max(mx);
        across >= strip.min(w) && y >= my && y + strip <= my + mh
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn entry(visible: bool, position: Option<(i32, i32)>, w: f64, h: f64) -> Entry {
        Entry {
            visible,
            position,
            size: (w, h),
        }
    }

    #[test]
    fn writes_and_reads_back_every_note() {
        let mut layout = Layout::new();
        layout.insert(
            "1734.md".into(),
            entry(true, Some((120, -40)), 320.0, 300.0),
        );
        layout.insert(
            "1734 (conflict 1797).md".into(),
            entry(false, None, 400.0, 280.0),
        );
        layout.insert("shopping list.md".into(), entry(true, None, 241.0, 140.0));
        let text = serialize(&layout);
        assert!(text.starts_with('#'));
        assert!(text.contains("shown 120 -40 320 300 1734.md\n"), "{text}");
        assert!(text.contains("hidden - - 400 280 1734 (conflict 1797).md\n"));
        assert_eq!(parse(&text), layout);
    }

    #[test]
    fn sizes_are_written_in_whole_pixels() {
        let mut layout = Layout::new();
        layout.insert("a.md".into(), entry(true, None, 320.4, 255.6));
        assert!(serialize(&layout).contains("shown - - 320 256 a.md"));
    }

    #[test]
    fn damaged_lines_are_skipped_and_the_rest_kept() {
        let text = "\
# header
shown 10 20 300 200 good.md
shown 10 20 300 200
shown x 20 300 200 bad-position.md
shown 10 - 300 200 half-position.md
open 10 20 300 200 bad-flag.md
shown 10 20 NaN 200 nan.md
shown 10 20 -5 200 negative.md
shown 10 20 300 200 not-a-note.txt
shown 10 20 300 200 ../escape.md
\u{0}\u{ff}garbage
hidden - - 250 150 also good.md\r
";
        let layout = parse(text);
        assert_eq!(
            layout.keys().collect::<Vec<_>>(),
            vec!["also good.md", "good.md"]
        );
        assert_eq!(layout["also good.md"], entry(false, None, 250.0, 150.0));
    }

    #[test]
    fn a_missing_or_unreadable_file_means_no_windows_yet() {
        let dir = std::env::temp_dir().join(format!("stickier-layout-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        assert!(load(&dir.join("missing.txt")).is_empty());
        // A folder where the file should be can't be read.
        fs::create_dir(dir.join("folder.txt")).unwrap();
        assert!(load(&dir.join("folder.txt")).is_empty());
        // Not UTF-8 at all.
        fs::write(dir.join("binary.txt"), [0xff, 0xfe, 0x00, 0x80]).unwrap();
        assert!(load(&dir.join("binary.txt")).is_empty());
        // Saved, then read back.
        let mut layout = Layout::new();
        layout.insert("a.md".into(), entry(true, Some((1, 2)), 300.0, 200.0));
        let file = dir.join("nested/windows.txt");
        crate::storage::write_atomic(&file, serialize(&layout).as_bytes()).unwrap();
        assert_eq!(load(&file), layout);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_notes_folder_keeps_its_own_windows() {
        let base = std::env::temp_dir().join(format!("stickier-layout-2-{}", std::process::id()));
        let (a, b) = (base.join("a"), base.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        assert_ne!(path(&a), path(&b));
        assert_eq!(path(&a), path(&a));
        let _ = fs::remove_dir_all(&base);
    }

    fn notes(list: &[(&str, u64)]) -> Vec<(PathBuf, SystemTime)> {
        list.iter()
            .map(|(n, t)| {
                (
                    PathBuf::from("/n").join(n),
                    SystemTime::UNIX_EPOCH + Duration::from_secs(*t),
                )
            })
            .collect()
    }

    fn names(paths: Option<Vec<PathBuf>>) -> Option<Vec<String>> {
        paths.map(|paths| {
            paths
                .iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect()
        })
    }

    #[cfg(unix)]
    #[test]
    fn a_note_whose_name_isnt_utf8_opens_only_as_the_newest() {
        use std::os::unix::ffi::OsStrExt;
        let odd = PathBuf::from("/n").join(std::ffi::OsStr::from_bytes(b"caf\xe9.md"));
        let t = |s| SystemTime::UNIX_EPOCH + Duration::from_secs(s);
        let files = vec![(PathBuf::from("/n/a.md"), t(10)), (odd.clone(), t(40))];
        assert_eq!(notes_to_open(&files, &Layout::new()), Some(vec![odd]));
        let mut layout = Layout::new();
        layout.insert("a.md".into(), entry(true, None, 300.0, 300.0));
        assert_eq!(
            names(notes_to_open(&files, &layout)),
            Some(vec!["a.md".into()])
        );
    }

    fn open(name: &str, has_file: bool, at: (i32, i32)) -> Open<'_> {
        Open {
            name: Some(name),
            has_file,
            entry: entry(true, Some(at), 320.0, 320.0),
        }
    }

    #[test]
    fn open_windows_are_written_over_what_is_known() {
        let mut known = Layout::new();
        known.insert("a.md".into(), entry(false, Some((1, 1)), 300.0, 300.0));
        known.insert("b.md".into(), entry(false, None, 300.0, 300.0));
        let windows = [
            open("a.md", true, (50, 60)),
            // A new note with no text yet: no line.
            open("new.md", false, (0, 0)),
            // A note whose name the state file can't hold.
            Open {
                name: None,
                has_file: true,
                entry: entry(true, None, 1.0, 1.0),
            },
        ];
        let layout = current(&known, &windows, None);
        assert_eq!(layout.len(), 2);
        assert_eq!(layout["a.md"], entry(true, Some((50, 60)), 320.0, 320.0));
        assert_eq!(layout["b.md"], known["b.md"]);
    }

    #[test]
    fn lines_for_hidden_notes_that_are_gone_are_dropped_only_when_the_folder_was_listed() {
        let mut known = Layout::new();
        known.insert("a.md".into(), entry(false, None, 300.0, 300.0));
        known.insert("gone.md".into(), entry(false, None, 300.0, 300.0));
        // Shown but missing for now (mounted late, evicted by iCloud): kept for when it's back.
        known.insert("away.md".into(), entry(true, None, 300.0, 300.0));
        let files: HashSet<String> = ["a.md".to_string()].into();
        let layout = current(&known, &[], Some(&files));
        assert_eq!(layout.keys().collect::<Vec<_>>(), vec!["a.md", "away.md"]);
        // The folder couldn't be listed or was empty (a synced folder not mounted): keep all.
        assert_eq!(current(&known, &[], None), known);
    }

    #[test]
    fn a_closed_window_leaves_its_note_hidden_where_it_was() {
        let mut layout = Layout::new();
        let was = entry(true, Some((10, 20)), 330.0, 250.0);
        closed(&mut layout, Some("a.md"), true, was);
        assert_eq!(layout["a.md"], entry(false, Some((10, 20)), 330.0, 250.0));
        // An empty note leaves nothing, and takes away a line it had.
        layout.insert("empty.md".into(), was);
        closed(&mut layout, Some("empty.md"), false, was);
        assert!(!layout.contains_key("empty.md"));
        closed(&mut layout, None, true, was);
        assert_eq!(layout.len(), 1);
    }

    #[test]
    fn a_conflict_copy_takes_the_windows_line() {
        let mut known = Layout::new();
        known.insert("a.md".into(), entry(true, Some((5, 5)), 300.0, 300.0));
        moved(&mut known, Some("a.md"));
        let copy = "a (conflict 1).md";
        let layout = current(&known, &[open(copy, true, (5, 5))], None);
        assert_eq!(layout.keys().collect::<Vec<_>>(), vec![copy]);
        assert!(layout[copy].visible);
    }

    #[test]
    fn a_restored_size_fits_the_monitor() {
        let min = (240.0, 140.0);
        assert_eq!(
            fit_size((320.0, 300.0), min, Some((1280.0, 800.0))),
            (320.0, 300.0)
        );
        assert_eq!(
            fit_size((3000.0, 2000.0), min, Some((1280.0, 800.0))),
            (1280.0, 800.0)
        );
        assert_eq!(fit_size((90_000.0, 50.0), min, None), (MAX_SIZE.0, 140.0));
        assert_eq!(fit_size((100.0, 100.0), min, Some((8000.0, 8000.0))), min);
    }

    #[test]
    fn opens_every_shown_note_oldest_first() {
        let files = notes(&[("a.md", 30), ("b.md", 10), ("c.md", 20), ("d.md", 40)]);
        let mut layout = Layout::new();
        layout.insert("a.md".into(), entry(true, None, 300.0, 300.0));
        layout.insert("b.md".into(), entry(true, None, 300.0, 300.0));
        layout.insert("c.md".into(), entry(false, None, 300.0, 300.0));
        // A shown note whose file is gone is skipped.
        layout.insert("gone.md".into(), entry(true, None, 300.0, 300.0));
        assert_eq!(
            names(notes_to_open(&files, &layout)),
            Some(vec!["b.md".to_string(), "a.md".to_string()])
        );
    }

    #[test]
    fn unknown_notes_stay_hidden() {
        // d.md came from sync, or is an old conflict copy: newest, but not opened.
        let files = notes(&[("a.md", 10), ("d.md", 40)]);
        let mut layout = Layout::new();
        layout.insert("a.md".into(), entry(true, None, 300.0, 300.0));
        assert_eq!(
            names(notes_to_open(&files, &layout)),
            Some(vec!["a.md".into()])
        );
    }

    #[test]
    fn with_nothing_shown_the_newest_note_opens() {
        let files = notes(&[("a.md", 10), ("b.md", 40), ("c.md", 20)]);
        // Before many notes there is no state at all.
        assert_eq!(
            names(notes_to_open(&files, &Layout::new())),
            Some(vec!["b.md".into()])
        );
        // Every note was closed.
        let mut layout = Layout::new();
        layout.insert("a.md".into(), entry(false, None, 300.0, 300.0));
        layout.insert("b.md".into(), entry(false, None, 300.0, 300.0));
        assert_eq!(
            names(notes_to_open(&files, &layout)),
            Some(vec!["b.md".into()])
        );
        // An empty folder: open a new note.
        assert_eq!(names(notes_to_open(&[], &layout)), None);
    }

    #[test]
    fn a_window_off_every_monitor_loses_its_position() {
        let monitors = [(0, 0, 1920, 1080), (1920, -200, 1280, 1024)];
        let size = (320, 320);
        assert!(reachable((100, 100), size, &monitors, 32));
        assert!(
            reachable((2000, -150), size, &monitors, 32),
            "second monitor"
        );
        // Hanging off the right edge but with its bar still reachable.
        assert!(reachable((3150, 0), size, &monitors, 32));
        // On a monitor that is no longer there.
        assert!(!reachable((-2000, 100), size, &monitors, 32));
        assert!(!reachable((5000, 100), size, &monitors, 32));
        // Its bar above the top of the screen.
        assert!(!reachable((100, -20), size, &monitors, 32));
        // Below the bottom.
        assert!(!reachable((100, 1070), size, &monitors, 32));
        // Nothing to check against.
        assert!(reachable((-9999, -9999), size, &[], 32));
    }
}
