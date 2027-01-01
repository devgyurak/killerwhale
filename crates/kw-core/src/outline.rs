//! The declarations of one file, nested as they are written, and ways to find one of them.

use std::collections::HashSet;
use std::ops::Range;
use std::path::Path;

/// The languages whose files have an outline. The same set as the class diagram, with TypeScript and its JSX form and
/// JavaScript kept apart because their grammars are not the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Java,
    Kotlin,
    CSharp,
    TypeScript,
    Tsx,
    JavaScript,
    Python,
    Cpp,
    Rust,
    Go,
    Swift,
    Php,
    Ruby,
}

impl Language {
    /// None for files whose language has no outline, such as Markdown or plain text.
    pub fn of(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_str()?;
        let (_, extension) = name.rsplit_once('.')?;
        let extension = extension.to_ascii_lowercase();
        let lower_name = name.to_ascii_lowercase();
        Some(match extension.as_str() {
            // Made from other files by a tool.
            "js" if lower_name.ends_with(".min.js") => return None,
            "js" | "jsx" | "mjs" | "cjs" => Self::JavaScript,
            "java" => Self::Java,
            // Build scripts of Gradle declare nothing of the program.
            "kt" => Self::Kotlin,
            "cs" => Self::CSharp,
            "ts" | "mts" | "cts" => Self::TypeScript,
            "tsx" => Self::Tsx,
            "py" | "pyi" | "pyw" => Self::Python,
            // C and the headers of C are read as C++, as the class diagram reads them.
            "c" | "h" | "hh" | "hpp" | "hxx" | "h++" | "cpp" | "cc" | "cxx" | "c++" | "ipp" | "inl" => Self::Cpp,
            "rs" => Self::Rust,
            "go" => Self::Go,
            "swift" => Self::Swift,
            "php" | "phtml" => Self::Php,
            "rb" | "rake" | "gemspec" => Self::Ruby,
            _ => return None,
        })
    }
}

/// What a declaration is, as the outline shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Function,
    Method,
    Class,
    Interface,
    Enum,
    Struct,
    Type,
    Module,
    Property,
    Constant,
    Variable,
}

/// One declaration. Lines count from 1, and letters from the beginning of the line in characters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    pub name: String,
    /// A fingerprint of the declaration heading without its body, to tell overloads apart.
    pub signature: String,
    pub kind: Kind,
    /// Where the name is, in lines and characters.
    pub line: u32,
    pub letter: u32,
    pub letters: u32,
    /// The whole declaration in bytes. The name is inside it.
    pub span: Range<usize>,
    /// Where the name begins, in bytes.
    pub at: usize,
    /// How many declarations are around it.
    pub depth: u32,
    /// The declaration around it, as a place in [`Outline::symbols`].
    pub parent: Option<usize>,
}

/// The declarations of a file in the order of the source, with their nesting.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Outline {
    pub symbols: Vec<Symbol>,
    /// Declarations left out because there were too many to keep.
    pub omitted: usize,
    /// Some of the text could not be parsed, so something may be missing here.
    pub has_errors: bool,
    /// Places of declarations whose identical twin was left out by the row limit.
    pub hidden_twins: Vec<usize>,
}

/// Enough declarations to look through, and fields fill whatever the others leave.
pub const MOST: usize = 500;

/// Which declaration is meant, without relying on its place in the file or its name alone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub kind: Kind,
    /// A fingerprint of the declaration heading, to tell overloads apart.
    pub signature: String,
    /// The declarations around it, from the outermost to its parent.
    pub path: Vec<(Kind, String)>,
    /// The byte where its name begins, to tell identical declarations on one line apart.
    pub at: usize,
    /// Where it was, to choose between several with the same path and signature.
    pub line: u32,
}

impl Outline {
    /// The chain of declarations that has this byte of the text, from the outermost to the innermost. Empty when the
    /// cursor is outside of every declaration.
    pub fn breadcrumb(&self, offset: usize) -> Vec<usize> {
        // All declarations start in source order. The last one that starts at or before the byte is the deepest
        // candidate; when it has ended, an earlier one that still contains the byte is around it.
        let mut at = self.symbols.partition_point(|symbol| symbol.span.start <= offset);
        while at > 0 {
            at -= 1;
            let symbol = &self.symbols[at];
            if symbol.span.start <= offset && offset < symbol.span.end {
                let mut chain = Vec::new();
                let mut here = Some(at);
                while let Some(index) = here {
                    chain.push(index);
                    here = self.symbols[index].parent;
                }
                chain.reverse();
                return chain;
            }
        }
        Vec::new()
    }

