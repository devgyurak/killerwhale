//! Makes the libraries for some languages safe for every text.
//!
//! After each sign, tree-sitter asks the scanner of a language what is open, such as parts of YAML inside of each other, and
//! has room for 1024 bytes. Four scanners write more than that, or something that they cannot read again, and end the whole
//! program. Here they write into more room, and when that is of no use, tree-sitter hears that nothing is open. The rest of
//! such a text may get wrong colors. Each time that the scanner of Bash is told what is open, a new one takes its place,
//! because it keeps some of what it had before. The other three forget all of it.

#![allow(unsafe_code, reason = "the scanners are written in C")]

use std::ffi::{c_char, c_uint, c_void};
use std::mem::MaybeUninit;
use std::sync::OnceLock;

use tree_sitter::Language;

/// What tree-sitter has room for: `TREE_SITTER_SERIALIZATION_BUFFER_SIZE`.
const MOST: usize = 1024;
/// The scanners look at [`MOST`] themselves before each part, and are wrong by a few bytes.
const ROOM: usize = 4 * MOST;

type Create = unsafe extern "C" fn() -> *mut c_void;
type Destroy = unsafe extern "C" fn(*mut c_void);
/// With the text at its place and what may come next.
type Scan = unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_void) -> bool;
type Serialize = unsafe extern "C" fn(*mut c_void, *mut c_char) -> c_uint;
type Deserialize = unsafe extern "C" fn(*mut c_void, *const c_char, c_uint);

/// What a language does with its scanner.
#[repr(C)]
#[derive(Clone, Copy)]
struct Calls {
    create: Option<Create>,
    destroy: Option<Destroy>,
    scan: Option<Scan>,
    serialize: Option<Serialize>,
    deserialize: Option<Deserialize>,
}

/// The same, when nothing is missing.
#[derive(Clone, Copy)]
struct Original {
    create: Create,
    destroy: Destroy,
    scan: Scan,
    serialize: Serialize,
    deserialize: Deserialize,
}

impl Calls {
    fn all(self) -> Option<Original> {
        Some(Original {
            create: self.create?,
            destroy: self.destroy?,
            scan: self.scan?,
            serialize: self.serialize?,
            deserialize: self.deserialize?,
        })
    }
}

/// Tree-sitter has this in place of the scanner itself, which can then be made anew.
struct Held {
    scanner: *mut c_void,
}

/// `TSLanguage` of tree-sitter for its versions 14 and 15, which every compiled language has. Only `calls` is used, and the
/// rest is there so that all of it stands in its place.
#[repr(C)]
#[derive(Clone, Copy)]
struct Grammar {
    version: u32,
    counts: [u32; 8],
    longest_alias: u16,
    tables: [*const c_void; 13],
    lexers: [*const c_void; 2],
    keyword: u16,
    /// States and signs of the scanner.
    scanner: [*const c_void; 2],
    calls: Calls,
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
    calls: Calls,
    original: OnceLock<Original>,
    /// Can the scanner read this again?
    is_readable: fn(&[u8]) -> bool,
    /// Does it keep some of what was open before when it is told what is open now?
    remembers: bool,
    whole: OnceLock<Whole>,
}

const fn guard<const AT: usize>(name: &'static str, remembers: bool, is_readable: fn(&[u8]) -> bool) -> Guard {
    let calls = Calls {
        create: Some(create::<AT>),
        destroy: Some(destroy::<AT>),
        scan: Some(scan::<AT>),
        serialize: Some(serialize::<AT>),
        deserialize: Some(deserialize::<AT>),
    };
    Guard { name, calls, original: OnceLock::new(), is_readable, remembers, whole: OnceLock::new() }
}

