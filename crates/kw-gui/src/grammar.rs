//! Makes the libraries for some languages safe for every text.
//!
//! After each sign, tree-sitter asks the scanner of a language what is open, such as parts of YAML inside of each other, and
//! has room for 1024 bytes. Four scanners write more than that, or something that they cannot read again, and end the whole
//! program. Here they write into more room, and when that is of no use, tree-sitter hears that nothing is open. The rest of
//! such a text may get wrong colors.

#![allow(unsafe_code, reason = "the scanners are written in C")]

use std::ffi::{c_char, c_uint, c_void};
use std::mem::MaybeUninit;
use std::sync::OnceLock;

use tree_sitter::Language;

/// What tree-sitter has room for: `TREE_SITTER_SERIALIZATION_BUFFER_SIZE`.
const MOST: usize = 1024;
/// The scanners look at [`MOST`] themselves before each part, and are wrong by a few bytes.
const ROOM: usize = 4 * MOST;

type Serialize = unsafe extern "C" fn(*mut c_void, *mut c_char) -> c_uint;

/// `TSLanguage` of tree-sitter for its versions 14 and 15, which every compiled language has. Only `serialize` is used, and
/// the rest is there so that all of it stands in its place.
#[repr(C)]
#[derive(Clone, Copy)]
struct Grammar {
    version: u32,
    counts: [u32; 8],
    longest_alias: u16,
    tables: [*const c_void; 13],
    lexers: [*const c_void; 2],
    keyword: u16,
    /// Of the scanner: its states and signs, and how it is made, ended, and asked for the next sign.
    scanner: [*const c_void; 5],
    serialize: Option<Serialize>,
    deserialize: *const c_void,
    primary_states: *const c_void,
}

/// The same in version 15, which has more at the end. An older one has nothing there, and nobody looks for it.
#[repr(C)]
struct Whole {
    grammar: Grammar,
    more: [usize; 7],
}

// SAFETY: What the pointers lead to is constant, in the program itself, and stays there until its end.
unsafe impl Send for Whole {}
// SAFETY: As above.
unsafe impl Sync for Whole {}

struct Guard {
    name: &'static str,
    serialize: Serialize,
    original: OnceLock<Serialize>,
    /// Can the scanner read this again?
    is_readable: fn(&[u8]) -> bool,
    whole: OnceLock<Whole>,
}

const fn guard(name: &'static str, serialize: Serialize, is_readable: fn(&[u8]) -> bool) -> Guard {
    Guard { name, serialize, original: OnceLock::new(), is_readable, whole: OnceLock::new() }
}

static GUARDS: [Guard; 4] = [
    guard("yaml", serialize::<0>, |_| true),
    guard("bash", serialize::<1>, |_| true),
    guard("ruby", serialize::<2>, is_readable_ruby),
    // It ends the program when there is no more room for one string in another, before it writes anything.
    guard("kotlin", serialize::<3>, |state| state.len() + 2 < MOST),
];

/// Ruby writes only the last byte of the length of a word, and finds out afterwards that it does not fit.
fn is_readable_ruby(state: &[u8]) -> bool {
    let words = || {
        let (literals, rest) = state.split_first()?;
        let (words, mut rest) = rest.get(usize::from(*literals) * 5..)?.split_first()?;
        for _ in 0..*words {
            rest = rest.get(4 + usize::from(*rest.get(3)?)..)?;
        }
        Some(rest.is_empty())
    };
    state.is_empty() || words() == Some(true)
}

