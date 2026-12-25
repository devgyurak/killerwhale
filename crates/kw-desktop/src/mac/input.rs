//! Keys, pointer, and clipboard.

#![allow(unsafe_code, reason = "text is handed to a C library by pointer")]

use std::collections::BTreeSet;
use std::thread::sleep;
use std::time::{Duration, Instant};

use kw_app::computer::Gesture;
use kw_core::computer::keys::{Chord, Key, Modifier};
use kw_core::computer::{Button, Code, Direction, Point, Refusal};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{msg_send, sel};
use objc2_app_kit::{
    NSPasteboard, NSPasteboardAccessBehavior, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting,
};
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventSource, CGEventSourceStateID, CGEventTapLocation, CGEventType,
    CGMouseButton, CGScrollEventUnit,
};
use objc2_foundation::{NSArray, NSObjectProtocol as _, NSString};

/// Between the parts of a click, which some applications need to see it.
const CLICK_PACE: Duration = Duration::from_millis(28);
const DRAG_STEPS: u32 = 10;
const DRAG_PACE: Duration = Duration::from_millis(10);
const KEY_PACE: Duration = Duration::from_millis(4);
/// macOS takes no more for one key.
const LONGEST_PIECE: usize = 20;
/// So many keys take 20 seconds. The helper is ended after a minute, and nobody would know how much was typed.
const MOST_PIECES: usize = 2500;
/// A busy system may take longer than that for them.
const LONGEST_TYPING: Duration = Duration::from_secs(30);
/// After so many, the window is looked at again.
const LOOK_EVERY: usize = 10;
/// Until an application has read the clipboard after the keys for it.
const PASTE_TIME: Duration = Duration::from_millis(500);
/// Points for one page of the wheel.
const PAGE: f64 = 600.0;
const WHEEL_STEP: f64 = 120.0;

const RETURN: u16 = 36;
const TAB: u16 = 48;

/// Where the character is on an American keyboard.
fn code_of_char(char: char) -> Option<u16> {
    const CODES: &[(char, u16)] = &[
        ('a', 0),
        ('s', 1),
        ('d', 2),
        ('f', 3),
        ('h', 4),
        ('g', 5),
        ('z', 6),
        ('x', 7),
        ('c', 8),
        ('v', 9),
        ('b', 11),
        ('q', 12),
        ('w', 13),
        ('e', 14),
        ('r', 15),
        ('y', 16),
        ('t', 17),
        ('1', 18),
        ('2', 19),
        ('3', 20),
        ('4', 21),
        ('6', 22),
        ('5', 23),
        ('=', 24),
        ('9', 25),
        ('7', 26),
        ('-', 27),
        ('8', 28),
        ('0', 29),
        (']', 30),
        ('o', 31),
        ('u', 32),
        ('[', 33),
        ('i', 34),
        ('p', 35),
        ('l', 37),
        ('j', 38),
        ('\'', 39),
        ('k', 40),
        (';', 41),
        ('\\', 42),
        (',', 43),
        ('/', 44),
        ('n', 45),
        ('m', 46),
        ('.', 47),
        ('`', 50),
    ];
    let char = char.to_ascii_lowercase();
    CODES.iter().find(|(known, _)| *known == char).map(|(_, code)| *code)
}

fn code(key: Key) -> Option<u16> {
    Some(match key {
        Key::Char(char) => return code_of_char(char),
        Key::Return => RETURN,
        Key::Tab => TAB,
        Key::Space => 49,
        Key::Backspace => 51,
        Key::Escape => 53,
        Key::Insert => 114,
        Key::Home => 115,
        Key::PageUp => 116,
        Key::ForwardDelete => 117,
        Key::End => 119,
        Key::PageDown => 121,
        Key::Left => 123,
        Key::Right => 124,
        Key::Down => 125,
        Key::Up => 126,
        Key::Function(number) => {
            const FUNCTION: [u16; 12] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111];
            return FUNCTION.get(usize::from(number).checked_sub(1)?).copied();
        }
    })
}

fn flags(modifiers: &BTreeSet<Modifier>) -> CGEventFlags {
    modifiers.iter().fold(CGEventFlags::empty(), |flags, modifier| {
        flags
            | match modifier {
                Modifier::Control => CGEventFlags::MaskControl,
                Modifier::Alt => CGEventFlags::MaskAlternate,
                Modifier::Shift => CGEventFlags::MaskShift,
                Modifier::Super => CGEventFlags::MaskCommand,
            }
    })
}

