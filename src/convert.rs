use bevy::input::keyboard::{Key, KeyCode};
use bevy::window::SystemCursorIcon;

/// Whether keys follow Apple's conventions: Command for shortcuts, Option for words.
pub(crate) const APPLE: bool = cfg!(target_vendor = "apple");

/// Modifier keys held during one key press.
///
/// Bevy reports modifiers as pressed keys rather than on the event, so the input bridge reads
/// them once per frame and passes them here.
#[derive(Clone, Copy, Default)]
pub(crate) struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
}

impl Modifiers {
    /// CPUI's modifier flags. Command exists on Apple platforms only; the Windows key does not
    /// count.
    pub(crate) fn mods(self, apple: bool) -> cpui::Mods {
        cpui::Mods {
            cmd: apple && self.super_key,
            ctrl: self.ctrl,
            alt: self.alt,
            shift: self.shift,
        }
    }

    /// Command on Apple platforms, Control elsewhere.
    pub(crate) fn command(self, apple: bool) -> bool {
        if apple { self.super_key } else { self.ctrl }
    }
}

/// The shortcut a key press names, the way CPUI's own window host builds it: the logical key
/// without Shift or Command applied, so `Ctrl+Shift+S` is `Char('s')` with a Shift modifier.
pub(crate) fn shortcut(
    logical: &Key,
    physical: KeyCode,
    modifiers: Modifiers,
    apple: bool,
) -> Option<cpui::Shortcut> {
    let key = match logical {
        Key::Character(text) => cpui::KeyCode::Char(shortcut_char(
            text.chars().next()?,
            physical,
            modifiers,
            apple,
        )),
        Key::Dead(_) | Key::Unidentified(_) => return None,
        named => cpui::KeyCode::Named(named_key(named)?),
    };
    Some(cpui::Shortcut {
        mods: modifiers.mods(apple),
        key,
    })
}

/// The editing key a shortcut stands for, mirroring CPUI's `Shortcut::editing`.
pub(crate) fn editing(shortcut: cpui::Shortcut, apple: bool) -> Option<cpui::Key> {
    let mods = shortcut.mods;
    let command = if apple { mods.cmd } else { mods.ctrl };
    let word = if apple { mods.alt } else { mods.ctrl };
    Some(match shortcut.key {
        // Outside Apple platforms, Control + Insert copies and Shift + Delete cuts.
        cpui::KeyCode::Named(cpui::Key::Insert) if !apple && mods.ctrl && !mods.shift => {
            cpui::Key::Copy
        }
        cpui::KeyCode::Named(cpui::Key::Delete) if !apple && mods.shift && !mods.ctrl => {
            cpui::Key::Cut
        }
        cpui::KeyCode::Named(cpui::Key::Left) if apple && mods.cmd => cpui::Key::Home,
        cpui::KeyCode::Named(cpui::Key::Right) if apple && mods.cmd => cpui::Key::End,
        cpui::KeyCode::Named(cpui::Key::Left) if word => cpui::Key::WordLeft,
        cpui::KeyCode::Named(cpui::Key::Right) if word => cpui::Key::WordRight,
        // Command+Space belongs to the system.
        cpui::KeyCode::Named(cpui::Key::Space) if command => return None,
        cpui::KeyCode::Named(key) => key,
        cpui::KeyCode::Char('a') if command => cpui::Key::SelectAll,
        cpui::KeyCode::Char('c') if command => cpui::Key::Copy,
        cpui::KeyCode::Char('x') if command => cpui::Key::Cut,
        cpui::KeyCode::Char('z') if command && mods.shift => cpui::Key::Redo,
        cpui::KeyCode::Char('z') if command => cpui::Key::Undo,
        cpui::KeyCode::Char('y') if !apple && command => cpui::Key::Redo,
        cpui::KeyCode::Char(_) => return None,
    })
}

