//! What the files that name packages say about where a class of another package is.

use crate::Family;
use crate::source::{SCRIPTS, joined, relative};

/// A target of a `Package.swift`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    name: String,
    /// From the repository, where the manifest says it, or single files. Otherwise the name of the folder is that of the target.
    folders: Vec<String>,
    /// Where it is, when only some of the files there belong to it.
    root: Option<String>,
    /// The only files and folders of its usual folder that belong to it, when the manifest names any.
    only: Vec<String>,
    /// What the manifest leaves out: from the repository when it says where the target is, otherwise from its usual folder.
    excluded: Vec<String>,
    is_test: bool,
}

impl Target {
    /// Is this path left out? It begins where those of [`Target::excluded`] do.
    fn is_without(&self, path: &str) -> bool {
        self.excluding(path).is_some()
    }

    /// What of [`Target::excluded`] leaves it out. Empty when it only is not among the files that belong to the target.
    fn excluding(&self, path: &str) -> Option<&str> {
        let is_it = |it: &&String| *it == path || below(it, path).is_some_and(|_| !it.is_empty());
        let named = self.excluded.iter().find(is_it).map(String::as_str);
        let is_in = |all: &[String]| all.iter().any(|it| it == path || below(it, path).is_some());
        let is_in_root = self.root.as_ref().is_some_and(|root| below(root, path).is_some());
        let is_other = is_in_root && !is_in(&self.folders) || !self.only.is_empty() && !is_in(&self.only);
        named.or(is_other.then_some(""))
    }
}

/// Targets of one manifest, and all that they name. Every file of Swift is compared with each of them.
const MOST_PATHS: usize = 2_000;

/// As long as a system takes one.
const LONGEST_PATH: usize = 4096;

/// Files of one part of a package. Each import of it looks for all of them.
const MOST_FILES: usize = 50;

/// How a package is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    Import,
    Require,
    /// By TypeScript, which looks for the types first.
    Types,
}

/// Files of a package for each [`Form`]. All have all of them, their own ones first.
type Files = [Vec<String>; 3];

/// Conditions inside of conditions in `"exports"`.
const DEEPEST: usize = 5;

fn for_each_form<T>(list: impl FnMut(Form) -> T) -> [T; 3] {
    [Form::Import, Form::Require, Form::Types].map(list)
}

/// What Node takes of `"exports"` in this form. None when no condition fits, and nothing inside when nobody may have it.
fn chosen(given: &serde_json::Value, depth: usize, form: Form) -> Option<Option<&str>> {
    let within = |own| chosen(own, depth + 1, form);
    match given {
        serde_json::Value::Null => Some(None),
        serde_json::Value::String(file) => Some(Some(file)),
        _ if depth >= DEEPEST => None,
        serde_json::Value::Array(all) => {
            let mut all = all.iter().filter_map(within);
            let first = all.next()?;
            first.map(Some).or_else(|| all.flatten().next().map(Some)).or(Some(None))
        }
        serde_json::Value::Object(all) => match all.get(".") {
            Some(own) => within(own),
            None => {
                let fits = |kind: &str| {
                    kind == "node"
                        || kind == "default"
                        || kind == if form == Form::Require { "require" } else { "import" }
                };
                // The first one that is written there counts.
                all.iter().filter(|(kind, _)| fits(kind)).find_map(|(_, own)| within(own))
            }
        },
        _ => None,
    }
}

/// The first file with types under any condition. TypeScript takes it also when Node may not have the package.
fn types(given: &serde_json::Value, depth: usize) -> Option<&str> {
    if depth >= DEEPEST {
        return None;
    }
    let inside = || given.as_object().into_iter().flatten().filter(|(kind, _)| !kind.starts_with('.') || *kind == ".");
    let own = given.get("types").and_then(|own| chosen(own, depth + 1, Form::Types).flatten());
    own.or_else(|| inside().find_map(|(_, own)| types(own, depth + 1)))
}

/// The one that is taken, and then all others: what fits may still have to be built. None when nobody may have it.
fn candidates(given: &serde_json::Value, form: Form) -> Option<Vec<&str>> {
    let types = if form == Form::Types { types(given, 0) } else { None };
    let first = types.map_or_else(|| chosen(given, 0, form).unwrap_or(Some("")), Some)?;
    let mut all: Vec<_> = Some(first).filter(|first| !first.is_empty()).into_iter().collect();
    entries(given, 0, form, &mut all);
    Some(all)
}

