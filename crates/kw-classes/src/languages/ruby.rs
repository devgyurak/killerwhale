//! Every class of Ruby can be written in several parts. What is only made while the program runs, such as the methods of
//! `define_method` or the classes that Rails finds for `has_many`, is not read.

use kw_core::classes::{Amount, ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use super::attribute;
use crate::source::{At, DEEPEST, ReadMember, Reader, Relative, Super, child, children, joined};
use crate::written::Mention;

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let around = Around { at: reader.top(), nesting: vec![], is_certain: true, relative: None, own: None };
    for node in children(root) {
        around.outside(reader, node);
    }
}

/// Full names that are longer, and more names that only the other files explain, are left out. Each is kept with all the
/// places where it can be.
const LONGEST: usize = 500;
const MOST_RELATIVES: usize = 5_000;

/// Where something is written.
#[derive(Clone)]
struct Around {
    at: At,
    /// See [`crate::source::Source::nesting`].
    nesting: Vec<String>,
    /// Is the full name of it known without the other files?
    is_certain: bool,
    /// The number of the name that says so when it is not.
    relative: Option<usize>,
    /// A module that is no more than a space for what is in it, and still a type because of what else it has.
    own: Option<usize>,
}

/// What `private` and the like set for the methods below them.
struct Mode {
    seen: Visibility,
    /// After `module_function`, or in `class << self`.
    is_static: bool,
}

fn visibility(word: &str) -> Option<Visibility> {
    match word {
        "public" => Some(Visibility::Public),
        "protected" => Some(Visibility::Protected),
        "private" => Some(Visibility::Private),
        _ => None,
    }
}

fn body(node: Node<'_>) -> Vec<Node<'_>> {
    node.child_by_field_name("body").map(children).unwrap_or_default()
}

fn arguments(node: Node<'_>) -> Vec<Node<'_>> {
    node.child_by_field_name("arguments").map(children).unwrap_or_default()
}

fn is_name(node: Node<'_>) -> bool {
    matches!(node.kind(), "constant" | "scope_resolution")
}

/// `:pay`, `"pay"`, and those in `[:pay, :total]` or `%i[pay total]`.
fn symbols(reader: &Reader<'_>, nodes: &[Node<'_>]) -> Vec<String> {
    let one = |node: &Node<'_>| match node.kind() {
        "simple_symbol" => vec![reader.written(*node).trim_start_matches(':').to_owned()],
        "string" => child(*node, "string_content").map(|text| reader.owned(text)).into_iter().collect(),
        "array" | "symbol_array" | "string_array" => {
            let parts = children(*node).into_iter();
            parts.map(|part| reader.written(part).trim_matches([':', '"', '\'']).to_owned()).collect()
        }
        _ => vec![],
    };
    nodes.iter().flat_map(one).collect()
}

/// `Struct.new(…)`, `Data.define(…)`, or `Class.new(…)`: what it makes and the call.
fn maker<'t>(reader: &Reader<'_>, node: Node<'t>) -> Option<(ClassKind, Node<'t>)> {
    let call = Some(node).filter(|node| node.kind() == "call")?;
    let (receiver, method) = (reader.field(call, "receiver")?, reader.field(call, "method")?);
    let kind = match (receiver.trim_start_matches("::"), method.as_str()) {
        ("Struct", "new") => ClassKind::Struct,
        ("Data", "define") => ClassKind::Record,
        ("Class", "new") => ClassKind::Class,
        ("Module", "new") => ClassKind::Trait,
        _ => return None,
    };
    Some((kind, call))
}

/// A name as it is, or the text when only running it tells what is meant.
fn named(reader: &Reader<'_>, node: Node<'_>) -> Mention {
    let known = Some(node).filter(|node| is_name(*node)).and_then(|node| reader.mention(node));
    known.unwrap_or_else(|| Mention { path: vec![reader.line(node)], amount: Amount::One, is_direct: true })
}

