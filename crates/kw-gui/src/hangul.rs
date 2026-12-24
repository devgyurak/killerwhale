//! Korean letters put together to syllables, for input methods that hand them over one by one.

const LEADS: &str = "ㄱㄲㄴㄷㄸㄹㅁㅂㅃㅅㅆㅇㅈㅉㅊㅋㅌㅍㅎ";
const VOWELS: &str = "ㅏㅐㅑㅒㅓㅔㅕㅖㅗㅘㅙㅚㅛㅜㅝㅞㅟㅠㅡㅢㅣ";
/// The first place means that there is none.
const TAILS: &str = " ㄱㄲㄳㄴㄵㄶㄷㄹㄺㄻㄼㄽㄾㄿㅀㅁㅂㅄㅅㅆㅇㅈㅊㅋㅌㅍㅎ";
/// Two letters, and the one they become.
const PAIRS: [&str; 18] = [
    "ㅗㅏㅘ",
    "ㅗㅐㅙ",
    "ㅗㅣㅚ",
    "ㅜㅓㅝ",
    "ㅜㅔㅞ",
    "ㅜㅣㅟ",
    "ㅡㅣㅢ",
    "ㄱㅅㄳ",
    "ㄴㅈㄵ",
    "ㄴㅎㄶ",
    "ㄹㄱㄺ",
    "ㄹㅁㄻ",
    "ㄹㅂㄼ",
    "ㄹㅅㄽ",
    "ㄹㅌㄾ",
    "ㄹㅍㄿ",
    "ㄹㅎㅀ",
    "ㅂㅅㅄ",
];
const FIRST: u32 = 0xac00;
const SYLLABLES: u32 = 19 * 21 * 28;

pub fn is_letter(letter: char) -> bool {
    ('\u{3131}'..='\u{3163}').contains(&letter)
}

pub fn is_korean(letter: char) -> bool {
    is_letter(letter) || (FIRST..FIRST + SYLLABLES).contains(&u32::from(letter))
}

fn place(all: &str, letter: char) -> Option<u32> {
    all.chars().position(|own| own == letter).and_then(|at| u32::try_from(at).ok())
}

fn at(all: &str, place: u32) -> Option<char> {
    all.chars().nth(usize::try_from(place).ok()?)
}

fn syllable(lead: char, vowel: char, tail: char) -> Option<char> {
    let (lead, vowel, tail) = (place(LEADS, lead)?, place(VOWELS, vowel)?, place(TAILS, tail)?);
    char::from_u32(FIRST + (lead * 21 + vowel) * 28 + tail)
}

/// Lead, vowel, and tail. The tail is a space when there is none.
fn parts(syllable: char) -> Option<(char, char, char)> {
    let place = u32::from(syllable).checked_sub(FIRST).filter(|place| *place < SYLLABLES)?;
    Some((at(LEADS, place / 28 / 21)?, at(VOWELS, place / 28 % 21)?, at(TAILS, place % 28)?))
}

fn joined(first: char, second: char) -> Option<char> {
    PAIRS.iter().find(|pair| pair.starts_with(first) && pair.chars().nth(1) == Some(second))?.chars().nth(2)
}

fn split(letter: char) -> Option<(char, char)> {
    let mut pair = PAIRS.iter().find(|pair| pair.ends_with(letter))?.chars();
    Some((pair.next()?, pair.next()?))
}

/// The letter that comes after this one or this syllable. Returns what is finished with it, if anything, and what may
/// still change. None when the two stay apart.
pub fn add(last: char, letter: char) -> Option<(Option<char>, char)> {
    let Some((lead, vowel, tail)) = parts(last) else {
        let whole = syllable(last, letter, ' ');
        return whole.or_else(|| joined(last, letter).filter(|_| place(VOWELS, last).is_some())).map(|new| (None, new));
    };
    if place(VOWELS, letter).is_none() {
        let tail = if tail == ' ' { Some(letter) } else { joined(tail, letter) };
        return Some((None, syllable(lead, vowel, tail?)?));
    }
    if tail == ' ' {
        return Some((None, syllable(lead, joined(vowel, letter)?, ' ')?));
    }
    // What closed the last syllable, or the second half of it, opens the next one.
    let (stays, moves) = split(tail).unwrap_or((' ', tail));
    Some((Some(syllable(lead, vowel, stays)?), syllable(moves, letter, ' ')?))
}

/// Without the letter that came last.
pub fn take_back(last: char) -> Option<char> {
    let Some((lead, vowel, tail)) = parts(last) else { return split(last).map(|(first, _)| first) };
    if tail != ' ' {
        return syllable(lead, vowel, split(tail).map_or(' ', |(first, _)| first));
    }
    split(vowel).map_or(Some(lead), |(first, _)| syllable(lead, first, ' '))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn write(letters: &str) -> String {
        letters.chars().fold(String::new(), |mut text, letter| {
            match text.chars().last().and_then(|last| add(last, letter)) {
                Some((done, new)) => {
                    text.pop();
                    text.extend(done.into_iter().chain([new]));
                }
                None => text.push(letter),
            }
            text
        })
    }

    #[rstest]
    #[case::closed("ㄱㅏㄱ", "각")]
    #[case::moves_on("ㅎㅏㄴㄱㅡㄹㅇㅣ", "한글이")]
    #[case::tail_opens_the_next("ㄱㅏㄱㅏ", "가가")]
    #[case::half_of_a_tail_opens_the_next("ㅇㅓㅂㅅㅇㅓㅇㅣㄹㄱㅓ", "없어일거")]
    #[case::both_halves("ㄷㅏㄹㄱㅣ", "달기")]
    #[case::vowel_of_two("ㅇㅗㅏㅅㄷㅏ", "왓다")]
    #[case::double_consonant("ㅃㅏㄸ", "빠ㄸ")]
    #[case::laughing("ㅋㅋㅋ", "ㅋㅋㅋ")]
    #[case::crying("ㅠㅠ", "ㅠㅠ")]
    fn given_letters_one_by_one_when_putting_them_together_then_they_are_syllables(
        #[case] letters: &str,
        #[case] expected: &str,
    ) {
        // Given
        let letters = letters.to_owned();

        // When
        let text = write(&letters);

        // Then
        assert_eq!(text, expected);
    }

    #[test]
    fn given_syllable_when_taking_back_letters_then_they_go_one_by_one() {
        // Given
        let last = '\u{c653}';

        // When
        let all: String = std::iter::successors(Some(last), |last| take_back(*last)).collect();

        // Then
        assert_eq!(all, "왓와오ㅇ");
    }
}
