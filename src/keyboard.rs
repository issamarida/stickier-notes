//! What the keys mean, for the board that drops down (`drop_down`): it talks to Wayland itself,
//! which only says which key was pressed. The system's libxkbcommon knows the person's layout,
//! dead keys and compose sequences. winit loads the same library for the note windows.

use crate::board::{Mods, Press, with_command};
use memmap2::MmapOptions;
use std::ffi::{CString, OsStr, c_char};
use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::ptr::NonNull;
use xkbcommon_dl::{self as xkb, keysyms as sym};

/// The keyboard as it is right now. Without libxkbcommon or a layout no key means anything.
pub struct Keyboard {
    lib: Option<&'static xkb::XkbCommon>,
    context: Option<NonNull<xkb::xkb_context>>,
    keymap: Option<NonNull<xkb::xkb_keymap>>,
    state: Option<NonNull<xkb::xkb_state>>,
    composing: Option<Composing>,
}

struct Composing {
    lib: &'static xkb::XkbCommonCompose,
    table: NonNull<xkb::xkb_compose_table>,
    state: NonNull<xkb::xkb_compose_state>,
}

impl Keyboard {
    pub fn new() -> Self {
        let lib = xkb::xkbcommon_option();
        // SAFETY: making a context takes nothing from us.
        let context = lib.and_then(|lib| unsafe {
            NonNull::new((lib.xkb_context_new)(
                xkb::xkb_context_flags::XKB_CONTEXT_NO_FLAGS,
            ))
        });
        Self {
            lib,
            context,
            keymap: None,
            state: None,
            composing: None,
        }
    }

    /// Takes over the layout the desktop sent: `size` bytes of text in `file`.
    pub fn set_layout(&mut self, file: &File, size: usize) {
        let (Some(lib), Some(context)) = (self.lib, self.context) else {
            return;
        };
        // SAFETY: a private copy of the pages; the desktop doesn't change a layout it sent.
        let Ok(text) = (unsafe { MmapOptions::new().len(size).map_copy_read_only(file) }) else {
            return;
        };
        // The text ends with a zero, which isn't part of it.
        let long = text.iter().position(|b| *b == 0).unwrap_or(text.len());
        // SAFETY: `text` holds `long` bytes, and the pointers are checked before use.
        unsafe {
            let keymap = NonNull::new((lib.xkb_keymap_new_from_buffer)(
                context.as_ptr(),
                text.as_ptr().cast(),
                long,
                xkb::xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
                xkb::xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            ));
            let Some(keymap) = keymap else { return };
            let state = NonNull::new((lib.xkb_state_new)(keymap.as_ptr()));
            self.forget_layout();
            self.keymap = Some(keymap);
            self.state = state;
        }
    }

    fn forget_layout(&mut self) {
        let Some(lib) = self.lib else { return };
        // SAFETY: each was made by the library, and is let go of once.
        unsafe {
            if let Some(state) = self.state.take() {
                (lib.xkb_state_unref)(state.as_ptr());
            }
            if let Some(keymap) = self.keymap.take() {
                (lib.xkb_keymap_unref)(keymap.as_ptr());
            }
        }
    }

    pub fn set_modifiers(&mut self, held: u32, latched: u32, locked: u32, group: u32) {
        if let (Some(lib), Some(state)) = (self.lib, self.state) {
            // SAFETY: `state` is live, the rest are plain numbers.
            unsafe {
                (lib.xkb_state_update_mask)(state.as_ptr(), held, latched, locked, 0, 0, group);
            }
        }
    }

    fn holds(&self, modifier: &'static [u8]) -> bool {
        let (Some(lib), Some(state)) = (self.lib, self.state) else {
            return false;
        };
        // SAFETY: `state` is live, and xkbcommon-dl's names end with a zero.
        unsafe {
            (lib.xkb_state_mod_name_is_active)(
                state.as_ptr(),
                modifier.as_ptr().cast(),
                xkb::xkb_state_component::XKB_STATE_MODS_EFFECTIVE,
            ) == 1
        }
    }