impl Around {
    fn outside(&self, reader: &mut Reader<'_>, node: Node<'_>) {
        reader.deeper(|reader| {
            if self.declaration(reader, node) {
                return;
            }
            match node.kind() {
                "method" => {
                    let member = method(reader, node, node);
                    reader.add_member(None, node, member);
                }
                "assignment" => constant(reader, None, node),
                "singleton_method" => {
                    let owner = node.child_by_field_name("object").filter(|owner| is_name(*owner));
                    let Some(owner) = owner.and_then(|owner| reader.mention(owner)) else { return };
                    let mut member = method(reader, node, node);
                    member.member.is_static = true;
                    reader.add_detached(&self.at, node, (owner, vec![]), vec![], vec![(node, member)], &[]);
                }
                "singleton_class" => self.opened(reader, node),
                _ => {}
            }
        });
    }

    /// `class << Order` outside of the class.
    fn opened(&self, reader: &mut Reader<'_>, node: Node<'_>) {
        let owner = node.child_by_field_name("value").filter(|owner| is_name(*owner));
        let Some(owner) = owner.and_then(|owner| reader.mention(owner)) else { return };
        // It is read like a class, and then given to the right one.
        let own = reader.add_type(&self.at, node, String::new(), ClassKind::Class, vec![]);
        let mut mode = Mode { seen: Visibility::Public, is_static: true };
        let mut spans = Vec::new();
        for part in body(node) {
            reader.deeper(|reader| self.member(reader, own, &mut mode, part, part));
            spans.resize(reader.source.types[own].members.len(), part);
        }
        let Some(read) = reader.source.types.pop() else { return };
        let members = spans.into_iter().zip(read.members).collect();
        reader.add_detached(&self.at, node, (owner, read.supers), vec![], members, &[]);
    }

    /// The types and modules in it. False when it is something else.
    fn declaration(&self, reader: &mut Reader<'_>, node: Node<'_>) -> bool {
        match node.kind() {
            "module" => self.module(reader, node),
            "class" => {
                let Some(name) = node.child_by_field_name("name") else { return true };
                let above = child(node, "superclass").and_then(|part| children(part).into_iter().next());
                self.class(reader, node, name, ClassKind::Class, above, &body(node));
            }
            "assignment" => {
                let (Some(name), Some(value)) = (node.child_by_field_name("left"), node.child_by_field_name("right"))
                else {
                    return false;
                };
                let Some((kind, call)) = maker(reader, value).filter(|_| is_name(name)) else { return false };
                let block = call.child_by_field_name("block").map(body).unwrap_or_default();
                let above = match kind {
                    ClassKind::Class => arguments(call).into_iter().next(),
                    _ => Some(call),
                };
                self.class(reader, node, name, kind, above, &block);
            }
            _ => return false,
        }
        true
    }

    /// Where `Shop::Order` belongs, and its last name.
    fn inside(&self, reader: &mut Reader<'_>, name: Node<'_>) -> (Self, String) {
        let mut path = reader.mention(name).map(|named| named.path).unwrap_or_default();
        let last = path.pop().unwrap_or_default();
        let length = self.path(reader).len() + path.iter().map(String::len).sum::<usize>();
        if path.len() > DEEPEST || length > LONGEST || reader.source.relatives.len() == MOST_RELATIVES {
            reader.source.has_errors = true;
            path.clear();
        }
        let mut inner = self.clone();
        let is_from_top = path.first().is_some_and(String::is_empty);
        if is_from_top {
            path.remove(0);
        } else if path.is_empty() {
            return (inner, last);
        }
        inner.own = None;
        inner.is_certain = is_from_top;
        // The classes around it are left, and still seen.
        let mut around = self.path(reader);
        let full = around.clone();
        let mut next = self.at.outer;
        let mut left = Vec::new();
        while let Some(at) = next {
            left.push(around.clone());
            around = around.rsplit_once('/').map_or("", |(outer, _)| outer).to_owned();
            next = reader.source.types[at].outer;
        }
        inner.nesting.splice(..0, left);
        let start = if is_from_top { String::new() } else { full };
        if !start.is_empty() {
            let choices = inner.nesting.iter().map(String::as_str).chain([""]);
            let choices = choices.map(|space| joined(space, &path[0])).collect();
            let new = Relative { taken: joined(&start, &path[0]), choices, outer: self.relative };
            // The next class is often written the same way.
            if reader.source.relatives.last() != Some(&new) {
                reader.source.relatives.push(new);
            }
            inner.relative = Some(reader.source.relatives.len() - 1);
        } else {
            (inner.is_certain, inner.relative) = (true, None);
        }
        inner.at = At { space: joined(&start, &path.join("/")).trim_end_matches('/').to_owned(), outer: None };
        if inner.is_certain {
            inner.settle(reader, "");
        }
        (inner, last)
    }

