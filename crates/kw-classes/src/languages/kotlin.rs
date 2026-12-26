use kw_core::classes::{ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use super::{has, visibility};
use crate::source::{Alias, At, Bound, ReadMember, Reader, Super, child, children, has_token};

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let package = child(root, "package_header").and_then(|package| child(package, "identifier"));
    if let Some(package) = package {
        reader.source.space = reader.split(package, '.').join("/");
    }
    let at = reader.top();
    for node in children(root) {
        if node.kind() == "import_list" {
            for import in children(node) {
                self::import(reader, &at, import);
            }
        } else {
            declaration(reader, &at, ClassKind::File, node);
        }
    }
}

fn import(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    let Some(path) = child(node, "identifier").map(|name| reader.split(name, '.')) else { return };
    let alias = child(node, "import_alias").and_then(|alias| child(alias, "type_identifier"));
    let bound = match alias {
        Some(alias) => Bound::Name(vec![reader.owned(alias)]),
        None if child(node, "wildcard_import").is_some() => Bound::Wildcard,
        None => Bound::Name(path[path.len() - 1..].to_vec()),
    };
    reader.import(at, bound, None, path);
}

fn is_type(node: &Node<'_>) -> bool {
    matches!(node.kind(), "user_type" | "nullable_type" | "function_type" | "parenthesized_type" | "not_nullable_type")
}

fn words(reader: &Reader<'_>, node: Node<'_>) -> Vec<String> {
    let lists = children(node).into_iter().filter(|child| child.kind() == "modifiers");
    let words = lists.flat_map(children).filter(|word| word.kind() != "annotation");
    words.map(|word| reader.owned(word)).collect()
}

fn declaration(reader: &mut Reader<'_>, at: &At, owner: ClassKind, node: Node<'_>) {
    let words = words(reader, node);
    match node.kind() {
        "class_declaration" | "object_declaration" => class(reader, at, node, &words),
        "companion_object" => companion(reader, at, node),
        "property_declaration" => property(reader, at, node, &words),
        "function_declaration" => {
            let Some(name) = child(node, "simple_identifier") else { return };
            // An extension is named with what it extends.
            let receiver = child(node, "receiver_type");
            let name = match receiver {
                Some(receiver) => format!("{}.{}", reader.line(receiver), reader.written(name)),
                None => reader.owned(name),
            };
            let mut member = function(reader, node, name, MemberKind::Method);
            member.member.visibility = visibility(&words, Visibility::Public);
            member.member.is_abstract =
                has(&words, "abstract") || owner == ClassKind::Interface && child(node, "function_body").is_none();
            reader.add_member(at.outer, node, member);
        }
        "secondary_constructor" => {
            let mut member = function(reader, node, "constructor".to_owned(), MemberKind::Constructor);
            member.member.visibility = visibility(&words, Visibility::Public);
            reader.add_member(at.outer, node, member);
        }
        "enum_entry" => {
            let Some(name) = child(node, "simple_identifier") else { return };
            let mut member = reader.member(node, reader.owned(name), MemberKind::Constant);
            member.member.is_static = true;
            reader.add_member(at.outer, node, member);
        }
        "type_alias" => {
            let Some(name) = child(node, "type_identifier").map(|name| reader.owned(name)) else { return };
            let of = children(node).into_iter().find(is_type);
            let mentions = of.map(|of| reader.mentions(of)).unwrap_or_default();
            let hidden = reader.type_parameters(child(node, "type_parameters"));
            let space = at.space.clone();
            reader.source.aliases.push(Alias { space, outer: at.outer, name, hidden, mentions });
        }
        _ => {}
    }
}

fn class(reader: &mut Reader<'_>, at: &At, node: Node<'_>, words: &[String]) {
    reader.deeper(|reader| {
        let Some(name) = child(node, "type_identifier").map(|name| reader.owned(name)) else { return };
        let kind = if node.kind() == "object_declaration" {
            ClassKind::Object
        } else if has_token(node, "interface") {
            ClassKind::Interface
        } else if has_token(node, "enum") || has(words, "enum") {
            ClassKind::Enum
        } else if has(words, "annotation") {
            ClassKind::Annotation
        } else if has(words, "abstract") || has(words, "sealed") {
            ClassKind::AbstractClass
        } else if has(words, "data") {
            ClassKind::Record
        } else {
            ClassKind::Class
        };
        let hidden = reader.type_parameters(child(node, "type_parameters"));
        let own = reader.add_type(at, node, name, kind, hidden);
        supers(reader, own, node);
        if let Some(primary) = child(node, "primary_constructor") {
            primary_constructor(reader, own, primary);
        }
        body(reader, at, own, kind, node);
    });
}

