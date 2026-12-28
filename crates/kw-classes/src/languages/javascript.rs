//! JavaScript has no types to write, so a relation comes only from `extends` and from a field that is given a `new Line()`.
//!
//! In older files a function is a class once the same file gives it a `prototype`. What such a file adds to it comes after
//! it, so the statements are read twice: first what is declared, then what is given to it.

use std::collections::HashSet;
use std::ops::Range;

use kw_core::classes::{Amount, ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use super::attribute;
use super::typescript::{exported, give, import, module, passed_on};
use crate::link::WHOLE;
use crate::source::{Alias, At, Bound, DEEPEST, Path, ReadMember, Reader, Super, child, children, has_token, joined};
use crate::written::Mention;

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let at = reader.top();
    let statements = children(root);
    let whole = whole(reader, &statements);
    let keeps_exports = keeps_exports(reader, &statements, whole.as_ref());
    let mut file = File { at, classes: HashSet::new(), whole: whole.clone(), keeps_exports };
    let given = |reader: &Reader<'_>, node| given(reader, node)?.with(whole.as_ref());
    for call in statements.iter().filter_map(|node| given(reader, *node)) {
        file.classes.extend(call.owner());
    }
    for node in &statements {
        file.declaration(reader, *node, *node);
    }
    for node in statements {
        if let Some(given) = given(reader, node) {
            file.take(reader, node, given);
        }
    }
}

struct File {
    at: At,
    /// Functions that have a prototype, with the object that they are in.
    classes: HashSet<Path>,
    /// What the file gives as `module.exports`.
    whole: Option<Path>,
    /// `exports` is still what it was, and no longer the module when `module.exports` is something else.
    keeps_exports: bool,
}

/// What a statement outside of all functions does to something else.
enum Given<'t> {
    /// `a = b = value`, with what stands left of each sign.
    Value(Vec<Path>, Node<'t>),
    /// `util.inherits(Order, Base)`
    Above(Path, Path),
    /// `Object.assign(Order.prototype, { pay() {} }, Other.prototype)`
    Mixed(Path, Vec<Node<'t>>),
    /// `Object.assign(exports, require('./order'), { pay })`
    Whole(Vec<Node<'t>>),
    /// `Object.defineProperty(Order.prototype, 'total', {})`
    Property(Path, String),
}

/// Letters of what a file gives as `module.exports`, or by another name. It is written again for each statement about its
/// prototype, and for each name.
const LONGEST: usize = 500;

fn letters(path: &[String]) -> usize {
    path.iter().map(String::len).sum()
}

/// The function or class that a file gives as `module.exports`. None when it is something else, or not always the same.
fn whole(reader: &Reader<'_>, statements: &[Node<'_>]) -> Option<Path> {
    let mut found = Vec::new();
    for statement in statements {
        let assigned = children(*statement).into_iter().filter_map(|node| {
            let own = node.child_by_field_name("name").filter(|_| node.kind() == "variable_declarator");
            let (targets, value) = chain(reader, own.map_or(Some(node), |_| node.child_by_field_name("value"))?);
            Some((own.map(|name| reader.owned(name)), targets, value))
        });
        for (own, targets, value) in assigned {
            let exported: Vec<_> = targets.iter().filter_map(|target| exported_name(target)).collect();
            if !exported.iter().any(|name| name == WHOLE) {
                continue;
            }
            found.push(match (own, names(reader, value)) {
                // `exports` itself says nothing.
                (_, Some(path)) => Some(used(&path)).filter(|path| path[0] != WHOLE),
                (Some(own), None) => Some(vec![own]),
                (None, None) if is_function(&value) || value.kind() == "class" => {
                    let plain = plain_name(&targets).map(<[String]>::to_vec);
                    Some(plain.unwrap_or_else(|| vec![called(reader, &exported, value)]))
                }
                (None, None) => None,
            });
        }
    }
    let first = found.first().cloned()??;
    let is_short = first.len() <= DEEPEST && letters(&first) <= LONGEST;
    let is_same = is_short && found.iter().all(|path| path.as_ref() == Some(&first));
    (is_same && !statements.iter().any(|statement| gives_within(reader, *statement))).then_some(first)
}

/// Is `exports` something else than `module.exports` in the end? Without `exports = module.exports = Order` it is.
fn keeps_exports(reader: &Reader<'_>, statements: &[Node<'_>], whole: Option<&Path>) -> bool {
    let mut is_whole = false;
    for node in statements.iter().flat_map(|statement| children(*statement)) {
        let value = if node.kind() == "variable_declarator" { node.child_by_field_name("value") } else { Some(node) };
        let Some((targets, value)) = value.map(|value| chain(reader, value)) else { continue };
        let is_given = targets.iter().any(|target| exported_name(target).is_some_and(|name| name == WHOLE));
        if targets.iter().any(|target| target[..] == ["exports"]) {
            let value = names(reader, value);
            is_whole =
                is_given || value.as_ref().is_some_and(|path| path[..] == ["module", "exports"] || Some(path) == whole);
        } else if is_given {
            is_whole = names(reader, value).is_some_and(|path| path[..] == ["exports"]);
        }
    }
    !is_whole
}