    /// Something with this name is here, for the names of all files that may mean it.
    fn declare(&self, reader: &mut Reader<'_>, name: &str) {
        if self.is_certain {
            self.settle(reader, name);
        } else if let Some(relative) = self.relative {
            let full = joined(&self.path(reader), name);
            reader.source.awaited.push((full, relative));
        }
    }

    /// Its full name, and those of what is around it, are certain.
    fn settle(&self, reader: &mut Reader<'_>, name: &str) {
        let full = joined(&self.path(reader), name);
        let full = full.trim_end_matches('/');
        let ends = full.match_indices('/').map(|(at, _)| at).chain([full.len()]);
        reader.source.certain.extend(ends.map(|end| full[..end].to_owned()).filter(|name| !name.is_empty()));
    }

    /// The full name of what is around.
    fn path(&self, reader: &Reader<'_>) -> String {
        let (mut names, mut next) = (Vec::new(), self.at.outer);
        while let Some(at) = next {
            names.push(reader.source.types[at].name.clone());
            next = reader.source.types[at].outer;
        }
        names.reverse();
        joined(&self.at.space, &names.join("/")).trim_end_matches('/').to_owned()
    }

    fn add(&self, reader: &mut Reader<'_>, node: Node<'_>, name: String, kind: ClassKind) -> usize {
        // The module around it is a type of its own, and this is no part of its text.
        if let Some(around) = self.own {
            reader.cover(Some(around), node);
        }
        let own = reader.add_type(&self.at, node, name, kind, vec![]);
        reader.source.types[own].is_partial = true;
        let usual = self.at.space.rmatch_indices('/').map(|(end, _)| &self.at.space[..end]);
        let usual = [self.at.space.as_str()].into_iter().filter(|space| !space.is_empty()).chain(usual);
        if !usual.eq(self.nesting.iter().map(String::as_str)) {
            reader.source.nesting.insert(own, self.nesting.clone());
        }
        if let Some(relative) = self.relative {
            reader.source.relative_of.insert(own, relative);
        }
        own
    }

    fn module(&self, reader: &mut Reader<'_>, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else { return };
        let (around, name) = self.inside(reader, name);
        around.declare(reader, &name);
        let parts = body(node);
        // Many modules only hold classes together.
        let is_space = |part: &Node<'_>| matches!(part.kind(), "class" | "module" | "comment");
        let is_type = around.at.outer.is_some() || parts.is_empty() || !parts.iter().all(is_space);
        let own = is_type.then(|| around.add(reader, node, name.clone(), ClassKind::Trait));
        let inner = if around.at.outer.is_some() {
            Self { at: At { space: around.at.space.clone(), outer: own }, own: None, ..around }
        } else {
            let at = At { space: joined(&around.at.space, &name), outer: None };
            let mut nesting = around.nesting;
            nesting.insert(0, at.space.clone());
            Self { at, nesting, own: own.or(around.own), is_certain: around.is_certain, relative: around.relative }
        };
        match own {
            Some(own) => inner.members(reader, own, &parts),
            None => {
                for part in parts {
                    reader.deeper(|reader| _ = inner.declaration(reader, part));
                }
            }
        }
    }

    fn class(
        &self,
        reader: &mut Reader<'_>,
        node: Node<'_>,
        name: Node<'_>,
        kind: ClassKind,
        above: Option<Node<'_>>,
        parts: &[Node<'_>],
    ) {
        let (around, name) = self.inside(reader, name);
        around.declare(reader, &name);
        let own = around.add(reader, node, name, kind);
        if let Some(above) = above {
            match maker(reader, above) {
                // `class Point < Struct.new(:x, :y)` has these fields.
                Some((kind, call)) if matches!(kind, ClassKind::Struct | ClassKind::Record) => {
                    reader.source.types[own].kind = kind;
                    for argument in arguments(call) {
                        for name in symbols(reader, &[argument]).into_iter().filter(|_| argument.kind() != "string") {
                            let member = reader.member(argument, name, MemberKind::Property);
                            reader.add_member(Some(own), argument, member);
                        }
                    }
                }
                Some((ClassKind::Trait, _)) => {}
                _ => {
                    let named = named(reader, above);
                    reader.source.types[own].supers.push((Super::Extends, named));
                }
            }
        }
        let at = At { space: around.at.space.clone(), outer: Some(own) };
        Self { at, own: None, ..around }.members(reader, own, parts);
    }

    fn members(&self, reader: &mut Reader<'_>, own: usize, parts: &[Node<'_>]) {
        let mut mode = Mode { seen: Visibility::Public, is_static: false };
        for part in parts {
            reader.deeper(|reader| {
                if !self.declaration(reader, *part) {
                    self.member(reader, own, &mut mode, *part, *part);
                }
            });
        }
    }