static GUARDS: [Guard; 4] = [
    guard::<0>("yaml", false, |_| true),
    guard::<1>("bash", true, |_| true),
    guard::<2>("ruby", false, is_readable_ruby),
    // It ends the program when there is no more room for one string in another, before it writes anything.
    guard::<3>("kotlin", false, |state| state.len() + 2 < MOST),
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

/// These stand in for the functions of the scanner with this number. Null when the scanner cannot be made, as with those of
/// the languages themselves.
///
/// # Safety
///
/// Tree-sitter calls all of them for a language of [`guarded`], one at a time for each scanner.
unsafe extern "C" fn create<const AT: usize>() -> *mut c_void {
    let Some(original) = GUARDS[AT].original.get() else { return std::ptr::null_mut() };
    // SAFETY: It asks for nothing.
    let scanner = unsafe { (original.create)() };
    Box::into_raw(Box::new(Held { scanner })).cast()
}

/// # Safety
///
/// `held` comes from [`create`] with the same number, and nobody uses it afterwards.
unsafe extern "C" fn destroy<const AT: usize>(held: *mut c_void) {
    let Some(original) = GUARDS[AT].original.get() else { return };
    if held.is_null() {
        return;
    }
    // SAFETY: `create` has made it, and this is its only end.
    let held = unsafe { Box::from_raw(held.cast::<Held>()) };
    // SAFETY: The scanner is from the same language, and has not ended yet.
    unsafe { (original.destroy)(held.scanner) };
}

/// # Safety
///
/// `held` comes from [`create`] with the same number. The others are what the scanner itself would get.
unsafe extern "C" fn scan<const AT: usize>(held: *mut c_void, text: *mut c_void, next: *const c_void) -> bool {
    let Some(original) = GUARDS[AT].original.get() else { return false };
    // SAFETY: `create` has made it, and nobody else has it now.
    let Some(held) = (unsafe { held.cast::<Held>().as_mut() }) else { return false };
    // SAFETY: Everything is what tree-sitter has for this scanner.
    unsafe { (original.scan)(held.scanner, text, next) }
}

/// # Safety
///
/// `held` comes from [`create`] with the same number, and `out` has room for [`MOST`] bytes.
unsafe extern "C" fn serialize<const AT: usize>(held: *mut c_void, out: *mut c_char) -> c_uint {
    let guard = &GUARDS[AT];
    let Some(original) = guard.original.get() else { return 0 };
    // SAFETY: `create` has made it, and nobody else has it now.
    let Some(held) = (unsafe { held.cast::<Held>().as_mut() }) else { return 0 };
    let mut room = MaybeUninit::<[u64; ROOM / 8]>::uninit();
    // SAFETY: It is the function that belongs to this scanner. None of the four writes more than a few bytes after `MOST` in
    // the versions that `Cargo.lock` names.
    let length = unsafe { (original.serialize)(held.scanner, room.as_mut_ptr().cast()) };
    let size = length as usize;
    // SAFETY: The scanner has written that many bytes at the beginning, and any bytes are valid.
    let state = (size <= MOST).then(|| unsafe { std::slice::from_raw_parts(room.as_ptr().cast::<u8>(), size) });
    let Some(state) = state.filter(|state| (guard.is_readable)(state)) else { return 0 };
    // SAFETY: `out` has room for `MOST` bytes, and is not the room of this function.
    unsafe { std::ptr::copy_nonoverlapping(state.as_ptr(), out.cast(), size) };
    length
}

/// # Safety
///
/// `held` comes from [`create`] with the same number, and `state` has that many bytes from [`serialize`].
unsafe extern "C" fn deserialize<const AT: usize>(held: *mut c_void, state: *const c_char, length: c_uint) {
    let guard = &GUARDS[AT];
    let Some(original) = guard.original.get() else { return };
    // SAFETY: `create` has made it, and nobody else has it now.
    let Some(held) = (unsafe { held.cast::<Held>().as_mut() }) else { return };
    if guard.remembers {
        // SAFETY: The old one is from this language and ends here, and the new one takes its place.
        held.scanner = unsafe {
            (original.destroy)(held.scanner);
            (original.create)()
        };
    }
    // SAFETY: The bytes are from a scanner of the same language, which could read them again.
    unsafe { (original.deserialize)(held.scanner, state, length) };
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
        let own = grammar.calls.all()?;
        let original = guard.original.get_or_init(|| own);
        // Another library for the same language has another scanner.
        if !std::ptr::fn_addr_eq(own.serialize, original.serialize) {
            return None;
        }
        guard.whole.get_or_init(|| {
            let more = if grammar.version == 15 {
                // SAFETY: Version 15 has these after the others.
                unsafe { raw.cast::<Whole>().read().more }
            } else {
                [0; 7]
            };
            Whole { grammar: Grammar { calls: guard.calls, ..grammar }, more }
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

    /// As many texts as that of Bash can have open: none of them has begun, and all end with `A`.
    fn open_in_bash(count: u8) -> Vec<u8> {
        [&[0, 0, 0, count][..], &[0, 0, 0, 1, 0, 0, 0, b'A'].repeat(usize::from(count))].concat()
    }

    /// What the scanner of Bash tells after it has read each of these states.
    fn told_by_bash(states: &[Vec<u8>]) -> Vec<Vec<u8>> {
        crate::syntax::prepare();
        // SAFETY: `prepare` has read the language, and everything is called as tree-sitter does, by one thread.
        unsafe {
            let held = create::<1>();
            let told = states.iter().map(|state| {
                deserialize::<1>(held, state.as_ptr().cast(), c_uint::try_from(state.len()).unwrap());
                let mut out = vec![0_u8; MOST];
                let length = serialize::<1>(held, out.as_mut_ptr().cast());
                out.truncate(length as usize);
                out
            });
            let told = told.collect();
            destroy::<1>(held);
            told
        }
    }

    #[rstest]
    #[case::nothing_after_too_much(&[200, 0], &[0, 0])]
    #[case::nothing_after_another_state(&[200, 2, 0], &[0, 2, 0])]
    #[case::less_than_before(&[5, 2], &[5, 2])]
    fn given_scanner_that_had_more_open_when_it_is_told_what_is_open_then_it_has_only_that(
        #[case] counts: &[u8],
        #[case] expected: &[u8],
    ) {
        // Given
        let states: Vec<_> = counts.iter().map(|count| open_in_bash(*count)).collect();

        // When
        let told = told_by_bash(&states);

        // Then
        let told: Vec<_> = told.iter().map(|state| state.get(3).copied().unwrap_or_default()).collect();
        assert_eq!(told, expected);
    }

    #[test]
    fn given_scanner_that_is_told_that_nothing_is_open_when_asking_it_then_it_is_like_a_new_one() {
        // Given
        let states = [open_in_bash(200), Vec::new(), open_in_bash(2), Vec::new()];

        // When
        let told = told_by_bash(&states);

        // Then
        assert_eq!(told, [Vec::new(), open_in_bash(0), open_in_bash(2), open_in_bash(0)]);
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
