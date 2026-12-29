//! Shortcuts: how they are written, which one a command has, and when two get in each other's way.
//!
//! What counts is as in Orca (`src/shared/keybindings/`): shortcuts of the user take the place of the usual ones, an
//! empty list takes them away, and those of the user that conflict are left out together.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

/// Keys together, such as `cmd+shift+t`. On Linux, `cmd` is the key with the logo.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Shortcut {
    pub cmd: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// As GPUI calls it: a letter, a sign, or a name such as `enter`.
    pub key: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("{}", t!("use a shortcut like cmd+k or ctrl+shift+p"))]
    Unknown,
    #[error("{}", t!("press a key, not only cmd, ctrl, alt, or shift"))]
    NoKey,
    #[error("{}", t!("use at least one of cmd, ctrl, and alt"))]
    NoModifier,
    #[error("{}", t!("use a number from 1 to 9 with cmd, ctrl, or alt, like cmd+1"))]
    NoNumber,
    #[error("{}", t!("fields for text need it themselves"))]
    ForText,
}

/// The system the shortcuts are for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyboard {
    Mac,
    Other,
}

const NAMES: [&str; 14] = [
    "enter",
    "escape",
    "space",
    "tab",
    "backspace",
    "delete",
    "insert",
    "home",
    "end",
    "pageup",
    "pagedown",
    "up",
    "down",
    "left",
];

fn key_named(name: &str) -> Option<String> {
    let known = match name {
        "return" => "enter",
        "esc" => "escape",
        "del" => "delete",
        "ins" => "insert",
        "arrowup" => "up",
        "arrowdown" => "down",
        "arrowleft" => "left",
        "arrowright" => "right",
        "plus" => "+",
        "minus" => "-",
        "comma" => ",",
        "period" => ".",
        "slash" => "/",
        other => other,
    };
    let mut letters = known.chars();
    let is_one = letters.next().is_some_and(|c| !c.is_whitespace() && !c.is_control()) && letters.next().is_none();
    let is_function =
        || known.strip_prefix('f').and_then(|n| n.parse::<u8>().ok()).is_some_and(|n| (1..=24).contains(&n));
    (is_one || known == "right" || NAMES.contains(&known) || is_function()).then(|| known.to_owned())
}

impl FromStr for Shortcut {
    type Err = Refusal;

    fn from_str(text: &str) -> Result<Self, Refusal> {
        let text = text.trim().to_lowercase();
        // The last plus is the key itself when another one stands before it.
        let (modifiers, key) = match text.strip_suffix('+') {
            Some("") => ("", "+"),
            Some(rest) => (rest.strip_suffix('+').ok_or(Refusal::NoKey)?, "+"),
            None => text.rsplit_once('+').unwrap_or(("", &text)),
        };
        let mut new = Self { cmd: false, ctrl: false, alt: false, shift: false, key: String::new() };
        for name in modifiers.split('+').map(str::trim).filter(|_| !modifiers.is_empty()) {
            *new.modifier(name).ok_or(Refusal::Unknown)? = true;
        }
        let key = key.trim();
        if new.modifier(key).is_some() {
            return Err(Refusal::NoKey);
        }
        new.key = key_named(key).ok_or(Refusal::Unknown)?;
        Ok(new)
    }
}

impl fmt::Display for Shortcut {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (is_held, name) in [(self.cmd, "cmd"), (self.ctrl, "ctrl"), (self.alt, "alt"), (self.shift, "shift")] {
            if is_held {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.key)
    }
}

impl Shortcut {
    fn modifier(&mut self, name: &str) -> Option<&mut bool> {
        match name {
            "cmd" | "command" | "meta" | "super" | "win" | "\u{2318}" => Some(&mut self.cmd),
            "ctrl" | "control" | "\u{2303}" => Some(&mut self.ctrl),
            "alt" | "option" | "opt" | "\u{2325}" => Some(&mut self.alt),
            "shift" | "\u{21e7}" => Some(&mut self.shift),
            _ => None,
        }
    }

    fn is_number(&self) -> bool {
        matches!(self.key.as_bytes(), [b'1'..=b'9'])
    }