    /// What is held down right now.
    pub fn mods(&self) -> Mods {
        let ctrl = self.holds(xkb::XKB_MOD_NAME_CTRL);
        Mods {
            shift: self.holds(xkb::XKB_MOD_NAME_SHIFT),
            command: ctrl,
            word: ctrl || self.holds(xkb::XKB_MOD_NAME_ALT),
        }
    }

    /// Whether holding the key down does it again and again.
    pub fn repeats(&self, key: u32) -> bool {
        match (self.lib, self.keymap) {
            // SAFETY: `keymap` is live; an unknown key code is allowed.
            (Some(lib), Some(keymap)) => unsafe {
                (lib.xkb_keymap_key_repeats)(keymap.as_ptr(), key + 8) == 1
            },
            _ => false,
        }
    }

    /// What pressing `key` (as Linux numbers them) means to the board.
    pub fn press(&mut self, key: u32) -> Option<Press> {
        let (lib, state) = (self.lib?, self.state?);
        // SAFETY: `state` is live; an unknown key code gives no symbol.
        let symbol = unsafe { (lib.xkb_state_key_get_one_sym)(state.as_ptr(), key + 8) };
        let mods = self.mods();
        if let Some(press) = named(symbol, mods.word) {
            return Some(press);
        }
        if mods.command {
            return with_command(letter(symbol, key)?, mods.shift);
        }
        if mods.word || self.holds(xkb::XKB_MOD_NAME_LOGO) {
            return None;
        }
        let text = match self.compose(symbol) {
            Composed::Text(text) => text,
            Composed::Waiting => return None,
            // SAFETY: the library writes at most `long` bytes to `to`.
            Composed::Nothing => read(|to, long| unsafe {
                (lib.xkb_state_key_get_utf8)(state.as_ptr(), key + 8, to, long)
            }),
        };
        let typed = !text.is_empty() && !text.chars().any(char::is_control);
        typed.then_some(Press::Text(text))
    }

    /// Dead keys and compose sequences: ´ and then e make é.
    fn compose(&mut self, symbol: u32) -> Composed {
        if self.composing.is_none() {
            self.composing = self.context.and_then(Composing::new);
        }
        let Some(Composing { lib, state, .. }) = &self.composing else {
            return Composed::Nothing;
        };
        // SAFETY: `state` is live, and the library writes at most `long` bytes to `to`.
        unsafe {
            let fed = (lib.xkb_compose_state_feed)(state.as_ptr(), symbol);
            if fed == xkb::xkb_compose_feed_result::XKB_COMPOSE_FEED_IGNORED {
                return Composed::Nothing;
            }
            match (lib.xkb_compose_state_get_status)(state.as_ptr()) {
                xkb::xkb_compose_status::XKB_COMPOSE_NOTHING => Composed::Nothing,
                xkb::xkb_compose_status::XKB_COMPOSE_COMPOSED => {
                    Composed::Text(read(|to, long| {
                        (lib.xkb_compose_state_get_utf8)(state.as_ptr(), to, long)
                    }))
                }
                xkb::xkb_compose_status::XKB_COMPOSE_COMPOSING
                | xkb::xkb_compose_status::XKB_COMPOSE_CANCELLED => Composed::Waiting,
            }
        }
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        self.composing = None;
        self.forget_layout();
        if let (Some(lib), Some(context)) = (self.lib, self.context) {
            // SAFETY: made by `new`, and nothing uses it any more.
            unsafe { (lib.xkb_context_unref)(context.as_ptr()) }
        }
    }
}

enum Composed {
    Nothing,
    Waiting,
    Text(String),
}

