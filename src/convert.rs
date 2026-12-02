use bevy::input::keyboard::KeyCode;
use bevy::window::SystemCursorIcon;

/// Maps a Bevy physical key to a CPUI editing/navigation key.
///
/// CPUI only needs named/editing keys here; character text travels separately in
/// `Input::text`. `command` selects word-wise navigation for the arrow keys.
pub(crate) fn key(code: KeyCode, command: bool) -> Option<cpui::Key> {
    use KeyCode::*;

    Some(match code {
        Backspace => cpui::Key::Backspace,
        Delete => cpui::Key::Delete,
        ArrowLeft if command => cpui::Key::WordLeft,
        ArrowRight if command => cpui::Key::WordRight,
        ArrowLeft => cpui::Key::Left,
        ArrowRight => cpui::Key::Right,
        ArrowUp => cpui::Key::Up,
        ArrowDown => cpui::Key::Down,
        Home => cpui::Key::Home,
        End => cpui::Key::End,
        Enter | NumpadEnter => cpui::Key::Enter,
        Tab => cpui::Key::Tab,
        Escape => cpui::Key::Escape,
        PageUp => cpui::Key::PageUp,
        PageDown => cpui::Key::PageDown,
        F1 => cpui::Key::F1,
        F2 => cpui::Key::F2,
        F3 => cpui::Key::F3,
        F4 => cpui::Key::F4,
        F5 => cpui::Key::F5,
        F6 => cpui::Key::F6,
        F7 => cpui::Key::F7,
        F8 => cpui::Key::F8,
        F9 => cpui::Key::F9,
        F10 => cpui::Key::F10,
        F11 => cpui::Key::F11,
        F12 => cpui::Key::F12,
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
