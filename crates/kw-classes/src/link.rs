//! Follows names from file to file, by the scopes of each language.
//!
//! What is not certain is not a relation: a name that fits several classes, or one that nothing in the file explains,
//! is listed as unresolved instead.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;

use kw_core::classes::{
    Amount, Class, ClassKind, ClassMap, Doubt, Member, MemberKind, Place, Relation, RelationKind, Unresolved,
    without_repetition,
};

use crate::source::{Bound, Import, Path, ReadMember, Source, Super, joined, number};
use crate::written::Mention;
use crate::{Family, File, Language};

/// The name under which a module of CommonJS gives what it is as a whole.
pub(crate) const WHOLE: &str = "module.exports";
/// Names that lead to names that lead to names. More of them go in a circle.
const FARTHEST: usize = 16;

/// Names that packages of the project have for each other.
#[derive(Debug, Clone, Default)]
pub struct Projects {
    /// The name and the folder.
    packages: Vec<(Family, String, String)>,
}

impl Projects {
    /// Is this a file that names a package?
    pub fn is_manifest(path: &str) -> bool {
        {
            let name = path.rsplit('/').next().unwrap_or(path);
            matches!(name, "Cargo.toml" | "package.json" | "go.mod" | "Package.swift" | "Gemfile")
                || name.ends_with(".gemspec")
        }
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
            // Only the folder counts.
            "Package.swift" => Some((Family::Swift, name.to_owned())),
            _ => Some((Family::Ruby, name.to_owned())),
        };
        if let Some((family, name)) = found.filter(|(_, name)| !name.is_empty()) {
            self.packages.push((family, name, folder.to_owned()));
        }
    }

    /// What a file is part of, in languages that name other files of it without an import: a target of Swift, or
    /// everything below one Gemfile or gemspec. None when nothing says it.
    fn home(&self, family: Family, path: &str) -> Option<String> {
        let below =
            |folder: &str| if folder.is_empty() { Some(path) } else { path.strip_prefix(folder)?.strip_prefix('/') };
        let own = self.packages.iter().filter(|it| it.0 == family);
        let (folder, rest) =
            own.filter_map(|it| Some((it.2.as_str(), below(&it.2)?))).max_by_key(|(folder, _)| folder.len())?;
        match family {
            Family::Ruby => Some(folder.to_owned()),
            Family::Swift => {
                let mut parts = rest.split('/');
                let (kind, target, file) = (parts.next()?, parts.next()?, parts.next());
                let is_target = matches!(kind, "Sources" | "Tests") && file.is_some();
                is_target.then(|| joined(folder, &format!("{kind}/{target}")))
            }
            _ => None,
        }
    }

    fn folders<'a>(&'a self, family: Family, name: &'a str) -> impl Iterator<Item = &'a str> {
        self.packages.iter().filter(move |it| it.0 == family && it.1 == name).map(|it| it.2.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct AliasId {
    file: usize,
    at: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Entity {
    Type(usize),
    Alias(AliasId),
    /// A package, namespace, or module.
    Space(String),
}

/// Why a name leads nowhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Miss {
    /// It is of another project, or no type.
    Outside,
    Ambiguous,
    /// Nothing says where it is from.
    Unknown,
}

type Found = Result<Entity, Miss>;

/// One type of the program, from all of its parts.
struct Node<'f> {
    id: String,
    name: String,
    language: Language,
    parts: Vec<(usize, usize)>,
    kind: ClassKind,
    file: &'f Source,
}

/// Where a name is written.
struct Scope<'a> {
    file: usize,
    space: &'a str,
    /// From the inside out.
    around: Vec<usize>,
    hidden: Vec<&'a [String]>,
    /// In the body of the class itself, where Python sees the classes in it.
    is_in_body: bool,
    /// Spaces around it that are not looked through.
    unseen: &'a [String],
}

/// What was asked on the way to one answer. Many ways can lead to the same place, and some lead back, so without this
/// the work would double with every level.
struct Asked<K, V>(RefCell<HashMap<K, V>>);

impl<K: Clone + Eq + Hash, V: Clone + Default> Asked<K, V> {
    /// A question that is still open has no answer to give to itself.
    fn once(&self, key: K, find: impl FnOnce() -> V) -> V {
        if let Some(known) = self.0.borrow().get(&key) {
            return known.clone();
        }
        let is_first = self.0.borrow().is_empty();
        self.0.borrow_mut().insert(key.clone(), V::default());
        let found = find();
        // What was found inside of a circle is right only for the question that began it.
        if is_first {
            self.0.borrow_mut().clear();
        } else {
            self.0.borrow_mut().insert(key, found.clone());
        }
        found
    }
}

impl<K, V> Default for Asked<K, V> {
    fn default() -> Self {
        Self(RefCell::default())
    }
}