fn no_event() -> Refusal {
    Refusal::new(Code::AccessibilityError, "macOS made no input event")
}

/// Keys that the user holds down do not mix with ours.
fn source() -> Option<CFRetained<CGEventSource>> {
    CGEventSource::new(CGEventSourceStateID::Private)
}

fn key_events(code: u16, flags: CGEventFlags) -> Result<[CFRetained<CGEvent>; 2], Refusal> {
    let source = source();
    let make = |is_down| {
        let event = CGEvent::new_keyboard_event(source.as_deref(), code, is_down).ok_or_else(no_event)?;
        CGEvent::set_flags(Some(&event), flags);
        Ok(event)
    };
    Ok([make(true)?, make(false)?])
}

/// To one application, whichever is in front.
fn send_key(pid: u32, code: u16, modifiers: &BTreeSet<Modifier>) -> Result<(), Refusal> {
    for event in key_events(code, flags(modifiers))? {
        CGEvent::post_to_pid(pid.cast_signed(), Some(&event));
        sleep(KEY_PACE);
    }
    Ok(())
}

pub(super) fn keys(pid: u32, chord: &Chord) -> Result<(), Refusal> {
    let code = code(chord.key).ok_or_else(|| Refusal::new(Code::InvalidArgument, "this keyboard has no such key"))?;
    send_key(pid, code, &chord.modifiers)
}

/// What one key can carry each. Lines and tabs are keys of their own, because fields react to those.
fn pieces(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut start = 0;
    let mut length = 0;
    for (at, char) in text.char_indices() {
        let is_alone = matches!(char, '\n' | '\t');
        if at > start
            && (is_alone || length + char.len_utf16() > LONGEST_PIECE || matches!(&text[start..at], "\n" | "\t"))
        {
            pieces.push(&text[start..at]);
            (start, length) = (at, 0);
        }
        length += char.len_utf16();
    }
    pieces.push(&text[start..]);
    pieces.retain(|piece| !piece.is_empty());
    pieces
}

/// `check` tells now and then whether the window still takes the keys.
pub(super) fn text(pid: u32, text: &str, check: impl Fn() -> Result<(), Refusal>) -> Result<(), Refusal> {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let pieces = pieces(&text);
    if pieces.len() > MOST_PIECES {
        let message = "this text takes too long to type; use paste-text or type into an element";
        return Err(Refusal::new(Code::InvalidArgument, message));
    }
    let start = Instant::now();
    let mut has_sent = false;
    for (number, piece) in pieces.into_iter().enumerate() {
        let checked = if start.elapsed() > LONGEST_TYPING {
            Err(Refusal::new(Code::ActionTimeout, "typing took too long, so only a part of the text was typed"))
        } else if number > 0 && number % LOOK_EVERY == 0 {
            check()
        } else {
            Ok(())
        };
        let done = checked.and_then(|()| match piece {
            "\n" => send_key(pid, RETURN, &BTreeSet::new()),
            "\t" => send_key(pid, TAB, &BTreeSet::new()),
            piece => send_piece(pid, piece),
        });
        done.map_err(|why| if has_sent { why.after_input() } else { why })?;
        has_sent = true;
    }
    Ok(())
}

fn send_piece(pid: u32, piece: &str) -> Result<(), Refusal> {
    let [down, up] = key_events(0, CGEventFlags::empty())?;
    let units: Vec<u16> = piece.encode_utf16().collect();
    // Only when the key goes down: browsers would write it twice.
    // SAFETY: the pointer leads to as many units as the length says, and they are copied.
    unsafe { CGEvent::keyboard_set_unicode_string(Some(&down), units.len() as _, units.as_ptr()) };
    for event in [down, up] {
        CGEvent::post_to_pid(pid.cast_signed(), Some(&event));
        sleep(KEY_PACE);
    }
    Ok(())
}

