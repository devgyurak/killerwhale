//! Key presses of the window, as a terminal understands them.

use gpui::{KeyDownEvent, Keystroke, Modifiers};
use libghostty_vt::key::{Key, Mods};

use crate::emulator::{Press, Scroll};

pub fn mods(modifiers: Modifiers) -> Mods {
    let held = [
        (modifiers.shift, Mods::SHIFT),
        (modifiers.control, Mods::CTRL),
        (modifiers.alt, Mods::ALT),
        (modifiers.platform, Mods::SUPER),
    ];
    held.into_iter().filter(|(is_held, _)| *is_held).fold(Mods::empty(), |all, (_, one)| all | one)
}

/// What a key does that every terminal of the system has, whatever runs in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shortcut {
    /// Keys that shells know, for those people know from text fields.
    Send(&'static [u8]),
    Scroll(Scroll),
}

/// The same as in Ghostty.
pub fn shortcut(key: &Keystroke, is_mac: bool) -> Option<Shortcut> {
    use Shortcut::{Scroll as To, Send};
    let held = key.modifiers;
    let only = |wanted: Modifiers| held == wanted;
    let name = key.key.as_str();
    let scroll = |name: &str| match name {
        "home" => Some(To(Scroll::Top)),
        "end" => Some(To(Scroll::Bottom)),
        "pageup" => Some(To(Scroll::Pages(-1))),
        "pagedown" => Some(To(Scroll::Pages(1))),
        _ => None,
    };
    if is_mac {
        let command = only(Modifiers { platform: true, ..Modifiers::default() });
        let option = only(Modifiers { alt: true, ..Modifiers::default() });
        return match name {
            "left" if command => Some(Send(b"\x01")),
            "right" if command => Some(Send(b"\x05")),
            "backspace" if command => Some(Send(b"\x15")),
            "up" if command => Some(To(Scroll::Prompts(-1))),
            "down" if command => Some(To(Scroll::Prompts(1))),
            "left" if option => Some(Send(b"\x1bb")),
            "right" if option => Some(Send(b"\x1bf")),
            name if command => scroll(name),
            _ => None,
        };
    }
    let is_jump = only(Modifiers { shift: true, control: true, ..Modifiers::default() });
    match name {
        "pageup" if is_jump => Some(To(Scroll::Prompts(-1))),
        "pagedown" if is_jump => Some(To(Scroll::Prompts(1))),
        name if only(Modifiers { shift: true, ..Modifiers::default() }) => scroll(name),
        _ => None,
    }
}

fn named(name: &str) -> Key {
    const FUNCTION: [Key; 24] = [
        Key::F1,
        Key::F2,
        Key::F3,
        Key::F4,
        Key::F5,
        Key::F6,
        Key::F7,
        Key::F8,
        Key::F9,
        Key::F10,
        Key::F11,
        Key::F12,
        Key::F13,
        Key::F14,
        Key::F15,
        Key::F16,
        Key::F17,
        Key::F18,
        Key::F19,
        Key::F20,
        Key::F21,
        Key::F22,
        Key::F23,
        Key::F24,
    ];
    const LETTERS: [Key; 26] = [
        Key::A,
        Key::B,
        Key::C,
        Key::D,
        Key::E,
        Key::F,
        Key::G,
        Key::H,
        Key::I,
        Key::J,
        Key::K,
        Key::L,
        Key::M,
        Key::N,
        Key::O,
        Key::P,
        Key::Q,
        Key::R,
        Key::S,
        Key::T,
        Key::U,
        Key::V,
        Key::W,
        Key::X,
        Key::Y,
        Key::Z,
    ];
    const DIGITS: [Key; 10] = [
        Key::Digit0,
        Key::Digit1,
        Key::Digit2,
        Key::Digit3,
        Key::Digit4,
        Key::Digit5,
        Key::Digit6,
        Key::Digit7,
        Key::Digit8,
        Key::Digit9,
    ];
    match name {
        "enter" => Key::Enter,
        "tab" => Key::Tab,
        "space" => Key::Space,
        "backspace" => Key::Backspace,
        "escape" => Key::Escape,
        "delete" => Key::Delete,
        "insert" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "`" => Key::Backquote,
        "\\" => Key::Backslash,
        "[" => Key::BracketLeft,
        "]" => Key::BracketRight,
        "," => Key::Comma,
        "=" => Key::Equal,
        "-" => Key::Minus,
        "." => Key::Period,
        "'" => Key::Quote,
        ";" => Key::Semicolon,
        "/" => Key::Slash,
        _ => {
            let number = name.strip_prefix('f').and_then(|number| number.parse::<usize>().ok());
            let only = <[u8; 1]>::try_from(name.as_bytes()).ok().map(|[byte]| byte.to_ascii_lowercase());
            let at = |byte: u8, first: u8| byte.checked_sub(first).map(usize::from);
            number
                .and_then(|number| FUNCTION.get(number.checked_sub(1)?))
                .or_else(|| LETTERS.get(at(only?, b'a')?))
                .or_else(|| DIGITS.get(at(only?, b'0')?))
                .copied()
                .unwrap_or(Key::Unidentified)
        }
    }
}

