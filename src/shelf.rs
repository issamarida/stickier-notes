//! Every note there is, for the board: the app's and the KDE widget's, with instant search.
//!
//! This holds no window, so all of it is tested without a screen.

use crate::format::{self, Doc};
use crate::storage;
use crate::trash;
use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{self, Read};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::SystemTime;

/// How much of one file the board reads. A sticky note is far smaller; this keeps a huge file
/// that ends in `.md` from filling the memory.
const READ_LIMIT: u64 = 4 << 20;
/// Below this many notes, starting threads costs more than it saves.
const PARALLEL_FROM: usize = 64;

/// One note, as the board shows it.
#[derive(Clone)]
pub struct Card {
    pub path: PathBuf,
    /// `<name>.md`, or `widgets/<name>.md` for a note of the KDE widget: how the pins file
    /// names it.
    pub name: String,
    pub modified: SystemTime,
    pub doc: Doc,
    pub pinned: bool,
    /// For a deleted note: how many days it is still kept.
    pub days_left: Option<u64>,
    /// The text to search in: see `fold`.
    folded: String,
}

impl Card {
    pub fn new(dir: &Path, path: PathBuf, modified: SystemTime, markdown: &str) -> Self {
        let doc = format::parse(markdown);
        let name = path
            .strip_prefix(dir)
            .unwrap_or(&path)
            .to_string_lossy()
            .replace('\\', "/");
        Self {
            path,
            name,
            modified,
            pinned: false,
            days_left: None,
            folded: fold(&doc.text),
            doc,
        }
    }

    /// Gives the note another text.
    pub fn rewrite(&mut self, doc: Doc) {
        self.folded = fold(&doc.text);
        self.doc = doc;
    }
}

/// Every note in the notes folder `dir`, and how many files couldn't be read.
pub struct Shelf {
    /// Pinned notes first, then the most recently changed.
    pub cards: Vec<Card>,
    pub unreadable: usize,
}

impl Shelf {
    /// Reads every note. Notes without any text are left out: there's nothing to see or find.
    pub fn load(dir: &Path, pins: &BTreeSet<String>) -> Self {
        let mut files = storage::list_notes(dir);
        files.extend(storage::list_notes(&dir.join(storage::WIDGETS)));
        let mut shelf = Self::read(dir, &files);
        for card in &mut shelf.cards {
            card.pinned = pins.contains(&card.name);
        }
        shelf.sort();
        shelf
    }

    /// The deleted notes, the last one first.
    pub fn fallen(dir: &Path, now: SystemTime) -> Self {
        let notes = trash::list(dir);
        let files: Vec<_> = notes.iter().map(|n| (n.path.clone(), n.at)).collect();
        let mut shelf = Self::read(dir, &files);
        for card in &mut shelf.cards {
            let note = notes.iter().find(|n| n.path == card.path);
            card.days_left = note.map(|n| n.days_left(now));
        }
        shelf.sort();
        shelf
    }

    fn read(dir: &Path, files: &[(PathBuf, SystemTime)]) -> Self {
        let read = |files: &[(PathBuf, SystemTime)]| -> (Vec<Card>, usize) {
            let mut cards = Vec::with_capacity(files.len());
            let mut unreadable = 0;
            for (path, modified) in files {
                match read_note(path) {
                    Ok(text) => {
                        let card = Card::new(dir, path.clone(), *modified, &text);
                        if !card.doc.text.trim().is_empty() {
                            cards.push(card);
                        }
                    }
                    Err(err) => {
                        eprintln!("could not read {}: {err}", path.display());
                        unreadable += 1;
                    }
                }
            }
            (cards, unreadable)
        };
        let workers = thread::available_parallelism().map_or(1, |n| n.get().min(8));
        let parts = if files.len() < PARALLEL_FROM || workers == 1 {
            vec![read(files)]
        } else {
            let chunk = files.len().div_ceil(workers);
            thread::scope(|scope| {
                let started: Vec<_> = files
                    .chunks(chunk)
                    .map(|files| scope.spawn(|| read(files)))
                    .collect();
                started
                    .into_iter()
                    .map(|t| t.join().expect("reading notes"))
                    .collect()
            })
        };
        let mut shelf = Self {
            cards: Vec::with_capacity(files.len()),
            unreadable: 0,
        };
        for (cards, unreadable) in parts {
            shelf.cards.extend(cards);
            shelf.unreadable += unreadable;
        }
        shelf
    }

