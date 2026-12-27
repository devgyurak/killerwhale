//! What the files that name packages say about where a class of another package is.

use crate::Family;
use crate::source::{SCRIPTS, joined, relative};

/// A target of a `Package.swift`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    name: String,
    /// From the repository, where the manifest says it, or single files. Otherwise the name of the folder is that of the target.
    folders: Vec<String>,
    /// What the manifest leaves out: from the repository when it says where the target is, otherwise from its usual folder.
    excluded: Vec<String>,
    is_test: bool,
}

impl Target {
    /// Is this path left out? It begins where those of [`Target::excluded`] do.
    fn is_without(&self, path: &str) -> bool {
        self.excluding(path).is_some()
    }

    /// What of [`Target::excluded`] leaves it out.
    fn excluding(&self, path: &str) -> Option<&str> {
        let is_it = |it: &&String| *it == path || below(it, path).is_some_and(|_| !it.is_empty());
        self.excluded.iter().find(is_it).map(String::as_str)
    }
}

/// Targets of one manifest, and all that they name. Every file of Swift is compared with each of them.
const MOST_PATHS: usize = 2_000;

/// As long as a system takes one.
const LONGEST_PATH: usize = 4096;

/// The files behind `"exports"` of a `package.json`, for whoever names only the package.
fn entries<'a>(given: &'a serde_json::Value, depth: usize, all: &mut Vec<&'a str>) {
    all.extend(given.as_str());
    let Some(given) = given.as_object().filter(|_| depth < 5) else { return };
    let kinds = if given.contains_key(".") { &["."][..] } else { &["import", "require", "node", "default"] };
    for own in kinds.iter().filter_map(|kind| given.get(*kind)) {
        entries(own, depth + 1, all);
    }
}

/// Letters of all paths of one target. Each source is added to the folder of the target, and both can be long.
const MOST_LETTERS: usize = 1 << 20;

#[derive(Debug, Clone)]
pub(crate) struct Package {
    pub family: Family,
    pub name: String,
    pub folder: String,
    /// The files that a `package.json` gives, from the repository and without what says that they are JavaScript. Those
    /// that are built are often not there.
    pub mains: Vec<String>,
    targets: Vec<Target>,
    /// The name of every target is written there.
    is_complete: bool,
}

/// Names that packages of the project have for each other.
#[derive(Debug, Clone, Default)]
pub struct Projects {
    packages: Vec<Package>,
}

impl Projects {
    /// Is this a file that names a package?
    pub fn is_manifest(path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        matches!(
            name,
            "Cargo.toml" | "package.json" | "go.mod" | "Package.swift" | "composer.json" | "Gemfile" | "gems.rb"
        ) || name.ends_with(".gemspec")
    }

    pub fn add(&mut self, path: &str, text: &str) {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let value = |line: &str, key: &str| {
            let rest = line.trim().strip_prefix(key)?.trim_start().strip_prefix('=')?;
            Some(rest.trim().split(['"', '\'']).nth(1)?.to_owned())
        };
        let mut mains = Vec::new();
        let found = match name {
            "Cargo.toml" => {
                let mut part = "";
                let mut names = [None, None];
                for line in text.lines() {
                    if line.trim_start().starts_with('[') {
                        part = line.trim();
                    }
                    match part {
                        "[package]" => names[1] = names[1].take().or_else(|| value(line, "name")),
                        "[lib]" => names[0] = names[0].take().or_else(|| value(line, "name")),
                        _ => {}
                    }
                }
                // The library may be called something else than the package.
                names.into_iter().flatten().next().map(|name| (Family::Rust, name.replace('-', "_")))
            }
            "package.json" => serde_json::from_str::<serde_json::Value>(text).ok().and_then(|json| {
                let mut files = Vec::new();
                json.get("exports").into_iter().for_each(|given| entries(given, 0, &mut files));
                files.extend(json.get("main").and_then(|main| main.as_str()));
                let files = files.into_iter().filter(|file| file.len() <= LONGEST_PATH);
                let plain = |file| SCRIPTS.iter().find_map(|end| str::strip_suffix(file, end)).unwrap_or(file);
                mains = files.filter_map(|file| relative(folder, plain(file))).collect();
                mains.dedup();
                Some((Family::Script, json.get("name")?.as_str()?.to_owned()))
            }),
            "go.mod" => text
                .lines()
                .find_map(|line| line.trim().strip_prefix("module "))
                .map(|name| (Family::Go, name.trim().trim_matches('"').to_owned())),
            // Of these only the folder counts.
            "Package.swift" => Some((Family::Swift, name.to_owned())),
            "composer.json" => Some((Family::Php, name.to_owned())),
            _ => Some((Family::Ruby, name.to_owned())),
        };
        if let Some((family, name)) = found.filter(|(_, name)| !name.is_empty()) {
            let (targets, is_complete) = if family == Family::Swift { targets(folder, text) } else { (vec![], true) };
            self.packages.push(Package { family, name, folder: folder.to_owned(), mains, targets, is_complete });
        }
    }