    /// Declarations whose names fit the query, best first. Without letters, all of them stay in source order.
    pub fn search(&self, query: &str) -> Vec<usize> {
        let all = self.symbols.iter().enumerate();
        if query.trim().is_empty() {
            return all.map(|(at, _)| at).collect();
        }
        let mut found: Vec<_> = all.filter_map(|(at, symbol)| Some((score(query, &symbol.name)?, at))).collect();
        found.sort_by_key(|(score, at)| (-score, *at));
        found.into_iter().map(|(_, at)| at).collect()
    }

    /// What tells one declaration from another that has the same name.
    pub fn identity(&self, index: usize) -> Option<Identity> {
        let symbol = self.symbols.get(index)?;
        Some(Identity {
            name: symbol.name.clone(),
            kind: symbol.kind,
            signature: symbol.signature.clone(),
            path: self.path_of(index),
            at: symbol.at,
            line: symbol.line,
        })
    }

    /// The declaration that [`Identity`] meant, also after the text changed around it. When several declarations
    /// still look alike, the nearest line is taken; an equal choice is not a match. The exact name byte tells
    /// identical declarations apart only in the outline the identity came from; use [`Self::find_after_change`] when
    /// the text may have changed.
    pub fn find(&self, wanted: &Identity) -> Option<usize> {
        let mut matches = Vec::new();
        let mut exact = None;
        for (at, symbol) in self.symbols.iter().enumerate() {
            if symbol.kind != wanted.kind || symbol.name != wanted.name || symbol.signature != wanted.signature {
                continue;
            }
            if self.path_of(at) == wanted.path {
                if symbol.at == wanted.at && symbol.line == wanted.line && exact.is_none() {
                    exact = Some(at);
                }
                matches.push(at);
            }
        }
        if let Some(at) = exact {
            return Some(at);
        }
        let mut best: Option<(u32, usize)> = None;
        let mut is_tied = false;
        for at in matches {
            let distance = self.symbols[at].line.abs_diff(wanted.line);
            match best {
                Some((near, _)) if distance > near => {}
                Some((near, _)) if distance == near => is_tied = true,
                _ => {
                    best = Some((distance, at));
                    is_tied = false;
                }
            }
        }
        if is_tied { None } else { best.map(|(_, at)| at) }
    }

    /// The declaration that [`Identity`] meant after the text changed. A declaration that cannot be told apart from
    /// another with the same path, kind, name, and signature is not chosen.
    pub fn find_after_change(&self, wanted: &Identity) -> Option<usize> {
        let mut found = None;
        for (at, symbol) in self.symbols.iter().enumerate() {
            if symbol.kind == wanted.kind
                && symbol.name == wanted.name
                && symbol.signature == wanted.signature
                && self.path_of(at) == wanted.path
            {
                if found.is_some() || self.hidden_twins.contains(&at) {
                    return None;
                }
                found = Some(at);
            }
        }
        found
    }

    /// The declarations around this one, from the outermost to its parent.
    pub fn ancestors(&self, index: usize) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut here = self.symbols.get(index).and_then(|symbol| symbol.parent);
        while let Some(at) = here {
            chain.push(at);
            here = self.symbols[at].parent;
        }
        chain.reverse();
        chain
    }

    fn path_of(&self, index: usize) -> Vec<(Kind, String)> {
        self.ancestors(index).into_iter().map(|at| (self.symbols[at].kind, self.symbols[at].name.clone())).collect()
    }
}

/// How well the letters fit, in their order. None when some are missing. More is better.
pub fn score(query: &str, text: &str) -> Option<i32> {
    let mut score = 0;
    let mut letters = text.chars().flat_map(char::to_lowercase);
    let (mut before, mut is_run) = (None::<char>, false);
    for wanted in query.chars().filter(|letter| !letter.is_whitespace()).flat_map(char::to_lowercase) {
        loop {
            let letter = letters.next()?;
            let starts_word = before.is_none_or(|before| !before.is_alphanumeric());
            before = Some(letter);
            if letter == wanted {
                score += 1 + if starts_word { 4 } else { 0 } + if is_run { 3 } else { 0 };
                is_run = true;
                break;
            }
            is_run = false;
        }
    }
    let length = i32::try_from(text.chars().count()).unwrap_or(i32::MAX).min(99);
    Some(score * 100 - length)
}

