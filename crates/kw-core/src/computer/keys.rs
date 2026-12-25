//! Keys as agents write them: `Return`, `CmdOrCtrl+Shift+P`, `ctrl++`.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use super::{Code, Refusal};

const LONGEST: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Platform {
    MacOs,
    Linux,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modifier {
    Control,
    Alt,
    Shift,
    /// Command on macOS, the key with the logo elsewhere.
    Super,
}

/// Only what we can name is ever pressed, so nothing unknown can power off the computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Key {
    /// The character on the key of an American keyboard, without Shift.
    Char(char),
    Return,
    Tab,
    Space,
    Escape,
    Backspace,
    ForwardDelete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Left,
    Right,
    Up,
    Down,
    /// F1 to F12.
    Function(u8),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chord {
    pub modifiers: BTreeSet<Modifier>,
    pub key: Key,
}

const HOTKEY: &str = "a hotkey is one or more modifiers and one key, like CmdOrCtrl+A; use press-key for a single key";
const PRESS: &str = "press-key takes one key, like Return, Escape, Tab, or +; use hotkey for combinations";
const MODIFIERS: &str = "modifiers of a click are modifier keys only, like CmdOrCtrl or CmdOrCtrl+Shift";

/// The parts between the plus signs. A plus at the end after another one is the key of that name.
fn parts(spec: &str) -> Option<Vec<String>> {
    // Everything we know is ASCII, so nothing invisible can hide in a name.
    let is_plain = spec.chars().all(|char| matches!(char, ' '..='~' | '\t' | '\r' | '\n'));
    if spec.len() > LONGEST || !is_plain {
        return None;
    }
    let spec = spec.trim();
    if spec == "+" {
        return Some(vec!["+".to_owned()]);
    }
    let mut parts: Vec<_> = spec.split('+').map(|part| part.trim().to_ascii_lowercase()).collect();
    if let [_, .., before, last] = parts.as_slice()
        && before.is_empty()
        && last.is_empty()
    {
        parts.truncate(parts.len() - 2);
        parts.push("+".to_owned());
    }
    parts.iter().all(|part| !part.is_empty()).then_some(parts)
}

/// Names may be written with spaces, dashes, and underscores.
fn plain(name: &str) -> String {
    if name.len() == 1 { name.to_owned() } else { name.replace([' ', '_', '-'], "") }
}

fn modifier(name: &str, platform: Platform) -> Option<Modifier> {
    let is_mac = platform == Platform::MacOs;
    match plain(name).as_str() {
        "ctrl" | "control" => Some(Modifier::Control),
        "alt" | "option" => Some(Modifier::Alt),
        "shift" => Some(Modifier::Shift),
        "cmd" | "command" | "super" | "win" => Some(Modifier::Super),
        "cmdorctrl" | "commandorcontrol" => Some(if is_mac { Modifier::Super } else { Modifier::Control }),
        // Usual keyboards of X11 have it on Alt.
        "meta" => Some(if is_mac { Modifier::Super } else { Modifier::Alt }),
        _ => None,
    }
}

fn key(name: &str, platform: Platform) -> Option<Key> {
    let mut chars = name.chars();
    if let (Some(char), None) = (chars.next(), chars.next()) {
        return char.is_ascii_graphic().then_some(Key::Char(char));
    }
    let name = plain(name);
    Some(match name.as_str() {
        "return" | "enter" => Key::Return,
        "tab" => Key::Tab,
        "space" => Key::Space,
        "escape" | "esc" => Key::Escape,
        "backspace" => Key::Backspace,
        // It is the name on the key: on a Mac, that one deletes backwards.
        "delete" if platform == Platform::MacOs => Key::Backspace,
        "delete" | "forwarddelete" => Key::ForwardDelete,
        "insert" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" => Key::PageUp,
        "pagedown" => Key::PageDown,
        "left" => Key::Left,
        "right" => Key::Right,
        "up" => Key::Up,
        "down" => Key::Down,
        _ => {
            let number = name.strip_prefix('f')?;
            let number: u8 = number.parse().ok().filter(|_| number.starts_with(|char| ('1'..='9').contains(&char)))?;
            (number <= 12).then_some(Key::Function(number))?
        }
    })
}

/// The key of a character that needs Shift on an American keyboard.
fn unshifted(char: char) -> Option<char> {
    const SHIFTED: &str = "~!@#$%^&*()_+{}|:\"<>?";
    const PLAIN: &str = "`1234567890-=[]\\;',./";
    let at = SHIFTED.find(char)?;
    PLAIN[at..].chars().next()
}

fn chord(modifiers: BTreeSet<Modifier>, key: Key) -> Chord {
    let mut chord = Chord { modifiers, key };
    if let Key::Char(char) = key
        && let Some(plain) = unshifted(char)
    {
        chord.key = Key::Char(plain);
        chord.modifiers.insert(Modifier::Shift);
    }
    chord
}

impl Chord {
    /// One key without modifiers.
    pub fn press(spec: &str, platform: Platform) -> Result<Self, Refusal> {
        let parts = parts(spec).unwrap_or_default();
        let [name] = parts.as_slice() else { return Err(Refusal::new(Code::InvalidArgument, PRESS)) };
        let key = key(name, platform).ok_or_else(|| unknown(name))?;
        Ok(chord(BTreeSet::new(), key))
    }

    /// Modifiers and one key.
    pub fn hotkey(spec: &str, platform: Platform) -> Result<Self, Refusal> {
        let parts = parts(spec).unwrap_or_default();
        let (names, keys): (Vec<_>, Vec<_>) = parts.iter().partition(|part| modifier(part, platform).is_some());
        let ([_, ..], [name]) = (names.as_slice(), keys.as_slice()) else {
            return Err(Refusal::new(Code::InvalidArgument, HOTKEY));
        };
        let key = key(name, platform).ok_or_else(|| unknown(name))?;
        Ok(chord(names.iter().filter_map(|name| modifier(name, platform)).collect(), key))
    }

    /// What this would do to the user's session. More modifiers do not make it harmless.
    #[must_use]
    pub fn danger(&self, platform: Platform) -> Option<&'static str> {
        use Modifier::{Alt, Control, Shift, Super};
        let has = |modifiers: &[Modifier]| modifiers.iter().all(|modifier| self.modifiers.contains(modifier));
        match (platform, self.key) {
            (Platform::MacOs, Key::Char('q')) if has(&[Super, Control]) => Some("lock the screen"),
            (Platform::MacOs, Key::Char('q')) if has(&[Super, Shift]) => Some("log out of macOS"),
            (Platform::MacOs, Key::Char('q')) if has(&[Super]) => Some("quit the app"),
            (Platform::MacOs, Key::Escape) if has(&[Super, Alt]) => Some("open the Force Quit window"),
            (Platform::MacOs, Key::Backspace) if has(&[Super, Shift]) => Some("empty the Trash"),
            (Platform::Linux, Key::ForwardDelete) if has(&[Control, Alt]) => {
                Some("open the dialog to log out or power off")
            }
            (Platform::Linux, Key::Backspace) if has(&[Control, Alt]) => Some("end the X session"),
            (Platform::Linux, Key::Function(_)) if has(&[Control, Alt]) => Some("switch to another virtual terminal"),
            (Platform::Linux, Key::Char('l')) if has(&[Control, Alt]) || has(&[Super]) => Some("lock the screen"),
            (Platform::Linux, Key::Function(4)) if has(&[Alt]) => Some("close the window"),
            (Platform::Linux, Key::Char('q')) if has(&[Control]) => Some("quit the app"),
            _ => None,
        }
    }

    /// Refuses what would end the user's session or an app, unless the caller has said that this is wanted.
    pub fn allowed(self, spec: &str, platform: Platform, is_wanted: bool) -> Result<Self, Refusal> {
        match self.danger(platform) {
            Some(effect) if !is_wanted => Err(Refusal::new(
                Code::SystemShortcutBlocked,
                format!(
                    "'{spec}' would {effect}, so computer use refuses it unless the caller passes --allow-system-shortcut"
                ),
            )),
            _ => Ok(self),
        }
    }
}