    /// What a file is part of, in languages that name other files of it without an import: a target of Swift, or
    /// everything below one `composer.json`, Gemfile, or gemspec. None when nothing says it.
    pub(crate) fn home(&self, family: Family, path: &str) -> Option<String> {
        // A manifest can take a folder that is not below its own.
        let named = self.of(family).flat_map(|package| package.targets.iter().map(move |target| (package, target)));
        let named =
            named.flat_map(|(package, target)| target.folders.iter().map(move |it| (package, target, it.as_str())));
        let named = named.filter(|(_, _, folder)| *folder == path || below(folder, path).is_some());
        let named = named.filter(|(_, target, _)| !target.is_without(path));
        let named = named.max_by_key(|(package, _, folder)| (folder.len(), package.folder.len()));
        let own = self.of(family).filter_map(|it| Some((it, below(&it.folder, path)?)));
        let Some((package, rest)) = own.max_by_key(|(it, _)| it.folder.len()) else {
            return named.map(|(package, target, _)| joined(&package.folder, &target.name));
        };
        match family {
            Family::Php | Family::Ruby => Some(package.folder.clone()),
            Family::Swift => {
                let usual = package.target(rest);
                // What a package around this one takes as a whole does not take this one apart.
                let named =
                    named.filter(|(of, _, folder)| of.folder == package.folder || folder.len() >= package.folder.len());
                match named {
                    // One with its usual folder can be inside of one that takes everything.
                    Some((of, target, folder)) if usual.is_none_or(|(_, inside)| folder.len() >= inside) => {
                        Some(joined(&of.folder, &target.name))
                    }
                    _ => {
                        let usual = usual.map(|(name, _)| joined(&package.folder, name));
                        usual.or_else(|| package.left_out(rest))
                    }
                }
            }
            _ => None,
        }
    }

    pub(crate) fn of(&self, family: Family) -> impl Iterator<Item = &Package> {
        self.packages.iter().filter(move |it| it.family == family)
    }
}

/// The rest of a path that is in this folder.
fn below<'p>(folder: &str, path: &'p str) -> Option<&'p str> {
    if folder.is_empty() { Some(path) } else { path.strip_prefix(folder)?.strip_prefix('/') }
}

impl Package {
    /// What a target leaves out is part of nothing, and not of what another one leaves out either. It gets a name that no
    /// target can have.
    fn left_out(&self, path: &str) -> Option<String> {
        let own = path.split_once('/').map(|(_, rest)| rest);
        let full = joined(&self.folder, path);
        let mut all = self.targets.iter().filter_map(|target| {
            let part = if target.folders.is_empty() {
                target.excluding(below(&target.name, own?)?)
            } else {
                target.excluding(&full)
            };
            Some(format!("{} without {}", target.name, part?.replace('/', ":")))
        });
        all.next().map(|name| joined(&self.folder, &name))
    }