fn post_mouse(
    kind: CGEventType,
    at: Point,
    button: CGMouseButton,
    count: u8,
    flags: CGEventFlags,
) -> Result<(), Refusal> {
    let at = CGPoint { x: at.x, y: at.y };
    let event = CGEvent::new_mouse_event(source().as_deref(), kind, at, button).ok_or_else(no_event)?;
    CGEvent::set_integer_value_field(Some(&event), CGEventField::MouseEventClickState, i64::from(count));
    CGEvent::set_flags(Some(&event), flags);
    CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&event));
    Ok(())
}

/// Moves the pointer of the user, so the window has to be in front.
pub(super) fn point(gesture: &Gesture) -> Result<(), Refusal> {
    let none = CGEventFlags::empty();
    let (left, moved) = (CGMouseButton::Left, CGEventType::MouseMoved);
    match gesture {
        Gesture::Click { at, button, count, modifiers } => {
            let (down, up, button) = match button {
                Button::Left => (CGEventType::LeftMouseDown, CGEventType::LeftMouseUp, CGMouseButton::Left),
                Button::Right => (CGEventType::RightMouseDown, CGEventType::RightMouseUp, CGMouseButton::Right),
                Button::Middle => (CGEventType::OtherMouseDown, CGEventType::OtherMouseUp, CGMouseButton::Center),
            };
            let flags = flags(modifiers);
            post_mouse(moved, *at, left, 0, flags)?;
            for number in 1..=*count {
                sleep(CLICK_PACE);
                post_mouse(down, *at, button, number, flags)?;
                sleep(CLICK_PACE);
                // A button must not stay down.
                post_mouse(up, *at, button, number, flags).map_err(Refusal::after_input)?;
            }
        }
        Gesture::Drag { from, to } => {
            post_mouse(moved, *from, left, 0, none)?;
            sleep(CLICK_PACE);
            post_mouse(CGEventType::LeftMouseDown, *from, left, 1, none)?;
            let mut dragged = Ok(());
            for step in 1..=DRAG_STEPS {
                sleep(DRAG_PACE);
                let part = f64::from(step) / f64::from(DRAG_STEPS);
                let at = Point { x: from.x + (to.x - from.x) * part, y: from.y + (to.y - from.y) * part };
                dragged = dragged.and(post_mouse(CGEventType::LeftMouseDragged, at, left, 1, none));
            }
            sleep(CLICK_PACE);
            // Also after a failure, because the button must not stay down.
            post_mouse(CGEventType::LeftMouseUp, *to, left, 1, none).and(dragged).map_err(Refusal::after_input)?;
        }
        Gesture::Wheel { at, direction, pages } => {
            post_mouse(moved, *at, left, 0, none)?;
            sleep(CLICK_PACE);
            for (down, right) in wheel(*direction, *pages) {
                let source = source();
                let event =
                    CGEvent::new_scroll_wheel_event2(source.as_deref(), CGScrollEventUnit::Pixel, 2, down, right, 0);
                CGEvent::post(CGEventTapLocation::HIDEventTap, Some(&*event.ok_or_else(no_event)?));
                sleep(KEY_PACE);
            }
        }
    }
    Ok(())
}

/// Turns of the wheel, vertical and horizontal. Positive ones show what is above and on the left.
#[allow(clippy::cast_possible_truncation, reason = "a step is small")]
fn wheel(direction: Direction, pages: f64) -> Vec<(i32, i32)> {
    let mut left = pages * PAGE;
    let mut steps = Vec::new();
    while left >= 1.0 {
        let step = left.min(WHEEL_STEP).round() as i32;
        steps.push(match direction {
            Direction::Up => (step, 0),
            Direction::Down => (-step, 0),
            Direction::Left => (0, step),
            Direction::Right => (0, -step),
        });
        left -= WHEEL_STEP;
    }
    steps
}

/// Everything on the clipboard, copied so that it can be put back.
fn copy_of(board: &NSPasteboard) -> Vec<Retained<NSPasteboardItem>> {
    let copy = |item: Retained<NSPasteboardItem>| {
        let copy = NSPasteboardItem::new();
        for kind in item.types() {
            if let Some(data) = item.dataForType(&kind) {
                copy.setData_forType(&data, &kind);
            }
        }
        copy
    };
    board.pasteboardItems().map(|items| items.iter().map(copy).collect()).unwrap_or_default()
}