    /// `span` is the whole statement, such as `private def pay`.
    fn member(&self, reader: &mut Reader<'_>, own: usize, mode: &mut Mode, span: Node<'_>, node: Node<'_>) {
        match node.kind() {
            "method" => {
                let mut member = method(reader, span, node);
                let is_constructor = member.member.name == "initialize" && !mode.is_static;
                if is_constructor {
                    member.member.kind = MemberKind::Constructor;
                } else {
                    member.member.visibility = mode.seen;
                }
                member.member.is_static = mode.is_static;
                reader.add_member(Some(own), span, member);
                if is_constructor {
                    attributes(reader, own, node);
                }
            }
            "singleton_method" => {
                let object = reader.field(node, "object").unwrap_or_default();
                if object != "self" && object != reader.source.types[own].name {
                    return;
                }
                let mut member = method(reader, span, node);
                member.member.is_static = true;
                reader.add_member(Some(own), span, member);
            }
            "singleton_class" if reader.field(node, "value").as_deref() == Some("self") => {
                let mut mode = Mode { seen: Visibility::Public, is_static: true };
                for part in body(node) {
                    reader.deeper(|reader| self.member(reader, own, &mut mode, part, part));
                }
            }
            "assignment" => constant(reader, Some(own), node),
            "alias" => {
                let Some(name) = reader.field(node, "name") else { return };
                let mut member = reader.member(node, name.trim_start_matches(':').to_owned(), MemberKind::Method);
                (member.member.visibility, member.member.is_static) = (mode.seen, mode.is_static);
                reader.add_member(Some(own), node, member);
            }
            "identifier" => match (visibility(reader.written(node)), reader.written(node)) {
                (Some(seen), _) => mode.seen = seen,
                (None, "module_function") => mode.is_static = true,
                _ => {}
            },
            "call" if node.child_by_field_name("receiver").is_none() => self.call(reader, own, mode, span, node),
            _ => {}
        }
    }