/// Is something given to `module.exports` further in, such as in an `if`? What a function does is left out.
fn gives_within<'t>(reader: &Reader<'_>, statement: Node<'t>) -> bool {
    let mut open = vec![statement];
    if matches!(statement.kind(), "expression_statement" | "lexical_declaration" | "variable_declaration") {
        let value = |node: Node<'t>| match node.kind() {
            "variable_declarator" => node.child_by_field_name("value"),
            _ => Some(node),
        };
        // What stands there by itself is known.
        open = children(statement).into_iter().filter_map(value).map(|node| chain(reader, node).1).collect();
    }
    while let Some(node) = open.pop() {
        match node.kind() {
            "assignment_expression" => {
                let left = node.child_by_field_name("left").and_then(|left| names(reader, left));
                if left.and_then(|left| exported_name(&left)).is_some_and(|name| name == WHOLE) {
                    return true;
                }
                open.extend(node.child_by_field_name("right"));
            }
            "function_declaration"
            | "generator_function_declaration"
            | "function_expression"
            | "generator_function"
            | "arrow_function"
            | "class"
            | "class_declaration" => {}
            _ => open.extend(children(node)),
        }
    }
    false
}

/// `Order` in `module.exports = Order = function () {}`: what the file itself calls it.
fn plain_name(targets: &[Path]) -> Option<&[String]> {
    let is_plain = |path: &&Path| {
        exported_name(path).is_none()
            && path.len() <= DEEPEST
            && letters(path) <= LONGEST
            && !path.iter().any(|name| matches!(name.as_str(), "prototype" | "this" | "exports"))
    };
    targets.iter().find(is_plain).map(Vec::as_slice)
}

/// What a value without a name is called: by the name it is exported by, or by its own.
fn called(reader: &Reader<'_>, exported: &[String], value: Node<'_>) -> String {
    let called = exported.iter().find(|name| *name != WHOLE).cloned();
    called.or_else(|| reader.field(value, "name")).unwrap_or_else(|| "default".to_owned())
}

impl Given<'_> {
    /// `module.exports.prototype` is that of what the file gives as a whole. None when nobody knows what that is.
    fn with(self, whole: Option<&Path>) -> Option<Self> {
        let named = |path: Path| match path.split_first() {
            Some((first, rest)) if first == WHOLE => Some([whole?, rest].concat()),
            _ => Some(path),
        };
        Some(match self {
            Self::Value(targets, value) => Self::Value(targets.into_iter().filter_map(named).collect(), value),
            Self::Above(own, above) => Self::Above(named(own)?, named(above)?),
            Self::Mixed(own, from) => Self::Mixed(named(own)?, from),
            Self::Whole(from) => Self::Whole(from),
            Self::Property(own, name) => Self::Property(named(own)?, name),
        })
    }

    /// The function that this makes a class.
    fn owner(&self) -> Vec<Path> {
        let of = |path: &Path| {
            let at = path.iter().position(|name| name == "prototype")?;
            (at > 0).then(|| path[..at].to_vec())
        };
        match self {
            Self::Value(targets, _) => targets.iter().filter_map(of).collect(),
            Self::Above(own, _) => vec![of(own).unwrap_or_else(|| own.clone())],
            Self::Whole(_) => vec![],
            Self::Mixed(own, _) | Self::Property(own, _) => of(own).into_iter().collect(),
        }
    }
}

/// The names of `a.b.c`. None when one of them is only known while the program runs.
pub(super) fn names(reader: &Reader<'_>, node: Node<'_>) -> Option<Path> {
    let (mut names, mut next) = (Path::new(), node);
    while next.kind() == "member_expression" {
        names.push(reader.field(next, "property")?);
        next = next.child_by_field_name("object")?;
    }
    if !matches!(next.kind(), "identifier" | "this") {
        return None;
    }
    let first = reader.written(next);
    // What a page or a program gives to all of its files is named without it, too.
    if names.is_empty() || !matches!(first, "window" | "globalThis" | "global") {
        names.push(first.to_owned());
    }
    names.reverse();
    Some(names)
}

fn is_function(node: &Node<'_>) -> bool {
    matches!(node.kind(), "arrow_function" | "function_expression" | "generator_function")
}

/// `exports.Order` and `module.exports.Order` are `Order` here. The first is empty for `exports` itself.
fn own_name(path: &[String]) -> (&[String], bool) {
    match path {
        [module, exports, rest @ ..] if module == "module" && exports == "exports" => (rest, true),
        [exports, rest @ ..] if exports == "exports" => (rest, true),
        _ => (path, false),
    }
}