fn write(board: &NSPasteboard, items: Vec<Retained<NSPasteboardItem>>) -> bool {
    let items: Vec<_> = items.into_iter().map(ProtocolObject::<dyn NSPasteboardWriting>::from_retained).collect();
    board.writeObjects(&NSArray::from_retained_slice(&items))
}

pub(super) fn paste(pid: u32, text: &str) -> Result<(), Refusal> {
    let refuse = |why| Refusal::new(Code::UnsupportedCapability, why);
    let board = NSPasteboard::generalPasteboard();
    // What cannot be read could not be put back. Older systems have no such setting.
    let is_denied = board.respondsToSelector(sel!(accessBehavior)) && {
        // SAFETY: the object has just said that it has this method, which returns this type.
        let behavior: NSPasteboardAccessBehavior = unsafe { msg_send![&board, accessBehavior] };
        behavior == NSPasteboardAccessBehavior::AlwaysDeny
    };
    if is_denied {
        return Err(refuse("macOS does not let killerwhale read the clipboard, so its content would be lost"));
    }
    let before = copy_of(&board);
    let ours = NSPasteboardItem::new();
    // SAFETY: a constant of the library.
    ours.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString });
    // Programs that keep a history of the clipboard leave this out.
    ours.setString_forType(&NSString::new(), &NSString::from_str("org.nspasteboard.TransientType"));
    board.clearContents();
    let is_written = write(&board, vec![ours]);
    let mark = board.changeCount();
    let sent = if is_written {
        code_of_char('v').ok_or_else(no_event).and_then(|v| send_key(pid, v, &BTreeSet::from([Modifier::Super])))
    } else {
        Err(refuse("the clipboard could not be written"))
    };
    if sent.is_ok() {
        sleep(PASTE_TIME);
    }
    // Whoever has copied something meanwhile wants to keep that.
    if board.changeCount() == mark {
        board.clearContents();
        if !before.is_empty() && !write(&board, before) {
            let lost = Refusal::new(Code::AccessibilityError, "the clipboard could not be put back");
            return Err(if sent.is_ok() { lost.after_input() } else { lost });
        }
    }
    sent
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::short("hello", &["hello"])]
    #[case::lines_and_tabs("a\tb\n\nc", &["a", "\t", "b", "\n", "\n", "c"])]
    #[case::long("aaaaaaaaaaaaaaaaaaaaaaaaa", &["aaaaaaaaaaaaaaaaaaaa", "aaaaa"])]
    #[case::pair_at_the_border("aaaaaaaaaaaaaaaaaaa😀b", &["aaaaaaaaaaaaaaaaaaa", "😀b"])]
    fn given_text_when_typing_then_no_key_carries_too_much(#[case] text: &str, #[case] expected: &[&str]) {
        // Given
        let text = text.to_owned();
        // When
        let pieces = pieces(&text);
        // Then
        assert_eq!(pieces, expected);
    }

    #[test]
    fn given_text_that_takes_too_long_when_typing_then_nothing_is_sent() {
        // Given
        let long = "a\n".repeat(1300);
        // When
        let refusal = super::text(std::process::id(), &long, || Ok(())).unwrap_err();
        // Then
        assert_eq!((refusal.code, refusal.may_have_happened), (Code::InvalidArgument, false));
    }

    #[rstest]
    #[case::down(Direction::Down, 0.5, vec![(-120, 0), (-120, 0), (-60, 0)])]
    #[case::left(Direction::Left, 0.2, vec![(0, 120)])]
    fn given_pages_when_turning_the_wheel_then_the_steps_add_up(
        #[case] direction: Direction,
        #[case] pages: f64,
        #[case] expected: Vec<(i32, i32)>,
    ) {
        // Given
        let wanted = (direction, pages);
        // When
        let steps = wheel(wanted.0, wanted.1);
        // Then
        assert_eq!(steps, expected);
    }

    #[rstest]
    #[case::letter(Key::Char('v'), Some(9))]
    #[case::sign(Key::Char('/'), Some(44))]
    #[case::last_function_key(Key::Function(12), Some(111))]
    #[case::no_such_function_key(Key::Function(0), None)]
    fn given_key_when_looking_up_then_it_is_that_of_an_american_keyboard(
        #[case] key: Key,
        #[case] expected: Option<u16>,
    ) {
        // Given
        let wanted = key;
        // When
        let code = code(wanted);
        // Then
        assert_eq!(code, expected);
    }
}