struct Linker<'f> {
    files: Vec<&'f Source>,
    projects: &'f Projects,
    /// See [`Projects::home`].
    homes: Vec<Option<String>>,
    nodes: Vec<Node<'f>>,
    /// Which node a type of a file is.
    of: HashMap<(usize, usize), usize>,
    types: HashMap<(Family, String), Vec<usize>>,
    aliases: HashMap<(Family, String), Vec<AliasId>>,
    spaces: HashSet<(Family, String)>,
    in_space: HashMap<(Family, &'f str), Vec<usize>>,
    /// Last names of types.
    known: HashSet<(Family, &'f str)>,
    asked_supers: Asked<usize, Vec<usize>>,
    asked_aliases: Asked<AliasId, Vec<(usize, Amount)>>,
    asked_spaces: Asked<(Family, String, String), Option<Found>>,
}

fn all_spaces(space: &str) -> impl Iterator<Item = &str> {
    let ends = space.match_indices('/').map(|(at, _)| at).chain([space.len()]);
    ends.map(|end| &space[..end])
}

fn outer(space: &str) -> Option<&str> {
    if space.is_empty() { None } else { Some(space.rsplit_once('/').map_or("", |(outer, _)| outer)) }
}

/// The names of the types around it and its own.
fn chain(file: &Source, at: usize) -> Vec<&str> {
    let (mut names, mut next) = (Vec::new(), Some(at));
    while let Some(at) = next {
        names.push(file.types[at].name.as_str());
        next = file.types[at].outer;
    }
    names.reverse();
    names
}

/// The folder of the sources of a crate, or the file for a program or a test with one file.
fn crate_of(space: &str) -> String {
    let parts: Vec<_> = space.split('/').collect();
    let is_program = |at: usize| parts.get(at + 1).is_some_and(|next| *next == "bin") && parts.len() > at + 2;
    match parts.iter().rposition(|part| *part == "src") {
        Some(at) if is_program(at) => parts[..at + 3].join("/"),
        Some(at) => parts[..=at].join("/"),
        None => match parts.iter().rposition(|part| matches!(*part, "tests" | "examples" | "benches")) {
            Some(at) if parts.len() > at + 1 => parts[..at + 2].join("/"),
            _ => space.to_owned(),
        },
    }
}

impl<'f> Linker<'f> {
    fn new(files: &[&'f File], projects: &'f Projects) -> Self {
        let mut linker = Self {
            files: files.iter().map(|file| &file.0).collect(),
            projects,
            homes: files.iter().map(|file| projects.home(file.0.language.family(), &file.0.path)).collect(),
            nodes: Vec::new(),
            of: HashMap::new(),
            types: HashMap::new(),
            aliases: HashMap::new(),
            spaces: HashSet::new(),
            in_space: HashMap::new(),
            known: HashSet::new(),
            asked_supers: Asked::default(),
            asked_aliases: Asked::default(),
            asked_spaces: Asked::default(),
        };
        for index in 0..linker.files.len() {
            linker.declare(index);
        }
        linker
    }

    fn declare(&mut self, index: usize) {
        let file = self.files[index];
        let family = file.language.family();
        self.in_space.entry((family, file.space.as_str())).or_default().push(index);
        let own = file.types.iter().map(|class| class.space.as_str());
        for space in own.chain([file.space.as_str()]).flat_map(all_spaces) {
            if !self.spaces.contains(&(family, space.to_owned())) {
                self.spaces.insert((family, space.to_owned()));
            }
        }
        for (at, class) in file.types.iter().enumerate() {
            let names = chain(file, at);
            let id = joined(&class.space, &names.join("/"));
            self.known.insert((family, class.name.as_str()));
            let same = self.types.entry((family, id.clone())).or_default();
            // Parts of one type, or versions of it for several platforms.
            let whole = same.iter().copied().find(|node| {
                let (other, first) = self.nodes[*node].parts[0];
                let is_partial = class.is_partial
                    && self.files[other].types[first].is_partial
                    && self.homes[other] == self.homes[index];
                is_partial || other == index
            });
            let node = whole.unwrap_or_else(|| {
                self.nodes.push(Node {
                    id,
                    name: names.join("."),
                    language: file.language,
                    parts: Vec::new(),
                    kind: class.kind,
                    file,
                });
                same.push(self.nodes.len() - 1);
                self.nodes.len() - 1
            });
            let node_kind = &mut self.nodes[node].kind;
            if *node_kind == ClassKind::Class {
                *node_kind = class.kind;
            }
            self.nodes[node].parts.push((index, at));
            self.of.insert((index, at), node);
        }
        for (at, alias) in file.aliases.iter().enumerate() {
            let id = match alias.outer {
                Some(outer) => joined(&joined(&alias.space, &chain(file, outer).join("/")), &alias.name),
                None => joined(&alias.space, &alias.name),
            };
            self.aliases.entry((family, id)).or_default().push(AliasId { file: index, at });
        }
    }

    /// What has this id. `near` is the file that names it.
    fn declared(&self, family: Family, id: &str, near: usize) -> Option<Found> {
        // The keys are owned, so a lookup needs one too.
        let key = (family, id.to_owned());
        if let Some(types) = self.types.get(&key) {
            return Some(match &types[..] {
                [one] if !self.sees(near, *one) => Err(Miss::Unknown),
                [one] => Ok(Entity::Type(*one)),
                several => self.nearest(several, near).map(Entity::Type).ok_or(Miss::Ambiguous),
            });
        }
        let aliases = self.aliases.get(&key)?;
        let here = aliases.iter().find(|alias| alias.file == near);
        Some(match (&aliases[..], here) {
            (_, Some(alias)) | ([alias], None) => Ok(Entity::Alias(*alias)),
            _ => Err(Miss::Ambiguous),
        })
    }

    /// A target of Swift sees another one only when it imports it.
    fn sees(&self, near: usize, node: usize) -> bool {
        let file = self.files[near];
        if file.language != Language::Swift {
            return true;
        }
        match (&self.homes[near], &self.homes[self.nodes[node].parts[0].0]) {
            (Some(own), Some(other)) if own != other => {
                let name = other.rsplit('/').next();
                file.imports.iter().any(|import| import.module.as_deref() == name)
            }
            _ => true,
        }
    }

    /// The one that is meant when several programs of the repository have a class of this name.
    fn nearest(&self, several: &[usize], near: usize) -> Option<usize> {
        let one = |is_meant: &dyn Fn(usize) -> bool| {
            let mut found = several.iter().copied().filter(|node| is_meant(*node));
            found.next().filter(|_| found.next().is_none())
        };
        let has_part = |node: usize, is_it: &dyn Fn(usize) -> bool| self.nodes[node].parts.iter().any(|it| is_it(it.0));
        let home = &self.homes[near];
        let is_script = self.files[near].language.family() == Family::Script;
        several
            .iter()
            .copied()
            .find(|node| has_part(*node, &|file| file == near))
            .or_else(|| one(&|node| home.is_some() && has_part(node, &|file| self.homes[file] == *home)))
            .or_else(|| one(&|node| home.is_some() && self.sees(near, node)))
            // `order.js` beside `order.ts` is the same module, and an import takes the one with types.
            .or_else(|| one(&|node| is_script && self.nodes[node].language != Language::JavaScript))
    }

    fn has_space(&self, family: Family, space: &str) -> bool {
        !space.is_empty() && self.spaces.contains(&(family, space.to_owned()))
    }

    /// `name` inside of something.
    fn inside(&self, family: Family, entity: &Entity, name: &str, near: usize, steps: usize) -> Found {
        if steps > FARTHEST {
            return Err(Miss::Outside);
        }
        match entity {
            Entity::Type(node) => {
                let own = self.declared(family, &joined(&self.nodes[*node].id, name), near);
                let inherits = matches!(
                    family,
                    Family::Jvm | Family::CSharp | Family::Cpp | Family::Python | Family::Swift | Family::Ruby
                );
                own.unwrap_or_else(|| {
                    if inherits { self.inherited(family, *node, name, near, steps + 1) } else { Err(Miss::Outside) }
                })
            }
            Entity::Alias(alias) => match &self.behind(*alias, steps + 1)[..] {
                [(node, _)] => self.inside(family, &Entity::Type(*node), name, near, steps + 1),
                _ => Err(Miss::Outside),
            },
            Entity::Space(space) => {
                let id = joined(space, name);
                if let Some(found) = self.declared(family, &id, near) {
                    return found;
                }
                if matches!(family, Family::Script | Family::Python | Family::Rust)
                    && let Some(found) = self.passed_on(family, space, name, steps + 1)
                {
                    return found;
                }
                if family == Family::Script && name == WHOLE {
                    return Ok(entity.clone());
                }
                if self.has_space(family, &id) { Ok(Entity::Space(id)) } else { Err(Miss::Outside) }
            }
        }
    }

    /// `name` in the types above one, the first of them first.
    fn inherited(&self, family: Family, node: usize, name: &str, near: usize, steps: usize) -> Found {
        let mut seen = HashSet::from([node]);
        let mut next = self.supers(node, steps);
        next.reverse();
        while let Some(above) = next.pop() {
            if !seen.insert(above) {
                continue;
            }
            if let Some(found) = self.declared(family, &joined(&self.nodes[above].id, name), near) {
                return found;
            }
            next.extend(self.supers(above, steps).into_iter().rev());
        }
        Err(Miss::Outside)
    }

    /// What a module gives on that it has from somewhere else.
    fn passed_on(&self, family: Family, space: &str, name: &str, steps: usize) -> Option<Found> {
        let key = (family, space.to_owned(), name.to_owned());
        self.asked_spaces.once(key, || self.find_passed_on(family, space, name, steps))
    }

    fn find_passed_on(&self, family: Family, space: &str, name: &str, steps: usize) -> Option<Found> {
        // A block in a file, such as an inline module of Rust, passes on what is imported in it.
        let files = all_spaces(space).collect::<Vec<_>>().into_iter().rev();
        let files: Vec<_> = files.filter_map(|space| self.in_space.get(&(family, space))).flatten().copied().collect();
        let mut from_all = Vec::new();
        for index in files {
            let file = self.files[index];
            if family == Family::Script && name == "default" && file.space == space {
                let Some(default) = file.default.as_deref() else {
                    // An import takes what a module of CommonJS is as a whole for its default.
                    let whole = self.declared(family, &joined(space, WHOLE), index);
                    return whole.or_else(|| self.passed_on(family, space, WHOLE, steps + 1));
                };
                let scope =
                    Scope { file: index, space, around: vec![], hidden: vec![], is_in_body: false, unseen: &[] };
                let own = self.declared(family, &joined(space, default), index);
                return Some(own.unwrap_or_else(|| self.resolve(&scope, &[default.to_owned()], steps + 1)));
            }
            let imports = file.imports.iter().filter(|import| import.space == space && import.is_passed_on);
            for import in imports {
                match &import.bound {
                    Bound::Name(bound) if bound.len() == 1 && bound[0] == name => {
                        return Some(self.target(index, import, steps + 1));
                    }
                    Bound::Wildcard => from_all.push((index, import)),
                    _ => {}
                }
            }
        }
        self.by_wildcard(family, &from_all, name, steps)
    }

    /// Looks through `import *` of several places. None when none of them has it.
    fn by_wildcard(&self, family: Family, imports: &[(usize, &Import)], name: &str, steps: usize) -> Option<Found> {
        let mut found = Vec::new();
        for (index, import) in imports {
            let Ok(from) = self.target(*index, import, steps + 1) else { continue };
            // Packages in a package are not taken along.
            match self.inside(family, &from, name, *index, steps + 1) {
                Ok(Entity::Space(_)) | Err(Miss::Outside) => {}
                Err(miss) => return Some(Err(miss)),
                Ok(entity) => {
                    if !found.contains(&entity) {
                        found.push(entity);
                    }
                }
            }
        }
        match found.len() {
            0 => None,
            1 => found.pop().map(Ok),
            _ => Some(Err(Miss::Ambiguous)),
        }
    }

    /// What an import brings.
    fn target(&self, index: usize, import: &Import, steps: usize) -> Found {
        if steps > FARTHEST {
            return Err(Miss::Outside);
        }
        let family = self.files[index].language.family();
        let mut path = &import.path[..];
        let mut at = match &import.module {
            Some(module) => Entity::Space(self.module(index, module)?),
            None if family == Family::Rust => {
                let (start, rest) = self.rust_start(index, import, steps)?;
                path = rest;
                start
            }
            None => Entity::Space(String::new()),
        };
        for name in path {
            at = self.inside(family, &at, name, index, steps + 1)?;
        }
        Ok(at)
    }

    /// Where a path in a `use` begins.
    fn rust_start<'p>(&self, index: usize, import: &'p Import, steps: usize) -> Result<(Entity, &'p [String]), Miss> {
        let (first, rest) = import.path.split_first().ok_or(Miss::Outside)?;
        if let Some((space, rest)) = self.rust_root(&import.space, &import.path) {
            return Ok((Entity::Space(space), rest));
        }
        // An import does not explain itself.
        let is_itself = import.bound == Bound::Name(vec![first.clone()]) && rest.is_empty();
        if !is_itself {
            let here = Entity::Space(import.space.clone());
            if let found @ Ok(_) = self.inside(Family::Rust, &here, first, index, steps + 1) {
                return found.map(|found| (found, rest));
            }
        }
        Ok((Entity::Space(self.rust_package(first).ok_or(Miss::Outside)?), rest))
    }

    /// `crate`, `self`, and `super`
    fn rust_root<'p>(&self, space: &str, path: &'p [String]) -> Option<(String, &'p [String])> {
        let (first, mut rest) = path.split_first()?;
        let mut at = match first.as_str() {
            "crate" => return Some((crate_of(space), rest)),
            "self" => space.to_owned(),
            "super" => outer(space)?.to_owned(),
            _ => return None,
        };
        while let Some(("super", after)) = rest.split_first().map(|(name, after)| (name.as_str(), after)) {
            at = outer(&at)?.to_owned();
            rest = after;
        }
        Some((at, rest))
    }

    fn rust_package(&self, name: &str) -> Option<String> {
        let mut folders = self.projects.folders(Family::Rust, name);
        let folder = folders.next().filter(|_| folders.next().is_none())?;
        Some(joined(folder, "src")).filter(|space| self.has_space(Family::Rust, space))
    }

    /// The space of the file or folder that an import names.
    fn module(&self, index: usize, module: &str) -> Result<String, Miss> {
        let file = self.files[index];
        let family = file.language.family();
        let folder = file.path.rsplit_once('/').map_or("", |(folder, _)| folder);
        let known = |space: String| if self.has_space(family, &space) { Ok(space) } else { Err(Miss::Outside) };
        match family {
            Family::Script => {
                let plain =
                    [".js", ".mjs", ".cjs", ".jsx", ".tsx", ".ts"].iter().find_map(|end| module.strip_suffix(end));
                let plain = plain.unwrap_or(module);
                let module = |path: String| {
                    let path = path.strip_suffix("/index").map_or(path.clone(), str::to_owned);
                    known(path)
                };
                if plain.starts_with('.') {
                    return module(relative(folder, plain).ok_or(Miss::Outside)?);
                }
                for (_, name, folder) in self.projects.packages.iter().filter(|it| it.0 == family) {
                    let Some(rest) = plain.strip_prefix(name.as_str()) else { continue };
                    if rest.is_empty() {
                        let entry = module(joined(folder, "src")).or_else(|_| module(folder.clone()));
                        return entry;
                    }
                    if let Some(rest) = rest.strip_prefix('/') {
                        return module(joined(folder, rest)).or_else(|_| module(joined(&joined(folder, "src"), rest)));
                    }
                }
                // `@/order` and `~/order` are names for a folder of the project.
                let short = ["@/", "~/", "#/"].iter().find_map(|start| plain.strip_prefix(start));
                match short {
                    Some(short) => self.ending_with(index, short),
                    None if plain.starts_with('@') || !plain.contains('/') => Err(Miss::Outside),
                    None => self.ending_with(index, plain),
                }
            }
            Family::Python => {
                let dots = module.len() - module.trim_start_matches('.').len();
                let rest = module[dots..].replace('.', "/");
                if dots == 0 {
                    return self.ending_with(index, &rest);
                }
                let mut package = folder;
                for _ in 1..dots {
                    package = outer(package).ok_or(Miss::Outside)?;
                }
                known(if rest.is_empty() { package.to_owned() } else { joined(package, &rest) })
            }
            Family::Go => {
                for (_, name, folder) in self.projects.packages.iter().filter(|it| it.0 == family) {
                    if module == name {
                        return Ok(folder.clone());
                    }
                    if let Some(rest) = module.strip_prefix(name.as_str()).and_then(|rest| rest.strip_prefix('/')) {
                        return known(joined(folder, rest));
                    }
                }
                Err(Miss::Outside)
            }
            _ => Err(Miss::Outside),
        }
    }

    /// The module with this path below some folder that the program is started in.
    fn ending_with(&self, index: usize, path: &str) -> Result<String, Miss> {
        let file = self.files[index];
        let family = file.language.family();
        let is_package = |folder: &str| {
            let files = self.in_space.get(&(Family::Python, folder)).into_iter().flatten();
            files
                .into_iter()
                .any(|file| self.files[*file].path.rsplit('/').next().is_some_and(|name| name.starts_with("__init__")))
        };
        let mut found: Vec<(&str, &str)> = Vec::new();
        for (of, space) in self.in_space.keys() {
            let Some(root) = space.strip_suffix(path).filter(|_| *of == family) else { continue };
            let root = match root.strip_suffix('/') {
                Some(root) => root,
                None if root.is_empty() => "",
                None => continue,
            };
            // A module of a package is not named without the package.
            if family != Family::Python || root.is_empty() || !is_package(root) {
                found.push((root, space));
            }
        }
        let is_above =
            |root: &str| root.is_empty() || file.path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'));
        // What is nearest to the file that names it is meant, as each program has its own folder.
        let near = found.iter().filter(|(root, _)| is_above(root)).max_by_key(|(root, _)| root.len());
        match (near, &found[..]) {
            (Some((_, space)), _) | (None, [(_, space)]) => Ok((*space).to_owned()),
            (None, []) => Err(Miss::Outside),
            (None, _) => Err(Miss::Ambiguous),
        }
    }

    /// Types this one extends or implements.
    fn supers(&self, node: usize, steps: usize) -> Vec<usize> {
        self.asked_supers.once(node, || self.find_supers(node, steps))
    }

    fn find_supers(&self, node: usize, steps: usize) -> Vec<usize> {
        if steps > FARTHEST {
            return Vec::new();
        }
        let mut found = Vec::new();
        for (index, at) in &self.nodes[node].parts {
            let class = &self.files[*index].types[*at];
            // The types in the type itself are not seen where its supertypes are named.
            let scope = Scope {
                file: *index,
                space: &class.space,
                around: self.around(*index, class.outer),
                hidden: vec![&class.hidden],
                is_in_body: false,
                unseen: self.unseen(*index, *at),
            };
            for (how, mention) in &class.supers {
                let types = if *how == Super::Within {
                    let within = Scope { around: self.around(*index, Some(*at)), hidden: vec![], ..scope };
                    self.types_of(&within, mention, steps + 1)
                } else {
                    self.types_of(&scope, mention, steps + 1)
                };
                found.extend(types.unwrap_or_default().into_iter().map(|(node, _)| node));
            }
        }
        found
    }

    fn unseen(&self, index: usize, at: usize) -> &'f [String] {
        self.files[index].unseen.get(&at).map_or(&[], Vec::as_slice)
    }

    fn around(&self, index: usize, mut at: Option<usize>) -> Vec<usize> {
        let mut around = Vec::new();
        while let Some(class) = at {
            around.push(self.of[&(index, class)]);
            at = self.files[index].types[class].outer;
        }
        around
    }

    /// The types an alias stands for, each once.
    fn behind(&self, alias: AliasId, steps: usize) -> Vec<(usize, Amount)> {
        self.asked_aliases.once(alias, || {
            let mut found: Vec<(usize, Amount)> = Vec::new();
            for (node, amount) in self.find_behind(alias, steps) {
                match found.iter_mut().find(|own| own.0 == node) {
                    Some(own) => own.1 = own.1.max(amount),
                    None => found.push((node, amount)),
                }
            }
            found
        })
    }

    fn find_behind(&self, alias: AliasId, steps: usize) -> Vec<(usize, Amount)> {
        if steps > FARTHEST {
            return Vec::new();
        }
        let of = &self.files[alias.file].aliases[alias.at];
        let scope = Scope {
            file: alias.file,
            space: &of.space,
            around: self.around(alias.file, of.outer),
            hidden: vec![&of.hidden],
            is_in_body: true,
            unseen: &[],
        };
        let direct = of.mentions.iter().filter(|mention| mention.is_direct);
        direct
            .flat_map(|mention| {
                // `type Order = Order` of an outer scope would go in a circle, which `steps` ends.
                self.types_of(&scope, mention, steps + 1)
                    .unwrap_or_default()
                    .into_iter()
                    .map(|(node, amount)| (node, amount.and(mention.amount)))
            })
            .collect()
    }

    /// The types that a written name stands for. Several when it is another name for a choice of them.
    fn types_of(&self, scope: &Scope<'_>, mention: &Mention, steps: usize) -> Result<Vec<(usize, Amount)>, Miss> {
        match self.resolve(scope, &mention.path, steps)? {
            Entity::Type(node) => Ok(vec![(node, Amount::One)]),
            Entity::Alias(alias) => Ok(self.behind(alias, steps + 1)),
            Entity::Space(_) => Err(Miss::Outside),
        }
    }

    fn resolve(&self, scope: &Scope<'_>, path: &[String], steps: usize) -> Found {
        if steps > FARTHEST {
            return Err(Miss::Outside);
        }
        let family = self.files[scope.file].language.family();
        let (first, rest) = path.split_first().ok_or(Miss::Outside)?;
        if scope.hidden.iter().any(|names| names.contains(first)) || first == "Self" {
            return Err(Miss::Outside);
        }
        if first.is_empty() {
            return self.walk(family, Entity::Space(String::new()), rest, scope.file, steps);
        }
        if family == Family::Rust
            && let Some((space, rest)) = self.rust_root(scope.space, path)
        {
            return self.walk(family, Entity::Space(space), rest, scope.file, steps);
        }
        let (start, rest) = self.start(scope, family, path, steps)?;
        self.walk(family, start, rest, scope.file, steps)
    }

    fn walk(&self, family: Family, mut at: Entity, names: &[String], near: usize, steps: usize) -> Found {
        for name in names {
            at = self.inside(family, &at, name, near, steps + 1)?;
        }
        Ok(at)
    }

    /// What the beginning of a path is, from the innermost scope to the outermost.
    fn start<'p>(
        &self,
        scope: &Scope<'_>,
        family: Family,
        path: &'p [String],
        steps: usize,
    ) -> Result<(Entity, &'p [String]), Miss> {
        let (first, rest) = (&path[0], &path[1..]);
        let file = self.files[scope.file];
        let found = |found: Found| found.map(|entity| (entity, rest));
        match family {
            Family::Php => return self.php_start(scope, path, steps),
            Family::Ruby => return found(self.ruby_start(scope, first, steps)),
            _ => {}
        }

        if family != Family::Script {
            for (depth, node) in scope.around.iter().enumerate() {
                // In a method of Python the class around it is no scope.
                if family == Family::Python && (depth > 0 || !scope.is_in_body) {
                    break;
                }
                match self.inside(family, &Entity::Type(*node), first, scope.file, steps + 1) {
                    Err(Miss::Outside) => {}
                    other => return found(other),
                }
                if self.files[self.nodes[*node].parts[0].0].types[self.nodes[*node].parts[0].1].name == *first {
                    return Ok((Entity::Type(*node), rest));
                }
            }
        }

        let in_space = |space: &str| -> Option<Found> {
            let id = joined(space, first);
            self.declared(family, &id, scope.file)
                .or_else(|| self.has_space(family, &id).then(|| Ok(Entity::Space(id.clone()))))
        };
        // Blocks in the file, such as a namespace.
        let mut space = scope.space;
        while space != file.space {
            if let Some(own) = in_space(space) {
                return found(own);
            }
            if let Some((entity, used)) = self.imported(scope, space, path, steps)? {
                return Ok((entity, &path[used..]));
            }
            if family == Family::Rust {
                break;
            }
            match outer(space) {
                Some(outer) if outer.len() >= file.space.len() => space = outer,
                _ => break,
            }
        }
        if family != Family::Rust || scope.space == file.space {
            if let Some((entity, used)) = self.imported(scope, &file.space, path, steps)? {
                return Ok((entity, &path[used..]));
            }
            if let Some(own) = in_space(&file.space) {
                return found(own);
            }
        }

        let imports: Vec<_> = file
            .imports
            .iter()
            .filter(|import| import.bound == Bound::Wildcard && is_in(scope.space, &import.space, family))
            .map(|import| (scope.file, import))
            .chain(self.for_all(scope.file))
            .collect();
        if let Some(from_all) = self.by_wildcard(family, &imports, first, steps + 1) {
            return found(from_all);
        }
        // With its full name, from the outermost package.
        if matches!(family, Family::Jvm | Family::CSharp | Family::Cpp)
            && !rest.is_empty()
            && let Some(own) = in_space("")
        {
            return found(own);
        }
        // `Shop.Order` with the name of the target.
        if family == Family::Swift
            && !rest.is_empty()
            && let Some(home) = &self.homes[scope.file]
            && (home.rsplit('/').next() == Some(first)
                || file.imports.iter().any(|it| it.module.as_ref() == Some(first)) && self.is_target(first))
        {
            return Ok((Entity::Space(String::new()), rest));
        }
        if family == Family::Rust
            && !rest.is_empty()
            && let Some(space) = self.rust_package(first)
        {
            return Ok((Entity::Space(space), rest));
        }
        // Something from elsewhere may be meant when the file takes everything from there.
        let takes_all = imports.iter().any(|(index, import)| self.target(*index, import, steps + 1).is_err());
        let last = path.last().map_or("", String::as_str);
        let is_known = path.len() == 1 && self.known.contains(&(family, last));
        Err(if is_known && !takes_all { Miss::Unknown } else { Miss::Outside })
    }

    fn is_target(&self, name: &str) -> bool {
        self.homes.iter().flatten().any(|home| home.rsplit('/').next() == Some(name))
    }

    /// A name that nothing explains.
    fn unknown(&self, family: Family, name: &str) -> Miss {
        if self.known.contains(&(family, name)) { Miss::Unknown } else { Miss::Outside }
    }

    /// PHP looks at the imports and in the namespace itself, and nowhere else.
    fn php_start<'p>(
        &self,
        scope: &Scope<'_>,
        path: &'p [String],
        steps: usize,
    ) -> Result<(Entity, &'p [String]), Miss> {
        let (first, rest) = (&path[0], &path[1..]);
        if first == "namespace" {
            return Ok((Entity::Space(scope.space.to_owned()), rest));
        }
        if let Some((entity, used)) = self.imported(scope, scope.space, path, steps)? {
            return Ok((entity, &path[used..]));
        }
        let id = joined(scope.space, first);
        if let Some(own) = self.declared(Family::Php, &id, scope.file) {
            return own.map(|entity| (entity, rest));
        }
        if self.has_space(Family::Php, &id) {
            return Ok((Entity::Space(id), rest));
        }
        Err(if rest.is_empty() { self.unknown(Family::Php, first) } else { Miss::Outside })
    }

    /// Ruby looks through what is written around the name, then through what the class has from others, then outside.
    fn ruby_start(&self, scope: &Scope<'_>, first: &str, steps: usize) -> Found {
        let family = Family::Ruby;
        let own = |space: &str| {
            let id = joined(space, first);
            let declared = self.declared(family, &id, scope.file);
            declared.or_else(|| self.has_space(family, &id).then_some(Ok(Entity::Space(id))))
        };
        for node in &scope.around {
            if let Some(found) = own(&self.nodes[*node].id) {
                return found;
            }
        }
        let mut space = scope.space;
        while !space.is_empty() {
            if let Some(found) = own(space).filter(|_| !scope.unseen.iter().any(|it| it == space)) {
                return found;
            }
            space = outer(space).unwrap_or_default();
        }
        if let Some(class) = scope.around.first() {
            match self.inherited(family, *class, first, scope.file, steps + 1) {
                Err(Miss::Outside) => {}
                found => return found,
            }
        }
        own("").unwrap_or_else(|| Err(self.unknown(family, first)))
    }

    /// `global using` of C# holds in all files of a project, which is the folder with the file and those in it.
    fn for_all(&self, index: usize) -> Vec<(usize, &'f Import)> {
        if self.files[index].language != Language::CSharp {
            return Vec::new();
        }
        let files = self.files.iter().enumerate().filter(|(_, file)| file.language == Language::CSharp);
        let all = files.flat_map(|(index, file)| file.imports.iter().map(move |import| (index, file, import)));
        all.filter(|(_, file, import)| {
            let folder = file.path.rsplit_once('/').map_or("", |(folder, _)| folder);
            import.is_global && std::path::Path::new(&self.files[index].path).starts_with(folder)
        })
        .map(|(index, _, import)| (index, import))
        .collect()
    }

    /// Names that the file imports by themselves, and how many names of the path that explains.
    fn imported(
        &self,
        scope: &Scope<'_>,
        space: &str,
        path: &[String],
        steps: usize,
    ) -> Result<Option<(Entity, usize)>, Miss> {
        let file = self.files[scope.file];
        let mut best: Option<(usize, &Import)> = None;
        for import in file.imports.iter().filter(|import| import.space == space) {
            let used = match &import.bound {
                Bound::Name(bound) if path.starts_with(bound) => bound.len(),
                Bound::Package
                    if import.module.as_ref().is_some_and(|module| self.is_called(scope.file, module, &path[0])) =>
                {
                    1
                }
                _ => continue,
            };
            // A later one takes the name of an earlier one.
            if best.is_none_or(|(most, _)| used >= most) {
                best = Some((used, import));
            }
        }
        let Some((used, import)) = best else { return Ok(None) };
        Ok(Some((self.target(scope.file, import, steps + 1)?, used)))
    }

    fn is_called(&self, index: usize, module: &str, name: &str) -> bool {
        let own = self.module(index, module).ok().and_then(|space| {
            let files = self.in_space.get(&(Family::Go, space.as_str()))?;
            files.iter().filter_map(|file| self.files[*file].package.as_deref()).find(|name| !name.ends_with("_test"))
        });
        own.or_else(|| module.rsplit('/').next()) == Some(name)
    }
}