/// The same as one path that says how something is used, and not that it is exported. `module.exports` itself is `WHOLE`.
fn used(path: &[String]) -> Path {
    match own_name(path) {
        (own, true) if own.first().is_none_or(|name| name == "prototype") => [&[WHOLE.to_owned()][..], own].concat(),
        (own, _) => own.to_vec(),
    }
}

/// What stands left of each `=`, and the value.
fn chain<'t>(reader: &Reader<'_>, mut value: Node<'t>) -> (Vec<Path>, Node<'t>) {
    let mut targets = Vec::new();
    while value.kind() == "assignment_expression" {
        let (Some(left), Some(right)) = (value.child_by_field_name("left"), value.child_by_field_name("right")) else {
            break;
        };
        targets.extend(names(reader, left));
        value = right;
    }
    (targets, value)
}

fn given<'t>(reader: &Reader<'_>, statement: Node<'t>) -> Option<Given<'t>> {
    let node = Some(statement).filter(|node| node.kind() == "expression_statement")?;
    let node = children(node).into_iter().find(|node| node.kind() != "comment")?;
    if node.kind() == "assignment_expression" {
        let (targets, value) = chain(reader, node);
        let plain = |path: Path| if path.iter().any(|name| name == "prototype") { used(&path) } else { path };
        return Some(Given::Value(targets.into_iter().map(plain).collect(), value));
    }
    let called = Some(node).filter(|node| node.kind() == "call_expression")?;
    let function = names(reader, called.child_by_field_name("function")?)?;
    let arguments: Vec<_> = children(called.child_by_field_name("arguments")?);
    let named = |at: usize| Some(used(&names(reader, *arguments.get(at)?)?));
    let is_prototype = |path: &Path| path.last().is_some_and(|name| name == "prototype");
    let words: Vec<_> = function.iter().map(String::as_str).collect();
    match words[..] {
        ["inherits"] | ["util", "inherits"] if arguments.len() == 2 => Some(Given::Above(named(0)?, named(1)?)),
        ["Object" | "Reflect", "setPrototypeOf"] => {
            let (own, above) = (named(0).filter(is_prototype)?, named(1).filter(is_prototype)?);
            Some(Given::Above(own, above[..above.len() - 1].to_vec()))
        }
        ["Object", "assign"] => {
            let path = names(reader, *arguments.first()?)?;
            let is_whole = matches!(own_name(&path), ([], true));
            if is_whole {
                return Some(Given::Whole(arguments[1..].to_vec()));
            }
            Some(Given::Mixed(named(0).filter(is_prototype)?, arguments[1..].to_vec()))
        }
        ["Object", "defineProperty"] => {
            let name = arguments.get(1).filter(|name| name.kind() == "string")?;
            Some(Given::Property(named(0).filter(is_prototype)?, module(reader, *name)))
        }
        _ => None,
    }
}

/// `new Line()`
fn made(reader: &Reader<'_>, value: Node<'_>) -> Option<Mention> {
    let class = Some(value).filter(|value| value.kind() == "new_expression")?.child_by_field_name("constructor")?;
    Some(mentioned(names(reader, class)?))
}

/// `require('./order')` or `require('./order').Order`: the file and the name.
fn required(reader: &Reader<'_>, value: Node<'_>) -> Option<(String, Option<String>)> {
    let (call, name) = match value.kind() {
        "member_expression" => (value.child_by_field_name("object")?, reader.field(value, "property")),
        _ => (value, None),
    };
    let function = Some(call).filter(|call| call.kind() == "call_expression")?.child_by_field_name("function")?;
    let arguments = children(call.child_by_field_name("arguments")?);
    let file = *arguments.first()?;
    (reader.written(function) == "require" && file.kind() == "string").then(|| (module(reader, file), name))
}

/// `module.exports = require('./order')`
fn everything(reader: &mut Reader<'_>, at: &At, module: String) {
    reader.import(at, Bound::Wildcard, Some(module), vec![]);
    reader.source.imports.last_mut().into_iter().for_each(|import| import.is_required = true);
}

fn bind(reader: &mut Reader<'_>, at: &At, name: String, module: String, part: String, is_passed_on: bool) {
    reader.import(at, Bound::Name(vec![name]), Some(module), vec![part]);
    if let Some(import) = reader.source.imports.last_mut() {
        (import.is_passed_on, import.is_required) = (is_passed_on, true);
        // An assignment to `exports` gives the file itself no name.
        import.is_for_others = is_passed_on;
    }
}

/// `Base.prototype`, without the last name.
fn before_prototype(mut path: Path) -> Option<Path> {
    (path.len() > 1 && path.pop()? == "prototype").then_some(path)
}