    /// Does it write or change text in a field? After `text-input-shortcut-policy.ts` of Orca.
    fn is_for_text(&self, keyboard: Keyboard) -> bool {
        let Self { cmd, ctrl, alt, shift, key } = self;
        let is_mac = keyboard == Keyboard::Mac;
        let main = if is_mac { *cmd } else { *ctrl };
        // Option writes a sign with nearly every key, and on some keyboards such as `@` or `{` only that way.
        let writes = is_mac && *alt && !cmd && !ctrl && key.chars().count() == 1;
        let moves = ["left", "right", "up", "down", "home", "end", "backspace", "delete"].contains(&key.as_str());
        let edits = main && !alt && (["a", "c", "v", "x", "z"].contains(&key.as_str()) || key == "y" && !shift);
        // Those of Emacs, which every field of macOS has.
        let is_old = is_mac && *ctrl && !cmd && !alt && key.len() == 1 && "abdefhknoptvy".contains(key.as_str());
        writes || moves || edits || is_old || !is_mac && key == "insert"
    }

    /// The same keys for the number of a worktree or tab.
    #[must_use]
    pub fn with_number(&self, number: usize) -> Self {
        Self { key: number.to_string(), ..self.clone() }
    }
}

/// Problems that are named.
const MOST_PROBLEMS: usize = 20;

/// Where a shortcut counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Everywhere,
    /// While a terminal has the keyboard.
    Terminal,
    /// While somebody looks for text in a terminal.
    Finding,
    Editor,
    Review,
}

impl Scope {
    fn overlaps(self, other: Self) -> bool {
        let looks_through = |scope| matches!(scope, Self::Terminal | Self::Finding);
        // The field that looks through a terminal is a part of it.
        self == other
            || self == Self::Everywhere
            || other == Self::Everywhere
            || looks_through(self) && looks_through(other)
    }
}

/// A command that can have shortcuts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Keyed {
    pub id: &'static str,
    pub scope: Scope,
    pub usual: Vec<Shortcut>,
    /// Its shortcut ends with 1 and stands for all numbers up to 9.
    pub is_numbered: bool,
    /// It came later than the shortcuts that users have chosen for others, so it does not take them away.
    pub yields: bool,
}

impl Keyed {
    /// May it have this one? Whoever types must get their letters.
    pub fn check(&self, shortcut: &Shortcut) -> Result<Shortcut, Refusal> {
        let Shortcut { cmd, ctrl, alt, shift, key } = shortcut;
        let is_function = key.len() > 1 && key.starts_with('f');
        // Programs in a terminal use these keys themselves.
        let has_own_keys = matches!(self.scope, Scope::Editor | Scope::Review | Scope::Finding);
        let is_paste = *shift && key == "insert";
        if self.is_numbered {
            return if shortcut.is_number() && (*cmd || *ctrl || *alt) {
                Ok(shortcut.with_number(1))
            } else {
                Err(Refusal::NoNumber)
            };
        }
        if *cmd || *ctrl || *alt || is_paste || is_function && has_own_keys {
            Ok(shortcut.clone())
        } else {
            Err(Refusal::NoModifier)
        }
    }

    fn takes(&self, own: &Shortcut, other: &Self, theirs: &Shortcut) -> bool {
        if self.is_numbered && theirs.is_number() || other.is_numbered && own.is_number() {
            return own.with_number(1) == theirs.with_number(1);
        }
        own == theirs
    }

    /// Do both have it from the beginning, because the narrower place comes first?
    fn shares(&self, own: &Shortcut, other: &Self) -> bool {
        self.scope != other.scope && self.usual.contains(own) && other.usual.contains(own)
    }
}

/// May the user give this shortcut to a command? What a command has from the beginning was looked at before.
pub fn allowed(all: &[Keyed], command: &Keyed, new: &Shortcut, keyboard: Keyboard) -> Result<Shortcut, Refusal> {
    let new = command.check(new)?;
    let is_usual = all.iter().any(|known| known.usual.contains(&new));
    // Programs in a terminal are typed into as well, and need them to stop or to paste.
    if !is_usual && new.is_for_text(keyboard) {
        return Err(Refusal::ForText);
    }
    Ok(new)
}

pub type Effective = BTreeMap<&'static str, Vec<Shortcut>>;

/// Other commands that this shortcut would get in the way of.
pub fn conflicts<'a>(all: &'a [Keyed], now: &Effective, command: &Keyed, shortcut: &Shortcut) -> Vec<&'a Keyed> {
    let is_hit = |other: &&Keyed| {
        let theirs = now.get(other.id).into_iter().flatten();
        other.id != command.id
            && command.scope.overlaps(other.scope)
            && !command.shares(shortcut, other)
            && theirs.into_iter().any(|theirs| command.takes(shortcut, other, theirs))
    };
    all.iter().filter(is_hit).collect()
}