impl Composing {
    /// Reading the sequences takes a few milliseconds, so it waits for the first letter typed.
    fn new(context: NonNull<xkb::xkb_context>) -> Option<Self> {
        let lib = xkb::xkbcommon_compose_option()?;
        let locale = ["LC_ALL", "LC_CTYPE", "LANG"]
            .iter()
            .filter_map(std::env::var_os)
            .find(|value| !value.is_empty())
            .unwrap_or_else(|| OsStr::new("C").to_os_string());
        let locale = CString::new(locale.as_bytes()).ok()?;
        // SAFETY: `context` is live, `locale` ends with a zero, and what is made here is
        // checked and let go of in `drop`.
        unsafe {
            let table = NonNull::new((lib.xkb_compose_table_new_from_locale)(
                context.as_ptr(),
                locale.as_ptr(),
                xkb::xkb_compose_compile_flags::XKB_COMPOSE_COMPILE_NO_FLAGS,
            ))?;
            let state = (lib.xkb_compose_state_new)(
                table.as_ptr(),
                xkb::xkb_compose_state_flags::XKB_COMPOSE_STATE_NO_FLAGS,
            );
            let Some(state) = NonNull::new(state) else {
                (lib.xkb_compose_table_unref)(table.as_ptr());
                return None;
            };
            Some(Self { lib, table, state })
        }
    }
}

impl Drop for Composing {
    fn drop(&mut self) {
        // SAFETY: both were made by `new`, and nothing uses them any more.
        unsafe {
            (self.lib.xkb_compose_state_unref)(self.state.as_ptr());
            (self.lib.xkb_compose_table_unref)(self.table.as_ptr());
        }
    }
}

/// The text `write` puts into a buffer of the given length, ending it with a zero.
fn read(write: impl FnOnce(*mut c_char, usize) -> i32) -> String {
    let mut text = [0u8; 64];
    let long = write(text.as_mut_ptr().cast(), text.len());
    // Longer than the buffer means it was cut; nothing on a keyboard is.
    let long = usize::try_from(long).unwrap_or(0).min(text.len() - 1);
    String::from_utf8_lossy(&text[..long]).into_owned()
}

fn named(symbol: u32, word: bool) -> Option<Press> {
    Some(match symbol {
        sym::BackSpace if word => Press::BackWord,
        sym::BackSpace => Press::Backspace,
        sym::Delete | sym::KP_Delete => Press::Delete,
        sym::Return | sym::KP_Enter => Press::Enter,
        sym::Escape => Press::Escape,
        sym::Tab | sym::KP_Tab | sym::ISO_Left_Tab => Press::Tab,
        sym::Left | sym::KP_Left => Press::Left,
        sym::Right | sym::KP_Right => Press::Right,
        sym::Up | sym::KP_Up => Press::Up,
        sym::Down | sym::KP_Down => Press::Down,
        sym::Page_Up | sym::KP_Page_Up => Press::PageUp,
        sym::Page_Down | sym::KP_Page_Down => Press::PageDown,
        sym::Home | sym::KP_Home => Press::Home,
        sym::End | sym::KP_End => Press::End,
        _ => return None,
    })
}