/// What `Order.prototype` is made of: `Object.create(Base.prototype)` or `new Base()`.
fn base(reader: &Reader<'_>, value: Node<'_>) -> Option<Path> {
    if let Some(made) = made(reader, value) {
        return Some(made.path);
    }
    let function = Some(value).filter(|value| value.kind() == "call_expression")?.child_by_field_name("function")?;
    let is_create = names(reader, function)? == ["Object", "create"];
    let first = children(value.child_by_field_name("arguments")?).into_iter().next().filter(|_| is_create)?;
    before_prototype(names(reader, first)?)
}

/// Takes the place of an earlier one, as an assignment does.
pub(super) fn alias(reader: &mut Reader<'_>, at: &At, name: String, path: Path) {
    // It is written again for each name.
    if letters(&path) > LONGEST {
        return;
    }
    retract(reader, at, &name);
    reader.source.beside.insert(name.clone());
    let (space, mentions) = (at.space.clone(), vec![mentioned(path)]);
    reader.source.aliases.push(Alias { space, outer: None, name, hidden: vec![], mentions });
}

/// What was given by this name before is no longer. Not for a value that nobody can tell: `exports.Own = wrap(Own)` is
/// mostly still the same class, and compilers write that for a class with decorators.
fn retract(reader: &mut Reader<'_>, at: &At, name: &str) {
    reader.source.beside.remove(name);
    reader.source.aliases.retain(|alias| alias.name != name || alias.space != at.space);
}

/// The name that others know something by. None when this does not export it.
fn exported_name(target: &[String]) -> Option<String> {
    match own_name(target) {
        // To `exports` alone nothing can be given.
        ([], true) => (target.len() == 2).then(|| WHOLE.to_owned()),
        ([name], true) => Some(name.clone()),
        _ => None,
    }
}

fn mentioned(path: Path) -> Mention {
    Mention { path, amount: Amount::One, is_direct: true }
}

fn hold(reader: &Reader<'_>, member: &mut ReadMember, value: Option<Node<'_>>) {
    if let Some(made) = value.and_then(|value| made(reader, value)) {
        member.member.of = Some(made.path.join("."));
        member.mentions.push(made);
    }
}

/// A function, or something else that has a name.
fn valued(reader: &Reader<'_>, span: Node<'_>, name: String, value: Option<Node<'_>>) -> ReadMember {
    if let Some(function) = value.filter(is_function) {
        let mut member = reader.member(span, name, MemberKind::Method);
        member.member.parameters = Some(parameters(reader, function));
        return member;
    }
    let mut member = reader.member(span, name, MemberKind::Field);
    hold(reader, &mut member, value);
    member
}

fn parameters(reader: &Reader<'_>, function: Node<'_>) -> Vec<String> {
    // `order => order.total` has no brackets.
    if let Some(one) = function.child_by_field_name("parameter") {
        return vec![reader.line(one)];
    }
    let all = function.child_by_field_name("parameters").map(children).unwrap_or_default();
    let all = all.into_iter().filter(|parameter| parameter.kind() != "comment");
    all.map(|parameter| reader.line(parameter.child_by_field_name("left").unwrap_or(parameter))).collect()
}

/// The parts of `{ pay() {}, total: 1, [name]: 2 }` that have a name.
fn parts<'t>(reader: &Reader<'_>, object: Node<'t>) -> Vec<(Node<'t>, String, Option<Node<'t>>)> {
    let part = |node: Node<'t>| {
        let (name, value) = match node.kind() {
            "pair" => (node.child_by_field_name("key")?, node.child_by_field_name("value")),
            "method_definition" => (node.child_by_field_name("name")?, None),
            "shorthand_property_identifier" => (node, Some(node)),
            _ => return None,
        };
        let is_known = name.kind() != "computed_property_name";
        is_known.then(|| (node, reader.written(name).trim_matches(['"', '\'']).to_owned(), value))
    };
    children(object).into_iter().filter_map(part).collect()
}

fn method(reader: &Reader<'_>, node: Node<'_>, name: String) -> ReadMember {
    let kind = if has_token(node, "get") || has_token(node, "set") {
        MemberKind::Property
    } else if name == "constructor" {
        MemberKind::Constructor
    } else {
        MemberKind::Method
    };
    let is_plain = kind != MemberKind::Property;
    let mut member = reader.member(node, name, kind);
    member.member.parameters = if is_plain { Some(parameters(reader, node)) } else { None };
    member
}

/// A part of an object as a member.
fn part(reader: &Reader<'_>, (node, name, value): (Node<'_>, String, Option<Node<'_>>)) -> ReadMember {
    if node.kind() == "method_definition" { method(reader, node, name) } else { valued(reader, node, name, value) }
}