fn body(reader: &mut Reader<'_>, at: &At, own: usize, kind: ClassKind, node: Node<'_>) {
    let bodies = children(node).into_iter().filter(|part| matches!(part.kind(), "class_body" | "enum_class_body"));
    for member in bodies.flat_map(children) {
        declaration(reader, &At { space: at.space.clone(), outer: Some(own) }, kind, member);
    }
}

fn supers(reader: &mut Reader<'_>, own: usize, node: Node<'_>) {
    for part in children(node).into_iter().filter(|part| part.kind() == "delegation_specifier") {
        let Some(inner) = children(part).into_iter().next() else { continue };
        let (how, named) = match inner.kind() {
            // Only a class has a constructor to call.
            "constructor_invocation" => (Super::Extends, child(inner, "user_type")),
            "explicit_delegation" => (Super::Either, child(inner, "user_type")),
            _ => (Super::Either, Some(inner)),
        };
        if let Some(named) = named.and_then(|named| reader.mention(named)) {
            reader.source.types[own].supers.push((how, named));
        }
    }
}

/// Parameters with `val` or `var` are properties.
fn primary_constructor(reader: &mut Reader<'_>, own: usize, node: Node<'_>) {
    let parameters: Vec<_> = children(node).into_iter().filter(|part| part.kind() == "class_parameter").collect();
    let (properties, plain): (Vec<_>, Vec<_>) =
        parameters.iter().partition(|part| child(**part, "binding_pattern_kind").is_some());
    if !plain.is_empty() {
        let mut member = reader.member(node, "constructor".to_owned(), MemberKind::Constructor);
        member.member.parameters = Some(Vec::new());
        for parameter in parameters {
            let Some(of) = children(parameter).into_iter().find(is_type) else { continue };
            member.member.parameters.get_or_insert_default().push(reader.line(of));
            member.mentions.extend(reader.uses(of));
        }
        reader.add_member(Some(own), node, member);
    }
    for parameter in properties {
        let Some(name) = child(parameter, "simple_identifier").map(|name| reader.owned(name)) else { continue };
        let mut member = reader.member(parameter, name, MemberKind::Property);
        if let Some(of) = children(parameter).into_iter().find(is_type) {
            member.member.of = Some(reader.line(of));
            member.mentions = reader.mentions(of);
        }
        member.member.visibility = visibility(&words(reader, parameter), Visibility::Public);
        reader.add_member(Some(own), parameter, member);
    }
}

/// What a companion declares is used like something static of the class.
fn companion(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    reader.deeper(|reader| {
        let is_type = child(node, "delegation_specifier").is_some();
        if let (true, Some(outer)) = (is_type, at.outer) {
            let name = child(node, "type_identifier").map_or_else(|| "Companion".to_owned(), |name| reader.owned(name));
            let own = reader.add_type(
                &At { space: at.space.clone(), outer: Some(outer) },
                node,
                name,
                ClassKind::Object,
                vec![],
            );
            supers(reader, own, node);
            body(reader, at, own, ClassKind::Object, node);
            return;
        }
        let Some(outer) = at.outer else { return };
        let before = reader.source.types[outer].members.len();
        body(reader, at, outer, ClassKind::Object, node);
        for member in &mut reader.source.types[outer].members[before..] {
            member.member.is_static = true;
        }
    });
}

fn property(reader: &mut Reader<'_>, at: &At, node: Node<'_>, words: &[String]) {
    let Some(declared) = child(node, "variable_declaration") else { return };
    let Some(name) = child(declared, "simple_identifier").map(|name| reader.owned(name)) else { return };
    let mut member = reader.member(node, name, MemberKind::Property);
    if let Some(of) = children(declared).into_iter().find(is_type) {
        member.member.of = Some(reader.line(of));
        member.mentions = reader.mentions(of);
    }
    member.member.visibility = visibility(words, Visibility::Public);
    member.member.is_static = has(words, "const");
    member.member.is_abstract = has(words, "abstract");
    reader.add_member(at.outer, node, member);
}

fn function(reader: &Reader<'_>, node: Node<'_>, name: String, kind: MemberKind) -> ReadMember {
    let mut member = reader.member(node, name, kind);
    member.hidden = reader.type_parameters(child(node, "type_parameters"));
    if let Some(of) = children(node).into_iter().find(is_type) {
        member.member.of = Some(reader.line(of));
        member.mentions = reader.uses(of);
    }
    if let Some(receiver) = child(node, "receiver_type") {
        member.mentions.extend(reader.uses(receiver));
    }
    let list = child(node, "function_value_parameters").map(children).unwrap_or_default();
    let types = list
        .into_iter()
        .filter(|part| part.kind() == "parameter")
        .filter_map(|parameter| children(parameter).into_iter().find(is_type));
    let types: Vec<_> = types.collect();
    member.member.parameters = Some(types.iter().map(|of| reader.line(*of)).collect());
    member.mentions.extend(types.into_iter().flat_map(|of| reader.uses(of)));
    member
}