/// One declaration from a parser, before the outline puts them in place.
#[derive(Debug, Clone)]
pub struct Found {
    pub name: String,
    pub signature: String,
    pub kind: Kind,
    pub line: u32,
    pub letter: u32,
    pub letters: u32,
    pub span: Range<usize>,
    pub at: usize,
    /// Fields fill the room that other declarations leave, so that many fields cannot push functions out.
    pub is_field: bool,
}

/// What a declaration left out by the row limit would have been, for telling twins apart.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Hidden {
    pub kind: Kind,
    pub name: String,
    pub signature: String,
    pub path: Vec<(Kind, String)>,
}

/// Builds the nested outline from declarations that are in no special order. Keeps every declaration that is not a
/// field first, so that many fields cannot push functions out.
pub fn build(found: Vec<Found>, has_errors: bool) -> Outline {
    build_counted(found, 0, has_errors)
}

/// Builds the outline when the parser already left some declarations out. `omitted` is how many, in addition to those
/// cut here.
pub fn build_counted(found: Vec<Found>, already_omitted: usize, has_errors: bool) -> Outline {
    build_counted_with_hidden(found, Vec::new(), already_omitted, has_errors)
}

/// Builds the outline with the declarations left out by the row limit, so their visible twins stay ambiguous.
pub fn build_counted_with_hidden(
    mut found: Vec<Found>,
    hidden: Vec<Hidden>,
    already_omitted: usize,
    has_errors: bool,
) -> Outline {
    found.sort_by_key(|item| (item.span.start, item.span.end, item.at));
    let total = found.len();
    let (mut primary, mut fields): (Vec<_>, Vec<_>) = found.into_iter().partition(|item| !item.is_field);
    primary.truncate(MOST);
    let room = MOST - primary.len();
    let dropped_fields = if fields.len() > room { fields.split_off(room) } else { Vec::new() };
    let omitted = already_omitted + total - primary.len() - fields.len();
    primary.extend(fields);
    primary.sort_by_key(|item| (item.span.start, item.span.end, item.at));
    let mut outline = nested(primary, omitted, has_errors);
    let mut hidden: HashSet<Hidden> = hidden.into_iter().collect();
    for item in dropped_fields {
        hidden.insert(Hidden {
            kind: item.kind,
            name: item.name,
            signature: item.signature,
            path: path_for_span(&outline.symbols, &item.span),
        });
    }
    if !hidden.is_empty() {
        outline.hidden_twins = outline
            .symbols
            .iter()
            .enumerate()
            .filter_map(|(at, symbol)| {
                let key = Hidden {
                    kind: symbol.kind,
                    name: symbol.name.clone(),
                    signature: symbol.signature.clone(),
                    path: outline.path_of(at),
                };
                hidden.contains(&key).then_some(at)
            })
            .collect();
    }
    outline
}

fn path_for_span(symbols: &[Symbol], span: &Range<usize>) -> Vec<(Kind, String)> {
    symbols
        .iter()
        .filter(|symbol| {
            symbol.span.start <= span.start
                && span.end <= symbol.span.end
                && (symbol.span.start < span.start || span.end < symbol.span.end)
        })
        .map(|symbol| (symbol.kind, symbol.name.clone()))
        .collect()
}