/// Whether holding `key` should repeat it. Activation keys are left alone so a held Space or
/// Enter does not keep clicking.
pub(crate) fn repeats(key: cpui::Key) -> bool {
    matches!(
        key,
        cpui::Key::Backspace
            | cpui::Key::Delete
            | cpui::Key::Left
            | cpui::Key::Right
            | cpui::Key::Up
            | cpui::Key::Down
            | cpui::Key::WordLeft
            | cpui::Key::WordRight
    )
}

/// Whether this key press is the platform's paste shortcut.
///
/// Command+V on Apple, Control+V elsewhere, and also Shift+Insert outside Apple platforms, as in
/// CPUI's own window host.
pub(crate) fn pastes(shortcut: cpui::Shortcut, apple: bool) -> bool {
    let command = if apple {
        shortcut.mods.cmd
    } else {
        shortcut.mods.ctrl
    };
    match shortcut.key {
        cpui::KeyCode::Char('v') => command,
        cpui::KeyCode::Named(cpui::Key::Insert) => {
            !apple && shortcut.mods.shift && !shortcut.mods.ctrl
        }
        _ => false,
    }
}

/// Whether the text a key press produced belongs in `Input::text`.
///
/// CPUI's host drops it for named keys and while Command or Control is held, so a shortcut such
/// as `Ctrl+C` cannot also type a `c`. AltGr arrives as Control+Alt and keeps typing.
pub(crate) fn types_text(
    shortcut: Option<cpui::Shortcut>,
    text: Option<&str>,
    modifiers: Modifiers,
) -> bool {
    let Some(text) = text else {
        return false;
    };
    if text.is_empty() || text.chars().any(char::is_control) {
        return false;
    }
    if matches!(
        shortcut.map(|shortcut| shortcut.key),
        Some(cpui::KeyCode::Named(_))
    ) {
        return false;
    }
    let command_held = modifiers.ctrl || modifiers.super_key;
    !command_held || modifiers.alt
}

fn named_key(key: &Key) -> Option<cpui::Key> {
    Some(match key {
        Key::Backspace => cpui::Key::Backspace,
        Key::Delete => cpui::Key::Delete,
        Key::ArrowLeft => cpui::Key::Left,
        Key::ArrowRight => cpui::Key::Right,
        Key::ArrowUp => cpui::Key::Up,
        Key::ArrowDown => cpui::Key::Down,
        Key::Home => cpui::Key::Home,
        Key::End => cpui::Key::End,
        Key::Enter => cpui::Key::Enter,
        Key::Tab => cpui::Key::Tab,
        Key::Space => cpui::Key::Space,
        Key::Insert => cpui::Key::Insert,
        Key::Escape => cpui::Key::Escape,
        Key::PageUp => cpui::Key::PageUp,
        Key::PageDown => cpui::Key::PageDown,
        Key::F1 => cpui::Key::F1,
        Key::F2 => cpui::Key::F2,
        Key::F3 => cpui::Key::F3,
        Key::F4 => cpui::Key::F4,
        Key::F5 => cpui::Key::F5,
        Key::F6 => cpui::Key::F6,
        Key::F7 => cpui::Key::F7,
        Key::F8 => cpui::Key::F8,
        Key::F9 => cpui::Key::F9,
        Key::F10 => cpui::Key::F10,
        Key::F11 => cpui::Key::F11,
        Key::F12 => cpui::Key::F12,
        _ => return None,
    })
}

/// The character a shortcut names: lowercase, without Shift, and at its place on a US layout
/// when a modifier makes the typed character differ from the key.
fn shortcut_char(typed: char, physical: KeyCode, modifiers: Modifiers, apple: bool) -> char {
    // Bevy has no "key without modifiers", so undo Shift here.
    let unshifted = if modifiers.shift {
        unshift(typed).unwrap_or(typed)
    } else {
        typed
    };
    let lower = unshifted.to_ascii_lowercase();
    // Some platforms report a control character for Control+letter; name the key instead.
    // Option changes the character on Apple platforms (Option+S types ß) while CPUI names the
    // base key, so the US layout is used there too.
    let modifier_key = modifiers.ctrl || modifiers.super_key || (apple && modifiers.alt);
    if lower.is_control() || (!lower.is_ascii() && modifier_key) {
        us_char(physical).unwrap_or(lower)
    } else {
        lower
    }
}