    fn call(&self, reader: &mut Reader<'_>, own: usize, mode: &mut Mode, span: Node<'_>, node: Node<'_>) {
        let word = reader.field(node, "method").unwrap_or_default();
        let given = arguments(node);
        match word.as_str() {
            "include" | "prepend" | "extend" => {
                let mixed = given.into_iter().filter(|part| part.kind() != "self");
                let how = if word == "extend" { Super::Beside } else { Super::Within };
                // Ruby takes in the last one first, so that the first one counts.
                let supers: Vec<_> = mixed.rev().map(|part| (how, named(reader, part))).collect();
                reader.source.types[own].supers.extend(supers);
            }
            "attr_reader" | "attr_writer" | "attr_accessor" => {
                for name in symbols(reader, &given) {
                    let mut member = reader.member(span, name, MemberKind::Property);
                    (member.member.visibility, member.member.is_static) = (mode.seen, mode.is_static);
                    reader.add_member(Some(own), span, member);
                }
            }
            "alias_method" => {
                let Some(name) = symbols(reader, &given).into_iter().next() else { return };
                let mut member = reader.member(span, name, MemberKind::Method);
                (member.member.visibility, member.member.is_static) = (mode.seen, mode.is_static);
                reader.add_member(Some(own), span, member);
            }
            "private"
            | "protected"
            | "public"
            | "private_class_method"
            | "public_class_method"
            | "private_constant"
            | "module_function" => {
                let seen = visibility(word.split('_').next().unwrap_or_default());
                let is_static = word.ends_with("class_method") || word == "private_constant" || mode.is_static;
                let mut inner = Mode {
                    seen: seen.unwrap_or(Visibility::Public),
                    is_static: mode.is_static || word == "module_function",
                };
                let before = reader.source.types[own].members.len();
                for part in given.iter().filter(|part| matches!(part.kind(), "method" | "singleton_method" | "call")) {
                    reader.deeper(|reader| self.member(reader, own, &mut inner, span, *part));
                }
                let names = symbols(reader, &given);
                for (at, member) in reader.source.types[own].members.iter_mut().enumerate() {
                    let member = &mut member.member;
                    if at >= before {
                        // `private def self.make` changes nothing, as Ruby has it.
                        if word.ends_with("class_method") || !member.is_static {
                            member.visibility = seen.unwrap_or(member.visibility);
                        }
                    } else if names.contains(&member.name) {
                        match seen {
                            Some(seen) if member.is_static == is_static => member.visibility = seen,
                            None => member.is_static = true,
                            _ => {}
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// `LARGEST = 3`, `@@all = []`
fn constant(reader: &mut Reader<'_>, own: Option<usize>, node: Node<'_>) {
    let Some(name) = node.child_by_field_name("left") else { return };
    let kind = match name.kind() {
        "constant" => MemberKind::Constant,
        "class_variable" if own.is_some() => MemberKind::Field,
        _ => return,
    };
    let mut member = reader.member(node, reader.owned(name), kind);
    member.member.is_static = own.is_some();
    if kind == MemberKind::Field {
        member.member.visibility = Visibility::Private;
    }
    if let Some(value) = node.child_by_field_name("right") {
        hold(reader, &mut member, value);
    }
    reader.add_member(own, node, member);
}

/// `Line.new` makes a `Line`. There is no other way to say what a field holds.
fn hold(reader: &Reader<'_>, member: &mut ReadMember, value: Node<'_>) {
    let is_new = value.kind() == "call" && reader.field(value, "method").as_deref() == Some("new");
    let class = value.child_by_field_name("receiver").filter(|class| is_new && is_name(*class));
    if let Some(class) = class {
        member.member.of = Some(reader.owned(class));
        member.mentions = reader.mentions(class);
    }
}

fn method(reader: &Reader<'_>, span: Node<'_>, node: Node<'_>) -> ReadMember {
    let mut member = reader.member(span, reader.field(node, "name").unwrap_or_default(), MemberKind::Method);
    let parameters = node.child_by_field_name("parameters").map(children).unwrap_or_default().into_iter();
    let written = parameters.filter(|parameter| parameter.kind() != "comment").map(|parameter| {
        let name = reader.field(parameter, "name");
        match (parameter.kind(), name) {
            ("optional_parameter", Some(name)) => name,
            ("keyword_parameter", Some(name)) => format!("{name}:"),
            _ => reader.line(parameter),
        }
    });
    member.member.parameters = Some(written.collect());
    member
}

/// What `initialize` gives to `@name`.
fn attributes(reader: &mut Reader<'_>, own: usize, start: Node<'_>) {
    let mut open: Vec<_> = start.child_by_field_name("body").into_iter().collect();
    let mut found = Vec::new();
    while let Some(node) = open.pop() {
        match node.kind() {
            "assignment" | "operator_assignment" => {
                found.push(node);
                open.extend(node.child_by_field_name("right").filter(|right| right.kind() == "assignment"));
            }
            "method" | "singleton_method" | "class" | "module" | "singleton_class" | "lambda" | "block"
            | "do_block" => {}
            _ => open.extend(children(node).into_iter().rev()),
        }
    }
    for node in found {
        let (Some(left), right) = (node.child_by_field_name("left"), node.child_by_field_name("right")) else {
            continue;
        };
        // `@order, @total = order, 0`
        let names = if left.kind() == "left_assignment_list" { children(left) } else { vec![left] };
        let values = match right.filter(|right| right.kind() == "right_assignment_list") {
            Some(list) => children(list),
            None => right.into_iter().collect(),
        };
        let is_plain = |node: &Node<'_>| !matches!(node.kind(), "rest_assignment" | "splat_argument");
        let is_paired = names.len() == values.len() && names.iter().chain(&values).all(is_plain);
        for (at, name) in names.into_iter().enumerate().filter(|(_, name)| name.kind() == "instance_variable") {
            let name = reader.written(name).trim_start_matches('@').to_owned();
            let mut member = reader.member(node, name, MemberKind::Field);
            if is_paired {
                hold(reader, &mut member, values[at]);
            }
            attribute(reader, own, member, Visibility::Private);
        }
    }
}