/// Does the key only type something? Then the input method gets it, which may put several of them together.
pub fn is_text(keystroke: &Keystroke, is_alt: bool) -> bool {
    let held = keystroke.modifiers;
    let types = keystroke.key_char.as_deref().is_some_and(|text| !text.chars().any(char::is_control));
    types && !held.control && !held.platform && !(held.alt && is_alt)
}

pub fn press(event: &KeyDownEvent, is_alt: bool) -> Press {
    let keystroke = &event.keystroke;
    let mut characters = keystroke.key.chars();
    let unshifted = characters.next().filter(|_| characters.next().is_none());
    // With Alt the character is the one of the key, and not the special one that Option would type.
    let text = if keystroke.modifiers.alt && is_alt {
        unshifted.map(|key| if keystroke.modifiers.shift { key.to_uppercase().collect() } else { key.to_string() })
    } else {
        keystroke.key_char.clone().filter(|text| !text.chars().any(char::is_control))
    };
    Press { key: named(&keystroke.key), mods: mods(keystroke.modifiers), text, unshifted, is_repeat: event.is_held }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::letter("a", Some(Key::A))]
    #[case::digit("7", Some(Key::Digit7))]
    #[case::function("f12", Some(Key::F12))]
    #[case::the_letter_f("f", Some(Key::F))]
    #[case::arrow("left", Some(Key::ArrowLeft))]
    #[case::beyond_the_last("f35", None)]
    #[case::before_the_first("f0", None)]
    #[case::other_alphabet("\u{3141}", None)]
    fn given_name_of_a_key_when_reading_then_it_is_that_key(#[case] name: &str, #[case] expected: Option<Key>) {
        // Given
        let expected = expected.unwrap_or(Key::Unidentified);

        // When
        let key = named(name);

        // Then
        assert_eq!(key, expected);
    }

    #[rstest]
    #[case::letter("a", Some("a"), false, true)]
    #[case::option_types("alt-s", Some("\u{df}"), false, true)]
    #[case::option_is_alt("alt-s", Some("\u{df}"), true, false)]
    #[case::control("ctrl-c", Some("c"), false, false)]
    #[case::enter("enter", Some("\n"), false, false)]
    #[case::arrow("up", None, false, false)]
    fn given_key_press_when_asking_then_only_those_that_type_go_to_the_input_method(
        #[case] keys: &'static str,
        #[case] typed: Option<&str>,
        #[case] is_alt: bool,
        #[case] expected: bool,
    ) {
        // Given
        let keystroke = Keystroke { key_char: typed.map(str::to_owned), ..Keystroke::parse(keys).expect("a key") };

        // When
        let is_text = is_text(&keystroke, is_alt);

        // Then
        assert_eq!(is_text, expected);
    }
}
