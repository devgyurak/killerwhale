use kw_core::classes::{ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use super::{has, visibility};
use crate::source::{At, Bound, ReadMember, Reader, Super, child, children, fields};

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let mut at = reader.top();
    for node in children(root) {
        if node.kind() != "namespace_definition" {
            item(reader, &at, node);
            continue;
        }
        reader.block += 1;
        let name = node.child_by_field_name("name").map(|name| reader.split(name, '\\').join("/"));
        let inner = At { space: name.unwrap_or_default(), outer: None };
        match node.child_by_field_name("body") {
            Some(body) => {
                for node in children(body) {
                    item(reader, &inner, node);
                }
                reader.block += 1;
            }
            // Holds until the next one.
            None => at = inner,
        }
    }
}

/// Words such as `abstract public static`.
fn words(reader: &Reader<'_>, node: Node<'_>) -> Vec<String> {
    let words = children(node).into_iter().filter(|word| word.kind().ends_with("_modifier"));
    // `private(set)` is about who may change it.
    words.map(|word| reader.owned(word)).filter(|word| !word.contains('(')).collect()
}

fn item(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    match node.kind() {
        "namespace_use_declaration" => import(reader, at, node),
        "class_declaration" | "interface_declaration" | "trait_declaration" | "enum_declaration" => {
            class(reader, at, node);
        }
        "function_definition" => {
            let Some(name) = reader.field(node, "name") else { return };
            let member = function(reader, node, name, MemberKind::Method);
            reader.add_member(None, node, member);
        }
        "const_declaration" => constants(reader, None, node),
        _ => {}
    }
}

/// `use App\Pay\{Card, Cash as Money};`
fn import(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    let is_other = |node: Node<'_>| node.child_by_field_name("type").is_some();
    if is_other(node) {
        return;
    }
    let start = child(node, "namespace_name").map(|name| reader.split(name, '\\')).unwrap_or_default();
    let clauses = node.child_by_field_name("body").unwrap_or(node);
    for clause in children(clauses).into_iter().filter(|clause| clause.kind() == "namespace_use_clause") {
        // Functions and constants are no classes.
        let Some(name) = children(clause).into_iter().find(|name| matches!(name.kind(), "name" | "qualified_name"))
        else {
            continue;
        };
        if is_other(clause) {
            continue;
        }
        let path: Vec<_> = start.iter().cloned().chain(reader.split(name, '\\')).collect();
        let bound = reader.field(clause, "alias").or_else(|| path.last().cloned()).unwrap_or_default();
        reader.import(at, Bound::Name(vec![bound]), None, path);
    }
}

fn class(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    let Some(name) = reader.field(node, "name") else { return };
    let kind = match node.kind() {
        "interface_declaration" => ClassKind::Interface,
        "trait_declaration" => ClassKind::Trait,
        "enum_declaration" => ClassKind::Enum,
        _ if has(&words(reader, node), "abstract") => ClassKind::AbstractClass,
        _ => ClassKind::Class,
    };
    let own = reader.add_type(at, node, name, kind, vec![]);
    for (clause, how) in [("base_clause", Super::Extends), ("class_interface_clause", Super::Implements)] {
        above(reader, own, child(node, clause), how);
    }
    for node in node.child_by_field_name("body").map(children).unwrap_or_default() {
        match node.kind() {
            // What a trait has becomes part of the class.
            "use_declaration" => above(reader, own, Some(node), Super::Either),
            "const_declaration" => constants(reader, Some(own), node),
            "property_declaration" => properties(reader, own, node),
            "enum_case" => {
                let Some(name) = reader.field(node, "name") else { continue };
                let mut member = reader.member(node, name, MemberKind::Constant);
                member.member.is_static = true;
                reader.add_member(Some(own), node, member);
            }
            "method_declaration" => method(reader, own, kind, node),
            _ => {}
        }
    }
}

fn above(reader: &mut Reader<'_>, own: usize, clause: Option<Node<'_>>, how: Super) {
    let named = clause.map(children).unwrap_or_default().into_iter().filter(|name| name.kind().ends_with("name"));
    let supers: Vec<_> = named.filter_map(|name| Some((how, reader.mention(name)?))).collect();
    reader.source.types[own].supers.extend(supers);
}