    pub fn sort(&mut self) {
        self.cards.sort_by(by_place);
    }

    /// Which notes hold every word of `query`, anywhere, in any order. An empty query matches
    /// every note.
    pub fn search(&self, query: &str) -> Vec<bool> {
        let words = words(query);
        self.cards
            .iter()
            .map(|card| words.iter().all(|w| card.folded.contains(w.as_str())))
            .collect()
    }
}

/// The order of the notes on the board: pinned ones first, then the most recently changed.
pub fn by_place(a: &Card, b: &Card) -> Ordering {
    b.pinned
        .cmp(&a.pinned)
        .then_with(|| b.modified.cmp(&a.modified))
        .then_with(|| b.name.cmp(&a.name))
}

pub fn read_note(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    File::open(path)?.take(READ_LIMIT).read_to_end(&mut bytes)?;
    Ok(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(err) => String::from_utf8_lossy(err.as_bytes()).into_owned(),
    })
}

fn words(query: &str) -> Vec<String> {
    fold(query).split_whitespace().map(str::to_string).collect()
}

/// Text to compare by: lower case and without accents, so "cafe" finds "Café".
pub fn fold(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        fold_char(c, &mut out);
    }
    out
}

fn fold_char(c: char, out: &mut String) {
    if c.is_ascii() {
        out.push(c.to_ascii_lowercase());
        return;
    }
    // Accents written as their own characters (macOS file names, some editors).
    if ('\u{300}'..='\u{36f}').contains(&c) {
        return;
    }
    for c in c.to_lowercase() {
        let plain = match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
            'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
            'ď' | 'đ' | 'ð' => "d",
            'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' => "e",
            'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
            'ĥ' | 'ħ' => "h",
            'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' => "i",
            'ĵ' => "j",
            'ķ' => "k",
            'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
            'ñ' | 'ń' | 'ņ' | 'ň' => "n",
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' => "o",
            'ŕ' | 'ŗ' | 'ř' => "r",
            'ś' | 'ŝ' | 'ş' | 'š' => "s",
            'ţ' | 'ť' | 'ŧ' => "t",
            'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' => "u",
            'ŵ' => "w",
            'ý' | 'ÿ' | 'ŷ' => "y",
            'ź' | 'ż' | 'ž' => "z",
            'ß' => "ss",
            'æ' => "ae",
            'œ' => "oe",
            'ё' => "е",
            '\u{300}'..='\u{36f}' => "",
            c => {
                out.push(c);
                continue;
            }
        };
        out.push_str(plain);
    }
}

/// Where the words of `query` are in `text`, as byte ranges of `text`, sorted.
pub fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let words = words(query);
    if words.is_empty() {
        return Vec::new();
    }
    // Folding can change how long the text is; `from[i]` is the character that byte `i` of the
    // folded text came from.
    let mut folded = String::with_capacity(text.len());
    let mut from: Vec<Range<usize>> = Vec::with_capacity(text.len());
    for (at, c) in text.char_indices() {
        fold_char(c, &mut folded);
        from.resize(folded.len(), at..at + c.len_utf8());
    }
    let mut found: Vec<Range<usize>> = words
        .iter()
        .flat_map(|w| {
            folded
                .match_indices(w.as_str())
                .map(|(at, w)| from[at].start..from[at + w.len() - 1].end)
                .collect::<Vec<_>>()
        })
        .collect();
    found.sort_by_key(|r| (r.start, r.end));
    found.dedup();
    found
}

/// The pinned notes, one name a line, in a file kept per machine next to the window state.
pub fn load_pins(path: &Path) -> BTreeSet<String> {
    match std::fs::read(path) {
        Ok(bytes) => String::from_utf8_lossy(&bytes)
            .lines()
            .filter(|l| l.ends_with(".md"))
            .map(str::to_string)
            .collect(),
        Err(err) => {
            if err.kind() != io::ErrorKind::NotFound {
                eprintln!("could not read {}: {err}", path.display());
            }
            BTreeSet::new()
        }
    }
}