/// The character a shifted US-layout key produces without Shift.
fn unshift(typed: char) -> Option<char> {
    Some(match typed {
        '!' => '1',
        '@' => '2',
        '#' => '3',
        '$' => '4',
        '%' => '5',
        '^' => '6',
        '&' => '7',
        '*' => '8',
        '(' => '9',
        ')' => '0',
        '_' => '-',
        '+' => '=',
        '{' => '[',
        '}' => ']',
        '|' => '\\',
        ':' => ';',
        '"' => '\'',
        '<' => ',',
        '>' => '.',
        '?' => '/',
        '~' => '`',
        _ => return None,
    })
}

/// The letter or digit at a key's place on a US layout.
fn us_char(physical: KeyCode) -> Option<char> {
    Some(match physical {
        KeyCode::KeyA => 'a',
        KeyCode::KeyB => 'b',
        KeyCode::KeyC => 'c',
        KeyCode::KeyD => 'd',
        KeyCode::KeyE => 'e',
        KeyCode::KeyF => 'f',
        KeyCode::KeyG => 'g',
        KeyCode::KeyH => 'h',
        KeyCode::KeyI => 'i',
        KeyCode::KeyJ => 'j',
        KeyCode::KeyK => 'k',
        KeyCode::KeyL => 'l',
        KeyCode::KeyM => 'm',
        KeyCode::KeyN => 'n',
        KeyCode::KeyO => 'o',
        KeyCode::KeyP => 'p',
        KeyCode::KeyQ => 'q',
        KeyCode::KeyR => 'r',
        KeyCode::KeyS => 's',
        KeyCode::KeyT => 't',
        KeyCode::KeyU => 'u',
        KeyCode::KeyV => 'v',
        KeyCode::KeyW => 'w',
        KeyCode::KeyX => 'x',
        KeyCode::KeyY => 'y',
        KeyCode::KeyZ => 'z',
        KeyCode::Digit0 => '0',
        KeyCode::Digit1 => '1',
        KeyCode::Digit2 => '2',
        KeyCode::Digit3 => '3',
        KeyCode::Digit4 => '4',
        KeyCode::Digit5 => '5',
        KeyCode::Digit6 => '6',
        KeyCode::Digit7 => '7',
        KeyCode::Digit8 => '8',
        KeyCode::Digit9 => '9',
        _ => return None,
    })
}

pub(crate) fn cursor_icon(icon: cpui::CursorIcon) -> SystemCursorIcon {
    match icon {
        cpui::CursorIcon::Default => SystemCursorIcon::Default,
        cpui::CursorIcon::Pointer => SystemCursorIcon::Pointer,
        cpui::CursorIcon::Text => SystemCursorIcon::Text,
        cpui::CursorIcon::Grab => SystemCursorIcon::Grab,
        cpui::CursorIcon::Grabbing => SystemCursorIcon::Grabbing,
        cpui::CursorIcon::ResizeHorizontal => SystemCursorIcon::EwResize,
        cpui::CursorIcon::ResizeVertical => SystemCursorIcon::NsResize,
        cpui::CursorIcon::NotAllowed => SystemCursorIcon::NotAllowed,
        _ => SystemCursorIcon::Default,
    }
}

#[cfg(test)]
mod tests {
    use bevy::input::keyboard::{Key, KeyCode};

    use super::{Modifiers, editing, pastes, repeats, shortcut, types_text};

    fn key(logical: Key, physical: KeyCode, modifiers: Modifiers) -> cpui::Shortcut {
        shortcut(&logical, physical, modifiers, false).expect("a key")
    }

    /// A shortcut with the modifiers resolved for `apple`, so both platform policies are
    /// testable on one machine.
    fn key_for(
        logical: Key,
        physical: KeyCode,
        modifiers: Modifiers,
        apple: bool,
    ) -> cpui::Shortcut {
        shortcut(&logical, physical, modifiers, apple).expect("a key")
    }