/// Does an import in one block hold in another?
fn is_in(space: &str, block: &str, family: Family) -> bool {
    space == block
        || family != Family::Rust
            && (block.is_empty() || space.strip_prefix(block).is_some_and(|rest| rest.starts_with('/')))
}

/// `../pay` from a folder.
fn relative(folder: &str, path: &str) -> Option<String> {
    let mut parts: Vec<_> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// How a language separates the names of a space.
fn shown(language: Language, space: &str) -> String {
    match language.family() {
        Family::Jvm | Family::CSharp | Family::Swift => space.replace('/', "."),
        Family::Cpp | Family::Ruby => space.replace('/', "::"),
        Family::Php => space.replace('/', "\\"),
        Family::Script | Family::Python | Family::Rust | Family::Go => space.to_owned(),
    }
}

/// A name of several parts, as its language writes it.
fn whole(language: Language, path: &Path) -> String {
    match language {
        Language::Php => path.join("\\"),
        Language::Ruby => path.join("::"),
        _ => path.join("."),
    }
}

/// The ends and the kind.
type RelationKey = (usize, usize, RelationKind);

/// Collects what is known about each class before it is put into a map.
struct Builder<'l, 'f> {
    linker: &'l Linker<'f>,
    classes: Vec<Class>,
    /// How many, and the members that say so.
    relations: BTreeMap<RelationKey, (Option<Amount>, Vec<String>)>,
    unresolved: HashSet<Unresolved>,
}

impl Builder<'_, '_> {
    fn relate(&mut self, from: usize, to: usize, kind: RelationKind, amount: Option<Amount>, member: Option<&str>) {
        // That a class names itself is seen at its members.
        if from == to && matches!(kind, RelationKind::Uses | RelationKind::Extends | RelationKind::Implements) {
            return;
        }
        let relation = self.relations.entry((from, to, kind)).or_default();
        relation.0 = relation.0.max(amount);
        if let Some(member) = member.filter(|member| !relation.1.iter().any(|own| own == member)) {
            relation.1.push(member.to_owned());
        }
    }

    fn doubt(&mut self, node: usize, path: &Path, miss: Miss) {
        let doubt = match miss {
            Miss::Outside => return,
            Miss::Ambiguous => Doubt::Ambiguous,
            Miss::Unknown => Doubt::Unexplained,
        };
        let class = self.classes[node].id.clone();
        self.unresolved.insert(Unresolved { class, name: whole(self.linker.nodes[node].language, path), doubt });
    }

    fn member(&mut self, node: usize, scope: &Scope<'_>, member: &ReadMember) {
        for mention in &member.mentions {
            match self.linker.types_of(scope, mention, 0) {
                Ok(types) => {
                    for (to, amount) in types {
                        let (kind, amount) = if mention.is_direct {
                            (RelationKind::Holds, Some(amount.and(mention.amount)))
                        } else {
                            (RelationKind::Uses, None)
                        };
                        self.relate(node, to, kind, amount, Some(&member.member.name));
                    }
                }
                Err(miss) => self.doubt(node, &mention.path, miss),
            }
        }
    }

    fn above(&mut self, node: usize, scope: &Scope<'_>, how: Super, mention: &Mention) {
        let types = match self.linker.types_of(scope, mention, 0) {
            Ok(types) if !types.is_empty() => types,
            other => {
                self.classes[node].outside.push(whole(self.linker.nodes[node].language, &mention.path));
                self.doubt(node, &mention.path, other.err().unwrap_or(Miss::Outside));
                return;
            }
        };
        for (to, _) in types {
            let (own, other) = (self.linker.nodes[node].kind, self.linker.nodes[to].kind);
            let kind = match how {
                Super::Extends => RelationKind::Extends,
                Super::Implements => RelationKind::Implements,
                Super::Either | Super::Within if other.is_implemented() && !own.is_implemented() => {
                    RelationKind::Implements
                }
                Super::Either | Super::Within => RelationKind::Extends,
            };
            self.relate(node, to, kind, None, None);
        }
    }

    fn part(&mut self, node: usize, index: usize, at: usize) {
        let linker = self.linker;
        let file = linker.files[index];
        let class = &file.types[at];
        let scope = |around: Vec<usize>, is_in_body| Scope {
            file: index,
            space: &class.space,
            around,
            hidden: vec![&class.hidden],
            is_in_body,
            unseen: linker.unseen(index, at),
        };
        let outside = scope(linker.around(index, class.outer), false);
        let within = scope(linker.around(index, Some(at)), false);
        for (how, mention) in &class.supers {
            self.above(node, if *how == Super::Within { &within } else { &outside }, *how, mention);
        }
        for member in &class.members {
            let is_in_body = matches!(member.member.kind, MemberKind::Field | MemberKind::Constant);
            let mut scope = scope(linker.around(index, Some(at)), is_in_body);
            scope.hidden.push(&member.hidden);
            self.member(node, &scope, member);
            self.classes[node].members.push(member.member.clone());
        }
        self.classes[node].places.push(class.place.clone());
    }

    /// What is written outside of its class. The rest is returned for the file.
    fn detached(&mut self, index: usize, outlines: &mut [Vec<u64>]) -> (Vec<Member>, Vec<u64>) {
        let linker = self.linker;
        let file = linker.files[index];
        let (mut left, mut rest) = (Vec::new(), Vec::new());
        for part in &file.detached {
            let mut scope = Scope {
                file: index,
                space: &part.space,
                around: vec![],
                hidden: vec![],
                is_in_body: false,
                unseen: &[],
            };
            let owner = linker.types_of(&scope, &part.owner, 0);
            scope.hidden.push(&part.hidden);
            let node = match owner.as_deref() {
                Ok([(node, _)]) => *node,
                _ => {
                    rest.push(part.outline);
                    let by = if matches!(file.language.family(), Family::Script | Family::Swift) { "." } else { "::" };
                    let owner = part.owner.path.join(by);
                    left.extend(part.members.iter().map(|member| {
                        let mut member = member.member.clone();
                        member.name = format!("{owner}{by}{}", member.name);
                        member
                    }));
                    continue;
                }
            };
            scope.around.push(node);
            for (how, mention) in &part.supers {
                self.above(node, &scope, *how, mention);
            }
            if matches!(file.language, Language::Rust | Language::Swift) {
                outlines[node].push(part.outline);
                self.classes[node].places.push(part.place.clone());
            }
            for member in &part.members {
                let mut scope = Scope { hidden: scope.hidden.clone(), around: scope.around.clone(), ..scope };
                scope.hidden.push(&member.hidden);
                self.member(node, &scope, member);
                self.put(node, member.member.clone(), file.language);
            }
        }
        (left, rest)
    }

    /// C++ declares a function in the class and writes it somewhere else, which is one member.
    fn put(&mut self, node: usize, member: Member, language: Language) {
        let members = &mut self.classes[node].members;
        let is_same = |own: &&mut Member| {
            own.name == member.name && own.places.iter().all(|place| !member.places.contains(place))
        };
        if language == Language::Cpp {
            let count = members.iter().filter(|own| own.name == member.name).count();
            let same =
                members.iter_mut().find(|own| is_same(own) && (count == 1 || own.parameters == member.parameters));
            if let Some(own) = same {
                own.text = number((own.text, member.text));
                own.places.extend(member.places);
                return;
            }
        }
        members.push(member);
    }
}

/// Joins what all files declare to one map.
pub fn link(files: &[&File], projects: &Projects) -> ClassMap {
    let linker = Linker::new(files, projects);
    let count = linker.types.values().map(Vec::len);
    debug_assert_eq!(count.sum::<usize>(), linker.nodes.len());
    let class = |node: &Node<'_>| {
        let (index, at) = node.parts[0];
        let space = &linker.files[index].types[at].space;
        let has_twin = linker.types[&(node.language.family(), node.id.clone())].len() > 1;
        // Several programs of a repository may each have one.
        let id = if has_twin { format!("{}@{}", node.id, node.file.path) } else { node.id.clone() };
        Class {
            id,
            name: node.name.clone(),
            space: shown(node.language, space),
            kind: node.kind,
            places: Vec::new(),
            members: Vec::new(),
            outside: Vec::new(),
            outline: 0,
        }
    };
    let classes = linker.nodes.iter().map(class).collect();
    let mut builder = Builder { linker: &linker, classes, relations: BTreeMap::new(), unresolved: HashSet::new() };
    let mut outlines = vec![Vec::new(); linker.nodes.len()];
    for (node, of) in linker.nodes.iter().enumerate() {
        for (index, at) in &of.parts {
            builder.part(node, *index, *at);
            outlines[node].push(linker.files[*index].types[*at].outline);
        }
    }
    let mut loose = Vec::new();
    for (index, file) in linker.files.iter().enumerate() {
        let (mut members, mut rest) = builder.detached(index, &mut outlines);
        members.extend(file.loose.iter().map(|member| member.member.clone()));
        members.sort_by(|a, b| a.places.cmp(&b.places));
        rest.insert(0, file.outline);
        let name = file.path.rsplit('/').next().unwrap_or(&file.path).to_owned();
        loose.push(Class {
            id: format!("file:{}", file.path),
            name,
            space: file.path.rsplit_once('/').map_or("", |(folder, _)| folder).to_owned(),
            kind: ClassKind::File,
            places: vec![Place { path: file.path.clone().into(), first: 1, last: file.lines.max(1) }],
            members,
            outside: Vec::new(),
            outline: number(rest),
        });
    }

    let Builder { mut classes, relations, unresolved, .. } = builder;
    for (class, outlines) in classes.iter_mut().zip(outlines) {
        class.outline = number(outlines);
        class.outside.sort();
        class.outside.dedup();
    }
    let relations = relations.into_iter().map(|((from, to, kind), (amount, members))| Relation {
        from: classes[from].id.clone(),
        to: classes[to].id.clone(),
        kind,
        amount,
        members,
    });
    let relations = without_repetition(relations.collect());
    classes.extend(loose);
    let mut unresolved: Vec<_> = unresolved.into_iter().collect();
    unresolved.sort();
    ClassMap { classes, relations, unresolved }
}