/// What the pins file holds for `pins`.
pub fn pins_text(pins: &BTreeSet<String>) -> String {
    let mut text = String::from("# Stickier Notes board. One pinned note per line.\n");
    for name in pins {
        // A name with a line break in it can't be written here; it just isn't kept pinned.
        if !name.contains(['\n', '\r']) {
            text += name;
            text.push('\n');
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::time::Duration;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("shelf-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("widgets")).unwrap();
        dir
    }

    fn write(path: PathBuf, text: &str, age: u64) {
        fs::write(&path, text).unwrap();
        let at = SystemTime::now() - Duration::from_secs(age);
        let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(at).unwrap();
    }

    fn names(shelf: &Shelf) -> Vec<&str> {
        shelf.cards.iter().map(|c| c.name.as_str()).collect()
    }

    #[test]
    fn shows_app_and_widget_notes_pinned_first_then_newest() {
        let dir = temp_dir("order");
        write(dir.join("old.md"), "old", 300);
        write(dir.join("new.md"), "new", 10);
        write(dir.join("widgets/w.md"), "widget", 100);
        write(dir.join("empty.md"), " \n", 1);
        write(dir.join("not-a-note.txt"), "no", 1);
        let shelf = Shelf::load(&dir, &BTreeSet::from(["old.md".to_string()]));
        assert_eq!(names(&shelf), ["old.md", "new.md", "widgets/w.md"]);
        assert!(shelf.cards[0].pinned && !shelf.cards[1].pinned);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn many_notes_are_all_read() {
        let dir = temp_dir("many");
        for i in 0..300 {
            write(
                dir.join(format!("{i:03}.md")),
                &format!("note {i}"),
                300 - i,
            );
        }
        let shelf = Shelf::load(&dir, &BTreeSet::new());
        assert_eq!(shelf.cards.len(), 300);
        assert_eq!(shelf.cards[0].name, "299.md");
        assert_eq!(shelf.unreadable, 0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn search_needs_every_word_and_ignores_case_and_accents() {
        let dir = temp_dir("search");
        write(dir.join("a.md"), "**Café** con leche", 1);
        write(dir.join("b.md"), "leche", 2);
        let shelf = Shelf::load(&dir, &BTreeSet::new());
        assert_eq!(shelf.search("CAFE leche"), [true, false]);
        assert_eq!(shelf.search("léch"), [true, true]);
        assert_eq!(shelf.search("tea"), [false, false]);
        assert_eq!(shelf.search("  "), [true, true]);
        // Formatting marks aren't text.
        assert_eq!(shelf.search("**"), [false, false]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn matches_point_into_the_text_as_written() {
        let text = "Straße, CAFÉ, cafe\u{301}!";
        let found = matches(text, "cafe strasse");
        let found: Vec<&str> = found.into_iter().map(|r| &text[r]).collect();
        assert_eq!(found, ["Straße", "CAFÉ", "cafe"]);
        assert!(matches(text, " ").is_empty());
    }

    #[test]
    fn broken_text_is_shown_and_huge_files_are_cut() {
        let dir = temp_dir("broken");
        fs::write(dir.join("bad.md"), b"caf\xe9 au lait").unwrap();
        fs::write(dir.join("huge.md"), "a".repeat(6 << 20)).unwrap();
        let shelf = Shelf::load(&dir, &BTreeSet::new());
        assert_eq!(shelf.cards.len(), 2);
        assert!(shelf.cards.iter().all(|c| c.doc.text.len() <= 4 << 20));
        assert_eq!(shelf.search("lait").iter().filter(|m| **m).count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pins_are_kept() {
        let dir = temp_dir("pins");
        let file = dir.join("pins.txt");
        assert!(load_pins(&file).is_empty());
        let pins = BTreeSet::from(["a b.md".to_string(), "widgets/c.md".to_string()]);
        fs::write(&file, pins_text(&pins)).unwrap();
        assert_eq!(load_pins(&file), pins);
        fs::remove_dir_all(dir).unwrap();
    }
}