    #[test]
    fn space_is_a_named_key() {
        let shortcut = key(Key::Space, KeyCode::Space, Modifiers::default());
        assert_eq!(shortcut.key, cpui::KeyCode::Named(cpui::Key::Space));
        assert_eq!(editing(shortcut, false), Some(cpui::Key::Space));
        assert_eq!(editing(shortcut, true), Some(cpui::Key::Space));
    }

    #[test]
    fn shortcuts_name_the_key_without_shift_or_command() {
        let modifiers = Modifiers {
            ctrl: true,
            shift: true,
            ..Modifiers::default()
        };
        let shortcut = key(Key::Character("S".into()), KeyCode::KeyS, modifiers);
        assert_eq!(shortcut.key, cpui::KeyCode::Char('s'));
        assert!(shortcut.mods.ctrl && shortcut.mods.shift && !shortcut.mods.cmd);
        assert_eq!(editing(shortcut, false), None);
    }

    #[test]
    fn shifted_symbols_name_the_unshifted_key() {
        let modifiers = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let shortcut = key(Key::Character("!".into()), KeyCode::Digit1, modifiers);
        assert_eq!(shortcut.key, cpui::KeyCode::Char('1'));
        assert!(shortcut.mods.shift);
    }

    #[test]
    fn command_shortcuts_use_the_us_layout() {
        // A Cyrillic layout reports the layout's letter; Control+C still means copy.
        let modifiers = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let shortcut = key(Key::Character("с".into()), KeyCode::KeyC, modifiers);
        assert_eq!(shortcut.key, cpui::KeyCode::Char('c'));
        assert_eq!(editing(shortcut, false), Some(cpui::Key::Copy));

        let control = key(Key::Character("\u{3}".into()), KeyCode::KeyC, modifiers);
        assert_eq!(control.key, cpui::KeyCode::Char('c'));
    }

    #[test]
    fn option_keeps_the_base_key_on_apple() {
        // Option+S types ß on macOS, but CPUI matches a shortcut on the base key.
        let option = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let apple = key_for(Key::Character("ß".into()), KeyCode::KeyS, option, true);
        assert_eq!(apple.key, cpui::KeyCode::Char('s'));
        assert!(apple.mods.alt && !apple.mods.ctrl && !apple.mods.cmd);

        let other = key_for(Key::Character("ß".into()), KeyCode::KeyS, option, false);
        assert_eq!(other.key, cpui::KeyCode::Char('ß'));
    }

    #[test]
    fn command_only_exists_on_apple_platforms() {
        let modifiers = Modifiers {
            ctrl: true,
            super_key: true,
            ..Modifiers::default()
        };
        assert!(modifiers.mods(false).ctrl && !modifiers.mods(false).cmd);
        assert!(modifiers.mods(true).cmd && modifiers.mods(true).ctrl);
        assert!(modifiers.command(false) && modifiers.command(true));
    }

    #[test]
    fn word_movement_follows_the_platform() {
        let control = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let option = Modifiers {
            alt: true,
            ..Modifiers::default()
        };
        let command = Modifiers {
            super_key: true,
            ..Modifiers::default()
        };
        let left = |modifiers, apple| key_for(Key::ArrowLeft, KeyCode::ArrowLeft, modifiers, apple);

        assert_eq!(
            editing(left(control, false), false),
            Some(cpui::Key::WordLeft)
        );
        assert_eq!(editing(left(control, true), true), Some(cpui::Key::Left));
        assert_eq!(editing(left(option, true), true), Some(cpui::Key::WordLeft));
        assert_eq!(editing(left(option, false), false), Some(cpui::Key::Left));
        assert_eq!(editing(left(command, true), true), Some(cpui::Key::Home));
        assert_eq!(editing(left(command, false), false), Some(cpui::Key::Left));
    }