fn nested(kept: Vec<Found>, omitted: usize, has_errors: bool) -> Outline {
    // Outermost spans come first. A stack of the open declarations gives each item its parent without recursion, so
    // very deep nesting does not use up the stack.
    let mut order: Vec<usize> = (0..kept.len()).collect();
    order.sort_by_key(|at| (kept[*at].span.start, std::cmp::Reverse(kept[*at].span.end), kept[*at].at));
    let mut symbols: Vec<Symbol> = Vec::with_capacity(kept.len());
    // Pairs of a place in `kept` and the same declaration's place in `symbols`.
    let mut open: Vec<(usize, usize)> = Vec::new();
    for at in order {
        let item = &kept[at];
        while let Some(&(outer_at, _)) = open.last() {
            let outer = &kept[outer_at];
            let contains = outer.span.start <= item.span.start
                && item.span.end <= outer.span.end
                && (outer.span.start < item.span.start || item.span.end < outer.span.end);
            if contains {
                break;
            }
            open.pop();
        }
        let parent = open.last().map(|(_, index)| *index);
        let depth = parent.map_or(0, |index| symbols[index].depth + 1);
        let index = symbols.len();
        symbols.push(Symbol {
            name: item.name.clone(),
            signature: item.signature.clone(),
            kind: item.kind,
            line: item.line,
            letter: item.letter,
            letters: item.letters,
            span: item.span.clone(),
            at: item.at,
            depth,
            parent,
        });
        open.push((at, index));
    }
    Outline { symbols, omitted, has_errors, hidden_twins: Vec::new() }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn leaf(name: &str, kind: Kind, line: u32, start: usize, end: usize, parent: Option<usize>) -> Symbol {
        Symbol {
            name: name.to_owned(),
            signature: name.to_owned(),
            kind,
            line,
            letter: 0,
            letters: u32::try_from(name.chars().count()).unwrap(),
            span: start..end,
            at: start,
            depth: 0,
            parent,
        }
    }

    fn sample() -> Outline {
        Outline {
            symbols: vec![
                leaf("Login", Kind::Class, 1, 0, 100, None),
                leaf("redirect", Kind::Method, 2, 10, 40, Some(0)),
                leaf("Login", Kind::Method, 4, 50, 80, Some(0)),
                leaf("save", Kind::Function, 8, 110, 150, None),
            ],
            omitted: 0,
            has_errors: false,
            hidden_twins: Vec::new(),
        }
    }

    #[rstest]
    #[case::class("src/Login.java", Some(Language::Java))]
    #[case::header("include/order.h", Some(Language::Cpp))]
    #[case::script_js("web/app.jsx", Some(Language::JavaScript))]
    #[case::swift("ios/Order.swift", Some(Language::Swift))]
    #[case::python_window("tools/launcher.pyw", Some(Language::Python))]
    #[case::ruby_tasks("tasks.rake", Some(Language::Ruby))]
    #[case::ruby_gemspec("gem.gemspec", Some(Language::Ruby))]
    #[case::php_template("view.phtml", Some(Language::Php))]
    #[case::c_source("src/order.c", Some(Language::Cpp))]
    #[case::uppercase_rust("src/Main.RS", Some(Language::Rust))]
    #[case::uppercase_minified("dist/App.MIN.JS", None)]
    #[case::markdown("README.md", None)]
    #[case::minified("dist/app.min.js", None)]
    fn given_path_when_reading_language_then_supported_ones_are_found(
        #[case] path: &str,
        #[case] expected: Option<Language>,
    ) {
        // Given
        let path = Path::new(path);

        // When
        let found = Language::of(path);

        // Then
        assert_eq!(found, expected);
    }

    #[rstest]
    #[case::inside_method(20, &[0, 1])]
    #[case::inside_second_method(60, &[0, 2])]
    #[case::between_methods(45, &[0])]
    #[case::inside_function(120, &[3])]
    #[case::outside(160, &[])]
    fn given_outline_when_looking_at_byte_then_the_chain_contains_it(
        #[case] offset: usize,
        #[case] expected: &[usize],
    ) {
        // Given
        let outline = sample();

        // When
        let chain = outline.breadcrumb(offset);

        // Then
        assert_eq!(chain, expected);
    }

    #[rstest]
    #[case::whole_name("red", &[1])]
    #[case::beginnings("rdr", &[1])]
    #[case::everywhere("lo", &[0, 2])]
    #[case::missing("zzz", &[])]
    #[case::empty(" ", &[0, 1, 2, 3])]
    fn given_query_when_searching_names_then_best_fits_come_first(#[case] query: &str, #[case] expected: &[usize]) {
        // Given
        let outline = sample();

        // When
        let found = outline.search(query);

        // Then
        assert_eq!(found, expected);
    }

    #[test]
    fn given_two_same_names_when_finding_by_identity_then_the_same_declaration_is_found() {
        // Given
        let outline = sample();
        let wanted = outline.identity(2).unwrap();

        // When
        let found = outline.find(&wanted);

        // Then
        assert_eq!(found, Some(2));
    }

    #[test]
    fn given_same_names_in_different_types_when_finding_by_identity_then_each_points_to_its_own() {
        // Given
        let outline = Outline {
            symbols: vec![
                leaf("A", Kind::Class, 1, 0, 100, None),
                leaf("run", Kind::Method, 2, 10, 30, Some(0)),
                leaf("B", Kind::Class, 5, 110, 200, None),
                leaf("run", Kind::Method, 6, 120, 150, Some(2)),
            ],
            ..Outline::default()
        };

        // When
        let first = outline.find(&outline.identity(1).unwrap());
        let second = outline.find(&outline.identity(3).unwrap());

        // Then
        assert_eq!((first, second), (Some(1), Some(3)));
    }

    #[test]
    fn given_same_name_found_after_an_edit_moved_it_when_finding_by_identity_then_the_new_place_is_found() {
        // Given
        let before = sample();
        let wanted = before.identity(2).unwrap();
        let mut after = sample();
        after.symbols[2].line = 6;
        after.symbols[2].span = 60..90;

        // When
        let found = after.find(&wanted);

        // Then
        assert_eq!(found, Some(2));
    }

    #[test]
    fn given_an_overload_inserted_above_when_finding_by_identity_then_the_chosen_signature_is_used() {
        // Given
        let mut before = Outline {
            symbols: vec![
                leaf("A", Kind::Class, 1, 0, 200, None),
                leaf("run", Kind::Method, 2, 10, 30, Some(0)),
                leaf("run", Kind::Method, 3, 31, 60, Some(0)),
            ],
            ..Outline::default()
        };
        before.symbols[1].signature = "void run(int x)".to_owned();
        before.symbols[2].signature = "void run(String s)".to_owned();
        let wanted = before.identity(2).unwrap();
        let mut after = Outline {
            symbols: vec![
                leaf("A", Kind::Class, 1, 0, 200, None),
                leaf("run", Kind::Method, 2, 10, 30, Some(0)),
                leaf("run", Kind::Method, 3, 31, 50, Some(0)),
                leaf("run", Kind::Method, 4, 51, 80, Some(0)),
            ],
            ..Outline::default()
        };
        after.symbols[1].signature = "void run(int x)".to_owned();
        after.symbols[2].signature = "void run(boolean b)".to_owned();
        after.symbols[3].signature = "void run(String s)".to_owned();

        // When
        let found = after.find(&wanted);

        // Then
        assert_eq!(found, Some(3));
    }

    #[test]
    fn given_a_same_signature_declaration_deleted_above_when_finding_by_identity_then_the_nearest_line_is_used() {
        // Given
        let before = Outline {
            symbols: vec![
                leaf("run", Kind::Method, 1, 0, 10, None),
                leaf("run", Kind::Method, 10, 20, 30, None),
                leaf("run", Kind::Method, 20, 40, 50, None),
            ],
            ..Outline::default()
        };
        let wanted = before.identity(1).unwrap();
        let after = Outline {
            symbols: vec![leaf("run", Kind::Method, 9, 0, 10, None), leaf("run", Kind::Method, 19, 10, 20, None)],
            ..Outline::default()
        };

        // When
        let found = after.find(&wanted);

        // Then
        assert_eq!(found, Some(0));
    }

    #[test]
    fn given_two_identical_declarations_on_one_line_when_finding_by_identity_then_each_name_byte_selects_its_own() {
        // Given
        let outline = Outline {
            symbols: vec![leaf("run", Kind::Function, 1, 0, 18, None), leaf("run", Kind::Function, 1, 19, 40, None)],
            ..Outline::default()
        };
        let first = outline.identity(0).unwrap();
        let second = outline.identity(1).unwrap();

        // When
        let found_first = outline.find(&first);
        let found_second = outline.find(&second);

        // Then
        assert_eq!((found_first, found_second), (Some(0), Some(1)));
    }

    #[test]
    fn given_two_equally_near_same_signature_declarations_when_finding_by_identity_then_no_choice_is_made() {
        // Given
        let before = Outline { symbols: vec![leaf("run", Kind::Method, 10, 0, 10, None)], ..Outline::default() };
        let wanted = before.identity(0).unwrap();
        let after = Outline {
            symbols: vec![leaf("run", Kind::Method, 8, 5, 10, None), leaf("run", Kind::Method, 12, 20, 30, None)],
            ..Outline::default()
        };

        // When
        let found = after.find(&wanted);

        // Then
        assert_eq!(found, None);
    }

    #[test]
    fn given_many_fields_and_a_function_when_building_then_the_function_stays() {
        // Given
        let mut found: Vec<_> = (0..MOST + 20)
            .map(|at| Found {
                name: format!("f{at}"),
                signature: format!("p{at}"),
                kind: Kind::Property,
                line: 1,
                letter: 0,
                letters: 1,
                span: at..at + 1,
                at,
                is_field: true,
            })
            .collect();
        found.push(Found {
            name: "save".to_owned(),
            signature: "fn save".to_owned(),
            kind: Kind::Method,
            line: 1,
            letter: 0,
            letters: 4,
            span: usize::MAX - 2..usize::MAX,
            at: usize::MAX - 2,
            is_field: false,
        });

        // When
        let outline = build(found, false);

        // Then
        assert_eq!(outline.symbols.len(), MOST);
        assert!(outline.symbols.iter().any(|symbol| symbol.name == "save"));
        assert_eq!(outline.omitted, 21);
    }

    #[test]
    fn given_deeply_nested_declarations_when_building_then_depth_and_parents_are_kept() {
        // Given
        let found: Vec<_> = (0..2000)
            .map(|at| Found {
                name: format!("n{at}"),
                signature: format!("n{at}"),
                kind: Kind::Function,
                line: u32::try_from(at + 1).unwrap(),
                letter: 0,
                letters: 1,
                span: at..(4000 - at),
                at,
                is_field: false,
            })
            .collect();

        // When
        let outline = build(found, false);

        // Then
        assert_eq!(outline.symbols.len(), MOST);
        assert_eq!(outline.symbols[MOST - 1].depth, u32::try_from(MOST - 1).unwrap());
        assert_eq!(outline.symbols[MOST - 1].parent, Some(MOST - 2));
    }

    #[test]
    fn given_a_moved_twin_at_the_old_byte_when_finding_by_identity_then_the_nearest_line_wins() {
        // Given
        let before = Outline {
            symbols: vec![leaf("run", Kind::Function, 2, 21, 30, None), leaf("run", Kind::Function, 3, 41, 50, None)],
            ..Outline::default()
        };
        let wanted = before.identity(0).unwrap();
        let after = Outline {
            symbols: vec![leaf("run", Kind::Function, 2, 10, 20, None), leaf("run", Kind::Function, 3, 21, 30, None)],
            ..Outline::default()
        };

        // When
        let found = after.find(&wanted);

        // Then
        assert_eq!(found, Some(0));
    }

    #[test]
    fn given_two_indistinguishable_declarations_after_a_change_when_finding_then_no_choice_is_made() {
        // Given
        let before = Outline { symbols: vec![leaf("run", Kind::Function, 2, 21, 30, None)], ..Outline::default() };
        let wanted = before.identity(0).unwrap();
        let after = Outline {
            symbols: vec![leaf("run", Kind::Function, 1, 0, 10, None), leaf("run", Kind::Function, 2, 21, 30, None)],
            ..Outline::default()
        };

        // When
        let found = after.find_after_change(&wanted);

        // Then
        assert_eq!(found, None);
    }

    #[test]
    fn given_a_far_identical_declaration_after_a_change_when_finding_then_none_is_chosen() {
        // Given
        let before = Outline { symbols: vec![leaf("run", Kind::Function, 10, 20, 30, None)], ..Outline::default() };
        let wanted = before.identity(0).unwrap();
        let after = Outline {
            symbols: vec![
                leaf("run", Kind::Function, 10, 20, 30, None),
                leaf("run", Kind::Function, 100, 200, 210, None),
            ],
            ..Outline::default()
        };

        // When
        let found = after.find_after_change(&wanted);

        // Then
        assert_eq!(found, None);
    }

    #[test]
    fn given_a_unique_declaration_after_a_change_when_finding_then_it_is_found_where_it_moved() {
        // Given
        let before = Outline { symbols: vec![leaf("run", Kind::Function, 2, 21, 30, None)], ..Outline::default() };
        let wanted = before.identity(0).unwrap();
        let after = Outline { symbols: vec![leaf("run", Kind::Function, 5, 4, 10, None)], ..Outline::default() };

        // When
        let found = after.find_after_change(&wanted);

        // Then
        assert_eq!(found, Some(0));
    }
}