/// Stands in for the function of the scanner with this number.
///
/// # Safety
///
/// Tree-sitter calls it with the scanner that the language itself has made, and with room for [`MOST`] bytes.
unsafe extern "C" fn serialize<const AT: usize>(scanner: *mut c_void, out: *mut c_char) -> c_uint {
    let guard = &GUARDS[AT];
    let Some(original) = guard.original.get() else { return 0 };
    let mut room = MaybeUninit::<[u64; ROOM / 8]>::uninit();
    // SAFETY: It is the function that belongs to this scanner. None of the four writes more than a few bytes after `MOST` in
    // the versions that `Cargo.lock` names.
    let length = unsafe { original(scanner, room.as_mut_ptr().cast()) };
    let size = length as usize;
    if size > MOST {
        return 0;
    }
    // SAFETY: The scanner has written that many bytes at the beginning, and any bytes are valid.
    let state = unsafe { std::slice::from_raw_parts(room.as_ptr().cast::<u8>(), size) };
    if !(guard.is_readable)(state) {
        return 0;
    }
    // SAFETY: `out` has room for `MOST` bytes, and is not the room of this function.
    unsafe { std::ptr::copy_nonoverlapping(state.as_ptr(), out.cast(), size) };
    length
}

/// Languages that must not be used as they are.
pub(crate) fn names() -> impl Iterator<Item = &'static str> {
    GUARDS.iter().map(|guard| guard.name)
}

/// The same language with a scanner that cannot end the program. None when nobody knows how to do that: then its texts have
/// to stay plain.
pub(crate) fn guarded(name: &str, language: &Language) -> Option<Language> {
    let guard = GUARDS.iter().find(|guard| guard.name == name)?;
    if !matches!(language.abi_version(), 14 | 15) {
        return None;
    }
    let raw = language.clone().into_raw();
    if !guard.whole.get().is_some_and(|whole| std::ptr::eq(raw.cast(), whole)) {
        // SAFETY: A language of version 14 or 15 begins with these fields.
        let grammar = unsafe { *raw.cast::<Grammar>() };
        let original = *guard.original.get_or_init(|| grammar.serialize.unwrap_or(guard.serialize));
        // Another library for the same language has another scanner.
        if grammar.serialize.is_none_or(|own| !std::ptr::fn_addr_eq(own, original)) {
            return None;
        }
        guard.whole.get_or_init(|| {
            let more = if grammar.version == 15 {
                // SAFETY: Version 15 has these after the others.
                unsafe { raw.cast::<Whole>().read().more }
            } else {
                [0; 7]
            };
            Whole { grammar: Grammar { serialize: Some(guard.serialize), ..grammar }, more }
        });
    }
    let whole = std::ptr::from_ref(guard.whole.get()?);
    // SAFETY: It has all that a language has, and is never dropped. Tree-sitter counts nobody who uses a language that is part
    // of the program, and changes nothing in it.
    Some(unsafe { Language::from_raw(whole.cast()) })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::nothing(&[], true)]
    #[case::string_and_a_word(&[1, 0, b'(', b')', 1, 1, 1, 0, 1, 1, 2, b'O', b'K'], true)]
    #[case::length_that_lost_a_byte(&[&[0, 1, 0, 1, 1, 2][..], &[b'A'; 258]].concat(), false)]
    #[case::string_that_is_cut_off(&[2, 0, b'(', b')'], false)]
    #[case::word_that_is_cut_off(&[0, 1, 0, 1, 1, 9, b'A'], false)]
    fn given_what_is_open_in_ruby_when_it_does_not_come_back_whole_then_that_is_known(
        #[case] state: &[u8],
        #[case] expected: bool,
    ) {
        // Given
        let state = state.to_vec();

        // When
        let is_readable = is_readable_ruby(&state);

        // Then
        assert_eq!(is_readable, expected);
    }

    #[rstest]
    #[case::itself("yaml", "yaml", true)]
    #[case::other_library("yaml", "ruby", false)]
    #[case::nobody_knows_it("json", "json", false)]
    fn given_library_when_guarding_it_then_only_the_known_one_is_used(
        #[case] name: &str,
        #[case] library: &str,
        #[case] expected: bool,
    ) {
        // Given
        crate::syntax::prepare();
        let known = gpui_component::highlighter::LanguageRegistry::singleton().language(library).unwrap();

        // When
        let guarded = guarded(name, &known.language.unwrap());

        // Then
        assert_eq!(guarded.is_some(), expected);
    }
}
