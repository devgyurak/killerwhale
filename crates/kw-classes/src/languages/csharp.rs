use kw_core::classes::{ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use super::{has, visibility};
use crate::source::{Alias, At, Bound, Import, ReadMember, Reader, Super, child, children, has_token, joined};

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let mut at = reader.top();
    for node in children(root) {
        if node.kind() == "file_scoped_namespace_declaration" {
            // Holds for the rest of the file. Some versions of the grammar put the types inside, others behind it.
            at = inside(reader, &at, node);
            items(reader, &at, node);
        } else {
            item(reader, &at, node);
        }
    }
}

fn inside(reader: &Reader<'_>, at: &At, node: Node<'_>) -> At {
    let name = node.child_by_field_name("name").map(|name| reader.split(name, '.').join("/")).unwrap_or_default();
    At { space: joined(&at.space, &name), outer: None }
}

fn items(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    for node in children(node) {
        item(reader, at, node);
    }
}

fn item(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    reader.deeper(|reader| match node.kind() {
        "using_directive" => using(reader, at, node),
        "namespace_declaration" => {
            let inner = inside(reader, at, node);
            if let Some(body) = node.child_by_field_name("body") {
                items(reader, &inner, body);
            }
        }
        _ => declaration(reader, at, node),
    });
}

fn using(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    let Some(target) = children(node).into_iter().next_back() else { return };
    if let Some(name) = node.child_by_field_name("name") {
        let (name, mentions) = (reader.owned(name), reader.mentions(target));
        reader.source.aliases.push(Alias { space: at.space.clone(), outer: None, name, hidden: vec![], mentions });
        return;
    }
    let path = reader.split(target, '.');
    reader.source.imports.push(Import {
        space: at.space.clone(),
        bound: Bound::Wildcard,
        module: None,
        path,
        is_passed_on: false,
        is_for_others: false,
        is_global: has_token(node, "global"),
        is_required: false,
        only: None,
        block: 0,
    });
}

fn declaration(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    reader.deeper(|reader| {
        let words = reader.words(node);
        let kind = match node.kind() {
            "class_declaration" if has(&words, "abstract") => ClassKind::AbstractClass,
            "class_declaration" => ClassKind::Class,
            "interface_declaration" => ClassKind::Interface,
            "struct_declaration" => ClassKind::Struct,
            "enum_declaration" => ClassKind::Enum,
            "record_declaration" => ClassKind::Record,
            _ => return,
        };
        let Some(name) = reader.field(node, "name") else { return };
        let hidden = reader.type_parameters(child(node, "type_parameter_list"));
        let own = reader.add_type(at, node, name.clone(), kind, hidden);
        reader.source.types[own].is_partial = has(&words, "partial");
        for base in child(node, "base_list").map(children).unwrap_or_default() {
            let (how, named) = match base.kind() {
                "primary_constructor_base_type" => (Super::Extends, base.child_by_field_name("type").unwrap_or(base)),
                "argument_list" => continue,
                _ => (Super::Either, base),
            };
            // The numbers of an enum are no supertype.
            if let Some(named) = reader.mention(named).filter(|_| kind != ClassKind::Enum) {
                reader.source.types[own].supers.push((how, named));
            }
        }
        if let Some(parameters) = child(node, "parameter_list") {
            if kind == ClassKind::Record {
                for parameter in children(parameters) {
                    let (Some(name), Some(of)) =
                        (reader.field(parameter, "name"), parameter.child_by_field_name("type"))
                    else {
                        continue;
                    };
                    let mut member = reader.member(parameter, name, MemberKind::Property);
                    member.member.of = Some(reader.line(of));
                    member.mentions = reader.mentions(of);
                    reader.add_member(Some(own), parameter, member);
                }
            } else {
                let mut member = reader.member(parameters, name, MemberKind::Constructor);
                take(reader, &mut member, parameters);
                reader.add_member(Some(own), parameters, member);
            }
        }
        let inner = At { space: at.space.clone(), outer: Some(own) };
        let body = node.child_by_field_name("body").map(children).unwrap_or_default();
        for node in body {
            self::member(reader, &inner, kind, node);
        }
    });
}

fn take(reader: &Reader<'_>, member: &mut ReadMember, parameters: Node<'_>) {
    let types = children(parameters).into_iter().filter_map(|it| {
        // `params Item[] items` is no parameter of its own in the tree.
        if it.kind() == "parameter" {
            it.child_by_field_name("type")
        } else {
            it.kind().ends_with("_type").then_some(it)
        }
    });
    let types: Vec<_> = types.collect();
    member.member.parameters = Some(types.iter().map(|of| reader.line(*of)).collect());
    member.mentions.extend(types.into_iter().flat_map(|of| reader.uses(of)));
}

fn member(reader: &mut Reader<'_>, at: &At, owner: ClassKind, node: Node<'_>) {
    let words = reader.words(node);
    let usual = if owner == ClassKind::Interface { Visibility::Public } else { Visibility::Private };
    let is_static = has(&words, "static") || has(&words, "const");
    match node.kind() {
        "field_declaration" | "event_field_declaration" => {
            let Some(declared) = child(node, "variable_declaration") else { return };
            let Some(of) = declared.child_by_field_name("type") else { return };
            for declarator in children(declared).into_iter().filter(|child| child.kind() == "variable_declarator") {
                let Some(name) = reader.field(declarator, "name") else { continue };
                let mut member = reader.member(node, name, MemberKind::Field);
                member.member.of = Some(reader.line(of));
                member.member.visibility = visibility(&words, usual);
                member.member.is_static = is_static;
                member.mentions = reader.mentions(of);
                reader.add_member(at.outer, node, member);
            }
        }
        "property_declaration" | "indexer_declaration" | "event_declaration" => {
            let name = reader.field(node, "name").unwrap_or_else(|| "this[]".to_owned());
            let mut member = reader.member(node, name, MemberKind::Property);
            if let Some(of) = node.child_by_field_name("type") {
                member.member.of = Some(reader.line(of));
                member.mentions = reader.mentions(of);
            }
            member.member.visibility = visibility(&words, usual);
            member.member.is_static = is_static;
            member.member.is_abstract = has(&words, "abstract");
            reader.add_member(at.outer, node, member);
        }
        "method_declaration" | "constructor_declaration" | "operator_declaration" | "delegate_declaration" => {
            let name = reader.field(node, "name").or_else(|| reader.field(node, "operator"));
            let Some(name) = name else { return };
            let is_constructor = node.kind() == "constructor_declaration";
            let kind = if is_constructor { MemberKind::Constructor } else { MemberKind::Method };
            let mut member = reader.member(node, name, kind);
            member.hidden = reader.type_parameters(child(node, "type_parameter_list"));
            let of = node.child_by_field_name("returns").or_else(|| node.child_by_field_name("type"));
            if let Some(of) = of.filter(|_| !is_constructor) {
                member.member.of = Some(reader.line(of));
                member.mentions = reader.uses(of);
            }
            if let Some(parameters) = node.child_by_field_name("parameters") {
                take(reader, &mut member, parameters);
            }
            member.member.visibility = visibility(&words, usual);
            member.member.is_static = is_static;
            member.member.is_abstract =
                has(&words, "abstract") || owner == ClassKind::Interface && node.child_by_field_name("body").is_none();
            reader.add_member(at.outer, node, member);
        }
        "enum_member_declaration" => {
            let Some(name) = reader.field(node, "name") else { return };
            let mut member = reader.member(node, name, MemberKind::Constant);
            member.member.is_static = true;
            reader.add_member(at.outer, node, member);
        }
        _ => declaration(reader, at, node),
    }
}
