//! Follows names from file to file, by the scopes of each language.
//!
//! What is not certain is not a relation: a name that fits several classes, or one that nothing in the file explains,
//! is listed as unresolved instead.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::Hash;

use kw_core::classes::{
    Amount, Class, ClassKind, ClassMap, Doubt, Member, MemberKind, Place, Relation, RelationKind, Unresolved,
    without_repetition,
};

use crate::projects::{Form, Package, Projects, plain};
use crate::source::{
    Bound, Import, Item, MOST_SUPERS, Path, Reach, ReadMember, ReadType, Relative, Source, Super, joined, number,
    relative,
};
use crate::written::Mention;
use crate::{Family, File, Language};

/// The name under which a module of CommonJS gives what it is as a whole.
pub(crate) const WHOLE: &str = "module.exports";
/// Names that lead to names that lead to names. More of them go in a circle.
const FARTHEST: usize = 16;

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
    /// The part and the number there of each supertype that is looked through for names.
    supers: Vec<((usize, usize), usize)>,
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
    /// See [`Source::nesting`].
    nesting: Option<&'a [String]>,
    /// See [`crate::source::Reader::block`].
    block: usize,
}

impl<'a> Scope<'a> {
    /// Where the name of an extended type is written.
    fn around_extension(file: usize, space: &'a str) -> Self {
        Self { file, space, around: vec![], hidden: vec![], is_in_body: false, nesting: None, block: 0 }
    }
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
    /// All of them.
    targets: HashSet<String>,
    /// Without the package.
    target_names: HashSet<String>,
    nodes: Vec<Node<'f>>,
    /// Which node a type of a file is.
    of: HashMap<(usize, usize), usize>,
    types: HashMap<(Family, String), Vec<usize>>,
    aliases: HashMap<(Family, String), Vec<AliasId>>,
    spaces: HashSet<(Family, String)>,
    in_space: HashMap<(Family, &'f str), Vec<usize>>,
    /// Last names of types.
    known: HashSet<(Family, &'f str)>,
    /// Extensions of Swift that add supertypes, by the type: the file, and the number there.
    extended: HashMap<usize, Vec<(usize, usize)>>,
    asked_supers: Asked<usize, Vec<usize>>,
    asked_aliases: Asked<AliasId, Vec<(usize, Amount)>>,
    asked_spaces: Asked<(Family, String, String), Option<Found>>,
    /// See [`Linker::passes_on_unknown`].
    unknown: RefCell<HashMap<String, bool>>,
}

fn all_spaces(space: &str) -> impl Iterator<Item = &str> {
    let ends = space.match_indices('/').map(|(at, _)| at).chain([space.len()]);
    ends.map(|end| &space[..end])
}

/// Is one of two files in the folder of the other, or further in? Without a Gemfile nothing says that two folders beside
/// each other are one program.
fn is_along(one: &str, other: &str) -> bool {
    let is_in = |folder: &str, path: &str| {
        folder.is_empty() || path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
    };
    let folder = |path: &'_ str| path.rsplit_once('/').map_or(0, |(folder, _)| folder.len());
    is_in(&one[..folder(one)], other) || is_in(&other[..folder(other)], one)
}

/// How many folders two have in common from the outermost on.
fn shared(one: &str, other: &str) -> usize {
    one.split('/').zip(other.split('/')).take_while(|(one, other)| !one.is_empty() && one == other).count()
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

/// A full name after what is known about its beginnings.
fn moved(moves: &[(String, String)], name: &str) -> String {
    moves.iter().fold(name.to_owned(), |name, (taken, meant)| match name.strip_prefix(taken.as_str()) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => {
            format!("{meant}{rest}").trim_start_matches('/').to_owned()
        }
        _ => name,
    })
}

/// The files with the full names that only all of them together say: which `Shop` a `class Shop::Order` of Ruby is in.
fn settled<'f>(files: &[&'f File], projects: &Projects) -> Vec<Cow<'f, Source>> {
    let is_ruby = |file: &&File| file.0.language == Language::Ruby;
    let home = |file: &&File| projects.home(Family::Ruby, &file.0.path).filter(|_| is_ruby(file));
    let homes: Vec<Option<String>> = files.iter().map(home).collect();
    let mut certain: HashMap<String, HashSet<Option<&str>>> = HashMap::new();
    for (file, home) in files.iter().zip(&homes) {
        for name in &file.0.certain {
            certain.entry(name.clone()).or_default().insert(home.as_deref());
        }
    }
    let depths: Vec<Vec<usize>> = files.iter().map(|file| depths(&file.0.relatives)).collect();
    let mut moves: Vec<Vec<Vec<(String, String)>>> =
        files.iter().map(|file| vec![Vec::new(); file.0.relatives.len()]).collect();
    let deepest = depths.iter().flatten().max().map_or(0, |deepest| deepest + 1);
    // From the outside in: what is in a class with such a name is certain only after it, and can be meant further in.
    for depth in 0..deepest {
        for (((file, depths), moves), home) in files.iter().zip(&depths).zip(&mut moves).zip(&homes) {
            for (at, it) in file.0.relatives.iter().enumerate().filter(|(at, _)| depths[*at] == depth) {
                let mut all = it.outer.and_then(|outer| moves.get(outer)).cloned().unwrap_or_default();
                let choices: Vec<_> = it.choices.iter().map(|choice| moved(&all, choice)).collect();
                // Another gem of the repository can have the same modules, and the own ones count before those.
                let is_own = |choice: &&String| certain.get(*choice).is_some_and(|all| all.contains(&home.as_deref()));
                let known = choices.iter().find(is_own).or_else(|| choices.iter().find(|it| certain.contains_key(*it)));
                // The last one is outside of every module: something from elsewhere, such as `ActiveRecord::Base`.
                let meant = known.or(it.choices.last()).cloned();
                let taken = moved(&all, &it.taken);
                all.extend(meant.filter(|meant| *meant != taken).map(|meant| (taken, meant)));
                moves[at] = all;
            }
        }
        for (((file, depths), moves), home) in files.iter().zip(&depths).zip(&moves).zip(&homes) {
            for (name, relative) in file.0.awaited.iter().filter(|(_, relative)| depths[*relative] == depth) {
                certain.entry(moved(&moves[*relative], name)).or_default().insert(home.as_deref());
            }
        }
    }
    let settle = |(file, moves): (&&'f File, Vec<Vec<(String, String)>>)| {
        if moves.iter().all(Vec::is_empty) {
            return Cow::Borrowed(&file.0);
        }
        let mut file = file.0.clone();
        for (own, relative) in std::mem::take(&mut file.relative_of) {
            let moves = &moves[relative];
            file.types[own].space = moved(moves, &file.types[own].space);
            for space in file.nesting.get_mut(&own).into_iter().flatten() {
                *space = moved(moves, space);
            }
        }
        Cow::Owned(file)
    };
    let mut settled: Vec<_> = files.iter().zip(moves).map(settle).collect();
    leave_out_targets(&mut settled, projects);
    settled
}

