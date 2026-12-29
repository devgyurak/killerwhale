use kw_core::classes::{ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use super::{has, visibility};
use crate::source::{Alias, At, Bound, Item, Reach, ReadMember, Reader, Super, child, children, has_token, joined};

/// What a single thing of a module can be, in an import.
const ONE_OF: &[&str] = &["typealias", "struct", "class", "enum", "protocol", "let", "var", "func"];

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let at = reader.top();
    // An extension can stand above the type that it belongs to.
    let (extensions, others): (Vec<_>, Vec<_>) =
        children(root).into_iter().partition(|node| is_extension(reader, *node));
    for node in others.into_iter().chain(extensions) {
        if node.kind() == "import_declaration" {
            // `import class Shop.Order` takes only that from `Shop`.
            let mut path = child(node, "identifier").map(children).unwrap_or_default().into_iter();
            let Some(module) = path.next().map(|name| reader.owned(name)) else { continue };
            let is_one = ONE_OF.iter().any(|kind| has_token(node, kind));
            let only = path.next().filter(|_| is_one).map(|name| reader.owned(name));
            let marks = child(node, "modifiers").map(|marks| reader.written(marks)).unwrap_or_default();
            if marks.contains("@testable") {
                reader.source.testable.insert(module.clone());
            }
            reader.import(&at, Bound::Wildcard, Some(module), vec![]);
            reader.source.imports.last_mut().into_iter().for_each(|import| import.only.clone_from(&only));
        } else {
            declaration(reader, &at, None, node);
        }
    }
}

fn is_extension(reader: &Reader<'_>, node: Node<'_>) -> bool {
    node.kind() == "class_declaration" && reader.field(node, "declaration_kind").as_deref() == Some("extension")
}

/// Words such as `public static`.
fn words(reader: &Reader<'_>, node: Node<'_>) -> Vec<String> {
    let words = child(node, "modifiers").map(children).unwrap_or_default().into_iter();
    words.filter(|word| word.kind() != "attribute").map(|word| reader.owned(word)).collect()
}

fn seen(words: &[String], usual: Visibility) -> Visibility {
    let of = |word: &String| match word.as_str() {
        "open" => Some(Visibility::Public),
        "package" => Some(Visibility::Internal),
        "fileprivate" => Some(Visibility::Private),
        _ => None,
    };
    // `private(set)` is about who may change it, and none of these.
    words.iter().find_map(of).unwrap_or_else(|| visibility(words, usual))
}

/// Everything can name what has no reach.
fn reach(words: &[String], usual: Visibility) -> Option<Reach> {
    match seen(words, usual) {
        Visibility::Internal if has(words, "package") => Some(Reach::Package),
        Visibility::Internal => Some(Reach::Target),
        Visibility::Private => Some(Reach::File),
        _ => None,
    }
}

/// The type itself, and what it has unless it says something else.
#[derive(Clone, Copy)]
struct Owner {
    kind: ClassKind,
    usual: Visibility,
}

fn declaration(reader: &mut Reader<'_>, at: &At, owner: Option<Owner>, node: Node<'_>) {
    reader.deeper(|reader| match node.kind() {
        "class_declaration" if is_extension(reader, node) => extension(reader, at, node),
        "class_declaration" | "protocol_declaration" => class(reader, at, owner, node),
        "typealias_declaration" => {
            let Some(name) = reader.field(node, "name") else { return };
            let of = children(node).into_iter().next_back();
            let mentions = of.map(|of| reader.mentions(of)).unwrap_or_default();
            let hidden = type_parameters(reader, node);
            reader.source.aliases.push(Alias { space: at.space.clone(), outer: at.outer, name, hidden, mentions });
            let usual = owner.map_or(Visibility::Internal, |owner| owner.usual);
            if let Some(reach) = reach(&words(reader, node), usual) {
                reader.source.reach.insert(Item::Alias(reader.source.aliases.len() - 1), reach);
            }
        }
        _ => {
            for member in members(reader, owner, node) {
                reader.add_member(at.outer, node, member);
            }
        }
    });
}

