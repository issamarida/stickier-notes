//! Fonts, set up so the first note never waits for them.
//!
//! Scanning every installed font took 533 ms on a cold start on the first test laptop
//! (1,027 faces), while the bundled font loads in 0.2 ms. The window opens with the bundled
//! font only; the system fonts, needed for emoji and other scripts, load on a background
//! thread and are swapped in when ready.

use cosmic_text::{Buffer, FontSystem, Metrics, Shaping, fontdb};
use std::thread;

static INTER_REGULAR: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
/// Real bold for **bold** text; italic is drawn by slanting these.
static INTER_BOLD: &[u8] = include_bytes!("../assets/fonts/Inter-Bold.ttf");
/// The board's chalk writing.
static KALAM: &[u8] = include_bytes!("../assets/fonts/Kalam-Latin.ttf");

fn locale() -> String {
    sys_locale::get_locale().unwrap_or_else(|| "en-US".into())
}

fn with_bundled(mut db: fontdb::Database) -> fontdb::Database {
    db.load_font_source(fontdb::Source::Binary(std::sync::Arc::new(INTER_REGULAR)));
    db.load_font_source(fontdb::Source::Binary(std::sync::Arc::new(INTER_BOLD)));
    db.load_font_source(fontdb::Source::Binary(std::sync::Arc::new(KALAM)));
    db.set_sans_serif_family(crate::note::FONT_FAMILY);
    db
}

/// A font system holding only the bundled font. Takes well under a millisecond.
pub fn bundled() -> FontSystem {
    FontSystem::new_with_locale_and_db(locale(), with_bundled(fontdb::Database::new()))
}

/// Loads every system font plus the bundled one on a background thread, then hands the
/// finished font system to `done`.
pub fn load_system_in_background(done: impl FnOnce(FontSystem) + Send + 'static) {
    let _ = thread::Builder::new()
        .name("font-loader".into())
        .spawn(move || {
            let mut db = fontdb::Database::new();
            db.load_system_fonts();
            let mut fonts = FontSystem::new_with_locale_and_db(locale(), with_bundled(db));
            // The first line of text with an emoji takes 15 ms, while fonts to fall back on are
            // looked up. Better here than on the way to the screen.
            let mut line = Buffer::new(&mut fonts, Metrics::new(16.0, 20.0));
            line.set_text("a 🎉", &crate::note::attrs(), Shaping::Advanced, None);
            line.shape_until_scroll(&mut fonts, false);
            done(fonts);
        });
}

/// The bundled fonts after another one, as after the system's: the same letters under other
/// numbers.
#[cfg(test)]
pub fn bundled_after_another() -> FontSystem {
    let mut db = fontdb::Database::new();
    db.load_font_source(fontdb::Source::Binary(std::sync::Arc::new(KALAM)));
    FontSystem::new_with_locale_and_db(locale(), with_bundled(db))
}