    /// The target that has this file in its usual folder, and how long the path of that is. Zero when it is only likely.
    fn target<'a>(&'a self, path: &'a str) -> Option<(&'a str, usize)> {
        let depth = |target: &Target| {
            let (kind, rest) = path.split_once('/').filter(|_| target.folders.is_empty())?;
            let is_usual = matches!(kind, "Sources" | "Source" | "src" | "srcs" | "Tests");
            let inside = below(&target.name, rest).filter(|rest| is_usual && !target.is_without(rest));
            let inside = inside.map(|_| kind.len() + 1 + target.name.len());
            inside.map(|inside| inside + if self.folder.is_empty() { 0 } else { self.folder.len() + 1 })
        };
        let named = self.targets.iter().filter_map(|target| Some((depth(target)?, target)));
        if let Some((depth, target)) = named.max_by_key(|(depth, _)| *depth) {
            return Some((&target.name, depth));
        }
        if self.left_out(path).is_some() {
            return None;
        }
        let mut parts = path.split('/');
        let (kind, folder, file) = (parts.next()?, parts.next()?, parts.next());
        // One that is alone needs no folder of its own.
        let mut others = self.targets.iter().filter(|it| self.is_complete && !it.is_test && it.folders.is_empty());
        if let (Some(only), None, "Sources") = (others.next(), others.next(), kind) {
            return Some((&only.name, 0));
        }
        // The manifest is a program, and can make up the names of targets.
        (matches!(kind, "Sources" | "Tests") && file.is_some()).then_some((folder, 0))
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    Text(String),
    Sign(char),
}

/// What is behind a remark that began with `/*`. They can be inside of each other.
fn behind_remark(mut rest: &str) -> &str {
    let mut depth = 1;
    while depth > 0 {
        let Some(at) = rest.find(['/', '*']) else { return "" };
        rest = &rest[at..];
        let step = match rest.get(..2) {
            Some("/*") => 1,
            Some("*/") => -1,
            _ => 0,
        };
        depth += step;
        rest = &rest[if step == 0 { 1 } else { 2 }..];
    }
    rest
}

/// A text in Swift and what is behind it: `"Core"`, `#"Core"#`, or on lines of its own between three quotation marks.
fn text_of(start: &str) -> Option<(String, &str)> {
    let signs = start.len() - start.trim_start_matches('#').len();
    let marks = if start[signs..].starts_with("\"\"\"") { 3 } else { 1 };
    let mut rest = start[signs..].strip_prefix(&"\"".repeat(marks))?;
    let end = format!("{}{}", "\"".repeat(marks), "#".repeat(signs));
    let mut written = String::new();
    while !rest.is_empty() && !rest.starts_with(&end) {
        // Between number signs a backslash is an ordinary letter.
        let is_escape = signs == 0 && rest.starts_with('\\');
        let mut letters = rest[usize::from(is_escape)..].chars();
        written.extend(letters.next());
        rest = letters.as_str();
    }
    if marks == 3 {
        written = written.lines().map(str::trim).filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");
    }
    Some((written, rest.strip_prefix(&end).unwrap_or_default()))
}

/// The words, texts, and signs of a program in Swift, without its remarks.
fn tokens(mut rest: &str) -> Vec<Token> {
    let is_word = |letter: char| letter.is_alphanumeric() || letter == '_';
    let mut found = Vec::new();
    while let Some(letter) = rest.chars().next() {
        if let Some(remark) = rest.strip_prefix("//") {
            rest = remark.find('\n').map_or("", |end| &remark[end..]);
        } else if let Some(remark) = rest.strip_prefix("/*") {
            rest = behind_remark(remark);
        } else if let Some((written, behind)) = text_of(rest) {
            found.push(Token::Text(written));
            rest = behind;
        } else if letter == '#' {
            // As in `#if`. All at once, because each would look for the end of the row again.
            found.push(Token::Sign('#'));
            rest = rest.trim_start_matches('#');
        } else if is_word(letter) {
            let end = rest.find(|letter| !is_word(letter)).unwrap_or(rest.len());
            found.push(Token::Word(rest[..end].to_owned()));
            rest = &rest[end..];
        } else {
            found.extend((!letter.is_whitespace()).then_some(Token::Sign(letter)));
            rest = &rest[letter.len_utf8()..];
        }
    }
    found
}