fn class(reader: &mut Reader<'_>, at: &At, span: Node<'_>, node: Node<'_>, name: String) {
    let own = reader.add_type(at, span, name, ClassKind::Class, vec![]);
    if let Some(above) =
        child(node, "class_heritage").and_then(|part| children(part).into_iter().find(|part| part.kind() != "comment"))
    {
        // `extends Loud(Base)` is a class that only exists while the program runs.
        let path = names(reader, above).unwrap_or_else(|| {
            let called = reader.line(above);
            // `extends require('./order')`
            if let Some((module, part)) = required(reader, above) {
                bind(reader, at, called.clone(), module, part.unwrap_or_else(|| WHOLE.to_owned()), false);
            }
            vec![called]
        });
        reader.source.types[own].supers.push((Super::Extends, mentioned(path)));
    }
    let mut start = None;
    for node in node.child_by_field_name("body").map(children).unwrap_or_default() {
        let name = node.child_by_field_name("name").or_else(|| node.child_by_field_name("property"));
        let Some(name) = name.map(|name| reader.written(name).trim_matches(['"', '\'']).to_owned()) else { continue };
        let mut member = match node.kind() {
            "field_definition" => valued(reader, node, name.clone(), node.child_by_field_name("value")),
            "method_definition" => method(reader, node, name.clone()),
            _ => continue,
        };
        member.member.visibility = if name.starts_with('#') { Visibility::Private } else { Visibility::Public };
        member.member.is_static = has_token(node, "static");
        if member.member.kind == MemberKind::Constructor {
            start = Some(node);
        }
        reader.add_member(Some(own), node, member);
    }
    if let Some(start) = start {
        attributes(reader, own, start);
    }
}

/// The names in `a`, `{ a, b: c = 1 }`, and `[a, ...b]`.
fn bound(reader: &Reader<'_>, pattern: Node<'_>, names: &mut HashSet<String>) {
    let mut open = vec![pattern];
    while let Some(node) = open.pop() {
        match node.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => _ = names.insert(reader.owned(node)),
            "pair_pattern" => open.extend(node.child_by_field_name("value")),
            "assignment_pattern" | "object_assignment_pattern" => open.extend(node.child_by_field_name("left")),
            _ => open.extend(children(node)),
        }
    }
}

/// Where a name counts that is declared in a constructor.
fn reach(declared: Node<'_>, constructor: Node<'_>) -> Range<usize> {
    let mut at = declared.parent();
    // `var` counts everywhere.
    if at.is_some_and(|parent| parent.kind() == "variable_declaration") {
        return constructor.byte_range();
    }
    while let Some(node) = at.filter(|node| *node != constructor) {
        if matches!(node.kind(), "statement_block" | "switch_body" | "for_statement" | "for_in_statement") {
            return node.byte_range();
        }
        at = node.parent();
    }
    constructor.byte_range()
}

/// What a constructor gives to `this`.
fn attributes(reader: &mut Reader<'_>, own: usize, constructor: Node<'_>) {
    // A class of the file with one of these names is another one, as far as the name reaches.
    let mut locals = Vec::new();
    for name in ["parameters", "parameter"].iter().filter_map(|name| constructor.child_by_field_name(name)) {
        let mut names = HashSet::new();
        bound(reader, name, &mut names);
        locals.push((constructor.byte_range(), names));
    }
    let (mut open, mut found) = (Vec::from_iter(constructor.child_by_field_name("body")), Vec::new());
    while let Some(node) = open.pop() {
        if let ("variable_declarator" | "function_declaration" | "class_declaration", Some(name)) =
            (node.kind(), node.child_by_field_name("name"))
        {
            let mut names = HashSet::new();
            bound(reader, name, &mut names);
            locals.push((reach(node, constructor), names));
        }
        // `for (const line of lines)`
        if let ("for_in_statement", Some(name)) = (node.kind(), node.child_by_field_name("left"))
            && let Some(kind) = reader.field(node, "kind")
        {
            let mut names = HashSet::new();
            bound(reader, name, &mut names);
            // `var` counts everywhere.
            let reach = if kind == "var" { constructor } else { node };
            locals.push((reach.byte_range(), names));
        }
        if let ("catch_clause", Some(name)) = (node.kind(), node.child_by_field_name("parameter")) {
            let mut names = HashSet::new();
            bound(reader, name, &mut names);
            locals.push((node.byte_range(), names));
        }
        match node.kind() {
            "assignment_expression" => found.push(node),
            "function_expression"
            | "function_declaration"
            | "arrow_function"
            | "generator_function"
            | "generator_function_declaration"
            | "class"
            | "class_declaration"
            | "method_definition" => {}
            _ => open.extend(children(node).into_iter().rev()),
        }
    }
    for node in found {
        let (targets, value) = chain(reader, node);
        for target in targets {
            let [this, name] = &target[..] else { continue };
            if this != "this" {
                continue;
            }
            let seen = if name.starts_with('#') { Visibility::Private } else { Visibility::Public };
            let mut field = valued(reader, node, name.clone(), Some(value));
            let is_local = |name: &String| {
                locals.iter().any(|(reach, names)| reach.contains(&node.start_byte()) && names.contains(name))
            };
            field.mentions.retain(|made| !is_local(&made.path[0]));
            attribute(reader, own, field, seen);
        }
    }
}