/// The letter of a Ctrl shortcut. On layouts without Latin letters the key's place decides, as
/// in the note windows.
fn letter(symbol: u32, key: u32) -> Option<char> {
    if let Some(c) = char::from_u32(symbol).filter(char::is_ascii_alphabetic) {
        return Some(c.to_ascii_lowercase());
    }
    // The rows of letters, as Linux numbers the keys.
    [(16, "qwertyuiop"), (30, "asdfghjkl"), (44, "zxcvbnm")]
        .iter()
        .find_map(|(first, row)| row.chars().nth(key.checked_sub(*first)? as usize))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A keyboard with the layout `name`, or `None` where the system has no libxkbcommon.
    fn keyboard(name: &str) -> Option<Keyboard> {
        let mut keyboard = Keyboard::new();
        let (lib, context) = (keyboard.lib?, keyboard.context?);
        let layout = CString::new(name).unwrap();
        let names = xkb::xkb_rule_names {
            rules: c"evdev".as_ptr(),
            model: c"pc105".as_ptr(),
            layout: layout.as_ptr(),
            variant: c"".as_ptr(),
            options: c"".as_ptr(),
        };
        let text = unsafe {
            let keymap = NonNull::new((lib.xkb_keymap_new_from_names)(
                context.as_ptr(),
                &names,
                xkb::xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS,
            ))?;
            let text = (lib.xkb_keymap_get_as_string)(
                keymap.as_ptr(),
                xkb::xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1,
            );
            let copy = std::ffi::CStr::from_ptr(text).to_bytes_with_nul().to_vec();
            (lib.xkb_keymap_unref)(keymap.as_ptr());
            copy
        };
        let path = std::env::temp_dir().join(format!("sn-keymap-{name}-{}", std::process::id()));
        let mut file = File::create_new(&path).unwrap();
        file.write_all(&text).unwrap();
        let file = File::open(&path).unwrap();
        keyboard.set_layout(&file, text.len());
        std::fs::remove_file(&path).unwrap();
        Some(keyboard)
    }

    const SHIFT: u32 = 1;
    const CTRL: u32 = 4;
    const LOGO: u32 = 64;

    fn text(t: &str) -> Option<Press> {
        Some(Press::Text(t.into()))
    }

    #[test]
    fn keys_type_and_ctrl_makes_shortcuts() {
        let Some(mut keys) = keyboard("us") else {
            return;
        };
        assert_eq!(keys.press(30), text("a"));
        assert_eq!(keys.press(57), text(" "));
        assert_eq!(keys.press(1), Some(Press::Escape));
        assert_eq!(keys.press(14), Some(Press::Backspace));
        assert_eq!(keys.press(42), None, "Shift alone");
        keys.set_modifiers(SHIFT, 0, 0, 0);
        assert_eq!(keys.press(30), text("A"));
        assert_eq!(keys.press(15), Some(Press::Tab));
        assert!(keys.mods().shift && !keys.mods().command, "Shift+Tab");
        keys.set_modifiers(CTRL, 0, 0, 0);
        assert_eq!(keys.press(46), Some(Press::Copy));
        assert_eq!(keys.press(14), Some(Press::BackWord));
        assert_eq!(keys.press(17), Some(Press::Close));
        assert_eq!(keys.press(30), Some(Press::SelectAll));
        assert_eq!(keys.press(45), Some(Press::Cut));
        assert_eq!(keys.press(37), None, "Ctrl+K does nothing");
        assert!(keys.mods().command && keys.mods().word);
        keys.set_modifiers(CTRL | SHIFT, 0, 0, 0);
        assert_eq!(keys.press(44), Some(Press::Redo));
        assert_eq!(keys.press(45), Some(Press::Strike));
        keys.set_modifiers(LOGO, 0, 0, 0);
        assert_eq!(keys.press(30), None);
        assert!(keys.repeats(30) && !keys.repeats(42));
    }

    #[test]
    fn shortcuts_work_on_a_layout_without_latin_letters() {
        let Some(mut keys) = keyboard("ru") else {
            return;
        };
        assert_eq!(keys.press(46), text("с"), "the Russian letter");
        keys.set_modifiers(CTRL, 0, 0, 0);
        assert_eq!(keys.press(46), Some(Press::Copy));
        assert_eq!(keys.press(47), Some(Press::Paste));
    }

    #[test]
    fn a_keyboard_without_a_layout_stays_silent() {
        let mut keys = Keyboard::new();
        assert_eq!(keys.press(30), None);
        assert!(!keys.repeats(30));
        let empty = File::open("/dev/null").unwrap();
        keys.set_layout(&empty, 0);
        keys.set_modifiers(CTRL, 0, 0, 0);
        assert_eq!(keys.press(46), None);
    }
}
