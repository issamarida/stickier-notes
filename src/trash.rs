//! Deleted notes: kept for 30 days in the folder `deleted` inside the notes folder.
//!
//! Deleting moves the note's file there in one rename, so a crash leaves the note in one place
//! or the other, never in none. When it was deleted and where it came from are in its new name
//! (`<milliseconds>.n.<file>.md`, or `.w.` for a note of the KDE widget), so there is no list
//! that could be lost or disagree with the files, and a synced notes folder just works.

use crate::storage;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const FOLDER: &str = "deleted";
/// How long a deleted note is kept.
pub const KEPT: Duration = Duration::from_secs(30 * DAY);
const DAY: u64 = 24 * 60 * 60;

/// One deleted note.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fallen {
    /// Its file now.
    pub path: PathBuf,
    /// Its name before: `<file>.md` or `widgets/<file>.md`.
    pub name: String,
    pub at: SystemTime,
}

impl Fallen {
    fn read(path: PathBuf) -> Option<Self> {
        let file = path.file_name()?.to_str()?;
        let (millis, rest) = file.split_once('.')?;
        let (from, name) = rest.split_once('.')?;
        if !millis.bytes().all(|b| b.is_ascii_digit()) || name == "md" || !name.ends_with(".md") {
            return None;
        }
        let name = match from {
            "n" => name.to_string(),
            "w" => format!("{}/{name}", storage::WIDGETS),
            _ => return None,
        };
        let at = UNIX_EPOCH.checked_add(Duration::from_millis(millis.parse().ok()?))?;
        Some(Self { path, name, at })
    }

    /// How many days it is still kept, counting the one that has begun.
    pub fn days_left(&self, now: SystemTime) -> u64 {
        // A clock that was set back must not make a note look overdue, or kept for longer.
        let passed = now.duration_since(self.at).unwrap_or_default();
        KEPT.saturating_sub(passed).as_secs().div_ceil(DAY)
    }
}

/// Moves the note `name` of the notes folder `dir` to the deleted ones.
pub fn delete(dir: &Path, name: &str) -> io::Result<Fallen> {
    let gone = || io::Error::new(io::ErrorKind::NotFound, "that note is gone");
    let path = storage::note_named(dir, name).ok_or_else(gone)?;
    let folder = dir.join(FOLDER);
    fs::create_dir_all(&folder)?;
    let (from, file) = match name.split_once('/') {
        Some((_, file)) => ("w", file),
        None => ("n", name),
    };
    // A save of this note finishes before it moves, and a later one sees it is gone.
    let _lock = storage::lock_folder(path.parent().unwrap_or(dir))?;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let mut millis = now.as_millis() as u64;
    loop {
        let to = folder.join(format!("{millis}.{from}.{file}"));
        match storage::move_new(&path, &to) {
            // A note that is a link to somewhere else may not work from another folder.
            Ok(()) if !to.is_file() => {
                storage::move_new(&to, &path)?;
                return Err(io::Error::other("the note is a link that can't be moved"));
            }
            Ok(()) => return Fallen::read(to).ok_or_else(gone),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => millis += 1,
            Err(err) => return Err(err),
        }
    }
}

/// Puts a deleted note back where it was and returns its path. If another note has its name by
/// now, it gets a new one; nothing is ever replaced.
pub fn restore(dir: &Path, fallen: &Path) -> io::Result<PathBuf> {
    let gone = || io::Error::new(io::ErrorKind::NotFound, "that note is gone");
    let note = Fallen::read(fallen.to_path_buf()).ok_or_else(gone)?;
    let home = dir.join(&note.name);
    let folder = home.parent().unwrap_or(dir);
    fs::create_dir_all(folder)?;
    let _lock = storage::lock_folder(folder)?;
    let stem = home.file_stem().unwrap_or_default().to_string_lossy();
    for n in 0.. {
        let to = match n {
            0 => home.clone(),
            1 => folder.join(format!("{stem} (restored).md")),
            n => folder.join(format!("{stem} (restored {n}).md")),
        };
        match storage::move_new(&note.path, &to) {
            Ok(()) => return Ok(to),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => return Err(err),
        }
    }
    unreachable!()
}

/// Every deleted note, the last one first.
pub fn list(dir: &Path) -> Vec<Fallen> {
    let mut notes: Vec<Fallen> = storage::list_notes(&dir.join(FOLDER))
        .into_iter()
        .filter_map(|(path, _)| Fallen::read(path))
        .collect();
    notes.sort_by(|a, b| b.at.cmp(&a.at).then_with(|| b.path.cmp(&a.path)));
    notes
}