fn unknown(name: &str) -> Refusal {
    Refusal::new(Code::InvalidArgument, format!("unknown key '{name}'"))
}

/// The keys held during a click.
pub fn modifiers(spec: &str, platform: Platform) -> Result<BTreeSet<Modifier>, Refusal> {
    let parts = parts(spec).filter(|parts| parts.len() <= 4).unwrap_or_default();
    let known: Option<BTreeSet<_>> = parts.iter().map(|part| modifier(part, platform)).collect();
    known.filter(|known| !known.is_empty()).ok_or_else(|| Refusal::new(Code::InvalidArgument, MODIFIERS))
}

// Cases from Orca: src/shared/computer/computer-use-key-spec.test.ts and
// src/main/computer/action-contracts/computer-blocked-key-combos.test.ts
#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn held(modifiers: &[Modifier]) -> BTreeSet<Modifier> {
        modifiers.iter().copied().collect()
    }

    #[rstest]
    #[case::plus("+", Key::Char('='), &[Modifier::Shift])]
    #[case::plus_with_spaces(" + ", Key::Char('='), &[Modifier::Shift])]
    #[case::name_with_spaces(" space ", Key::Space, &[])]
    #[case::letter("A", Key::Char('a'), &[])]
    #[case::shifted("?", Key::Char('/'), &[Modifier::Shift])]
    #[case::underscore("Page_Up", Key::PageUp, &[])]
    #[case::minus("-", Key::Char('-'), &[])]
    #[case::function("F12", Key::Function(12), &[])]
    fn given_one_key_when_read_then_it_is_that_key(
        #[case] spec: &str,
        #[case] key: Key,
        #[case] modifiers: &[Modifier],
    ) {
        // Given
        let expected = Chord { key, modifiers: held(modifiers) };
        // When
        let read = Chord::press(spec, Platform::Linux);
        // Then
        assert_eq!(read, Ok(expected));
    }

    #[rstest]
    #[case::spaces("Cmd + A", Key::Char('a'), &[Modifier::Super])]
    #[case::plus("cmd++", Key::Char('='), &[Modifier::Super, Modifier::Shift])]
    #[case::two_and_plus("ctrl+shift++", Key::Char('='), &[Modifier::Control, Modifier::Shift])]
    #[case::plus_with_spaces("shift + +", Key::Char('='), &[Modifier::Shift])]
    #[case::either("CmdOrCtrl+Shift+P", Key::Char('p'), &[Modifier::Super, Modifier::Shift])]
    #[case::twice("ctrl+control+a", Key::Char('a'), &[Modifier::Control])]
    fn given_hotkey_when_read_on_macos_then_it_has_its_modifiers(
        #[case] spec: &str,
        #[case] key: Key,
        #[case] modifiers: &[Modifier],
    ) {
        // Given
        let expected = Chord { key, modifiers: held(modifiers) };
        // When
        let read = Chord::hotkey(spec, Platform::MacOs);
        // Then
        assert_eq!(read, Ok(expected));
    }

    #[rstest]
    fn given_malformed_keys_when_read_then_they_are_refused(
        #[values(
            "",
            "   ",
            "++",
            "+++",
            "+ +",
            "cmd+",
            "cmd + ",
            "+a",
            "cmd++a",
            "cmd+++",
            "cmd+a+",
            "ctrl+\u{85}q",
            "\u{85}XF86PowerOff\u{85}",
            "cmd+\u{a0}q",
            "ctrl+shift+e\u{200b}sc",
            "XF86PowerOff",
            "0x1008ff2a",
            "f13",
            "f0",
            "f+1"
        )]
        spec: &str,
    ) {
        // Given
        let platform = Platform::Linux;
        // When
        let read = [Chord::press(spec, platform), Chord::hotkey(spec, platform)];
        // Then
        assert_eq!(
            read.map(|read| read.map_err(|why| why.code)),
            [Err(Code::InvalidArgument), Err(Code::InvalidArgument)]
        );
    }

    #[rstest]
    #[case::two_keys("a+b")]
    #[case::no_modifier("a++")]
    #[case::no_key("cmd+shift")]
    #[case::single("Return")]
    fn given_no_hotkey_when_read_as_one_then_it_is_refused(#[case] spec: &str) {
        // Given
        let platform = Platform::MacOs;
        // When
        let read = Chord::hotkey(spec, platform);
        // Then
        assert_eq!(read, Err(Refusal::new(Code::InvalidArgument, HOTKEY)));
    }

    #[rstest]
    #[case::quit(Platform::MacOs, "cmd+q", "quit the app")]
    #[case::either(Platform::MacOs, "CmdOrCtrl + Q", "quit the app")]
    #[case::lock(Platform::MacOs, "ctrl+cmd+q", "lock the screen")]
    #[case::log_out(Platform::MacOs, "cmd+alt+shift+q", "log out of macOS")]
    #[case::force_quit(Platform::MacOs, "option+command+esc", "open the Force Quit window")]
    #[case::trash(Platform::MacOs, "cmd+shift+delete", "empty the Trash")]
    #[case::close(Platform::Linux, "alt+F4", "close the window")]
    #[case::close_with_meta(Platform::Linux, "meta+f4", "close the window")]
    #[case::terminal(Platform::Linux, "ctrl+alt+f3", "switch to another virtual terminal")]
    #[case::power(Platform::Linux, "ctrl+alt+delete", "open the dialog to log out or power off")]
    #[case::session(Platform::Linux, "ctrl+alt+shift+backspace", "end the X session")]
    #[case::lock_linux(Platform::Linux, "super+l", "lock the screen")]
    #[case::quit_linux(Platform::Linux, "CmdOrCtrl+Q", "quit the app")]
    fn given_dangerous_shortcut_when_not_wanted_then_it_is_refused_with_its_effect(
        #[case] platform: Platform,
        #[case] spec: &str,
        #[case] effect: &str,
    ) {
        // Given
        let read = Chord::hotkey(spec, platform).unwrap();
        // When
        let answers = (read.clone().allowed(spec, platform, false), read.clone().allowed(spec, platform, true));
        // Then
        let refusal = answers.0.unwrap_err();
        assert_eq!(refusal.code, Code::SystemShortcutBlocked);
        assert!(refusal.message.contains(effect), "{}", refusal.message);
        assert_eq!(answers.1, Ok(read));
    }

    #[rstest]
    #[case::copy(Platform::MacOs, "cmd+c")]
    #[case::control_q(Platform::MacOs, "ctrl+q")]
    #[case::command_l(Platform::MacOs, "cmd+l")]
    #[case::save(Platform::Linux, "ctrl+s")]
    #[case::delete_word(Platform::Linux, "ctrl+backspace")]
    fn given_usual_shortcut_when_asked_then_it_is_allowed(#[case] platform: Platform, #[case] spec: &str) {
        // Given
        let read = Chord::hotkey(spec, platform).unwrap();
        // When
        let answer = read.clone().allowed(spec, platform, false);
        // Then
        assert_eq!(answer, Ok(read));
    }

    #[rstest]
    #[case::one("CmdOrCtrl", Some(&[Modifier::Control] as &[_]))]
    #[case::two("ctrl + Shift", Some(&[Modifier::Control, Modifier::Shift] as &[_]))]
    #[case::none("", None)]
    #[case::key("ctrl+a", None)]
    #[case::open("ctrl+", None)]
    #[case::too_many("ctrl+alt+shift+cmd+ctrl", None)]
    fn given_modifiers_of_a_click_when_read_then_only_modifiers_pass(
        #[case] spec: &str,
        #[case] expected: Option<&[Modifier]>,
    ) {
        // Given
        let platform = Platform::Linux;
        // When
        let read = modifiers(spec, platform);
        // Then
        assert_eq!(read.ok(), expected.map(held));
    }
}
