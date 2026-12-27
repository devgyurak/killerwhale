//! What the files that name packages say about where a class of another package is.

use crate::Family;
use crate::source::joined;

/// A target of a `Package.swift`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    name: String,
    /// Where the manifest says so. Otherwise the name of the folder is that of the target.
    folder: Option<String>,
    is_test: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Package {
    pub family: Family,
    pub name: String,
    pub folder: String,
    targets: Vec<Target>,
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
            "package.json" => serde_json::from_str::<serde_json::Value>(text)
                .ok()
                .and_then(|json| Some((Family::Script, json.get("name")?.as_str()?.to_owned()))),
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
            let targets = if family == Family::Swift { targets(text) } else { vec![] };
            self.packages.push(Package { family, name, folder: folder.to_owned(), targets });
        }
    }

    /// What a file is part of, in languages that name other files of it without an import: a target of Swift, or
    /// everything below one `composer.json`, Gemfile, or gemspec. None when nothing says it.
    pub(crate) fn home(&self, family: Family, path: &str) -> Option<String> {
        let own = self.of(family).filter_map(|it| Some((it, below(&it.folder, path)?)));
        let (package, rest) = own.max_by_key(|(it, _)| it.folder.len())?;
        match family {
            Family::Php | Family::Ruby => Some(package.folder.clone()),
            Family::Swift => package.target(rest).map(|target| joined(&package.folder, target)),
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
    /// The target that has this file.
    fn target<'a>(&'a self, path: &'a str) -> Option<&'a str> {
        let depth = |target: &Target| match &target.folder {
            Some(folder) => below(folder, path).map(|_| folder.len()),
            None => {
                let (kind, rest) = path.split_once('/')?;
                let is_usual = matches!(kind, "Sources" | "Source" | "src" | "srcs" | "Tests");
                below(&target.name, rest).filter(|_| is_usual).map(|_| kind.len() + 1 + target.name.len())
            }
        };
        let named = self.targets.iter().filter_map(|target| Some((depth(target)?, target)));
        if let Some((_, target)) = named.max_by_key(|(depth, _)| *depth) {
            return Some(&target.name);
        }
        let mut parts = path.split('/');
        let (kind, folder, file) = (parts.next()?, parts.next()?, parts.next());
        // One that is alone needs no folder of its own.
        let mut others = self.targets.iter().filter(|target| !target.is_test && target.folder.is_none());
        if let (Some(only), None, "Sources") = (others.next(), others.next(), kind) {
            return Some(&only.name);
        }
        // The manifest is a program, and can make up the names of targets.
        (matches!(kind, "Sources" | "Tests") && file.is_some()).then_some(folder)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Token {
    Word(String),
    Text(String),
    Sign(char),
}

/// The words, texts, and signs of a program in Swift, without its remarks.
fn tokens(text: &str) -> Vec<Token> {
    let mut found = Vec::new();
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '/' if letters.peek() == Some(&'/') => {
                letters.by_ref().find(|next| *next == '\n');
            }
            '/' if letters.peek() == Some(&'*') => {
                let mut last = ' ';
                letters.by_ref().skip(1).find(|next| std::mem::replace(&mut last, *next) == '*' && *next == '/');
            }
            '"' => {
                let mut written = String::new();
                while let Some(next) = letters.next().filter(|next| *next != '"') {
                    if next == '\\' {
                        written.extend(letters.next());
                    } else {
                        written.push(next);
                    }
                }
                found.push(Token::Text(written));
            }
            _ if letter.is_alphanumeric() || letter == '_' => {
                let mut word = String::from(letter);
                while let Some(next) = letters.next_if(|next| next.is_alphanumeric() || *next == '_') {
                    word.push(next);
                }
                found.push(Token::Word(word));
            }
            _ if !letter.is_whitespace() => found.push(Token::Sign(letter)),
            _ => {}
        }
    }
    found
}

/// `.target(name: "Core", path: "Core")` and the like. One inside of another names what that needs.
fn targets(text: &str) -> Vec<Target> {
    let tokens = tokens(text);
    let mut found = Vec::new();
    let mut at = 0;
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
        for (index, token) in inside.iter().enumerate() {
            match token {
                Token::Sign('(' | '[' | '{') => depth += 1,
                Token::Sign(')' | ']' | '}') => depth -= 1,
                Token::Word(key) if depth == 1 => {
                    if let Some([Token::Sign(':'), Token::Text(value)]) = inside.get(index + 1..index + 3) {
                        match key.as_str() {
                            "name" => name = Some(value.clone()),
                            "path" => folder = Some(value.trim_start_matches("./").trim_matches(['/', '.']).to_owned()),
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
        found.extend(name.map(|name| Target { name, folder, is_test: kind == "testTarget" }));
        at += 3 + end;
    }
    found
}