impl File {
    /// `span` is the whole statement, with `export`.
    fn declaration(&self, reader: &mut Reader<'_>, span: Node<'_>, node: Node<'_>) {
        let at = &self.at;
        match node.kind() {
            "import_statement" => import(reader, at, node),
            "export_statement" => {
                give(reader, node);
                if let Some(module) = node.child_by_field_name("source") {
                    passed_on(reader, at, node, module);
                } else if let Some(inner) = node.child_by_field_name("declaration") {
                    if has_token(node, "default") {
                        reader.source.default = reader.field(inner, "name");
                    }
                    self.named(reader, node, inner);
                } else if let Some(value) = node.child_by_field_name("value") {
                    match value.kind() {
                        "identifier" => reader.source.default = Some(reader.owned(value)),
                        // It has no other name.
                        "class" => {
                            reader.source.default = Some("default".to_owned());
                            class(reader, at, node, value, "default".to_owned());
                        }
                        _ => {}
                    }
                } else if let Some(list) = child(node, "export_clause") {
                    exported(reader, at, list);
                }
            }
            _ => self.named(reader, span, node),
        }
    }

    fn named(&self, reader: &mut Reader<'_>, span: Node<'_>, node: Node<'_>) {
        match node.kind() {
            "class_declaration" => {
                let Some(name) = reader.field(node, "name") else { return };
                class(reader, &self.at, span, node, name);
            }
            "function_declaration" | "generator_function_declaration" => {
                let Some(name) = reader.field(node, "name") else { return };
                self.function(reader, span, node, &[name]);
            }
            "lexical_declaration" | "variable_declaration" => {
                for declared in children(node).into_iter().filter(|child| child.kind() == "variable_declarator") {
                    self.variable(reader, span, declared);
                }
            }
            _ => {}
        }
    }

    /// Where something with this path is, and its last name.
    fn place(&self, path: &[String]) -> Option<(At, String)> {
        let (name, objects) = path.split_last()?;
        let space = objects.iter().fold(self.at.space.clone(), |space, object| joined(&space, object));
        Some((At { space, outer: None }, name.clone()))
    }

    fn function(&self, reader: &mut Reader<'_>, span: Node<'_>, node: Node<'_>, path: &[String]) {
        let Some((at, name)) = self.place(path) else { return };
        let is_class = self.classes.contains(path);
        let kind = if is_class { MemberKind::Constructor } else { MemberKind::Method };
        let mut member = reader.member(span, if is_class { "constructor".to_owned() } else { name.clone() }, kind);
        member.member.parameters = Some(parameters(reader, node));
        if !is_class {
            reader.add_member(None, span, member);
            return;
        }
        let own = reader.add_type(&at, span, name, ClassKind::Class, vec![]);
        reader.add_member(Some(own), span, member);
        attributes(reader, own, node);
    }

    fn variable(&self, reader: &mut Reader<'_>, span: Node<'_>, node: Node<'_>) {
        let Some(name) = node.child_by_field_name("name") else { return };
        let (targets, value) = match node.child_by_field_name("value") {
            Some(value) => {
                let (targets, value) = chain(reader, value);
                (targets, Some(value))
            }
            None => (vec![], None),
        };
        let required = value.and_then(|value| required(reader, value));
        if name.kind() == "object_pattern" {
            if let Some((module, None)) = required {
                self.taken_apart(reader, name, &module);
            }
            return;
        }
        if name.kind() != "identifier" {
            return;
        }
        let name = reader.owned(name);
        match (required, value) {
            (Some((module, part)), _) => {
                bind(reader, &self.at, name.clone(), module, part.unwrap_or_else(|| WHOLE.to_owned()), false);
            }
            (None, Some(value)) if value.kind() == "class" => class(reader, &self.at, span, value, name.clone()),
            (None, Some(value)) if is_function(&value) => {
                self.function(reader, span, value, std::slice::from_ref(&name))
            }
            (None, value) => {
                let member = valued(reader, span, name.clone(), value);
                reader.add_member(None, span, member);
            }
        }
        // `var own = module.exports = Order`
        let meant = value.and_then(|value| names(reader, value)).map(|path| used(&path));
        let meant = meant.filter(|path| path[0] != WHOLE && path[0] != "this").unwrap_or_else(|| vec![name]);
        for name_of_others in targets.iter().filter_map(|target| exported_name(target)) {
            alias(reader, &self.at, name_of_others, meant.clone());
        }
    }