/// The deleted note that was called `name`, the last one if there are several.
pub fn last_named(dir: &Path, name: &str) -> Option<Fallen> {
    list(dir).into_iter().find(|note| note.name == name)
}

/// Removes for good what was deleted more than 30 days before `now`.
pub fn clear_old(dir: &Path, now: SystemTime) {
    for note in list(dir) {
        if note.days_left(now) == 0
            && let Err(err) = fs::remove_file(&note.path)
        {
            eprintln!("could not remove {}: {err}", note.path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("trash-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("widgets")).unwrap();
        dir
    }

    #[test]
    fn a_deleted_note_goes_back_as_it_was() {
        let dir = temp_dir("back");
        for name in ["a b.md", "widgets/1.2.md"] {
            let path = dir.join(name);
            fs::write(&path, name).unwrap();
            let changed = fs::metadata(&path).unwrap().modified().unwrap();
            let fallen = delete(&dir, name).unwrap();
            assert!(!path.exists());
            assert_eq!(fallen.name, name);
            assert_eq!(fs::read_to_string(&fallen.path).unwrap(), name);
            assert_eq!(fallen.days_left(SystemTime::now()), 30);
            assert_eq!(last_named(&dir, name).as_ref(), Some(&fallen));

            assert_eq!(restore(&dir, &fallen.path).unwrap(), path);
            assert_eq!(fs::read_to_string(&path).unwrap(), name);
            assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), changed);
            assert_eq!(list(&dir), []);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_is_ever_replaced() {
        let dir = temp_dir("replace");
        for text in ["first", "second", "third"] {
            fs::write(dir.join("a.md"), text).unwrap();
            delete(&dir, "a.md").unwrap();
        }
        let fallen = list(&dir);
        let texts: Vec<String> = fallen
            .iter()
            .map(|f| fs::read_to_string(&f.path).unwrap())
            .collect();
        assert_eq!(texts, ["third", "second", "first"], "the last one first");

        fs::write(dir.join("a.md"), "new").unwrap();
        for note in &fallen {
            restore(&dir, &note.path).unwrap();
        }
        for (name, text) in [
            ("a.md", "new"),
            ("a (restored).md", "third"),
            ("a (restored 2).md", "second"),
            ("a (restored 3).md", "first"),
        ] {
            assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), text);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_old_deleted_notes_are_removed() {
        let dir = temp_dir("old");
        for name in ["a.md", "b.md"] {
            fs::write(dir.join(name), name).unwrap();
        }
        let fallen = delete(&dir, "a.md").unwrap();
        // Something of the user's own in that folder is not ours to remove.
        for name in ["mine.md", "1.x.a.md", "1.n.md", "x.n.a.md"] {
            fs::write(dir.join(FOLDER).join(name), "mine").unwrap();
        }
        let day = Duration::from_secs(DAY);
        assert_eq!(fallen.days_left(fallen.at + 29 * day), 1);
        clear_old(&dir, fallen.at + 29 * day);
        clear_old(&dir, fallen.at - 90 * day);
        assert!(fallen.path.exists());
        clear_old(&dir, fallen.at + 30 * day);
        assert!(!fallen.path.exists());
        assert!(dir.join("b.md").exists());
        assert_eq!(fs::read_dir(dir.join(FOLDER)).unwrap().count(), 4);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_name_from_outside_can_not_lead_out() {
        let dir = temp_dir("outside");
        fs::write(dir.join("../trash-outside.md"), "x").unwrap();
        assert!(delete(&dir, "../trash-outside.md").is_err());
        assert!(delete(&dir, "gone.md").is_err());
        assert!(restore(&dir, &dir.join("a.md")).is_err());
        fs::remove_file(dir.join("../trash-outside.md")).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_note_is_not_broken() {
        let dir = temp_dir("link");
        fs::write(dir.join("real.txt"), "text").unwrap();
        std::os::unix::fs::symlink("real.txt", dir.join("a.md")).unwrap();
        assert!(delete(&dir, "a.md").is_err());
        assert_eq!(fs::read_to_string(dir.join("a.md")).unwrap(), "text");
        assert_eq!(list(&dir), []);
        fs::remove_dir_all(dir).unwrap();
    }
}