/// What `extension Core.Order` declares is in `Order`, when `Core` is a target of Swift and no type. The target stays in the
/// name where it tells two of them apart, such as when the extending target has an `Order` as well.
fn leave_out_targets(files: &mut [Cow<'_, Source>], projects: &Projects) {
    let is_swift = |file: &Source| file.language == Language::Swift;
    let home = |file: &Source| projects.home(Family::Swift, &file.path).filter(|_| is_swift(file));
    let last = |home: String| home.rsplit('/').next().map(str::to_owned);
    let homes: Vec<Option<String>> = files.iter().map(|file| home(file).and_then(last)).collect();
    let mut targets: HashSet<String> = homes.iter().flatten().cloned().collect();
    for class in files.iter().filter(|file| is_swift(file)).flat_map(|file| &file.types) {
        if class.outer.is_none() && class.space.is_empty() {
            targets.remove(&class.name);
        }
    }
    // Which targets each name of a type stands for in each target. None is the target itself.
    let mut meant: HashMap<(&str, String), HashSet<Option<String>>> = HashMap::new();
    for (file, home) in files.iter().zip(&homes) {
        let Some(home) = home else { continue };
        let types = file.types.iter().filter(|class| class.outer.is_none()).map(|class| (&class.space, &class.name));
        let aliases =
            file.aliases.iter().filter(|alias| alias.outer.is_none()).map(|alias| (&alias.space, &alias.name));
        for (space, name) in types.chain(aliases) {
            let (target, name) = match space.split_once('/') {
                Some((first, rest)) if targets.contains(first) => (Some(first).filter(|first| first != home), rest),
                _ if space.is_empty() => (None, name.as_str()),
                _ => continue,
            };
            let name = name.split('/').next().unwrap_or(name).to_owned();
            meant.entry((home, name)).or_default().insert(target.map(str::to_owned));
        }
    }
    let has_several = |home: &str, rest: &str| {
        let name = rest.split('/').next().unwrap_or(rest).to_owned();
        meant.get(&(home, name)).is_some_and(|targets| targets.len() > 1)
    };
    for (file, home) in files.iter_mut().zip(&homes).filter(|(_, home)| home.is_some()) {
        let own = |space: &str| {
            let (first, rest) = space.split_once('/')?;
            let is_seen = home.as_deref() == Some(first)
                || file.imports.iter().any(|import| import.module.as_deref() == Some(first));
            let is_told_apart = home.as_deref() != Some(first) && has_several(home.as_deref()?, rest);
            (is_seen && targets.contains(first) && !is_told_apart).then(|| rest.to_owned())
        };
        let types: Vec<_> = file.types.iter().map(|class| own(&class.space)).collect();
        let aliases: Vec<_> = file.aliases.iter().map(|alias| own(&alias.space)).collect();
        if types.iter().chain(&aliases).all(Option::is_none) {
            continue;
        }
        let file = file.to_mut();
        let types = file.types.iter_mut().map(|class| &mut class.space).zip(types);
        let aliases = file.aliases.iter_mut().map(|alias| &mut alias.space).zip(aliases);
        types.chain(aliases).for_each(|(space, own)| *space = own.unwrap_or_else(|| std::mem::take(space)));
    }
}

/// In how many others each of them is. The one around comes first.
fn depths(relatives: &[Relative]) -> Vec<usize> {
    let mut depths: Vec<usize> = Vec::with_capacity(relatives.len());
    for it in relatives {
        let around = it.outer.and_then(|outer| depths.get(outer));
        depths.push(around.map_or(0, |around| around + 1));
    }
    depths
}

impl<'f> Linker<'f> {
    fn new(files: Vec<&'f Source>, projects: &'f Projects) -> Self {
        let homes: Vec<_> = files.iter().map(|file| projects.home(file.language.family(), &file.path)).collect();
        let targets: HashSet<String> = homes.iter().flatten().cloned().collect();
        let last = |home: &String| home.rsplit('/').next().unwrap_or(home).to_owned();
        let mut linker = Self {
            files,
            projects,
            homes,
            target_names: targets.iter().map(last).collect(),
            targets,
            nodes: Vec::new(),
            of: HashMap::new(),
            types: HashMap::new(),
            aliases: HashMap::new(),
            spaces: HashSet::new(),
            in_space: HashMap::new(),
            known: HashSet::new(),
            extended: HashMap::new(),
            asked_supers: Asked::default(),
            asked_aliases: Asked::default(),
            asked_spaces: Asked::default(),
            unknown: RefCell::default(),
        };
        for index in 0..linker.files.len() {
            linker.declare(index);
        }
        linker.extended = linker.extensions();
        linker
    }

    fn extensions(&self) -> HashMap<usize, Vec<(usize, usize)>> {
        let mut found: HashMap<_, Vec<_>> = HashMap::new();
        for (index, file) in self.files.iter().enumerate().filter(|(_, file)| file.language == Language::Swift) {
            for (at, part) in file.detached.iter().enumerate().filter(|(_, part)| !part.supers.is_empty()) {
                let owner = self.types_of(&Scope::around_extension(index, &part.space), &part.owner, 0);
                if let Ok([(node, _)]) = owner.as_deref() {
                    let all = found.entry(*node).or_default();
                    if all.len() < MOST_SUPERS {
                        all.push((index, at));
                    }
                }
            }
        }
        found
    }

    /// The same supertype in many parts counts once.
    fn add_supers(&mut self, node: usize, part: (usize, usize), class: &ReadType) {
        let place = |(index, at): (usize, usize)| {
            let class = &self.files[index].types[at];
            (index, class.outer, class.space.as_str(), self.nesting(index, at))
        };
        let mut new = Vec::new();
        for (nth, named) in class.supers.iter().enumerate() {
            let known = &self.nodes[node].supers;
            let is_same = |((index, at), nth): &((usize, usize), usize)| {
                self.files[*index].types[*at].supers[*nth] == *named && place((*index, *at)) == place(part)
            };
            if known.len() + new.len() < MOST_SUPERS && !known.iter().any(is_same) {
                new.push((part, nth));
            }
        }
        self.nodes[node].supers.extend(new);
    }

    fn declare(&mut self, index: usize) {
        let file = self.files[index];
        let family = file.language.family();
        self.in_space.entry((family, file.space.as_str())).or_default().push(index);
        let own = file.types.iter().map(|class| class.space.as_str());
        // An extension can add nothing but other names.
        let added = file.aliases.iter().filter(|_| family == Family::Swift).map(|alias| alias.space.as_str());
        for space in own.chain(added).chain([file.space.as_str()]).flat_map(all_spaces) {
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
                    && self.homes[other] == self.homes[index]
                    && (family != Family::Ruby
                        || self.homes[index].is_some()
                        || is_along(&self.files[other].path, &file.path));
                is_partial || other == index
            });
            let node = whole.unwrap_or_else(|| {
                self.nodes.push(Node {
                    id,
                    name: names.join("."),
                    language: file.language,
                    parts: Vec::new(),
                    supers: Vec::new(),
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
            self.add_supers(node, (index, at), class);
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
        let mut types = Cow::Borrowed(self.types.get(&key).map_or(&[][..], Vec::as_slice));
        let mut aliases = Cow::Borrowed(self.aliases.get(&key).map_or(&[][..], Vec::as_slice));
        match family {
            Family::Swift => {
                types.to_mut().retain(|node| {
                    let (file, at) = self.nodes[*node].parts[0];
                    self.reaches(near, file, Item::Type(at))
                });
                aliases.to_mut().retain(|alias| self.reaches(near, alias.file, Item::Alias(alias.at)));
                let outermost = id.split('/').next();
                let is_seen = |alias: &AliasId| self.sees_file(near, alias.file, outermost);
                let is_seen_type = |node: &usize| self.sees(near, *node);
                if types.len() + aliases.len() > 1 && (types.iter().any(is_seen_type) || aliases.iter().any(is_seen)) {
                    types.to_mut().retain(is_seen_type);
                    aliases.to_mut().retain(is_seen);
                }
                // What the own target has hides what it imports.
                let is_own = |file: usize| self.homes[near].is_some() && self.homes[file] == self.homes[near];
                let is_own_type = |node: &usize| is_own(self.nodes[*node].parts[0].0);
                if types.iter().any(is_own_type) || aliases.iter().any(|alias| is_own(alias.file)) {
                    types.to_mut().retain(is_own_type);
                    aliases.to_mut().retain(|alias| is_own(alias.file));
                }
            }
            // `order.js` beside `order.ts` is the same module, and an import takes the one with types.
            Family::Script if self.is_typed(near) => {
                types.to_mut().retain(|node| !self.has_typed_twin(self.nodes[*node].parts[0].0));
                aliases.to_mut().retain(|alias| !self.has_typed_twin(alias.file));
            }
            Family::Script if types.len() + aliases.len() > 1 => {
                let is_first = |file: usize| file == near || self.is_typed(file);
                let is_first_type = |node: &usize| is_first(self.nodes[*node].parts[0].0);
                if types.iter().any(is_first_type) || aliases.iter().any(|alias| is_first(alias.file)) {
                    types.to_mut().retain(is_first_type);
                    aliases.to_mut().retain(|alias| is_first(alias.file));
                }
            }
            _ => {}
        }
        if !types.is_empty() {
            return Some(match &types[..] {
                [one] if !self.sees(near, *one) => Err(Miss::Unknown),
                [one] => Ok(Entity::Type(*one)),
                several => self.nearest(several, near).map(Entity::Type).ok_or(Miss::Ambiguous),
            });
        }
        let here = aliases.iter().find(|alias| alias.file == near);
        match (&aliases[..], here) {
            ([], _) => None,
            (_, Some(alias)) | ([alias], None) => Some(Ok(Entity::Alias(*alias))),
            _ => Some(Err(Miss::Ambiguous)),
        }
    }

    /// `name` in a type itself. Two targets of Swift can each have a type of the same name, with others inside.
    fn declared_in(&self, family: Family, node: usize, name: &str, near: usize) -> Option<Found> {
        let id = joined(&self.nodes[node].id, name);
        if family == Family::Swift {
            let home = |node: usize| {
                let (file, at) = self.nodes[node].parts[0];
                self.homes[file].as_ref().filter(|_| self.reaches(near, file, Item::Type(at)))
            };
            let own = self.homes[self.nodes[node].parts[0].0].as_ref();
            let all = self.types.get(&(family, id.clone())).into_iter().flatten().copied();
            let mut beside = all.filter(|inner| own.is_some() && home(*inner) == own);
            if let (Some(inner), None) = (beside.next(), beside.next()) {
                return Some(Ok(Entity::Type(inner)));
            }
            let aliases = self.aliases.get(&(family, id.clone())).into_iter().flatten();
            let mut beside = aliases.filter(|alias| {
                let is_there = own.is_some() && self.homes[alias.file].as_ref() == own;
                is_there && self.reaches(near, alias.file, Item::Alias(alias.at))
            });
            if let (Some(alias), None) = (beside.next(), beside.next()) {
                return Some(Ok(Entity::Alias(*alias)));
            }
            // A target with a type of the same name has its own inside of that.
            let outer = || self.types.get(&(family, self.nodes[node].id.clone())).into_iter().flatten().copied();
            let is_theirs = |file: usize| {
                let home = self.homes[file].as_ref();
                home != own
                    && outer().any(|other| other != node && self.homes[self.nodes[other].parts[0].0].as_ref() == home)
            };
            let types = self.types.get(&(family, id.clone())).into_iter().flatten();
            let aliases = self.aliases.get(&(family, id.clone())).into_iter().flatten();
            let mut files =
                types.map(|inner| self.nodes[*inner].parts[0].0).chain(aliases.map(|alias| alias.file)).peekable();
            if files.peek().is_some() && files.all(is_theirs) {
                return None;
            }
        }
        self.declared(family, &id, near)
    }

    /// What only the JavaScript beside a file with types has, for an import of it from another file with types.
    fn declared_beside(&self, space: &str, name: &str, near: usize) -> Option<Found> {
        // What is given as a whole is looked for in both by whoever asks.
        if !self.is_typed(near) || self.files[near].space == space || matches!(name, "default" | WHOLE) {
            return None;
        }
        let same = self.in_space.get(&(Family::Script, space)).into_iter().flatten();
        let plain = same.copied().filter(|file| self.has_typed_twin(*file));
        let mut all = plain.filter_map(|file| self.declared(Family::Script, &joined(space, name), file));
        let first = all.next()?;
        // Nobody knows whether `order.mjs` or `order.cjs` is meant.
        Some(if all.all(|other| other == first) { first } else { Err(Miss::Ambiguous) })
    }

    /// Do the types of a module pass on everything of one that is not here? Then nobody knows what they do not have.
    fn passes_on_unknown(&self, space: &str) -> bool {
        if let Some(known) = self.unknown.borrow().get(space) {
            return *known;
        }
        let found = self.has_unknown_behind(space);
        self.unknown.borrow_mut().insert(space.to_owned(), found);
        found
    }

    fn has_unknown_behind(&self, space: &str) -> bool {
        let (mut seen, mut open) = (HashSet::from([space.to_owned()]), vec![space.to_owned()]);
        while let Some(space) = open.pop() {
            let files = self.in_space.get(&(Family::Script, space.as_str())).into_iter().flatten();
            for index in files.copied().filter(|file| self.is_typed(*file)) {
                let imports = self.files[index].imports.iter();
                let all = imports.filter(|it| it.space == space && it.is_passed_on && it.bound == Bound::Wildcard);
                for (import, module) in all.filter_map(|import| Some((import, import.module.as_ref()?))) {
                    match self.module(index, module, import.is_required) {
                        Ok(next) if seen.insert(next.clone()) => open.push(next),
                        Ok(_) => {}
                        Err(_) => return true,
                    }
                }
            }
        }
        false
    }

    /// Has it types, other than JavaScript?
    fn is_typed(&self, file: usize) -> bool {
        self.files[file].language != Language::JavaScript
    }

    /// Is this `order.js` beside `order.ts`?
    fn has_typed_twin(&self, file: usize) -> bool {
        let same = || self.in_space.get(&(Family::Script, self.files[file].space.as_str())).into_iter().flatten();
        !self.is_typed(file) && same().any(|other| self.is_typed(*other))
    }

    /// Can a file of Swift name what another one keeps to itself or to its target?
    fn reaches(&self, near: usize, file: usize, item: Item) -> bool {
        match self.files[file].reach.get(&item) {
            None => true,
            Some(Reach::File) => near == file,
            Some(Reach::Target) => {
                let is_testable = |name: &str| self.files[near].testable.contains(name);
                self.homes[near] == self.homes[file] || self.is_named(near, file, is_testable)
            }
            Some(Reach::Package) => {
                let package = |of: usize| self.homes[of].as_deref().map(|home| outer(home).unwrap_or_default());
                package(near) == package(file)
            }
        }
    }

    /// Is the target of Swift that a file is in one of those that another file names? With two packages that have a target
    /// of this name, the own one is meant.
    fn is_named(&self, near: usize, file: usize, is_name: impl Fn(&str) -> bool) -> bool {
        let Some(other) = self.homes[file].as_deref() else { return false };
        let name = other.rsplit('/').next().unwrap_or(other);
        let own = self.homes[near].as_deref().map(|home| joined(outer(home).unwrap_or_default(), name));
        is_name(name) && own.filter(|own| self.targets.contains(own)).is_none_or(|own| own == other)
    }

    /// A target of Swift sees another one only when it imports it.
    fn sees(&self, near: usize, node: usize) -> bool {
        self.sees_file(near, self.nodes[node].parts[0].0, self.nodes[node].id.split('/').next())
    }

    /// The same for something in this file, inside of what has this name.
    fn sees_file(&self, near: usize, other: usize, outermost: Option<&str>) -> bool {
        let file = self.files[near];
        if file.language != Language::Swift {
            return true;
        }
        let is_imported = |name: &str| {
            let mut named = file.imports.iter().filter(|import| import.module.as_deref() == Some(name));
            named.any(|import| outermost.is_none_or(|name| import.brings(name)))
        };
        self.homes[near] == self.homes[other] || self.is_named(near, other, is_imported)
    }

    /// The one that is meant when several programs of the repository have a class of this name.
    fn nearest(&self, several: &[usize], near: usize) -> Option<usize> {
        let one = |is_meant: &dyn Fn(usize) -> bool| {
            let mut found = several.iter().copied().filter(|node| is_meant(*node));
            found.next().filter(|_| found.next().is_none())
        };
        let has_part = |node: usize, is_it: &dyn Fn(usize) -> bool| self.nodes[node].parts.iter().any(|it| is_it(it.0));
        let home = &self.homes[near];
        several
            .iter()
            .copied()
            .find(|node| has_part(*node, &|file| file == near))
            .or_else(|| one(&|node| home.is_some() && has_part(node, &|file| self.homes[file] == *home)))
            .or_else(|| one(&|node| home.is_some() && self.sees(near, node)))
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
                let id = joined(&self.nodes[*node].id, name);
                let own = self.declared_in(family, *node, name, near);
                // A module that is a type can have one inside that is none.
                if own.is_none() && family == Family::Ruby && self.has_space(family, &id) {
                    return Ok(Entity::Space(id));
                }
                let inherits = matches!(
                    family,
                    Family::Jvm | Family::CSharp | Family::Cpp | Family::Python | Family::Swift | Family::Ruby
                );
                own.unwrap_or_else(|| {
                    if inherits { self.inherited(family, *node, name, near, steps + 1) } else { Err(Miss::Outside) }
                })
            }
            Entity::Alias(alias) => {
                let found = match &self.behind(*alias, steps + 1)[..] {
                    [(node, _)] => self.inside(family, &Entity::Type(*node), name, near, steps + 1),
                    _ => Err(Miss::Outside),
                };
                let own = &self.files[alias.file].aliases[alias.at];
                // `module.exports.Line` stands beside `module.exports = Order`.
                // Another one of that name can be there for the file itself.
                if found.is_err() && own.name == WHOLE && self.files[alias.file].beside.contains(name) {
                    return self.inside(family, &Entity::Space(own.space.clone()), name, near, steps + 1);
                }
                found
            }
            Entity::Space(space) => {
                let id = joined(space, name);
                if family == Family::Script
                    && let Some(found) = self.given_instead(space, name, near, steps + 1)
                {
                    return found;
                }
                if let Some(found) = self.declared(family, &id, near) {
                    // `export *` gives the one of another module, when the module keeps its own to itself.
                    let is_kept = |found: &Entity| family == Family::Script && self.is_kept(entity, found);
                    if found.as_ref().is_ok_and(is_kept)
                        && let Some(Ok(given)) = self.passed_on(family, space, name, steps + 1)
                    {
                        return Ok(given);
                    }
                    return found;
                }
                if matches!(family, Family::Script | Family::Python | Family::Rust)
                    && let Some(found) = self.passed_on(family, space, name, steps + 1)
                {
                    return found;
                }
                if family == Family::Script
                    && let Some(found) = self.declared_beside(space, name, near)
                    && !self.passes_on_unknown(space)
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

    /// What a module gives with `export { Real as Order } from './real'`. It can have an `Order` of its own, which nobody
    /// else sees then.
    fn given_instead(&self, space: &str, name: &str, near: usize, steps: usize) -> Option<Found> {
        if name == "default" {
            return None;
        }
        let is_from_here = |file: usize| file == near || self.is_typed(near) && self.has_typed_twin(file);
        let files = self.in_space.get(&(Family::Script, space)).into_iter().flatten().copied();
        let mut files: Vec<_> = files.filter(|file| !is_from_here(*file)).collect();
        // What the one with types says counts first, for those without types as well.
        files.sort_by_key(|file| !self.is_typed(*file));
        for file in files {
            let is_it = |import: &&Import| {
                let is_named = matches!(&import.bound, Bound::Name(bound) if bound[..] == [name]);
                import.is_passed_on && import.space == space && import.module.is_some() && is_named
            };
            // What is given to `exports.Order` last counts.
            if let Some(import) = self.files[file].imports.iter().rfind(is_it) {
                // Also when that is not here: its own one is certainly not meant.
                return Some(self.target(file, import, steps + 1));
            }
            // `module.exports = { Order: Real }`
            let key = (Family::Script, joined(space, name));
            let is_other = |alias: &&AliasId| {
                let mentions = &self.files[alias.file].aliases[alias.at].mentions;
                alias.file == file && !mentions.iter().any(|mention| mention.path[..] == [name])
            };
            if self.types.contains_key(&key)
                && let Some(alias) = self.aliases.get(&key).into_iter().flatten().find(is_other)
            {
                if !self.behind(*alias, steps + 1).is_empty() {
                    return Some(Ok(Entity::Alias(*alias)));
                }
                let mentions = &self.files[file].aliases[alias.at].mentions;
                let is_from_elsewhere = |import: &Import| {
                    let is_it = |mention: &Mention| matches!(&import.bound, Bound::Name(bound) if mention.path[..] == bound[..]);
                    import.space == space && mentions.iter().any(is_it)
                };
                if self.files[file].imports.iter().any(is_from_elsewhere) {
                    return Some(Err(Miss::Outside));
                }
                // `const Mixed = mix(Order); export { Mixed as Order }` is still about its own one. Without types nobody
                // knows.
                return if self.is_typed(file) { None } else { Some(Err(Miss::Unknown)) };
            }
            if self.is_typed(file) && self.has_own(file, &joined(space, name)) {
                return None;
            }
        }
        None
    }

    fn has_own(&self, file: usize, id: &str) -> bool {
        let key = (Family::Script, id.to_owned());
        let mut types = self.types.get(&key).into_iter().flatten();
        let mut aliases = self.aliases.get(&key).into_iter().flatten();
        types.any(|node| self.nodes[*node].parts[0].0 == file) || aliases.any(|alias| alias.file == file)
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
            if let Some(found) = self.declared_in(family, above, name, near) {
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
        if family != Family::Script || name == WHOLE {
            return self.passed_on_by(&files, family, space, name, steps);
        }
        let (typed, plain): (Vec<_>, Vec<_>) = files.into_iter().partition(|file| self.is_typed(*file));
        let found = self.passed_on_by(&typed, family, space, name, steps);
        // Types beside a file may not say everything that it passes on.
        if plain.is_empty() || matches!(found, Some(Ok(_))) {
            return found;
        }
        let beside = self.passed_on_by(&plain, family, space, name, steps);
        // `export *` leaves out what a module gives as `default`.
        let is_sure = || typed.is_empty() || name == "default" || !self.passes_on_unknown(space);
        beside.filter(|_| is_sure()).or(found)
    }

    fn passed_on_by(&self, files: &[usize], family: Family, space: &str, name: &str, steps: usize) -> Option<Found> {
        let mut from_all = Vec::new();
        for index in files.iter().copied() {
            let file = self.files[index];
            if family == Family::Script && name == "default" && file.space == space {
                let Some(default) = file.default.as_deref() else {
                    // `export { default } from './order'`
                    let is_default = |import: &&Import| {
                        import.is_passed_on && import.bound == Bound::Name(vec!["default".to_owned()])
                    };
                    if let Some(import) = file.imports.iter().find(is_default) {
                        return Some(self.target(index, import, steps + 1));
                    }
                    // An import takes what a module of CommonJS is as a whole for its default.
                    let whole = self.declared(family, &joined(space, WHOLE), index);
                    return whole.or_else(|| self.passed_on(family, space, WHOLE, steps + 1));
                };
                let scope = Scope {
                    file: index,
                    space,
                    around: vec![],
                    hidden: vec![],
                    is_in_body: false,
                    nesting: None,
                    block: 0,
                };
                let own = self.declared(family, &joined(space, default), index);
                return Some(own.unwrap_or_else(|| self.resolve(&scope, &[default.to_owned()], steps + 1)));
            }
            let imports = file.imports.iter().filter(|import| import.space == space && import.is_passed_on);
            let is_named = |import: &&Import| matches!(&import.bound, Bound::Name(bound) if bound[..] == [name]);
            // What a module of CommonJS gives last under a name counts.
            let mut named = imports.clone().filter(is_named);
            let named = if family == Family::Script { named.next_back() } else { named.next() };
            if let Some(import) = named {
                return Some(self.target(index, import, steps + 1));
            }
            from_all.extend(imports.filter(|import| import.bound == Bound::Wildcard).map(|import| (index, import)));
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
                    // `export *` passes on only what the other module gives itself.
                    let is_kept = family == Family::Script && self.is_kept(&from, &entity);
                    found.push((entity, is_kept));
                }
            }
        }
        if found.iter().any(|(_, is_kept)| !is_kept) {
            found.retain(|(_, is_kept)| !is_kept);
        }
        let (first, _) = found.pop()?;
        Some(if found.iter().all(|(other, _)| *other == first) { Ok(first) } else { Err(Miss::Ambiguous) })
    }

    /// Is this certainly not among what the module exports? One that it has from elsewhere can have another name there.
    fn is_kept(&self, module: &Entity, entity: &Entity) -> bool {
        let (file, name) = match entity {
            Entity::Type(node) => (self.nodes[*node].parts[0].0, self.nodes[*node].name.as_str()),
            Entity::Alias(alias) => (alias.file, self.files[alias.file].aliases[alias.at].name.as_str()),
            Entity::Space(_) => return false,
        };
        let is_its_own = matches!(module, Entity::Space(space) if *space == self.files[file].space);
        is_its_own && self.files[file].given.as_ref().is_some_and(|given| !given.contains(name))
    }

    /// What an import brings.
    fn target(&self, index: usize, import: &Import, steps: usize) -> Found {
        if steps > FARTHEST {
            return Err(Miss::Outside);
        }
        let family = self.files[index].language.family();
        let mut path = &import.path[..];
        let mut at = match &import.module {
            Some(module) => Entity::Space(self.module(index, module, import.is_required)?),
            None if family == Family::Rust => {
                let (start, rest) = self.rust_start(index, import, steps)?;
                path = rest;
                start
            }
            None => Entity::Space(String::new()),
        };
        for name in path {
            let found = self.inside(family, &at, name, index, steps + 1)?;
            if family == Family::Script && self.is_only_itself(&at, &found, name, index, steps + 1) {
                return Err(Miss::Outside);
            }
            at = found;
        }
        Ok(at)
    }

    /// `Order` of `module.exports = class Order {}`: the module is the class, and has nothing of that name. What else of its
    /// own a module gives in ways that are not read, such as in an object with a name, is still taken for given.
    fn is_only_itself(&self, module: &Entity, found: &Entity, name: &str, near: usize, steps: usize) -> bool {
        let (Entity::Space(space), Entity::Type(node)) = (module, found) else { return false };
        let Some(Ok(Entity::Alias(whole))) = self.declared(Family::Script, &joined(space, WHOLE), near) else {
            return false;
        };
        let is_it = !matches!(name, "default" | WHOLE) && !self.files[whole.file].beside.contains(name);
        is_it && matches!(self.behind(whole, steps)[..], [(whole, _)] if whole == *node)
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
        let mut folders = self.projects.of(Family::Rust).filter(|it| it.name == name).map(|it| it.folder.as_str());
        let folder = folders.next().filter(|_| folders.next().is_none())?;
        Some(joined(folder, "src")).filter(|space| self.has_space(Family::Rust, space))
    }

    /// What is meant by the name of a package with `rest` behind it. `module` finds a file or the `index` of a folder.
    fn in_package(
        &self,
        index: usize,
        package: &Package,
        rest: &str,
        form: Form,
        module: &impl Fn(String) -> Result<String, Miss>,
    ) -> Result<String, Miss> {
        let folder = &package.folder;
        let given = package.part(rest, form).ok_or(Miss::Outside)?;
        if !rest.is_empty() {
            let rest = plain(rest);
            if let Some(found) = given.into_iter().find_map(|file| module(file).ok()) {
                return Ok(found);
            }
            // What is built may be missing, while its source is there.
            return module(joined(folder, rest)).or_else(|_| module(joined(&joined(folder, "src"), rest)));
        }
        let main = || package.mains(form).iter().find_map(|main| module(main.clone()).ok()).ok_or(Miss::Outside);
        let source = || module(joined(folder, "src"));
        let has_types = |space: &String| {
            let mut files = self.in_space.get(&(Family::Script, space.as_str())).into_iter().flatten();
            files.any(|file| self.is_typed(*file))
        };
        // What is built from the sources may be there, too.
        let first = if self.is_typed(index) { source().ok().filter(has_types) } else { None };
        let entry = first.map_or_else(|| main().or_else(|_| source()), Ok);
        entry.or_else(|_| module(folder.clone()))
    }

    /// The space of the file or folder that an import names.
    fn module(&self, index: usize, module: &str, is_required: bool) -> Result<String, Miss> {
        let file = self.files[index];
        let family = file.language.family();
        let folder = file.path.rsplit_once('/').map_or("", |(folder, _)| folder);
        // A file such as `index.js` in the outermost folder has a space without a name.
        let is_top = |space: &str| space.is_empty() && self.in_space.contains_key(&(family, ""));
        let known = |space: String| {
            if self.has_space(family, &space) || is_top(&space) { Ok(space) } else { Err(Miss::Outside) }
        };
        match family {
            Family::Script => {
                // `chart.js` can be a package, and `order.js` another part of one than `order`.
                let form = Form { is_required, is_typed: self.is_typed(index) };
                let written = module;
                let plain = plain(module);
                let module = |path: String| {
                    let folder = if path == "index" { Some("") } else { path.strip_suffix("/index") };
                    let space = folder.map_or(path.clone(), str::to_owned);
                    // Files deeper in a folder do not make a module of it.
                    if self.in_space.contains_key(&(family, space.as_str())) { Ok(space) } else { Err(Miss::Outside) }
                };
                if plain.starts_with('.') {
                    return module(relative(folder, plain).ok_or(Miss::Outside)?);
                }
                let rest = |name: &str| {
                    let rest = written.strip_prefix(name)?;
                    if rest.is_empty() { Some(rest) } else { rest.strip_prefix('/') }
                };
                let named = || self.projects.of(family).filter_map(|it| Some((it, rest(&it.name)?)));
                if let Some(longest) = named().map(|(package, _)| package.name.len()).max() {
                    let meant = named().filter(|(package, _)| package.name.len() == longest);
                    let is_closed = meant.clone().any(|(package, rest)| package.part(rest, form).is_none());
                    let found = meant.filter_map(|(package, rest)| {
                        Some((
                            shared(&package.folder, folder),
                            self.in_package(index, package, rest, form, &module).ok()?,
                        ))
                    });
                    let mut found: Vec<_> = found.collect();
                    // Several can have the same name, such as a copy for a test. The one with most folders in common is meant.
                    let nearest = found.iter().map(|(shared, _)| *shared).max();
                    found.retain(|(shared, _)| Some(*shared) == nearest);
                    found.dedup();
                    return match &found[..] {
                        [_, _, ..] => Err(Miss::Ambiguous),
                        [(_, space)] => Ok(space.clone()),
                        // The package can have a folder with its name.
                        _ if plain.starts_with('@') || written.len() == longest || is_closed => Err(Miss::Outside),
                        _ => self.ending_with(index, plain),
                    };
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
                for package in self.projects.of(family) {
                    let (name, folder) = (&package.name, &package.folder);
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
        // Beside files with types, those without are often what is built from them.
        let is_typed = |space: &str| self.in_space[&(family, space)].iter().any(|file| self.is_typed(*file));
        let has_choice = family == Family::Script && found.len() > 1;
        if has_choice && self.is_typed(index) && found.iter().any(|(_, space)| is_typed(space)) {
            found.retain(|(_, space)| is_typed(space));
        }
        let is_above =
            |root: &str| root.is_empty() || file.path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'));
        // What is nearest to the file that names it is meant, as each program has its own folder.
        let near = found.iter().filter(|(root, _)| is_above(root)).max_by_key(|(root, _)| root.len());
        match (near, &found[..]) {
            (Some((_, space)), _) | (None, [(_, space)]) => Ok((*space).to_owned()),
            (None, []) => Err(Miss::Outside),
            (None, _) => {
                let mut typed = found.iter().filter(|(_, space)| has_choice && is_typed(space));
                let only = typed.next().filter(|_| typed.next().is_none());
                only.map(|(_, space)| (*space).to_owned()).ok_or(Miss::Ambiguous)
            }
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
        for ((index, at), nth) in &self.nodes[node].supers {
            let class = &self.files[*index].types[*at];
            // The types in the type itself are not seen where its supertypes are named.
            let scope = Scope {
                file: *index,
                space: &class.space,
                around: self.around(*index, class.outer),
                hidden: vec![&class.hidden],
                is_in_body: false,
                nesting: self.nesting(*index, *at),
                block: class.block,
            };
            let (how, mention) = &class.supers[*nth];
            if *how == Super::Beside {
                continue;
            }
            let types = if *how == Super::Within {
                let within = Scope { around: self.around(*index, Some(*at)), hidden: vec![], ..scope };
                self.types_of(&within, mention, steps + 1)
            } else {
                self.types_of(&scope, mention, steps + 1)
            };
            found.extend(types.unwrap_or_default().into_iter().map(|(node, _)| node));
        }
        if self.nodes[node].language == Language::Ruby {
            // Ruby looks into the module that was included last first, and into the class above after all of them.
            let (mut modules, above): (Vec<_>, Vec<_>) =
                found.into_iter().partition(|node| self.nodes[*node].kind == ClassKind::Trait);
            modules.reverse();
            found = modules.into_iter().chain(above).collect();
        }
        for (index, at) in self.extended.get(&node).into_iter().flatten() {
            let part = &self.files[*index].detached[*at];
            let mut scope = Scope::around_extension(*index, &part.space);
            scope.hidden.push(&part.hidden);
            for (_, mention) in &part.supers {
                let types = self.types_of(&scope, mention, steps + 1);
                found.extend(types.unwrap_or_default().into_iter().map(|(node, _)| node));
            }
        }
        found
    }

    fn nesting(&self, index: usize, at: usize) -> Option<&'f [String]> {
        self.files[index].nesting.get(&at).map(Vec::as_slice)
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
            nesting: None,
            block: 0,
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
        let is_space = matches!(start, Entity::Space(_));
        let found = self.walk(family, start, rest, scope.file, steps);
        // What the file adds to `Core.Order` can have the target in its name. The type itself has not.
        if family == Family::Swift
            && is_space
            && matches!(found, Ok(Entity::Space(_)) | Err(Miss::Outside))
            && let Some(second) = rest.first()
            && self.names_target(scope.file, first, second)
            && let Some(Ok(type_of_target)) = self.in_target(scope.file, first, second)
        {
            return self.walk(family, type_of_target, &rest[1..], scope.file, steps);
        }
        found
    }

    /// Is this the target of the file, or one that it imports with what is named behind it?
    fn names_target(&self, near: usize, name: &str, next: &str) -> bool {
        let is_own = self.homes[near].as_deref().is_some_and(|home| home.rsplit('/').next() == Some(name));
        let mut named = self.files[near].imports.iter().filter(|it| it.module.as_deref() == Some(name));
        is_own || named.any(|it| it.brings(next)) && self.is_target(name)
    }

    fn walk(&self, family: Family, mut at: Entity, names: &[String], near: usize, steps: usize) -> Found {
        for (index, name) in names.iter().enumerate() {
            let found = self.inside(family, &at, name, near, steps + 1);
            at = match (&at, found) {
                // Which part of a module of Ruby is meant does not matter for what is in it.
                (Entity::Type(_) | Entity::Space(_), Err(Miss::Ambiguous))
                    if family == Family::Ruby && index + 1 < names.len() =>
                {
                    Entity::Space(joined(self.full_name(&at), name))
                }
                // It is there, and another target keeps it to itself.
                (Entity::Type(_), Err(Miss::Outside))
                    if family == Family::Swift && self.is_there(&joined(self.full_name(&at), name)) =>
                {
                    return Err(Miss::Unknown);
                }
                (_, found) => found?,
            };
        }
        Ok(at)
    }

    /// Is there a type of Swift with this name, for whomever?
    fn is_there(&self, id: &str) -> bool {
        let key = (Family::Swift, id.to_owned());
        self.types.contains_key(&key) || self.aliases.contains_key(&key)
    }

    fn full_name<'a>(&'a self, entity: &'a Entity) -> &'a str {
        match entity {
            Entity::Type(node) => &self.nodes[*node].id,
            Entity::Space(space) => space,
            Entity::Alias(_) => "",
        }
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
            Family::Ruby => return found(self.ruby_start(scope, first, !rest.is_empty(), steps)),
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
        if family == Family::Swift && self.is_parameter(scope, first, steps) {
            return Err(Miss::Outside);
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
            && self.homes[scope.file].is_some()
            && self.names_target(scope.file, first, &rest[0])
        {
            return match self.in_target(scope.file, first, &rest[0]) {
                Some(found) => found.map(|entity| (entity, &rest[1..])),
                None => Ok((Entity::Space(String::new()), rest)),
            };
        }
        if family == Family::Rust
            && !rest.is_empty()
            && let Some(space) = self.rust_package(first)
        {
            return Ok((Entity::Space(space), rest));
        }
        // Something from elsewhere may be meant when the file takes everything from there.
        let is_own = |name: &String| family == Family::Swift && self.is_target(name);
        let is_from_elsewhere = |(index, import): &(usize, &Import)| {
            !import.module.as_ref().is_some_and(is_own) && self.target(*index, import, steps + 1).is_err()
        };
        let last = path.last().map_or("", String::as_str);
        // Most names are not known at all, and then nobody needs to look through the imports.
        let is_known = path.len() == 1 && self.known.contains(&(family, last));
        Err(if is_known && !imports.iter().any(is_from_elsewhere) { Miss::Unknown } else { Miss::Outside })
    }

    /// Is it a type parameter of something around it, or what a protocol leaves to the types that have it? Extensions and
    /// the types inside see both.
    fn is_parameter(&self, scope: &Scope<'_>, name: &str, steps: usize) -> bool {
        let is_hidden = |node: usize| {
            self.nodes[node]
                .parts
                .iter()
                .any(|(file, at)| self.files[*file].types[*at].hidden.iter().any(|it| it == name))
        };
        let around = scope.around.iter().map(|node| self.nodes[*node].id.as_str());
        let mut full = around.chain([scope.space]).flat_map(all_spaces).filter(|space| !space.is_empty());
        full.any(|id| matches!(self.declared(Family::Swift, id, scope.file), Some(Ok(Entity::Type(node))) if is_hidden(node)))
            || scope.around.iter().any(|node| {
                let (mut seen, mut next) = (HashSet::from([*node]), self.supers(*node, steps + 1));
                while let Some(above) = next.pop() {
                    if seen.insert(above) {
                        if self.nodes[above].kind == ClassKind::Interface && is_hidden(above) {
                            return true;
                        }
                        next.extend(self.supers(above, steps + 1));
                    }
                }
                false
            })
    }

    /// `Order` of `Core.Order`, where `Core` is a target. None when it has none: it can pass on what another one has.
    fn in_target(&self, near: usize, target: &str, name: &str) -> Option<Found> {
        let home = self.homes[near].as_deref();
        let is_own = home.is_some_and(|home| home.rsplit('/').next() == Some(target));
        let is_there = |file: usize| match is_own {
            true => self.homes[file].as_deref() == home,
            false => self.is_named(near, file, |named| named == target),
        };
        let key = (Family::Swift, name.to_owned());
        let types = self.types.get(&key).into_iter().flatten().copied();
        let (there, elsewhere): (Vec<_>, Vec<_>) = types.partition(|node| is_there(self.nodes[*node].parts[0].0));
        let aliases = self.aliases.get(&key).into_iter().flatten().filter(|alias| is_there(alias.file)).copied();
        let aliases: Vec<_> = aliases.collect();
        let is_hidden = !there.is_empty() || !aliases.is_empty();
        let types = there.into_iter().filter(|node| {
            let (file, at) = self.nodes[*node].parts[0];
            self.reaches(near, file, Item::Type(at))
        });
        let aliases = aliases.into_iter().filter(|alias| self.reaches(near, alias.file, Item::Alias(alias.at)));
        let mut all = types.map(Entity::Type).chain(aliases.map(Entity::Alias));
        match (all.next(), all.next()) {
            (Some(one), None) => Some(Ok(one)),
            (Some(_), Some(_)) => Some(Err(Miss::Ambiguous)),
            // The target keeps it to itself.
            _ if is_hidden => Some(Err(Miss::Unknown)),
            // The one in the target of the file is certainly not meant.
            _ if elsewhere.iter().any(|node| self.homes[self.nodes[*node].parts[0].0].as_deref() == home) => {
                Some(Err(Miss::Outside))
            }
            _ => None,
        }
    }

    fn is_target(&self, name: &str) -> bool {
        self.target_names.contains(name)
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
    fn ruby_start(&self, scope: &Scope<'_>, first: &str, has_more: bool, steps: usize) -> Found {
        let family = Family::Ruby;
        let own = |space: &str| {
            let id = joined(space, first);
            match self.declared(family, &id, scope.file) {
                Some(Err(Miss::Ambiguous)) if has_more => Some(Ok(Entity::Space(id))),
                None if self.has_space(family, &id) => Some(Ok(Entity::Space(id))),
                found => found,
            }
        };
        for node in &scope.around {
            if let Some(found) = own(&self.nodes[*node].id) {
                return found;
            }
        }
        let usual = std::iter::successors(Some(scope.space), |space| outer(space));
        let found = match scope.nesting {
            Some(nesting) => nesting.iter().find_map(|space| own(space)),
            None => usual.take_while(|space| !space.is_empty()).find_map(own),
        };
        if let Some(found) = found {
            return found;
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
        let holds = |import: &&Import| import.space == space && import.block == scope.block && !import.is_for_others;
        for import in file.imports.iter().filter(holds) {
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
        let own = self.module(index, module, false).ok().and_then(|space| {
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
                Super::Either | Super::Within | Super::Beside if other.is_implemented() && !own.is_implemented() => {
                    RelationKind::Implements
                }
                Super::Either | Super::Within | Super::Beside => RelationKind::Extends,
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
            nesting: linker.nesting(index, at),
            block: class.block,
        };
        let outside = scope(linker.around(index, class.outer), false);
        let within = scope(linker.around(index, Some(at)), false);
        for (how, mention) in &class.supers {
            self.above(node, if how.is_within() { &within } else { &outside }, *how, mention);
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
            let mut scope = Scope::around_extension(index, &part.space);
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
            let is_part = matches!(file.language, Language::Rust | Language::Swift);
            // A type above that is not here is only in the text.
            if is_part || !part.supers.is_empty() {
                outlines[node].push(part.outline);
            }
            if is_part {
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
    // The parts of a class that is written in several files are in the same order before and after a change.
    let mut files = files.to_vec();
    files.sort_by(|a, b| a.0.path.cmp(&b.0.path));
    let files = settled(&files, projects);
    let linker = Linker::new(files.iter().map(AsRef::as_ref).collect(), projects);
    let count = linker.types.values().map(Vec::len);
    debug_assert_eq!(count.sum::<usize>(), linker.nodes.len());
    let mut families: HashMap<&String, HashSet<Family>> = HashMap::new();
    for node in &linker.nodes {
        families.entry(&node.id).or_default().insert(node.language.family());
    }
    let class = |node: &Node<'_>| {
        let (index, at) = node.parts[0];
        let space = &linker.files[index].types[at].space;
        // What is built from a file with types changes nothing about its name.
        let is_only = |twins: &[usize]| {
            let typed = |twin: &&usize| linker.nodes[**twin].language != Language::JavaScript;
            node.language.family() == Family::Script
                && node.language != Language::JavaScript
                && twins.iter().filter(typed).count() == 1
        };
        let twins = &linker.types[&(node.language.family(), node.id.clone())];
        // Languages that do not see each other can each have one, too.
        let is_elsewhere = families.get(&node.id).is_some_and(|families| families.len() > 1);
        let has_twin = twins.len() > 1 && !is_only(twins) || is_elsewhere;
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