    /// `const { Order, Line: Row } = require('./order')`
    fn taken_apart(&self, reader: &mut Reader<'_>, pattern: Node<'_>, module: &str) {
        for part in children(pattern) {
            let (name, bound) = match part.kind() {
                "shorthand_property_identifier_pattern" => (reader.owned(part), Some(reader.owned(part))),
                "pair_pattern" => {
                    let bound = part.child_by_field_name("value").filter(|value| value.kind() == "identifier");
                    (reader.field(part, "key").unwrap_or_default(), bound.map(|bound| reader.owned(bound)))
                }
                _ => continue,
            };
            if let Some(bound) = bound {
                bind(reader, &self.at, bound, module.to_owned(), name, false);
            }
        }
    }

    fn local(&self, reader: &Reader<'_>, path: &[String]) -> Option<usize> {
        let (at, name) = self.place(path)?;
        reader.source.types.iter().position(|it| it.outer.is_none() && it.name == name && it.space == at.space)
    }

    /// Gives something to a class, which can be one of another file.
    fn give(
        &self,
        reader: &mut Reader<'_>,
        span: Node<'_>,
        owner: Path,
        supers: Vec<Path>,
        members: Vec<(Node<'_>, ReadMember)>,
    ) {
        let supers: Vec<_> = supers.into_iter().map(|path| (Super::Extends, mentioned(path))).collect();
        let Some(own) = self.local(reader, &owner) else {
            reader.add_detached(&self.at, span, (mentioned(owner), supers), vec![], members, &[]);
            return;
        };
        reader.source.types[own].supers.extend(supers);
        for (node, member) in members {
            reader.cover(None, node);
            reader.source.types[own].members.push(member);
        }
    }

    fn take(&self, reader: &mut Reader<'_>, span: Node<'_>, given: Given<'_>) {
        match given {
            Given::Value(targets, value) => self.value(reader, span, &targets, value),
            Given::Above(own, above) => {
                let own = before_prototype(own.clone()).unwrap_or(own);
                self.give(reader, span, own, vec![above], vec![]);
            }
            Given::Mixed(own, from) => {
                let Some(own) = before_prototype(own) else { return };
                let objects = from.into_iter().filter(|from| from.kind() == "object");
                let parts = objects.flat_map(|object| parts(reader, object));
                let members: Vec<_> = parts.map(|it| (it.0, part(reader, it))).collect();
                // What is copied from the prototype of another class makes that no class above this one.
                if !members.is_empty() {
                    self.give(reader, span, own, vec![], members);
                }
            }
            Given::Whole(from) => {
                for from in from {
                    if let Some((module, None)) = required(reader, from) {
                        everything(reader, &self.at, module);
                    } else if from.kind() == "object" {
                        for (node, name, value) in parts(reader, from) {
                            self.exported_part(reader, node, name, value);
                        }
                    }
                }
            }
            Given::Property(own, name) => {
                let Some(own) = before_prototype(own) else { return };
                let member = reader.member(span, name, MemberKind::Property);
                self.give(reader, span, own, vec![], vec![(span, member)]);
            }
        }
    }

    fn value(&self, reader: &mut Reader<'_>, span: Node<'_>, targets: &[Path], value: Node<'_>) {
        let mut others = Vec::new();
        let is_exported = targets.iter().any(|target| exported_name(target).is_some());
        let own = plain_name(targets).filter(|own| is_exported && self.local(reader, own).is_none());
        if let Some(own) = own {
            self.inside(reader, span, own, value);
            if self.local(reader, own).is_some() {
                for name in targets.iter().filter_map(|target| exported_name(target)) {
                    alias(reader, &self.at, name, own.to_vec());
                }
                return;
            }
        }
        for target in targets {
            let prototype = target.iter().position(|name| name == "prototype").filter(|at| *at > 0);
            if let Some(name) = exported_name(target) {
                others.push(name);
            } else if let Some(at) = prototype {
                let owner = target[..at].to_vec();
                match &target[at + 1..] {
                    [] if value.kind() == "object" => {
                        let is_new = |it: &(Node<'_>, String, _)| it.1 != "constructor";
                        let parts = parts(reader, value).into_iter().filter(is_new);
                        let members = parts.map(|it| (it.0, part(reader, it))).collect();
                        self.give(reader, span, owner, vec![], members);
                    }
                    [] => {
                        if let Some(base) = base(reader, value) {
                            self.give(reader, span, owner, vec![base], vec![]);
                        }
                    }
                    [name] if name == "constructor" => {}
                    [name] if name == "__proto__" => {
                        if let Some(base) = names(reader, value).and_then(before_prototype) {
                            self.give(reader, span, owner, vec![base], vec![]);
                        }
                    }
                    [name] => {
                        let member = valued(reader, span, name.clone(), Some(value));
                        self.give(reader, span, owner, vec![], vec![(span, member)]);
                    }
                    _ => {}
                }
            } else if let [owner @ .., name] = &target[..]
                && let Some(own) = self.local(reader, owner)
            {
                // `Order.Line = Line` is the same as `module.exports.Line = Line` when the module is `Order`.
                let is_given = self.whole.as_deref() == Some(owner);
                if value.kind() == "class" {
                    reader.cover(None, span);
                    let inside = At { space: self.at.space.clone(), outer: Some(own) };
                    class(reader, &inside, span, value, name.clone());
                    if is_given {
                        alias(reader, &self.at, name.clone(), target.clone());
                    }
                } else {
                    let path = names(reader, value).map(|path| used(&path));
                    if let Some(path) = path.filter(|path| is_given && path[0] != "this" && path[0] != WHOLE) {
                        alias(reader, &self.at, name.clone(), path);
                    }
                    let mut member = valued(reader, span, name.clone(), Some(value));
                    member.member.is_static = true;
                    self.give(reader, span, owner.to_vec(), vec![], vec![(span, member)]);
                }
            } else if !is_exported {
                self.inside(reader, span, own_name(target).0, value);
            }
        }
        self.export(reader, span, others, value);
    }

    /// `SHOP.Order = class {}`, or a function that has a prototype.
    fn inside(&self, reader: &mut Reader<'_>, span: Node<'_>, path: &[String], value: Node<'_>) {
        if path.len() > DEEPEST
            || path.first().is_none_or(|first| first == "this")
            || self.local(reader, path).is_some()
        {
            return;
        }
        if value.kind() == "class" {
            let Some((at, name)) = self.place(path) else { return };
            class(reader, &at, span, value, name);
        } else if is_function(&value) && self.classes.contains(path) {
            self.function(reader, span, value, path);
        }
    }

    /// `exports.a = exports.b = value`
    fn export(&self, reader: &mut Reader<'_>, span: Node<'_>, others: Vec<String>, value: Node<'_>) {
        let Some(first) = others.first().cloned() else { return };
        if let Some((module, part)) = required(reader, value) {
            for name in others {
                if name == WHOLE && part.is_none() {
                    everything(reader, &self.at, module.clone());
                }
                reader.source.beside.insert(name.clone());
                bind(reader, &self.at, name, module.clone(), part.clone().unwrap_or_else(|| WHOLE.to_owned()), true);
            }
            return;
        }
        let written = names(reader, value);
        let is_old = self.keeps_exports && written.as_ref().is_some_and(|path| path[..] == ["exports"]);
        let path = written.map(|path| used(&path));
        // `module.exports.Order = module.exports` is for those who import it in another way.
        if path.as_ref().is_some_and(|path| path[..] == [WHOLE]) {
            for name in others.into_iter().filter(|name| name != WHOLE && !is_old) {
                alias(reader, &self.at, name, vec![WHOLE.to_owned()]);
            }
            return;
        }
        if let Some(path) = path.filter(|path| path[0] != "this" && path[0] != WHOLE) {
            for name in others {
                alias(reader, &self.at, name, path.clone());
            }
            return;
        }
        // Its own name, or the one it is exported by.
        let called = called(reader, &others, value);
        match value.kind() {
            "class" => class(reader, &self.at, span, value, called.clone()),
            "object" if first == WHOLE => {
                for (node, name, value) in parts(reader, value) {
                    self.exported_part(reader, node, name, value);
                }
                return;
            }
            _ if is_function(&value) => self.function(reader, span, value, std::slice::from_ref(&called)),
            _ if called != "default" => {
                let member = valued(reader, span, called, Some(value));
                reader.add_member(None, span, member);
                return;
            }
            _ => return,
        }
        // Any other function says nothing about a class of that name, and what a class calls itself is not given to others.
        let is_class = value.kind() == "class" || self.classes.contains(std::slice::from_ref(&called));
        if is_class && others.contains(&called) {
            retract(reader, &self.at, &called);
            reader.source.beside.insert(called.clone());
        }
        for name in others.into_iter().filter(|name| *name != called) {
            alias(reader, &self.at, name, vec![called.clone()]);
        }
    }

    /// `module.exports = { Order, pay() {} }`
    fn exported_part(&self, reader: &mut Reader<'_>, node: Node<'_>, name: String, value: Option<Node<'_>>) {
        let Some(value) = value else {
            let member = method(reader, node, name);
            reader.add_member(None, node, member);
            return;
        };
        if node.kind() == "shorthand_property_identifier" {
            alias(reader, &self.at, name.clone(), vec![name]);
        } else {
            self.export(reader, node, vec![name], value);
        }
    }
}
