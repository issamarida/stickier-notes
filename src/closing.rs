//! What closing a note and quitting do when a save failed, and when the system closing notes
//! means the session is ending. Plain decisions, kept apart from the windows so they can be
//! tested.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long the "not saved" warning shows before doing it again goes on without saving.
pub const CONFIRM_DELAY: Duration = Duration::from_secs(1);

/// What a refused close was going to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Closing {
    /// Close this note's window.
    Hide,
    /// Quit the app.
    Quit,
}

/// When closing (or quitting) was refused because a note's last save failed, and which.
pub type Armed = Option<(Instant, Closing)>;

/// What closing one note does.
#[derive(Debug, PartialEq, Eq)]
pub enum CloseStep {
    /// Saved: close it.
    Close,
    /// Not saved, and the user closed it again after the warning: close it anyway.
    CloseWithoutSaving,
    /// Not saved: show the warning, arm a close, and keep the note open.
    Warn,
    /// Not saved and the warning only just appeared (a double-click, a held key): do nothing.
    Ignore,
}

/// Decides a close of a note whose latest save `failed`. Only a close armed by an earlier
/// close counts: a refused quit doesn't let × or Ctrl+W skip the close warning.
pub fn close_step(failed: bool, armed: Armed, now: Instant) -> CloseStep {
    if !failed {
        return CloseStep::Close;
    }
    match armed {
        Some((at, Closing::Hide)) if now.duration_since(at) >= CONFIRM_DELAY => {
            CloseStep::CloseWithoutSaving
        }
        Some((_, Closing::Hide)) => CloseStep::Ignore,
        Some((_, Closing::Quit)) | None => CloseStep::Warn,
    }
}

/// What quitting does.
#[derive(Debug, PartialEq, Eq)]
pub enum QuitStep {
    /// Every note is saved, or every failing note was warned about quitting long enough ago:
    /// quit.
    Quit,
    /// Stay. Arm a quit and show the warning on these failing notes (by position in the list
    /// given); notes already armed to quit keep their warning running.
    Stay(Vec<usize>),
}

/// Decides a quit from how each note whose latest save failed is armed. Each failing note
/// must have shown its own "quit again" warning, so a note that starts failing later never
/// rides on another note's warning.
pub fn quit_step(failing: &[Armed], now: Instant) -> QuitStep {
    let ready = |armed: &Armed| matches!(armed, Some((at, Closing::Quit)) if now.duration_since(*at) >= CONFIRM_DELAY);
    if failing.iter().all(ready) {
        return QuitStep::Quit;
    }
    QuitStep::Stay(
        failing
            .iter()
            .enumerate()
            .filter(|(_, armed)| !matches!(armed, Some((_, Closing::Quit))))
            .map(|(i, _)| i)
            .collect(),
    )
}

/// What a refused quit shows, so it is never invisible: the failing notes to bring forward,
/// in that order, and whether the note Ctrl+Q was pressed in (`pressed`, if it isn't failing)
/// needs a line saying another note isn't saved. The failing notes come forward from least to
/// most recently used (`recency`, higher is more recent), and the pressed note last if it is one
/// of them, so a failing note ends up in front and focused.
pub fn refused_quit(
    failing: &[usize],
    pressed: Option<usize>,
    recency: impl Fn(usize) -> usize,
) -> (Vec<usize>, bool) {
    let mut order = failing.to_vec();
    order.sort_by_key(|&i| (Some(i) == pressed, recency(i)));
    let notice = pressed.is_some_and(|p| !failing.contains(&p));
    (order, notice)
}

/// Which open notes the failed saves belong to, by position in `open` (each note's file).
/// A failure with no file (the save thread stopped) belongs to every note: none of them can
/// be saved.
pub fn failing_notes(failures: &[(PathBuf, String)], open: &[&Path]) -> Vec<(usize, String)> {
    let mut out: Vec<(usize, String)> = Vec::new();
    for (path, err) in failures {
        for (i, note) in open.iter().enumerate() {
            let hit = path.as_os_str().is_empty() || path == note;
            if hit && !out.iter().any(|(j, _)| *j == i) {
                out.push((i, err.clone()));
            }
        }
    }
    out
}

/// Whether the system closing windows can mean the session is ending. Plasma on Wayland
/// closes every window at logout, one by one; macOS's red button and Windows close only one
/// window, and their logouts don't close windows one by one.
pub const SESSION_CLOSES_WINDOWS: bool = cfg!(target_os = "linux");

/// The longest gap between two windows the system closes as part of one session ending.
pub const SESSION_GAP: Duration = Duration::from_secs(2);