/// Takes the type that stands before the name.
fn of(reader: &Reader<'_>, member: &mut ReadMember, node: Node<'_>) {
    if let Some(of) = node.child_by_field_name("type") {
        member.member.of = Some(reader.line(of));
        member.mentions = reader.mentions(of);
    }
}

fn constants(reader: &mut Reader<'_>, own: Option<usize>, node: Node<'_>) {
    let words = words(reader, node);
    for part in children(node).into_iter().filter(|part| part.kind() == "const_element") {
        let Some(name) = child(part, "name").map(|name| reader.owned(name)) else { continue };
        let mut member = reader.member(node, name, MemberKind::Constant);
        of(reader, &mut member, node);
        member.member.visibility = visibility(&words, Visibility::Public);
        member.member.is_static = own.is_some();
        reader.add_member(own, node, member);
    }
}

fn properties(reader: &mut Reader<'_>, own: usize, node: Node<'_>) {
    let words = words(reader, node);
    let has_hooks = child(node, "property_hook_list").is_some();
    for part in children(node).into_iter().filter(|part| part.kind() == "property_element") {
        let Some(name) = variable(reader, part) else { continue };
        let kind = if has_hooks { MemberKind::Property } else { MemberKind::Field };
        let mut member = reader.member(node, name, kind);
        of(reader, &mut member, node);
        member.member.visibility = visibility(&words, Visibility::Public);
        member.member.is_static = has(&words, "static");
        member.member.is_abstract = has(&words, "abstract");
        reader.add_member(Some(own), node, member);
    }
}

/// `$name`, which is `->name` where it is used.
fn variable(reader: &Reader<'_>, node: Node<'_>) -> Option<String> {
    Some(reader.field(node, "name")?.trim_start_matches('$').to_owned())
}

fn method(reader: &mut Reader<'_>, own: usize, owner: ClassKind, node: Node<'_>) {
    let Some(name) = reader.field(node, "name") else { return };
    let words = words(reader, node);
    let is_constructor = name.eq_ignore_ascii_case("__construct");
    let kind = if is_constructor { MemberKind::Constructor } else { MemberKind::Method };
    let mut member = function(reader, node, name, kind);
    member.member.visibility = visibility(&words, Visibility::Public);
    member.member.is_static = has(&words, "static");
    member.member.is_abstract = has(&words, "abstract") || owner == ClassKind::Interface;
    reader.add_member(Some(own), node, member);
    // `__construct(private Gateway $gateway)`
    for parameter in node.child_by_field_name("parameters").map(children).unwrap_or_default() {
        let Some(name) = variable(reader, parameter).filter(|_| parameter.kind() == "property_promotion_parameter")
        else {
            continue;
        };
        let mut member = reader.member(parameter, name, MemberKind::Field);
        of(reader, &mut member, parameter);
        let word: Vec<_> = fields(parameter, "visibility").into_iter().map(|word| reader.owned(word)).collect();
        member.member.visibility = visibility(&word, Visibility::Public);
        // It is part of the constructor, which is covered as a whole.
        reader.source.types[own].members.push(member);
    }
}

fn function(reader: &Reader<'_>, node: Node<'_>, name: String, kind: MemberKind) -> ReadMember {
    let mut member = reader.member(node, name, kind);
    if let Some(of) = node.child_by_field_name("return_type") {
        member.member.of = Some(reader.line(of));
        member.mentions = reader.uses(of);
    }
    let mut written = Vec::new();
    for parameter in node.child_by_field_name("parameters").map(children).unwrap_or_default() {
        if !parameter.kind().ends_with("_parameter") {
            continue;
        }
        let more = if parameter.kind() == "variadic_parameter" { "..." } else { "" };
        match parameter.child_by_field_name("type") {
            Some(of) => {
                written.push(format!("{}{more}", reader.line(of)));
                member.mentions.extend(reader.uses(of));
            }
            None => written.push(format!("{more}{}", reader.field(parameter, "name").unwrap_or_default())),
        }
    }
    member.member.parameters = Some(written);
    member
}