/// `<T: Line>`. The grammar calls the bound the name.
fn type_parameters(reader: &Reader<'_>, node: Node<'_>) -> Vec<String> {
    let list = child(node, "type_parameters").map(children).unwrap_or_default();
    list.into_iter().filter_map(|part| child(part, "type_identifier")).map(|name| reader.owned(name)).collect()
}

fn supers(reader: &Reader<'_>, node: Node<'_>, how: Super) -> Vec<(Super, crate::written::Mention)> {
    let parts = children(node).into_iter().filter(|part| part.kind() == "inheritance_specifier");
    let named = parts.filter_map(|part| part.child_by_field_name("inherits_from"));
    named.flat_map(|named| reader.mentions(named)).filter(|named| named.is_direct).map(|named| (how, named)).collect()
}

fn body(node: Node<'_>) -> Vec<Node<'_>> {
    node.child_by_field_name("body").map(children).unwrap_or_default()
}

/// Members that the grammar could not take apart are in a node of their own.
fn class(reader: &mut Reader<'_>, at: &At, owner: Option<Owner>, node: Node<'_>) {
    let Some(name) = reader.field(node, "name") else { return };
    let kind = match reader.field(node, "declaration_kind").as_deref() {
        Some("struct") => ClassKind::Struct,
        Some("enum") => ClassKind::Enum,
        Some("protocol") => ClassKind::Interface,
        _ => ClassKind::Class,
    };
    let mut hidden = type_parameters(reader, node);
    let parts = body(node);
    // Each class that has the protocol says what these are.
    let own = parts.iter().filter(|part| part.kind() == "associatedtype_declaration");
    hidden.extend(own.filter_map(|part| reader.field(*part, "name")));
    let own = reader.add_type(at, node, name, kind, hidden);
    let mut supers = supers(reader, node, Super::Either);
    // The kind of its values is no supertype of an enum, and that it is a class is none either.
    supers.retain(|(_, named)| match named.path.last().map(String::as_str) {
        Some("String" | "Character" | "Int" | "Int8" | "Int16" | "Int32" | "Int64" | "Float" | "Double" | "Bool")
        | Some("UInt" | "UInt8" | "UInt16" | "UInt32" | "UInt64") => kind != ClassKind::Enum,
        Some("AnyObject") => false,
        _ => true,
    });
    reader.source.types[own].supers = supers;
    let words = words(reader, node);
    if let Some(reach) = reach(&words, owner.map_or(Visibility::Internal, |owner| owner.usual)) {
        reader.source.reach.insert(Item::Type(own), reach);
    }
    let of_type = seen(&words, Visibility::Internal);
    let inner = At { space: at.space.clone(), outer: Some(own) };
    for part in parts {
        // Only what a protocol asks for and the cases of an enum are seen as far as the type itself.
        let is_open = kind == ClassKind::Interface || part.kind() == "enum_entry";
        let usual = if is_open { of_type } else { Visibility::Internal };
        declaration(reader, &inner, Some(Owner { kind, usual }), part);
    }
}

fn extension(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    let Some(owner) = node.child_by_field_name("name").and_then(|name| reader.mention(name)) else { return };
    let kind = ClassKind::Class;
    let owned = Owner { kind, usual: seen(&words(reader, node), Visibility::Internal) };
    // The name of a type in it is the same as it would be in the type itself.
    let local = |it: &crate::source::ReadType| it.outer.is_none() && owner.path == [it.name.as_str()];
    let inside = match reader.source.types.iter().position(local) {
        Some(own) => At { space: at.space.clone(), outer: Some(own) },
        None => At { space: joined(&at.space, &owner.path.join("/")), outer: None },
    };
    let (mut all, mut types) = (Vec::new(), Vec::new());
    for part in body(node) {
        if matches!(part.kind(), "class_declaration" | "protocol_declaration" | "typealias_declaration") {
            declaration(reader, &inside, Some(owned), part);
            types.push(part);
        } else {
            all.extend(members(reader, Some(owned), part).into_iter().map(|member| (part, member)));
        }
    }
    let supers = supers(reader, node, Super::Implements);
    reader.add_detached(at, node, (owner, supers), vec![], all, &types);
}

fn members(reader: &Reader<'_>, owner: Option<Owner>, node: Node<'_>) -> Vec<ReadMember> {
    let words = words(reader, node);
    let usual = owner.map_or(Visibility::Internal, |owner| owner.usual);
    let is_protocol = owner.is_some_and(|owner| owner.kind == ClassKind::Interface);
    let mut found = match node.kind() {
        "property_declaration" | "protocol_property_declaration" => properties(reader, node),
        "enum_entry" => return cases(reader, node, usual),
        "function_declaration" | "protocol_function_declaration" => {
            let Some(name) = reader.field(node, "name") else { return vec![] };
            vec![function(reader, node, name, MemberKind::Method)]
        }
        "init_declaration" => vec![function(reader, node, "init".to_owned(), MemberKind::Constructor)],
        "deinit_declaration" => vec![function(reader, node, "deinit".to_owned(), MemberKind::Method)],
        "subscript_declaration" => vec![function(reader, node, "subscript".to_owned(), MemberKind::Property)],
        _ => return vec![],
    };
    for member in &mut found {
        member.member.visibility = seen(&words, usual);
        member.member.is_static = has(&words, "static") || has(&words, "class") || has_token(node, "class");
        member.member.is_abstract = is_protocol;
    }
    found
}

/// `let a = 1, b: Line`, `let (a, b) = pair`
fn properties(reader: &Reader<'_>, node: Node<'_>) -> Vec<ReadMember> {
    let is_computed = node.child_by_field_name("computed_value").is_some();
    let is_declared = node.kind() == "protocol_property_declaration";
    let kind = if is_computed || is_declared { MemberKind::Property } else { MemberKind::Field };
    let mut found: Vec<ReadMember> = Vec::new();
    // `let a, b: Line` has two lines.
    let mut without = 0;
    for part in children(node) {
        match part.kind() {
            "pattern" => {
                let (mut open, mut names) = (vec![part], Vec::new());
                while let Some(node) = open.pop() {
                    match node.kind() {
                        "simple_identifier" => names.push(reader.owned(node)),
                        _ => open.extend(children(node).into_iter().rev()),
                    }
                }
                found.extend(names.into_iter().map(|name| reader.member(node, name, kind)));
            }
            "type_annotation" => {
                let Some(of) = children(part).into_iter().next_back() else { continue };
                for member in &mut found[without..] {
                    member.member.of = Some(reader.line(of));
                    member.mentions = reader.mentions(of);
                }
                without = found.len();
            }
            _ if node.children_by_field_name("value", &mut node.walk()).any(|value| value == part) => {
                without = found.len();
            }
            _ => {}
        }
    }
    found
}

/// `case new, paid(Receipt)`
fn cases(reader: &Reader<'_>, node: Node<'_>, usual: Visibility) -> Vec<ReadMember> {
    let mut found: Vec<ReadMember> = Vec::new();
    for part in children(node) {
        if part.kind() == "simple_identifier" {
            let mut member = reader.member(node, reader.owned(part), MemberKind::Constant);
            member.member.visibility = usual;
            member.member.is_static = true;
            found.push(member);
        } else if let Some(member) = found.last_mut().filter(|_| part.kind() == "enum_type_parameters") {
            member.member.of = Some(reader.line(part));
            member.mentions = reader.mentions(part);
        }
    }
    found
}

fn function(reader: &Reader<'_>, node: Node<'_>, name: String, kind: MemberKind) -> ReadMember {
    let mut member = reader.member(node, name, kind);
    member.hidden = type_parameters(reader, node);
    let mut written = Vec::new();
    let mut is_result = false;
    for part in node.children(&mut node.walk()) {
        if part.kind() == "->" {
            is_result = true;
        } else if part.kind() == "..." {
            // It stands behind the parameter.
            if let Some(last) = written.last_mut() {
                *last = format!("{last}...");
            }
        } else if part.kind() == "parameter" {
            let Some(of) = children(part).into_iter().next_back() else { continue };
            written.push(reader.line(of));
            member.mentions.extend(reader.uses(of));
        } else if is_result && part.is_named() && !part.kind().contains("comment") {
            member.member.of = Some(reader.line(part));
            member.mentions.extend(reader.uses(part));
            is_result = false;
        }
    }
    member.member.parameters = (kind != MemberKind::Property).then_some(written);
    member
}
