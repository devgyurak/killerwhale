//! Classes of a project and how they are related, and what a change did to them.
//!
//! A relation is only listed when the source says so. A name that could be several classes, or that could not be followed,
//! is listed as such instead.

pub mod layout;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::path::any_path;
use crate::source_control::Scope;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassKind {
    Class,
    AbstractClass,
    Interface,
    Trait,
    Enum,
    Struct,
    Record,
    Union,
    Object,
    Annotation,
    /// What a file has outside of its classes.
    File,
}

impl ClassKind {
    /// None for the usual kind, which needs no word.
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Class => None,
            Self::AbstractClass => Some("abstract"),
            Self::Interface => Some("interface"),
            Self::Trait => Some("trait"),
            Self::Enum => Some("enum"),
            Self::Struct => Some("struct"),
            Self::Record => Some("record"),
            Self::Union => Some("union"),
            Self::Object => Some("object"),
            Self::Annotation => Some("annotation"),
            Self::File => Some("file"),
        }
    }

    /// Others implement it instead of extending it.
    pub fn is_implemented(self) -> bool {
        matches!(self, Self::Interface | Self::Trait | Self::Annotation)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberKind {
    Constant,
    Field,
    Property,
    Constructor,
    Method,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Visibility {
    Public,
    Protected,
    /// Seen in the package, the module, or the assembly.
    Internal,
    Private,
}

/// Lines count from 1, and the last one belongs to it.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Place {
    #[serde(with = "any_path")]
    pub path: PathBuf,
    pub first: u32,
    pub last: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub name: String,
    pub kind: MemberKind,
    /// As written: the type of a field, or what a method returns.
    pub of: Option<String>,
    /// As written. None for what takes none, such as a field.
    pub parameters: Option<Vec<String>>,
    /// The interface this comes from, where the source names it.
    pub from: Option<String>,
    pub visibility: Visibility,
    pub is_static: bool,
    pub is_abstract: bool,
    /// Several when it is declared in one place and written in another.
    pub places: Vec<Place>,
    /// Another number means other text, also when all of the above stayed the same.
    pub text: u64,
}

impl Member {
    fn is_named_as(&self, other: &Self) -> bool {
        self.name == other.name && self.from == other.from && self.kind == other.kind
    }

    /// Its name with what the source says about it.
    pub fn signature(&self) -> String {
        let parameters = self.parameters.as_ref().map(|all| format!("({})", all.join(", "))).unwrap_or_default();
        let of = self.of.as_ref().filter(|of| !of.is_empty()).map(|of| format!(": {of}")).unwrap_or_default();
        let kind = if self.kind == MemberKind::Constant && of.is_empty() { "constant " } else { "" };
        format!("{kind}{}{parameters}{of}", self.name)
    }

    fn has_signature_of(&self, other: &Self) -> bool {
        self.parameters == other.parameters && self.of == other.of
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Class {
    /// Unique in a map, and the same before and after a change that does not move or rename the class.
    pub id: String,
    /// With the classes around it, such as `Order.Audit`.
    pub name: String,
    /// The package, namespace, or module, as the language writes it.
    pub space: String,
    pub kind: ClassKind,
    pub places: Vec<Place>,
    pub members: Vec<Member>,
    /// Supertypes that are not part of the project, as written.
    pub outside: Vec<String>,
    /// Stands for the text that belongs to no member.
    pub outline: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationKind {
    Extends,
    Implements,
    /// A field holds it.
    Holds,
    /// A signature names it.
    Uses,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Amount {
    One,
    Optional,
    Many,
}

impl Amount {
    /// Both apply, as for an optional list.
    pub fn and(self, other: Self) -> Self {
        self.max(other)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::One => "1",
            Self::Optional => "0..1",
            Self::Many => "*",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relation {
    pub from: String,
    pub to: String,
    pub kind: RelationKind,
    /// The most that one field holds. Only for `Holds`.
    pub amount: Option<Amount>,
    /// The members that say so, in the order of the source.
    pub members: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Doubt {
    /// Several classes could be meant.
    Ambiguous,
    /// The project has a class of this name, and nothing in the file says that it is meant.
    Unexplained,
}

/// A name for which no relation is drawn although there may be one.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Unresolved {
    pub class: String,
    pub name: String,
    pub doubt: Doubt,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClassMap {
    pub classes: Vec<Class>,
    pub relations: Vec<Relation>,
    pub unresolved: Vec<Unresolved>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Added,
    Removed,
    Changed,
    Same,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemberChange {
    /// As it is now, or as it was when it is gone.
    pub member: Member,
    pub change: Change,
    /// Only where the signature is another one.
    pub before: Option<Member>,
}

/// What a class was before a change. By this it is known again in the changes of another worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    pub id: String,
    pub space: String,
    /// The first of its places.
    pub place: Option<Place>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassChange {
    /// As it is now, or as it was when it is gone. Its members are in `members`.
    pub class: Class,
    pub change: Change,
    /// None for a new one.
    pub origin: Option<Origin>,
    /// The package or module it was in before.
    pub moved_from: Option<String>,
    pub members: Vec<MemberChange>,
    /// Lines that belong to no member are others.
    pub has_other_outline: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RelationChange {
    pub relation: Relation,
    pub change: Change,
}

/// Changed classes with the ones next to them, which are `Same` and come without their members.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClassChanges {
    pub classes: Vec<ClassChange>,
    pub relations: Vec<RelationChange>,
    /// Of the changed classes.
    pub unresolved: Vec<Unresolved>,
    /// Classes that are not among these and have the name of one that is.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub namesakes: Vec<Namesake>,
}

/// Where another class of the same name is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Namesake {
    pub name: String,
    pub space: String,
    pub path: PathBuf,
}

fn namesakes<'a>(classes: impl IntoIterator<Item = &'a ClassChange>, names: &HashSet<String>) -> Vec<Namesake> {
    let named = classes.into_iter().filter(|class| names.contains(&class.class.name));
    let namesake = |class: &ClassChange| {
        let (name, space) = (class.class.name.clone(), class.class.space.clone());
        class.class.places.first().map(|place| Namesake { name, space, path: place.path.clone() })
    };
    named.filter_map(namesake).collect()
}

fn names_of(classes: &[ClassChange]) -> HashSet<String> {
    classes.iter().map(|class| class.class.name.clone()).collect()
}

/// What to see of the classes of a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassQuery {
    Changes(Scope),
    /// Changes of only these files, and their neighbours, before the class limit.
    ChangesIn {
        scope: Scope,
        #[serde(with = "any_path::list")]
        paths: Vec<PathBuf>,
    },
    /// These classes as they are now, by their ids, with their neighbours.
    Around(Vec<String>),
    /// All there are, to choose from.
    Names,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassName {
    pub id: String,
    pub name: String,
    pub space: String,
    pub kind: ClassKind,
}

/// More boxes than anybody can follow.
pub const MOST_CLASSES: usize = 300;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClassReport {
    pub changes: ClassChanges,
    /// Classes that are not in it because there are too many.
    pub hidden: u32,
    /// Files that were not read because there are too many. Relations to their classes are missing.
    pub unread: u32,
    /// Files of these classes that could not be parsed completely, so something may be missing.
    pub broken: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassAnswer {
    Report(Box<ClassReport>),
    Names(Vec<ClassName>),
}

impl ClassChanges {
    /// Adds what is only in the other one. What is in both stays as it is here, with the members of the other one if they
    /// are missing here.
    pub fn join(&mut self, other: &Self) {
        let known: HashMap<_, _> =
            self.classes.iter().enumerate().map(|(at, class)| (class.class.id.clone(), at)).collect();
        for class in &other.classes {
            match known.get(&class.class.id) {
                Some(at) if self.classes[*at].members.is_empty() => {
                    self.classes[*at].members.clone_from(&class.members);
                }
                Some(_) => {}
                None => self.classes.push(class.clone()),
            }
        }
        let ends = |it: &RelationChange| (it.relation.from.clone(), it.relation.to.clone(), it.relation.kind);
        let drawn: HashSet<_> = self.relations.iter().map(ends).collect();
        self.relations.extend(other.relations.iter().filter(|it| !drawn.contains(&ends(it))).cloned());
        let missing: Vec<_> = other.unresolved.iter().filter(|it| !self.unresolved.contains(it)).cloned().collect();
        self.unresolved.extend(missing);
        let missing: Vec<_> = other.namesakes.iter().filter(|it| !self.namesakes.contains(it)).cloned().collect();
        self.namesakes.extend(missing);
    }

    /// Keeps only the classes changed in these files and the neighbours their changed relations name.
    pub fn keep_paths(&mut self, paths: &BTreeSet<PathBuf>) {
        let touches = |class: &ClassChange| {
            let places = |places: &[Place]| places.iter().any(|place| paths.contains(&place.path));
            places(&class.class.places)
                || class
                    .origin
                    .as_ref()
                    .and_then(|origin| origin.place.as_ref())
                    .is_some_and(|place| places(std::slice::from_ref(place)))
                || class.members.iter().any(|member| {
                    places(&member.member.places) || member.before.as_ref().is_some_and(|before| places(&before.places))
                })
        };
        let changed: HashSet<String> = self
            .classes
            .iter()
            .filter(|class| {
                touches(class)
                    && (class.change != Change::Same
                        || self.relations.iter().any(|relation| {
                            relation.change != Change::Same
                                && (relation.relation.from == class.class.id || relation.relation.to == class.class.id)
                        }))
            })
            .map(|class| class.class.id.clone())
            .collect();
        self.relations
            .retain(|relation| changed.contains(&relation.relation.from) || changed.contains(&relation.relation.to));
        let shown: HashSet<&str> = self
            .relations
            .iter()
            .flat_map(|relation| [relation.relation.from.as_str(), relation.relation.to.as_str()])
            .collect();
        self.classes.retain(|class| {
            let is_shown = shown.contains(class.class.id.as_str())
                && (class.change != Change::Same || class.class.kind != ClassKind::File);
            changed.contains(&class.class.id) || is_shown
        });
        self.unresolved.retain(|unresolved| changed.contains(&unresolved.class));
        self.namesakes.retain(|namesake| paths.contains(&namesake.path));
    }

    /// Keeps only classes in these files and the relations between them.
    pub fn keep_places(&mut self, paths: &BTreeSet<PathBuf>) {
        let touches = |class: &ClassChange| {
            class.class.places.iter().any(|place| paths.contains(&place.path))
                || class
                    .origin
                    .as_ref()
                    .and_then(|origin| origin.place.as_ref())
                    .is_some_and(|place| paths.contains(&place.path))
        };
        self.classes.retain(touches);
        let kept: HashSet<&str> = self.classes.iter().map(|class| class.class.id.as_str()).collect();
        self.relations.retain(|relation| {
            kept.contains(relation.relation.from.as_str()) && kept.contains(relation.relation.to.as_str())
        });
        self.unresolved.retain(|unresolved| kept.contains(unresolved.class.as_str()));
        self.namesakes.retain(|namesake| paths.contains(&namesake.path));
    }

    /// Drops what is too much, neighbours first, and tells how many classes that were.
    pub fn limit(&mut self, most: usize) -> u32 {
        let all = self.classes.len();
        if all <= most {
            return 0;
        }
        // Stable, so the rest keeps its order.
        self.classes.sort_by_key(|class| class.change == Change::Same);
        let hidden = self.classes.split_off(most);
        self.namesakes.extend(namesakes(&hidden, &names_of(&self.classes)));
        let kept: HashSet<_> = self.classes.iter().map(|class| class.class.id.as_str()).collect();
        let is_kept = |id: &String| kept.contains(id.as_str());
        self.relations.retain(|it| is_kept(&it.relation.from) && is_kept(&it.relation.to));
        self.unresolved.retain(|it| is_kept(&it.class));
        u32::try_from(all - most).unwrap_or(u32::MAX)
    }
}

/// Pairs what stayed, first by signature and then by name, so that an overload is not taken for another one.
fn compare_members(before: &[Member], after: &[Member]) -> Vec<MemberChange> {
    let mut left: Vec<Option<&Member>> = before.iter().map(Some).collect();
    let mut pairs: Vec<Option<&Member>> = vec![None; after.len()];
    let rounds: [fn(&Member, &Member) -> bool; 3] = [
        |old, new| old.is_named_as(new) && old.has_signature_of(new) && old.text == new.text,
        |old, new| old.is_named_as(new) && old.has_signature_of(new),
        Member::is_named_as,
    ];
    for is_pair in rounds {
        for (new, pair) in after.iter().zip(&mut pairs).filter(|(_, pair)| pair.is_none()) {
            let found = left.iter_mut().find(|old| old.is_some_and(|old| is_pair(old, new)));
            *pair = found.and_then(Option::take);
        }
    }
    let kept = after.iter().zip(pairs).map(|(new, old)| {
        let change = match old {
            None => Change::Added,
            Some(old) if old.text == new.text && old.has_signature_of(new) => Change::Same,
            Some(_) => Change::Changed,
        };
        let before = old.filter(|old| !old.has_signature_of(new)).cloned();
        MemberChange { member: new.clone(), change, before }
    });
    let mut all: Vec<_> = kept.collect();
    all.extend(left.into_iter().flatten().map(|old| MemberChange {
        member: old.clone(),
        change: Change::Removed,
        before: None,
    }));
    all
}

fn without_members(class: &Class) -> Class {
    Class { members: Vec::new(), ..class.clone() }
}

fn compare_class(before: &Class, after: &Class) -> ClassChange {
    let members = compare_members(&before.members, &after.members);
    let has_other_outline = before.outline != after.outline || before.kind != after.kind;
    let moved_from = (before.space != after.space).then(|| before.space.clone());
    let is_same =
        !has_other_outline && moved_from.is_none() && members.iter().all(|member| member.change == Change::Same);
    ClassChange {
        class: without_members(after),
        change: if is_same { Change::Same } else { Change::Changed },
        origin: Some(origin(before)),
        moved_from,
        members,
        has_other_outline,
    }
}

fn origin(class: &Class) -> Origin {
    Origin { id: class.id.clone(), space: class.space.clone(), place: class.places.first().cloned() }
}

fn all_of(class: &Class, change: Change) -> ClassChange {
    let members = class.members.iter();
    ClassChange {
        class: without_members(class),
        change,
        origin: (change != Change::Added).then(|| origin(class)),
        moved_from: None,
        members: members.map(|member| MemberChange { member: member.clone(), change, before: None }).collect(),
        has_other_outline: false,
    }
}

/// The id of a class that has twins in other files, such as `Order@lib/order.rb`, without the file.
fn told_apart(class: &Class) -> Option<&str> {
    class.places.iter().find_map(|place| class.id.strip_suffix(place.path.to_str()?)?.strip_suffix('@'))
}

/// Classes of `many` that have a twin there and had none in `few`.
fn without_twins<'a>(few: &[&'a Class], many: &[&'a Class]) -> Vec<(&'a str, &'a str)> {
    // A class of several files has only the first of them in its id.
    let has = |class: &Class, other: &Class| {
        other.places.first().is_some_and(|first| class.places.iter().any(|place| place.path == first.path))
    };
    let is_beside = |a: &Class, b: &Class| a.places.iter().any(|a| b.places.iter().any(|b| a.path == b.path));
    let mut twins: HashMap<_, Vec<_>> = HashMap::new();
    for class in many {
        if let Some(id) = told_apart(class) {
            twins.entry(id).or_default().push(*class);
        }
    }
    let pairs = few.iter().filter_map(|one| {
        let twins = twins.get(one.id.as_str())?;
        // Extensions come after what they extend, and one file can have those of several classes.
        let is_first = |twin: &&&Class| has(one, twin) && has(twin, one);
        let is_known = |twin: &&&Class| has(one, twin) || has(twin, one);
        let first = twins.iter().find(is_first).or_else(|| twins.iter().find(is_known));
        let twin = first.or_else(|| twins.iter().find(|twin| is_beside(one, twin)))?;
        Some((one.id.as_str(), twin.id.as_str()))
    });
    pairs.collect()
}

/// Classes of `few` whose id another one has in `many`, where they have a name with their file: `order.d.ts` takes the name
/// of the class in `order.js`.
fn displaced<'a>(few: &'a ClassMap, many: &'a ClassMap) -> Vec<(&'a str, &'a str)> {
    let known: HashMap<_, _> = few.classes.iter().map(|class| (class.id.as_str(), class)).collect();
    let taken: HashMap<_, _> = many.classes.iter().map(|class| (class.id.as_str(), class)).collect();
    let is_beside = |a: &Class, b: &Class| a.places.iter().any(|a| b.places.iter().any(|b| a.path == b.path));
    let first = |class: &Class| class.places.first().map(|place| place.path.clone());
    let is_first = |a: &Class, b: &Class| first(a).is_some() && first(a) == first(b);
    let pairs = many.classes.iter().filter_map(|class| {
        let id = told_apart(class)?;
        let (own, other) = (known.get(id)?, taken.get(id)?);
        // Both can be extended in one file, so where each begins tells more.
        let is_it = is_first(own, class) && !is_first(own, other) || is_beside(own, class) && !is_beside(own, other);
        is_it.then_some((own.id.as_str(), class.id.as_str()))
    });
    pairs.collect()
}

/// Classes that are gone from one place and appeared in another under the same name, and those that got or lost a twin in
/// another file. The values are the ids before.
fn moves<'a>(before: &'a ClassMap, after: &'a ClassMap) -> HashMap<&'a str, &'a str> {
    let ids = |map: &'a ClassMap| map.classes.iter().map(|class| class.id.as_str()).collect::<HashSet<_>>();
    let (old, new) = (ids(before), ids(after));
    let only = |map: &'a ClassMap, other: &HashSet<&str>| -> Vec<&'a Class> {
        map.classes.iter().filter(|class| !other.contains(class.id.as_str())).collect()
    };
    let (mut gone, mut came) = (only(before, &new), only(after, &old));
    let mut moved: HashMap<_, _> = without_twins(&gone, &came).into_iter().map(|(old, new)| (new, old)).collect();
    moved.extend(without_twins(&came, &gone));
    for (id, twin) in displaced(before, after) {
        // Nothing has an empty id, so the one that has the name now is new.
        moved.extend([(twin, id), (id, "")]);
    }
    moved.extend(displaced(after, before));
    let known: HashSet<_> = moved.values().copied().collect();
    gone.retain(|class| !known.contains(class.id.as_str()));
    came.retain(|class| !moved.contains_key(class.id.as_str()));
    let by_name = |classes: Vec<&'a Class>| {
        let mut by_name: HashMap<_, Vec<&str>> = HashMap::new();
        for class in classes {
            by_name.entry((class.name.as_str(), class.kind == ClassKind::File)).or_default().push(&class.id);
        }
        by_name
    };
    let gone = by_name(gone);
    moved.extend(by_name(came).into_iter().filter_map(|(name, came)| {
        match (&came[..], gone.get(&name).map(Vec::as_slice)) {
            ([came], Some([gone])) => Some((*came, *gone)),
            _ => None,
        }
    }));
    moved
}

/// `Uses` next to another relation of the same two classes says nothing more.
pub fn without_repetition(relations: Vec<Relation>) -> Vec<Relation> {
    let said: HashSet<_> = relations
        .iter()
        .filter(|relation| relation.kind != RelationKind::Uses)
        .map(|relation| (relation.from.clone(), relation.to.clone()))
        .collect();
    relations
        .into_iter()
        .filter(|relation| {
            relation.kind != RelationKind::Uses || !said.contains(&(relation.from.clone(), relation.to.clone()))
        })
        .collect()
}

fn compare_relations(
    before: &ClassMap,
    after: &ClassMap,
    moved: &HashMap<&str, &str>,
    replaced: &HashMap<&str, String>,
) -> Vec<RelationChange> {
    let mut now: HashMap<_, _> = moved.iter().map(|(new, old)| (*old, *new)).collect();
    now.extend(replaced.iter().map(|(old, new)| (*old, new.as_str())));
    let renamed = |id: &str| now.get(id).map_or_else(|| id.to_owned(), |id| (*id).to_owned());
    let mut old: HashMap<_, _> = before
        .relations
        .iter()
        .map(|relation| {
            let (from, to) = (renamed(&relation.from), renamed(&relation.to));
            ((from.clone(), to.clone(), relation.kind), Relation { from, to, ..relation.clone() })
        })
        .collect();
    let mut changes = Vec::new();
    for relation in &after.relations {
        let change = match old.remove(&(relation.from.clone(), relation.to.clone(), relation.kind)) {
            None => Change::Added,
            Some(old) if old.amount == relation.amount => Change::Same,
            Some(_) => Change::Changed,
        };
        changes.push(RelationChange { relation: relation.clone(), change });
    }
    let mut gone: Vec<_> = old.into_values().collect();
    gone.sort_by(|a, b| (&a.from, &a.to, a.kind).cmp(&(&b.from, &b.to, b.kind)));
    changes.extend(gone.into_iter().map(|relation| RelationChange { relation, change: Change::Removed }));
    changes
}

/// What is different, and the classes one relation away from it.
pub fn compare(before: &ClassMap, after: &ClassMap) -> ClassChanges {
    let moved = moves(before, after);
    let old: HashMap<_, _> = before.classes.iter().map(|class| (class.id.as_str(), class)).collect();
    let mut paired = HashSet::new();
    let mut classes = Vec::new();
    for class in &after.classes {
        let before = moved.get(class.id.as_str()).copied().unwrap_or(&class.id);
        classes.push(old.get(before).map_or_else(
            || all_of(class, Change::Added),
            |old| {
                paired.insert(old.id.as_str());
                compare_class(old, class)
            },
        ));
    }
    // Another class may have the id of one that is gone.
    let now: HashSet<_> = after.classes.iter().map(|class| class.id.as_str()).collect();
    let mut replaced = HashMap::new();
    for class in before.classes.iter().filter(|class| !paired.contains(class.id.as_str())) {
        let mut gone = all_of(class, Change::Removed);
        if let Some(place) = class.places.first().filter(|_| now.contains(class.id.as_str())) {
            gone.class.id = format!("{}@{}", class.id, place.path.display());
            replaced.insert(class.id.as_str(), gone.class.id.clone());
        }
        classes.push(gone);
    }

    let mut relations = compare_relations(before, after, &moved, &replaced);
    let changed: BTreeSet<String> = classes
        .iter()
        .filter(|class| class.change != Change::Same)
        .map(|class| class.class.id.clone())
        .chain(relations.iter().filter(|it| it.change != Change::Same).map(|it| it.relation.from.clone()))
        .collect();
    relations.retain(|it| changed.contains(&it.relation.from) || changed.contains(&it.relation.to));
    let shown: HashSet<_> = relations.iter().flat_map(|it| [&it.relation.from, &it.relation.to]).collect();
    let (mut classes, others): (Vec<_>, Vec<_>) = classes.into_iter().partition(|class| {
        // A file next to a change says nothing.
        changed.contains(&class.class.id) || shown.contains(&class.class.id) && class.class.kind != ClassKind::File
    });
    let namesakes = namesakes(&others, &names_of(&classes));
    for class in classes.iter_mut().filter(|class| class.change == Change::Same) {
        class.members.clear();
    }
    let unresolved = after.unresolved.iter().filter(|it| changed.contains(&it.class)).cloned().collect();
    ClassChanges { classes, relations, unresolved, namesakes }
}

/// These classes with their members, and the ones one relation away without.
pub fn around(map: &ClassMap, focus: &HashSet<String>) -> ClassChanges {
    let is_near = |relation: &&Relation| focus.contains(&relation.from) || focus.contains(&relation.to);
    let relations: Vec<_> = map.relations.iter().filter(is_near).cloned().collect();
    let shown: HashSet<_> = relations.iter().flat_map(|it| [&it.from, &it.to]).collect();
    let classes = map.classes.iter().filter(|class| focus.contains(&class.id) || shown.contains(&class.id));
    ClassChanges {
        classes: classes
            .map(|class| {
                let mut same = all_of(class, Change::Same);
                if !focus.contains(&class.id) {
                    same.members.clear();
                }
                same
            })
            .collect(),
        relations: relations
            .iter()
            .map(|relation| RelationChange { relation: relation.clone(), change: Change::Same })
            .collect(),
        unresolved: map.unresolved.iter().filter(|it| focus.contains(&it.class)).cloned().collect(),
        namesakes: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn member(name: &str, of: &str, text: u64) -> Member {
        Member {
            name: name.into(),
            kind: MemberKind::Method,
            of: Some(of.into()),
            parameters: Some(vec![]),
            from: None,
            visibility: Visibility::Public,
            is_static: false,
            is_abstract: false,
            places: vec![],
            text,
        }
    }

    fn class(id: &str, members: Vec<Member>) -> Class {
        let (space, name) = id.rsplit_once('/').unwrap_or(("", id));
        Class {
            id: id.into(),
            name: name.into(),
            space: space.into(),
            kind: ClassKind::Class,
            places: vec![],
            members,
            outside: vec![],
            outline: 1,
        }
    }

    fn relation(from: &str, kind: RelationKind, to: &str) -> Relation {
        Relation { from: from.into(), to: to.into(), kind, amount: None, members: vec![] }
    }

    fn map(classes: Vec<Class>, relations: Vec<Relation>) -> ClassMap {
        ClassMap { classes, relations, unresolved: vec![] }
    }

    fn seen(changes: &ClassChanges) -> Vec<(&str, Change)> {
        changes.classes.iter().map(|class| (class.class.id.as_str(), class.change)).collect()
    }

    #[rstest]
    #[case::body(member("pay", "Receipt", 2), Change::Changed, false)]
    #[case::signature(member("pay", "Bill", 2), Change::Changed, true)]
    #[case::nothing(member("pay", "Receipt", 1), Change::Same, false)]
    fn given_member_written_differently_when_comparing_then_it_is_changed_and_an_old_signature_is_kept(
        #[case] now: Member,
        #[case] change: Change,
        #[case] has_before: bool,
    ) {
        // Given
        let other = || member("other", "int", 5);
        let before = map(vec![class("a/Shop", vec![member("pay", "Receipt", 1), other()])], vec![]);
        let after = map(vec![class("a/Shop", vec![now, member("new", "int", 9)])], vec![]);

        // When
        let changes = compare(&before, &after);

        // Then
        let members = &changes.classes[0].members;
        let all: Vec<_> = members.iter().map(|it| (it.member.name.as_str(), it.change)).collect();
        assert_eq!(all, [("pay", change), ("new", Change::Added), ("other", Change::Removed)]);
        assert_eq!(members[0].before.is_some(), has_before);
    }

    #[test]
    fn given_more_classes_than_fit_when_limiting_then_the_changed_ones_stay_with_what_is_between_them() {
        // Given
        let uses = |from, to| relation(from, RelationKind::Uses, to);
        let old = map(vec![class("a", vec![]), class("b", vec![]), class("c", vec![])], vec![]);
        let changed = |id| class(id, vec![member("new", "int", 1)]);
        let new = vec![class("a", vec![]), changed("b"), changed("c")];
        let mut changes = compare(&old, &map(new, vec![uses("a", "b"), uses("b", "c")]));

        // When
        let hidden = changes.limit(2);

        // Then
        assert_eq!((hidden, seen(&changes)), (1, vec![("b", Change::Changed), ("c", Change::Changed)]));
        let ends: Vec<_> = changes.relations.iter().map(|it| (&*it.relation.from, &*it.relation.to)).collect();
        assert_eq!(ends, [("b", "c")]);
        assert_eq!(changes.limit(2), 0);
    }

    #[test]
    fn given_changes_and_what_is_around_a_class_when_joining_then_changes_stay_and_the_rest_is_added() {
        // Given
        let extends = |from, to| relation(from, RelationKind::Extends, to);
        let old = map(vec![class("base", vec![]), class("far", vec![])], vec![extends("base", "far")]);
        let new_class = class("new", vec![member("pay", "int", 1)]);
        let base = class("base", vec![member("id", "int", 1)]);
        let new =
            map(vec![base, class("far", vec![]), new_class], vec![extends("base", "far"), extends("new", "base")]);
        let old = map(vec![new.classes[0].clone(), old.classes[1].clone()], old.relations);
        let mut changes = compare(&old, &new);
        let before = seen(&changes).len();

        // When
        changes.join(&around(&new, &HashSet::from(["base".to_owned()])));

        // Then
        assert_eq!(before, 2);
        assert_eq!(seen(&changes), [("base", Change::Same), ("new", Change::Added), ("far", Change::Same)]);
        assert_eq!(changes.classes[0].members.len(), 1);
        let drawn: Vec<_> = changes.relations.iter().map(|it| (&*it.relation.from, it.change)).collect();
        assert_eq!(drawn, [("new", Change::Added), ("base", Change::Same)]);
    }

    #[rstest]
    #[case::method(MemberKind::Method, Some(vec!["int".into()]), Some("Bill"), "pay(int): Bill")]
    #[case::method_without_a_result(MemberKind::Method, Some(vec![]), Some(""), "pay()")]
    #[case::field_without_a_type(MemberKind::Field, None, None, "pay")]
    #[case::constant(MemberKind::Constant, None, None, "constant pay")]
    #[case::constant_with_a_type(MemberKind::Constant, None, Some("int"), "pay: int")]
    fn given_member_when_showing_it_then_it_reads_like_its_source(
        #[case] kind: MemberKind,
        #[case] parameters: Option<Vec<String>>,
        #[case] of: Option<&str>,
        #[case] expected: &str,
    ) {
        // Given
        let member = Member { kind, parameters, of: of.map(Into::into), ..member("pay", "", 1) };

        // When
        let signature = member.signature();

        // Then
        assert_eq!(signature, expected);
    }

    #[test]
    fn given_two_versions_of_a_method_when_they_change_places_then_nothing_has_changed() {
        // Given
        let (unix, windows) = (|| member("open", "File", 1), || member("open", "File", 2));
        let before = map(vec![class("Shop", vec![unix(), windows()])], vec![]);
        let after = map(vec![class("Shop", vec![windows(), unix()])], vec![]);

        // When
        let changes = compare(&before, &after);

        // Then
        assert_eq!(seen(&changes), []);
    }

    #[test]
    fn given_class_that_is_now_an_interface_when_comparing_then_it_has_changed() {
        // Given
        let before = map(vec![class("Shop", vec![])], vec![]);
        let after = map(vec![Class { kind: ClassKind::Interface, ..class("Shop", vec![]) }], vec![]);

        // When
        let changes = compare(&before, &after);

        // Then
        assert_eq!(seen(&changes), [("Shop", Change::Changed)]);
        assert!(changes.classes[0].has_other_outline);
    }

    #[test]
    fn given_doubts_when_joining_then_each_is_named_once() {
        // Given
        let doubt = |name: &str| Unresolved { class: "Shop".into(), name: name.into(), doubt: Doubt::Unexplained };
        let mut changes = ClassChanges { unresolved: vec![doubt("Order")], ..ClassChanges::default() };
        let other = ClassChanges { unresolved: vec![doubt("Order"), doubt("Line")], ..ClassChanges::default() };

        // When
        changes.join(&other);

        // Then
        assert_eq!(changes.unresolved, [doubt("Order"), doubt("Line")]);
    }

    #[test]
    fn given_overloads_when_one_is_added_before_the_other_then_the_old_one_stays_the_same() {
        // Given
        let with =
            |parameter: &str, text| Member { parameters: Some(vec![parameter.into()]), ..member("add", "void", text) };
        let before = map(vec![class("Shop", vec![with("Order", 1)])], vec![]);
        let after = map(vec![class("Shop", vec![with("Line", 2), with("Order", 1)])], vec![]);

        // When
        let changes = compare(&before, &after);

        // Then
        let all: Vec<_> = changes.classes[0].members.iter().map(|it| it.change).collect();
        assert_eq!(all, [Change::Added, Change::Same]);
    }

    #[test]
    fn given_changed_class_when_comparing_then_only_its_neighbours_are_shown_with_it() {
        // Given
        let relations =
            || vec![relation("Shop", RelationKind::Holds, "Order"), relation("Order", RelationKind::Holds, "Line")];
        let line = |text| class("Line", vec![member("total", "int", text)]);
        let others = || vec![class("Shop", vec![member("a", "b", 1)]), class("Order", vec![member("a", "b", 1)])];
        let before = map([others(), vec![line(1)]].concat(), relations());
        let after = map([others(), vec![line(2)]].concat(), relations());

        // When
        let changes = compare(&before, &after);

        // Then
        assert_eq!(seen(&changes), [("Order", Change::Same), ("Line", Change::Changed)]);
        assert_eq!((changes.classes[0].members.len(), changes.relations.len()), (0, 1));
    }

    #[rstest]
    #[case::one_was_added(false)]
    #[case::one_was_removed(true)]
    fn given_class_that_gets_or_loses_a_twin_in_another_file_when_comparing_then_it_is_the_same_class(
        #[case] is_reversed: bool,
    ) {
        // Given
        let order = |id: &str, path: &str, name: &str| {
            let place = Place { path: path.into(), first: 1, last: 3 };
            let of = class("Order", vec![member(name, "int", 1)]);
            Class { id: id.into(), places: vec![place], ..of }
        };
        let cart = || class("Cart", vec![]);
        let one = map(
            vec![order("Order", "lib/order.rb", "a"), cart()],
            vec![relation("Cart", RelationKind::Extends, "Order")],
        );
        let two = map(
            vec![order("Order@lib/order.rb", "lib/order.rb", "a"), order("Order@test/a.rb", "test/a.rb", "b"), cart()],
            vec![relation("Cart", RelationKind::Extends, "Order@lib/order.rb")],
        );
        let maps = [one, two];

        // When
        let changes = compare(&maps[usize::from(is_reversed)], &maps[usize::from(!is_reversed)]);

        // Then
        let expected = [Change::Added, Change::Removed][usize::from(is_reversed)];
        assert_eq!(seen(&changes), [("Order@test/a.rb", expected)]);
        assert!(changes.relations.is_empty(), "{:?}", changes.relations);
    }

    #[test]
    fn given_class_that_gets_a_twin_and_a_first_file_when_comparing_then_it_is_the_same_class() {
        // Given
        let order = |id: &str, paths: &[&str]| {
            let places = paths.iter().map(|path| Place { path: path.into(), first: 1, last: 3 }).collect();
            Class { id: id.into(), places, ..class("Order", vec![member("r", "int", 1)]) }
        };
        let before = map(vec![order("Order", &["order.rb"])], vec![]);
        let after =
            map(vec![order("Order@a/x.rb", &["a/x.rb", "order.rb"]), order("Order@b/x.rb", &["b/x.rb"])], vec![]);

        // When
        let changes = compare(&before, &after);

        // Then
        assert_eq!(seen(&changes), [("Order@b/x.rb", Change::Added)]);
    }

    #[test]
    fn given_new_twin_that_is_extended_in_the_same_file_when_comparing_then_the_old_one_is_still_the_same() {
        // Given
        let order = |id: &str, paths: &[&str]| {
            let places = paths.iter().map(|path| Place { path: path.into(), first: 1, last: 3 }).collect();
            Class { id: id.into(), places, ..class("Order", vec![member("r", "int", 1)]) }
        };
        let before = map(vec![order("Order", &["z/order.swift", "more.swift"])], vec![]);
        let new = order("Order@a/order.swift", &["a/order.swift", "more.swift"]);
        let after = map(vec![new, order("Order@z/order.swift", &["z/order.swift", "more.swift"])], vec![]);

        // When
        let changes = compare(&before, &after);

        // Then
        assert_eq!(seen(&changes), [("Order@a/order.swift", Change::Added)]);
    }

    #[test]
    fn given_class_moved_to_another_package_when_comparing_then_it_is_the_same_class_and_keeps_its_relations() {
        // Given
        let order = |space: &str| class(&format!("{space}/Order"), vec![member("total", "int", 1)]);
        let link = |space: &str| vec![relation("Shop", RelationKind::Holds, &format!("{space}/Order"))];
        let before = map(vec![class("Shop", vec![]), order("a")], link("a"));
        let after = map(vec![class("Shop", vec![]), order("b")], link("b"));

        // When
        let changes = compare(&before, &after);

        // Then
        assert_eq!(seen(&changes), [("Shop", Change::Same), ("b/Order", Change::Changed)]);
        assert_eq!(changes.classes[1].moved_from.as_deref(), Some("a"));
        assert_eq!(changes.relations[0].change, Change::Same);
    }

    #[test]
    fn given_changes_in_several_files_when_keeping_one_file_then_its_classes_and_neighbours_stay() {
        // Given
        let at = |id: &str, file: &str, text: u64| {
            let places = vec![Place { path: file.into(), first: 1, last: 3 }];
            Class { id: id.into(), places, ..class(id, vec![member("m", "int", text)]) }
        };
        let old = map(
            vec![at("A", "a.rs", 1), at("B", "b.rs", 1), at("C", "c.rs", 1)],
            vec![relation("A", RelationKind::Holds, "C"), relation("B", RelationKind::Holds, "C")],
        );
        let new = map(
            vec![at("A", "a.rs", 2), at("B", "b.rs", 2), at("C", "c.rs", 1)],
            vec![relation("A", RelationKind::Holds, "C"), relation("B", RelationKind::Holds, "C")],
        );
        let mut changes = compare(&old, &new);

        // When
        changes.keep_paths(&BTreeSet::from([PathBuf::from("a.rs")]));

        // Then
        assert_eq!(seen(&changes), [("A", Change::Changed), ("C", Change::Same)]);
        assert_eq!(changes.relations.len(), 1);
        assert_eq!(changes.relations[0].relation.from, "A");
    }

    #[test]
    fn given_relation_changed_in_one_file_when_keeping_that_file_then_its_source_and_neighbour_stay() {
        // Given
        let at = |id: &str, file: &str| {
            let places = vec![Place { path: file.into(), first: 1, last: 3 }];
            Class { id: id.into(), places, ..class(id, vec![member("m", "int", 1)]) }
        };
        let old = map(vec![at("A", "a.rs"), at("B", "b.rs"), at("C", "c.rs")], vec![]);
        let new = map(
            vec![at("A", "a.rs"), at("B", "b.rs"), at("C", "c.rs")],
            vec![relation("A", RelationKind::Extends, "C"), relation("A", RelationKind::Holds, "B")],
        );
        let mut changes = compare(&old, &new);

        // When
        changes.keep_paths(&BTreeSet::from([PathBuf::from("a.rs")]));

        // Then
        assert_eq!(seen(&changes), [("A", Change::Same), ("B", Change::Same), ("C", Change::Same)]);
        assert_eq!(changes.relations.len(), 2);
    }

    #[test]
    fn given_new_relation_from_another_file_when_keeping_only_the_base_file_then_both_ends_stay() {
        // Given
        let at = |id: &str, file: &str, text: u64| {
            let places = vec![Place { path: file.into(), first: 1, last: 3 }];
            Class { id: id.into(), places, ..class(id, vec![member("m", "int", text)]) }
        };
        let old = map(vec![at("Base", "a.rs", 1)], vec![]);
        let new = map(
            vec![at("Base", "a.rs", 1), at("Sub", "b.rs", 1)],
            vec![relation("Sub", RelationKind::Extends, "Base")],
        );
        let mut changes = compare(&old, &new);

        // When
        changes.keep_paths(&BTreeSet::from([PathBuf::from("a.rs")]));

        // Then
        assert_eq!(seen(&changes), [("Base", Change::Same), ("Sub", Change::Added)]);
        assert_eq!(changes.relations.len(), 1);
    }

    #[test]
    fn given_changed_neighbour_in_another_file_when_keeping_that_file_then_the_neighbour_stays() {
        // Given
        let at = |id: &str, file: &str, text: u64| {
            let places = vec![Place { path: file.into(), first: 1, last: 3 }];
            Class { id: id.into(), places, ..class(id, vec![member("m", "int", text)]) }
        };
        let old = map(vec![at("A", "a.rs", 1)], vec![]);
        let new =
            map(vec![at("A", "a.rs", 2), at("Base", "base.rs", 1)], vec![relation("A", RelationKind::Extends, "Base")]);
        let mut changes = compare(&old, &new);

        // When
        changes.keep_paths(&BTreeSet::from([PathBuf::from("a.rs")]));

        // Then
        assert_eq!(seen(&changes), [("A", Change::Changed), ("Base", Change::Added)]);
        assert_eq!(changes.relations.len(), 1);
    }

    #[test]
    fn given_classes_of_two_files_when_keeping_one_places_then_only_that_file_stays() {
        // Given
        let at = |id: &str, file: &str| {
            let places = vec![Place { path: file.into(), first: 1, last: 3 }];
            Class { id: id.into(), places, ..class(id, vec![member("m", "int", 1)]) }
        };
        let classes = vec![at("A", "a.rs"), at("B", "b.rs")];
        let mut around =
            around(&map(classes, vec![relation("A", RelationKind::Holds, "B")]), &HashSet::from(["A".to_owned()]));

        // When
        around.keep_places(&BTreeSet::from([PathBuf::from("a.rs")]));

        // Then
        assert_eq!(seen(&around), [("A", Change::Same)]);
        assert!(around.relations.is_empty());
    }

    #[test]
    fn given_relations_when_comparing_then_new_and_gone_ones_are_told_apart() {
        // Given
        let classes = || vec![class("A", vec![]), class("B", vec![]), class("C", vec![])];
        let before = map(classes(), vec![relation("A", RelationKind::Holds, "B")]);
        let after = map(classes(), vec![relation("A", RelationKind::Extends, "C")]);

        // When
        let changes = compare(&before, &after);

        // Then
        let all: Vec<_> = changes.relations.iter().map(|it| (it.relation.to.as_str(), it.change)).collect();
        assert_eq!(all, [("C", Change::Added), ("B", Change::Removed)]);
    }

    #[test]
    fn given_class_in_focus_when_looking_around_then_its_neighbours_come_without_their_members() {
        // Given
        let some = || vec![member("a", "b", 1)];
        let classes = vec![class("A", some()), class("B", some()), class("C", some())];
        let relations = vec![relation("A", RelationKind::Holds, "B"), relation("B", RelationKind::Holds, "C")];

        // When
        let shown = around(&map(classes, relations), &HashSet::from(["A".to_owned()]));

        // Then
        let all: Vec<_> = shown.classes.iter().map(|it| (it.class.id.as_str(), it.members.len())).collect();
        assert_eq!((all, shown.relations.len()), (vec![("A", 1), ("B", 0)], 1));
    }
}