/// The texts of `: ["Model", "Core.swift"]`. None when the program makes any of them up.
fn list(value: &[Token]) -> Vec<&str> {
    let [Token::Sign(':'), Token::Sign('['), rest @ ..] = value else { return Vec::new() };
    let mut found = Vec::new();
    for (at, token) in rest.iter().enumerate() {
        match token {
            Token::Text(text) => found.push(text.trim_end_matches('/')),
            Token::Sign(',') => {}
            // Nothing is added to it.
            Token::Sign(']') if matches!(rest.get(at + 1), Some(Token::Sign(',' | ')'))) => return found,
            _ => break,
        }
    }
    Vec::new()
}

/// `.target(name: "Core", path: "Core")` and the like, and whether all names could be read. One inside of another names what
/// that needs.
fn targets(package: &str, text: &str) -> (Vec<Target>, bool) {
    let tokens = tokens(text);
    let mut found = Vec::new();
    let (mut at, mut is_complete, mut count) = (0, true, 0);
    while let Some(rest) = tokens.get(at..).filter(|rest| !rest.is_empty()) {
        let [Token::Sign('.'), Token::Word(kind), Token::Sign('('), inside @ ..] = rest else {
            at += 1;
            continue;
        };
        if !matches!(kind.as_str(), "target" | "executableTarget" | "testTarget" | "macro") {
            at += 1;
            continue;
        }
        let (mut name, mut folder, mut depth, mut end) = (None, None, 1, inside.len());
        let (mut sources, mut excluded) = (Vec::new(), Vec::new());
        for (index, token) in inside.iter().enumerate() {
            match token {
                Token::Sign('(' | '[' | '{') => depth += 1,
                Token::Sign(')' | ']' | '}') => depth -= 1,
                Token::Word(key) if depth == 1 => {
                    if key == "sources" {
                        sources = list(inside.get(index + 1..).unwrap_or_default());
                    } else if key == "exclude" {
                        excluded = list(inside.get(index + 1..).unwrap_or_default());
                    } else if let Some([Token::Sign(':'), Token::Text(value)]) = inside.get(index + 1..index + 3) {
                        match key.as_str() {
                            "name" => name = Some(value.clone()),
                            // Outside of the repository there is no file of it.
                            "path" => folder = Some(relative(package, value).unwrap_or_else(|| "..".to_owned())),
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            if depth == 0 {
                end = index;
                break;
            }
        }
        is_complete &= name.is_some();
        count += 1 + sources.len() + excluded.len();
        if count > MOST_PATHS {
            return (found, false);
        }
        let base = folder.clone().unwrap_or_default();
        let letters =
            |folder: &String| sources.iter().chain(&excluded).map(|source| folder.len() + source.len()).sum::<usize>();
        let excluded = if letters(&base) <= MOST_LETTERS {
            excluded.iter().filter_map(|it| relative(&base, it)).filter(|it| *it != base).collect()
        } else {
            Vec::new()
        };
        let folders = match folder {
            Some(folder) if !sources.is_empty() && letters(&folder) <= MOST_LETTERS => {
                // Outside of the repository there is no file of it.
                let inside = |source| relative(&folder, source).unwrap_or_else(|| "..".to_owned());
                sources.into_iter().map(inside).collect()
            }
            folder => folder.into_iter().collect(),
        };
        found.extend(name.map(|name| Target { name, folders, excluded, is_test: kind == "testTarget" }));
        at += 3 + end;
    }
    (found, is_complete)
}