    #[test]
    fn command_space_belongs_to_the_system() {
        let command = Modifiers {
            super_key: true,
            ..Modifiers::default()
        };
        let apple = key_for(Key::Space, KeyCode::Space, command, true);
        let other = key_for(Key::Space, KeyCode::Space, command, false);
        assert_eq!(editing(apple, true), None);
        assert_eq!(editing(other, false), Some(cpui::Key::Space));
    }

    #[test]
    fn text_needs_a_character_key_without_command() {
        let plain = Modifiers::default();
        let control = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let altgr = Modifiers {
            ctrl: true,
            alt: true,
            ..Modifiers::default()
        };
        let letter = key(Key::Character("a".into()), KeyCode::KeyA, plain);
        let named = key(Key::Enter, KeyCode::Enter, plain);

        assert!(types_text(Some(letter), Some("a"), plain));
        assert!(!types_text(Some(letter), Some("a"), control));
        assert!(types_text(Some(letter), Some("€"), altgr));
        assert!(!types_text(Some(named), Some("\r"), plain));
        assert!(!types_text(Some(letter), Some("\u{3}"), plain));
        assert!(!types_text(Some(letter), None, plain));
        assert!(!types_text(None, Some(""), plain));
        assert!(types_text(None, Some("a"), plain));
    }

    #[test]
    fn paste_follows_the_platform_command_key() {
        let control = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let command = Modifiers {
            super_key: true,
            ..Modifiers::default()
        };
        let v =
            |modifiers, apple| key_for(Key::Character("v".into()), KeyCode::KeyV, modifiers, apple);

        assert!(pastes(v(control, false), false));
        assert!(!pastes(v(control, true), true));
        assert!(pastes(v(command, true), true));
        assert!(!pastes(v(command, false), false));
        assert!(!pastes(v(Modifiers::default(), false), false));
    }

    #[test]
    fn undo_and_redo_follow_the_platform() {
        let command = Modifiers {
            ctrl: true,
            super_key: true,
            ..Modifiers::default()
        };
        let shifted = Modifiers {
            shift: true,
            ..command
        };
        let z =
            |modifiers, apple| key_for(Key::Character("z".into()), KeyCode::KeyZ, modifiers, apple);
        let y =
            |modifiers, apple| key_for(Key::Character("y".into()), KeyCode::KeyY, modifiers, apple);

        assert_eq!(editing(z(command, false), false), Some(cpui::Key::Undo));
        assert_eq!(editing(z(command, true), true), Some(cpui::Key::Undo));
        assert_eq!(editing(z(shifted, false), false), Some(cpui::Key::Redo));
        assert_eq!(editing(z(shifted, true), true), Some(cpui::Key::Redo));
        assert_eq!(editing(y(command, false), false), Some(cpui::Key::Redo));
        // Control + Y is not redo on Apple platforms.
        assert_eq!(editing(y(command, true), true), None);
    }

    #[test]
    fn insert_shortcuts_match_cpui() {
        let ctrl = Modifiers {
            ctrl: true,
            ..Modifiers::default()
        };
        let shift = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let insert = |modifiers, apple| key_for(Key::Insert, KeyCode::Insert, modifiers, apple);
        let delete = |modifiers, apple| key_for(Key::Delete, KeyCode::Delete, modifiers, apple);

        assert_eq!(editing(insert(ctrl, false), false), Some(cpui::Key::Copy));
        assert_eq!(
            editing(insert(shift, false), false),
            Some(cpui::Key::Insert)
        );
        assert_eq!(editing(delete(shift, false), false), Some(cpui::Key::Cut));
        assert_eq!(editing(delete(shift, true), true), Some(cpui::Key::Delete));

        assert!(pastes(insert(shift, false), false));
        assert!(!pastes(insert(shift, false), true));
        assert!(!pastes(insert(ctrl, false), false));
    }

    #[test]
    fn activation_keys_do_not_repeat() {
        assert!(repeats(cpui::Key::Backspace));
        assert!(repeats(cpui::Key::WordLeft));
        assert!(!repeats(cpui::Key::Space));
        assert!(!repeats(cpui::Key::Enter));
    }
}