/// The notes to keep open for next time when the system closed the last open note:
/// `closes` are the notes the system closed (oldest first, the last open note last), with
/// when. The run of closes ending with the last one, each within `SESSION_GAP` of the next,
/// is the session ending, if it closed more than one note. One note closed this way can't be
/// told apart from Alt+F4 on it, so it counts as closed.
pub fn session_closed(closes: &[(Instant, String)]) -> Vec<String> {
    let Some(mut next) = closes.last().map(|(at, _)| *at) else {
        return Vec::new();
    };
    let mut run = 0;
    for (at, _) in closes.iter().rev() {
        if next.duration_since(*at) > SESSION_GAP {
            break;
        }
        next = *at;
        run += 1;
    }
    if run < 2 {
        return Vec::new();
    }
    closes[closes.len() - run..]
        .iter()
        .map(|(_, name)| name.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn later(t: Instant, ms: u64) -> Instant {
        t + Duration::from_millis(ms)
    }

    #[test]
    fn a_saved_note_always_closes() {
        let t = Instant::now();
        assert_eq!(close_step(false, None, t), CloseStep::Close);
        assert_eq!(
            close_step(false, Some((t, Closing::Quit)), t),
            CloseStep::Close
        );
    }

    #[test]
    fn an_unsaved_note_closes_only_on_a_second_close_after_the_warning() {
        let t = Instant::now();
        assert_eq!(close_step(true, None, t), CloseStep::Warn);
        let armed = Some((t, Closing::Hide));
        assert_eq!(close_step(true, armed, later(t, 200)), CloseStep::Ignore);
        assert_eq!(
            close_step(true, armed, later(t, 1000)),
            CloseStep::CloseWithoutSaving
        );
    }

    #[test]
    fn a_refused_quit_doesnt_count_as_a_close_warning() {
        let t = Instant::now();
        let quit = Some((t, Closing::Quit));
        assert_eq!(close_step(true, quit, later(t, 5000)), CloseStep::Warn);
        assert_eq!(close_step(true, quit, later(t, 10)), CloseStep::Warn);
    }

    #[test]
    fn quit_goes_when_nothing_failed() {
        assert_eq!(quit_step(&[], Instant::now()), QuitStep::Quit);
    }

    #[test]
    fn quit_needs_every_failing_note_warned_about_quitting() {
        let t = Instant::now();
        // First Ctrl+Q: both failing notes get the warning.
        assert_eq!(quit_step(&[None, None], t), QuitStep::Stay(vec![0, 1]));
        let armed = Some((t, Closing::Quit));
        // A held Ctrl+Q: nothing new to arm, and too soon to quit.
        assert_eq!(
            quit_step(&[armed, armed], later(t, 300)),
            QuitStep::Stay(vec![])
        );
        // Again after the warning: quit.
        assert_eq!(quit_step(&[armed, armed], later(t, 1000)), QuitStep::Quit);
    }

    #[test]
    fn a_note_that_starts_failing_later_gets_its_own_warning() {
        let t = Instant::now();
        let a = Some((t, Closing::Quit));
        // Note A was warned long ago; note B just started failing.
        assert_eq!(
            quit_step(&[a, None], later(t, 60_000)),
            QuitStep::Stay(vec![1])
        );
        // A note armed to close (not quit) is warned about quitting too.
        let hide = Some((t, Closing::Hide));
        assert_eq!(
            quit_step(&[hide], later(t, 60_000)),
            QuitStep::Stay(vec![0])
        );
    }

    #[test]
    fn a_refused_quit_brings_the_failing_notes_forward() {
        // Notes 0..4, used in the order 3, 0, 2, 1 (1 most recently).
        let recency = |i: usize| [1, 3, 2, 0][i];
        // Pressed in note 1, which saved fine; notes 0 and 3 failed.
        let (order, notice) = refused_quit(&[0, 3], Some(1), recency);
        assert_eq!(
            order,
            vec![3, 0],
            "the more recently used failing note in front"
        );
        assert!(
            notice,
            "the note Ctrl+Q was pressed in says another isn't saved"
        );
        // Pressed in a failing note: it stays in front, and needs no extra line.
        let (order, notice) = refused_quit(&[0, 3], Some(3), recency);
        assert_eq!(order, vec![0, 3]);
        assert!(!notice);
        // No window had the key (the system asked to quit): no notice.
        assert_eq!(refused_quit(&[2], None, recency), (vec![2], false));
    }

    #[test]
    fn failures_match_notes_by_file_and_a_stopped_save_thread_matches_all() {
        let (a, b) = (PathBuf::from("/n/a.md"), PathBuf::from("/n/b.md"));
        let open = [a.as_path(), b.as_path()];
        assert_eq!(failing_notes(&[], &open), vec![]);
        assert_eq!(
            failing_notes(&[(b.clone(), "full".into())], &open),
            vec![(1, "full".to_string())]
        );
        assert_eq!(
            failing_notes(&[(PathBuf::from("/n/hidden.md"), "x".into())], &open),
            vec![]
        );
        let stopped = [(PathBuf::new(), "the save thread stopped".to_string())];
        assert_eq!(
            failing_notes(&stopped, &open),
            vec![
                (0, "the save thread stopped".to_string()),
                (1, "the save thread stopped".to_string())
            ]
        );
    }

    fn closes(t: Instant, list: &[(u64, &str)]) -> Vec<(Instant, String)> {
        list.iter()
            .map(|(ms, name)| (later(t, *ms), name.to_string()))
            .collect()
    }

    #[test]
    fn a_session_ending_keeps_every_note_closed_in_one_run() {
        let t = Instant::now();
        // Five notes, 0.6 s apart: 2.4 s from first to last, all one run.
        let list = closes(
            t,
            &[(0, "a"), (600, "b"), (1200, "c"), (1800, "d"), (2400, "e")],
        );
        assert_eq!(session_closed(&list), vec!["a", "b", "c", "d", "e"]);
        // An earlier close, long before the run, is not part of it.
        let list = closes(t, &[(0, "old"), (10_000, "b"), (10_100, "c")]);
        assert_eq!(session_closed(&list), vec!["b", "c"]);
    }

    #[test]
    fn closing_notes_one_at_a_time_closes_them() {
        let t = Instant::now();
        assert!(session_closed(&[]).is_empty());
        assert!(session_closed(&closes(t, &[(0, "only")])).is_empty());
        assert!(session_closed(&closes(t, &[(0, "a"), (2500, "b")])).is_empty());
    }
}