/// The files behind `"exports"` of a `package.json` or one part of it, under every condition.
fn entries<'a>(given: &'a serde_json::Value, depth: usize, form: Form, all: &mut Vec<&'a str>) {
    all.extend(given.as_str());
    if depth >= DEEPEST || all.len() >= MOST_FILES {
        return;
    }
    for own in given.as_array().into_iter().flatten() {
        entries(own, depth + 1, form, all);
    }
    let Some(given) = given.as_object() else { return };
    if let Some(own) = given.get(".") {
        return entries(own, depth + 1, form, all);
    }
    let usual = if form == Form::Require {
        ["require", "node", "default", "import"]
    } else {
        ["import", "node", "default", "require"]
    };
    // The others begin with a dot where they are parts, and no conditions.
    let others = given.iter().filter(|(kind, _)| !usual.contains(&kind.as_str()) && !kind.starts_with('.'));
    for own in usual.iter().filter_map(|kind| given.get(*kind)).chain(others.map(|(_, own)| own)) {
        entries(own, depth + 1, form, all);
    }
}

/// What a package says about one of its parts.
#[derive(Debug, Clone)]
struct Part {
    /// Such as `order.js` for `"./order.js"`, and nothing for the package itself.
    written: String,
    /// The same without what says that it is JavaScript.
    name: String,
    /// For each [`Form`]. None when nobody else can have it like that.
    files: [Option<Vec<String>>; 3],
}

/// The way of a file without what says that it is JavaScript.
pub(crate) fn plain(file: &str) -> &str {
    SCRIPTS.iter().find_map(|end| file.strip_suffix(end)).unwrap_or(file)
}

/// What `"exports"` of a `package.json` gives for each part of the package.
fn parts(given: &serde_json::Value, folder: &str) -> Vec<Part> {
    let is_named = |given: &&serde_json::Map<_, _>| given.keys().any(|key| key.starts_with('.'));
    let named = given.as_object().filter(is_named).into_iter().flatten().map(|(key, files)| (key.as_str(), files));
    // Without names it is all about the package itself.
    let whole = given.as_object().filter(is_named).is_none().then_some((".", given));
    let named = named.take(MOST_PATHS).chain(whole).filter_map(|(key, files)| {
        // `"./lib/": "./src/"` is an older way to write `"./lib/*": "./src/*"`.
        let of_folder = |path: &str| if path.ends_with('/') { format!("{path}*") } else { plain(path).to_owned() };
        let files = for_each_form(|form| {
            let all = candidates(files, form)?.into_iter().filter(|file| file.len() <= LONGEST_PATH);
            Some(all.filter_map(|file| relative(folder, &of_folder(file))).take(MOST_FILES).collect())
        });
        let own = if key == "." { "" } else { key.strip_prefix("./")? };
        let written = if own.ends_with('/') { format!("{own}*") } else { own.to_owned() };
        Some(Part { written, name: of_folder(own), files })
    });
    named.collect()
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
    mains: Files,
    /// The same for its parts.
    parts: Vec<Part>,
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
        let (mut mains, mut own_parts) = (Files::default(), Vec::new());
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
                // Node reads `null` as none at all.
                let exports = json.get("exports").filter(|given| !given.is_null());
                mains = for_each_form(|form| {
                    let mut files = Vec::new();
                    if let Some(given) = exports {
                        // Whether it is forbidden stands among the parts.
                        files = candidates(given, form).unwrap_or_default();
                    }
                    files.extend(json.get("main").and_then(|main| main.as_str()));
                    let files = files.into_iter().filter(|file| file.len() <= LONGEST_PATH);
                    let files = files.filter_map(|file| relative(folder, plain(file)));
                    let mut mains: Vec<_> = files.take(MOST_FILES).collect();
                    mains.dedup();
                    mains
                });
                own_parts = exports.map(|given| parts(given, folder)).unwrap_or_default();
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
            self.packages.push(Package {
                family,
                name,
                folder: folder.to_owned(),
                mains,
                parts: own_parts,
                targets,
                is_complete,
            });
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
                        usual.or_else(|| package.left_out(rest, false))
                    }
                }
            }
            _ => None,
        }
    }

    pub(crate) fn of(&self, family: Family) -> impl Iterator<Item = &Package> + Clone {
        self.packages.iter().filter(move |it| it.family == family)
    }
}

/// The rest of a path that is in this folder.
fn below<'p>(folder: &str, path: &'p str) -> Option<&'p str> {
    if folder.is_empty() { Some(path) } else { path.strip_prefix(folder)?.strip_prefix('/') }
}

impl Package {
    /// The files behind the name of the package alone.
    pub(crate) fn mains(&self, form: Form) -> &[String] {
        &self.mains[form as usize]
    }