/// The shortcuts that count, and what is wrong with those the user has chosen.
pub fn effective(
    all: &[Keyed],
    chosen: &BTreeMap<String, Vec<String>>,
    keyboard: Keyboard,
) -> (Effective, Vec<String>) {
    let mut now: Effective = all.iter().map(|command| (command.id, command.usual.clone())).collect();
    let (mut own, mut problems) = (BTreeSet::new(), Vec::new());
    for (id, wanted) in chosen {
        let Some(command) = all.iter().find(|command| command.id == id) else {
            problems.push(t!("there is no command {id}", id = id));
            continue;
        };
        let read = |text: &String| {
            text.parse()
                .and_then(|new| allowed(all, command, &new, keyboard))
                .map_err(|why| t!("{id} cannot have {keys}: {why}", id = id, keys = text, why = why))
        };
        match wanted.iter().map(read).collect::<Result<Vec<_>, _>>() {
            Ok(mut new) => {
                let mut known = BTreeSet::new();
                new.retain(|shortcut| known.insert(shortcut.clone()));
                now.insert(command.id, new);
                own.insert(command.id);
            }
            Err(why) => problems.push(why),
        }
    }
    problems.truncate(MOST_PROBLEMS);
    // One that gets its usual shortcuts back can be in the way of the next, and leaves its own to a late one again.
    loop {
        for late in all.iter().filter(|command| command.yields && !own.contains(command.id)) {
            let is_free = |usual: &Shortcut| {
                let is_theirs = |other: &&Keyed| own.contains(other.id);
                !conflicts(all, &now, late, usual).iter().any(is_theirs)
            };
            let left = late.usual.iter().filter(|usual| is_free(usual)).cloned().collect();
            now.insert(late.id, left);
        }
        let is_in_the_way = |command: &&Keyed| {
            let mine = now.get(command.id).into_iter().flatten();
            own.contains(command.id) && mine.into_iter().any(|own| !conflicts(all, &now, command, own).is_empty())
        };
        let bad: Vec<_> = all.iter().filter(is_in_the_way).collect();
        if bad.is_empty() {
            return (now, problems);
        }
        let names = bad.iter().map(|command| command.id).collect::<Vec<_>>().join(", ");
        problems.push(t!("these shortcuts conflict and do not count: {names}", names = names));
        for command in bad {
            own.remove(command.id);
            now.insert(command.id, command.usual.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn keyed(id: &'static str, scope: Scope, usual: &[&str]) -> Keyed {
        let usual = usual.iter().map(|text| text.parse().unwrap()).collect();
        Keyed { id, scope, usual, is_numbered: false, yields: false }
    }

    fn all() -> Vec<Keyed> {
        vec![
            keyed("split", Scope::Everywhere, &["cmd+d"]),
            keyed("new", Scope::Everywhere, &["cmd+t"]),
            keyed("larger", Scope::Everywhere, &["cmd+="]),
            keyed("larger-letters", Scope::Terminal, &["cmd+="]),
            keyed("next-change", Scope::Review, &["f7"]),
            Keyed { is_numbered: true, ..keyed("worktree", Scope::Everywhere, &["cmd+1"]) },
        ]
    }

    /// Commands with their shortcuts, which are separated by spaces.
    fn chosen(entries: &[(&str, &str)]) -> BTreeMap<String, Vec<String>> {
        let own = |own: &str| own.split_whitespace().map(str::to_owned).collect();
        entries.iter().map(|(id, keys)| ((*id).to_owned(), own(keys))).collect()
    }

    #[rstest]
    #[case::order("Shift+Cmd+T", Ok("cmd+shift+t"))]
    #[case::other_names("option + control + Return", Ok("ctrl+alt+enter"))]
    #[case::plus("cmd++", Ok("cmd++"))]
    #[case::named_plus("cmd+plus", Ok("cmd++"))]
    #[case::minus("ctrl+-", Ok("ctrl+-"))]
    #[case::function("f12", Ok("f12"))]
    #[case::not_a_function("cmd+f25", Err(Refusal::Unknown))]
    #[case::not_latin("cmd+\u{e4}", Ok("cmd+\u{e4}"))]
    #[case::only_modifiers("cmd+shift", Err(Refusal::NoKey))]
    #[case::no_key("cmd+", Err(Refusal::NoKey))]
    #[case::two_keys("cmd+k+t", Err(Refusal::Unknown))]
    #[case::one_after_the_other("cmd+k cmd+t", Err(Refusal::Unknown))]
    #[case::nothing("", Err(Refusal::Unknown))]
    fn given_shortcut_as_somebody_writes_it_when_reading_it_then_it_has_one_form(
        #[case] text: &str,
        #[case] expected: Result<&str, Refusal>,
    ) {
        // Given
        let expected = expected.map(str::to_owned);

        // When
        let read = text.parse::<Shortcut>();

        // Then
        assert_eq!(read.map(|read| read.to_string()), expected);
    }

    #[rstest]
    #[case::letter("split", "d", "split cannot have d: use at least one of cmd, ctrl, and alt")]
    #[case::capital("split", "shift+d", "split cannot have shift+d: use at least one of cmd, ctrl, and alt")]
    #[case::of_programs("split", "f5", "split cannot have f5: use at least one of cmd, ctrl, and alt")]
    #[case::number(
        "worktree",
        "cmd+x",
        "worktree cannot have cmd+x: use a number from 1 to 9 with cmd, ctrl, or alt, like cmd+1"
    )]
    #[case::unknown("fly", "cmd+f", "there is no command fly")]
    fn given_shortcut_that_cannot_be_when_reading_then_the_usual_one_counts_and_the_reason_is_told(
        #[case] id: &str,
        #[case] text: &str,
        #[case] expected: &str,
    ) {
        // Given
        let chosen = chosen(&[(id, &format!("cmd+7 {text}")), ("new", "cmd+n")]);

        // When
        let (now, problems) = effective(&all(), &chosen, Keyboard::Mac);

        // Then
        let text = |id: &str| now[id].iter().map(ToString::to_string).collect::<Vec<_>>();
        assert_eq!(
            (text("split"), text("worktree"), text("new")),
            (vec!["cmd+d".into()], vec!["cmd+1".into()], vec!["cmd+n".into()])
        );
        assert_eq!(problems, [expected]);
    }

    #[test]
    fn given_shortcuts_of_the_user_when_reading_then_they_take_the_place_of_the_usual_ones() {
        // Given
        let chosen =
            chosen(&[("split", ""), ("new", "Cmd+D cmd+n cmd+d"), ("next-change", "shift+f7"), ("worktree", "ctrl+4")]);

        // When
        let (now, problems) = effective(&all(), &chosen, Keyboard::Mac);

        // Then
        let text = |id: &str| now[id].iter().map(ToString::to_string).collect::<Vec<_>>().join(" ");
        assert_eq!(["split", "new", "next-change", "worktree"].map(text), ["", "cmd+d cmd+n", "shift+f7", "ctrl+1"]);
        assert_eq!(problems, Vec::<String>::new());
    }

    #[rstest]
    #[case::with_a_usual_one(&[("new", "cmd+d")], "these shortcuts conflict and do not count: new")]
    #[case::with_each_other(
        &[("new", "cmd+e"), ("split", "cmd+e")],
        "these shortcuts conflict and do not count: split, new"
    )]
    #[case::with_a_number(&[("new", "cmd+7")], "these shortcuts conflict and do not count: new")]
    #[case::in_a_narrower_place(&[("next-change", "cmd+t")], "these shortcuts conflict and do not count: next-change")]
    fn given_shortcuts_that_conflict_when_reading_then_those_of_the_user_do_not_count(
        #[case] entries: &[(&str, &str)],
        #[case] expected: &str,
    ) {
        // Given
        let chosen = chosen(entries);

        // When
        let (now, problems) = effective(&all(), &chosen, Keyboard::Mac);

        // Then
        assert_eq!(now, effective(&all(), &BTreeMap::new(), Keyboard::Mac).0);
        assert_eq!(problems, [expected]);
    }

    #[test]
    fn given_command_that_came_later_when_the_user_has_its_shortcut_elsewhere_then_theirs_go_on() {
        // Given
        let all = [all(), vec![Keyed { yields: true, ..keyed("settings", Scope::Everywhere, &["cmd+,"]) }]].concat();
        let chosen = chosen(&[("split", "cmd+, cmd+alt+y")]);

        // When
        let (now, problems) = effective(&all, &chosen, Keyboard::Mac);

        // Then
        assert_eq!((now["split"].len(), now["settings"].len(), problems), (2, 0, vec![]));
    }

    #[test]
    fn given_command_that_came_later_when_who_has_its_shortcut_does_not_count_then_it_keeps_its_own() {
        // Given
        let all = [all(), vec![Keyed { yields: true, ..keyed("settings", Scope::Everywhere, &["cmd+,"]) }]].concat();
        let chosen = chosen(&[("split", "cmd+, cmd+=")]);

        // When
        let (now, problems) = effective(&all, &chosen, Keyboard::Mac);

        // Then
        assert_eq!(now, effective(&all, &BTreeMap::new(), Keyboard::Mac).0);
        assert_eq!(problems, ["these shortcuts conflict and do not count: split"]);
    }

    #[rstest]
    #[case::different_places(Scope::Terminal, Scope::Review, 0)]
    #[case::the_field_of_a_terminal(Scope::Terminal, Scope::Finding, 1)]
    #[case::the_same_place(Scope::Review, Scope::Review, 1)]
    #[case::everywhere(Scope::Editor, Scope::Everywhere, 1)]
    fn given_the_same_keys_in_two_places_when_reading_then_they_conflict_only_where_both_could_be_meant(
        #[case] one: Scope,
        #[case] other: Scope,
        #[case] expected: usize,
    ) {
        // Given
        let all = [keyed("one", one, &["cmd+j"]), keyed("other", other, &["cmd+k"])];

        // When
        let (_, problems) = effective(&all, &chosen(&[("one", "cmd+k")]), Keyboard::Mac);

        // Then
        assert_eq!(problems.len(), expected);
    }

    #[test]
    fn given_shortcut_both_have_from_the_beginning_when_adding_another_then_they_go_on_sharing_it() {
        // Given
        let chosen = chosen(&[("larger", "cmd+= cmd+l")]);

        // When
        let (now, problems) = effective(&all(), &chosen, Keyboard::Mac);

        // Then
        assert_eq!((now["larger"].len(), problems.len()), (2, 0));
    }

    #[test]
    fn given_command_in_the_way_of_one_that_fell_back_when_reading_then_it_falls_back_too() {
        // Given
        // `new` takes what `split` has left, and `split` cannot stay where it went.
        let chosen = chosen(&[("new", "cmd+d"), ("split", "cmd+=")]);

        // When
        let (now, problems) = effective(&all(), &chosen, Keyboard::Mac);

        // Then
        assert_eq!(now["split"], ["cmd+d".parse().unwrap()]);
        assert_eq!(now["new"], ["cmd+t".parse().unwrap()]);
        assert_eq!(problems.len(), 2);
    }

    #[rstest]
    #[case::undo("cmd+z", Keyboard::Mac, false)]
    #[case::undo_elsewhere("ctrl+z", Keyboard::Other, false)]
    #[case::no_undo_elsewhere("cmd+z", Keyboard::Other, true)]
    #[case::sign_of_a_german_keyboard("alt+l", Keyboard::Mac, false)]
    #[case::sign_with_shift("alt+shift+7", Keyboard::Mac, false)]
    #[case::alt_elsewhere("alt+l", Keyboard::Other, true)]
    #[case::begin_of_the_line("ctrl+a", Keyboard::Mac, false)]
    #[case::word_to_the_left("alt+left", Keyboard::Mac, false)]
    #[case::own_ones("cmd+shift+l", Keyboard::Mac, true)]
    fn given_keys_that_write_or_edit_when_choosing_them_then_whoever_types_keeps_them(
        #[case] text: &str,
        #[case] keyboard: Keyboard,
        #[case] expected: bool,
    ) {
        // Given
        let all = [keyed("one", Scope::Everywhere, &["cmd+k"]), keyed("two", Scope::Terminal, &["cmd+j"])];
        let shortcut: Shortcut = text.parse().unwrap();

        // When
        let may = [&all[0], &all[1]].map(|command| allowed(&all, command, &shortcut, keyboard).is_ok());

        // Then
        assert_eq!(may, [expected, expected]);
    }

    #[test]
    fn given_keys_for_text_that_a_command_has_from_the_beginning_when_giving_them_to_another_then_it_can_have_them() {
        // Given
        let all = [keyed("one", Scope::Everywhere, &["cmd+shift+down"]), keyed("two", Scope::Everywhere, &[])];

        // When
        let may = allowed(&all, &all[1], &"cmd+shift+down".parse().unwrap(), Keyboard::Mac);

        // Then
        assert!(may.is_ok());
    }
}