    /// The files that others get as this part of the package. None when the package forbids it. Nothing in the list when it
    /// does not say anything about it: not everybody who finds modules reads `exports`.
    pub(crate) fn part(&self, written: &str, form: Form) -> Option<Vec<String>> {
        let name = plain(written);
        // `order` and `order.js` can be two parts. Where they are not, whoever writes the one gets the other.
        let exact = self.parts.iter().find(|part| part.written == written);
        if let Some(part) = exact.or_else(|| self.parts.iter().find(|part| part.name == name)) {
            return part.files[form as usize].clone();
        }
        if name.is_empty() {
            return Some(Vec::new());
        }
        // `"./*": "./lib/*.js"`
        let between = |own: &str, name: &str| {
            let (start, end) = own.split_once('*')?;
            Some(((start.len(), end.len()), name.strip_prefix(start)?.strip_suffix(end)?.to_owned()))
        };
        let all = || self.parts.iter();
        let exact = all().filter_map(|part| Some((between(&part.written, written)?, &part.files)));
        let fitting = all().filter_map(|part| Some((between(&part.name, name)?, &part.files)));
        let longest = exact.max_by_key(|((lengths, _), _)| *lengths);
        let Some(((_, between), files)) = longest.or_else(|| fitting.max_by_key(|((lengths, _), _)| *lengths)) else {
            return Some(Vec::new());
        };
        let is_short = |file: &&String| file.len() + file.matches('*').count() * between.len() <= LONGEST_PATH;
        let all = files[form as usize]
            .as_ref()?
            .iter()
            .filter(is_short)
            .map(|file| plain(&file.replace('*', &between)).to_owned());
        Some(all.collect())
    }

    /// The only target for sources. It needs no folder of its own below `Sources`.
    fn lone(&self) -> Option<&Target> {
        let mut all = self.targets.iter().filter(|it| self.is_complete && !it.is_test && it.folders.is_empty());
        all.next().filter(|_| all.next().is_none())
    }

    /// What a target leaves out is part of nothing, and not of what another one leaves out either. It gets a name that no
    /// target can have. A target that takes only some files of the whole package says nothing for sure about the others:
    /// they can belong to one whose name the manifest makes up.
    fn left_out(&self, path: &str, is_sure: bool) -> Option<String> {
        let own = path.split_once('/').map(|(_, rest)| rest);
        let full = joined(&self.folder, path);
        let lone = self.lone().filter(|_| path.starts_with("Sources/")).map(|lone| &lone.name);
        let mut all = self.targets.iter().filter_map(|target| {
            let part = if target.folders.is_empty() {
                let flat = own.filter(|_| lone == Some(&target.name));
                target.excluding(below(&target.name, own?).or(flat)?)
            } else {
                target.excluding(&full)
            };
            let takes_all = target.root.as_ref() == Some(&self.folder);
            let part = part.filter(|part| !(is_sure && takes_all && part.is_empty()))?;
            Some(format!("{} without {}", target.name, part.replace('/', ":")))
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
        if self.left_out(path, true).is_some() {
            return None;
        }
        let mut parts = path.split('/');
        let (kind, folder, file) = (parts.next()?, parts.next()?, parts.next());
        // One that is alone needs no folder of its own.
        if let (Some(only), "Sources") = (self.lone(), kind) {
            return Some((&only.name, 0));
        }
        // The manifest is a program, and can make up the names of targets.
        let is_made_up = !self.is_complete || self.targets.is_empty();
        (is_made_up && matches!(kind, "Sources" | "Tests") && file.is_some()).then_some((folder, 0))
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
        let (mut sources, mut excluded, mut is_made_up) = (Vec::new(), Vec::new(), false);
        for (index, token) in inside.iter().enumerate() {
            match token {
                Token::Sign('(' | '[' | '{') => depth += 1,
                Token::Sign(')' | ']' | '}') => depth -= 1,
                Token::Word(key) if depth == 1 => {
                    if key == "sources" {
                        sources = list(inside.get(index + 1..).unwrap_or_default());
                    } else if key == "exclude" {
                        excluded = list(inside.get(index + 1..).unwrap_or_default());
                    } else if matches!(key.as_str(), "name" | "path") {
                        let value = inside.get(index + 1..index + 4);
                        if matches!(value, Some([Token::Sign(':'), Token::Word(nil), Token::Sign(',' | ')')]) if nil == "nil")
                        {
                            continue;
                        }
                        let value = match value {
                            // Nothing is added to it.
                            Some([Token::Sign(':'), Token::Text(value), Token::Sign(',' | ')')]) => Some(value),
                            _ => None,
                        };
                        is_made_up |= value.is_none();
                        if key == "name" {
                            name = value.cloned();
                        } else {
                            // Outside of the repository there is no file of it.
                            folder = value.map(|value| relative(package, value).unwrap_or_else(|| "..".to_owned()));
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
        // Files of a target in a folder that nobody can read would be taken for those of another one.
        let name = name.filter(|_| !is_made_up);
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
        let sources = if letters(&base) <= MOST_LETTERS { sources } else { Vec::new() };
        // Outside of the repository there is no file of it.
        let sources = sources.into_iter().map(|source| relative(&base, source).unwrap_or_else(|| "..".to_owned()));
        let sources: Vec<_> = sources.collect();
        let (folders, root, only) = match folder {
            Some(folder) if !sources.is_empty() => (sources, Some(folder), Vec::new()),
            Some(folder) => (vec![folder], None, Vec::new()),
            None => (Vec::new(), None, sources),
        };
        let is_test = kind == "testTarget";
        found.extend(name.map(|name| Target { name, folders, root, only, excluded, is_test }));
        at += 3 + end;
    }
    (found, is_complete)
}
