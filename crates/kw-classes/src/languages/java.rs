use kw_core::classes::{ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use super::{has, visibility};
use crate::source::{At, Bound, ReadMember, Reader, Super, child, children, has_token};

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let package = child(root, "package_declaration").and_then(|package| children(package).into_iter().next_back());
    if let Some(package) = package {
        reader.source.space = reader.split(package, '.').join("/");
    }
    let at = reader.top();
    for node in children(root) {
        if node.kind() == "import_declaration" {
            import(reader, &at, node);
        } else {
            declaration(reader, &at, node);
        }
    }
}

fn import(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    let Some(name) = children(node).into_iter().find(|child| child.kind().ends_with("identifier")) else { return };
    let path = reader.split(name, '.');
    let bound =
        if child(node, "asterisk").is_some() { Bound::Wildcard } else { Bound::Name(path[path.len() - 1..].to_vec()) };
    reader.import(at, bound, None, path);
}

fn declaration(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    reader.deeper(|reader| {
        let words = reader.words(node);
        let kind = match node.kind() {
            "class_declaration" if has(&words, "abstract") => ClassKind::AbstractClass,
            "class_declaration" => ClassKind::Class,
            "interface_declaration" => ClassKind::Interface,
            "enum_declaration" => ClassKind::Enum,
            "record_declaration" => ClassKind::Record,
            "annotation_type_declaration" => ClassKind::Annotation,
            _ => return,
        };
        let Some(name) = reader.field(node, "name") else { return };
        let hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
        let own = reader.add_type(at, node, name, kind, hidden);
        for part in children(node) {
            let how = match part.kind() {
                "superclass" | "extends_interfaces" => Super::Extends,
                "super_interfaces" => Super::Implements,
                _ => continue,
            };
            let named = children(part)
                .into_iter()
                .flat_map(|it| if it.kind() == "type_list" { children(it) } else { vec![it] });
            let supers: Vec<_> = named.filter_map(|it| Some((how, reader.mention(it)?))).collect();
            reader.source.types[own].supers.extend(supers);
        }
        if kind == ClassKind::Record {
            for component in node.child_by_field_name("parameters").map(children).unwrap_or_default() {
                if let (Some(name), Some(of)) = (reader.field(component, "name"), component.child_by_field_name("type"))
                {
                    let mut member = reader.member(component, name, MemberKind::Field);
                    member.member.of = Some(reader.line(of));
                    member.mentions = reader.mentions(of);
                    reader.add_member(Some(own), component, member);
                }
            }
        }
        if let Some(body) = node.child_by_field_name("body") {
            members(reader, &At { space: at.space.clone(), outer: Some(own) }, kind, body);
        }
    });
}

/// How a member looks whose visibility is not written.
fn usual(owner: ClassKind) -> Visibility {
    if matches!(owner, ClassKind::Interface | ClassKind::Annotation) {
        Visibility::Public
    } else {
        Visibility::Internal
    }
}

fn members(reader: &mut Reader<'_>, at: &At, owner: ClassKind, body: Node<'_>) {
    for node in children(body) {
        let words = reader.words(node);
        match node.kind() {
            "enum_body_declarations" => members(reader, at, owner, node),
            "field_declaration" | "constant_declaration" => {
                let Some(of) = node.child_by_field_name("type") else { continue };
                for declarator in children(node).into_iter().filter(|child| child.kind() == "variable_declarator") {
                    let Some(name) = reader.field(declarator, "name") else { continue };
                    let mut member = reader.member(node, name, MemberKind::Field);
                    member.member.of = Some(reader.line(of));
                    member.member.visibility = visibility(&words, usual(owner));
                    member.member.is_static = has(&words, "static") || node.kind() == "constant_declaration";
                    member.mentions = reader.mentions(of);
                    reader.add_member(at.outer, node, member);
                }
            }
            "method_declaration" | "annotation_type_element_declaration" => {
                let Some(name) = reader.field(node, "name") else { continue };
                let mut member = function(reader, node, name, MemberKind::Method);
                member.member.visibility = visibility(&words, usual(owner));
                member.member.is_static = has(&words, "static");
                member.member.is_abstract = has(&words, "abstract")
                    || usual(owner) == Visibility::Public && node.child_by_field_name("body").is_none();
                reader.add_member(at.outer, node, member);
            }
            "constructor_declaration" | "compact_constructor_declaration" => {
                let Some(name) = reader.field(node, "name") else { continue };
                let mut member = function(reader, node, name, MemberKind::Constructor);
                member.member.visibility = visibility(&words, usual(owner));
                reader.add_member(at.outer, node, member);
            }
            "enum_constant" => {
                let Some(name) = reader.field(node, "name") else { continue };
                let mut member = reader.member(node, name, MemberKind::Constant);
                member.member.is_static = true;
                reader.add_member(at.outer, node, member);
            }
            _ => declaration(reader, at, node),
        }
    }
}

fn function(reader: &Reader<'_>, node: Node<'_>, name: String, kind: MemberKind) -> ReadMember {
    let mut member = reader.member(node, name, kind);
    member.hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
    if let Some(of) = node.child_by_field_name("type") {
        member.member.of = Some(reader.line(of));
        member.mentions = reader.uses(of);
    }
    let mut written = Vec::new();
    for parameter in node.child_by_field_name("parameters").map(children).unwrap_or_default() {
        let is_type = |it: &Node<'_>| !matches!(it.kind(), "modifiers" | "variable_declarator" | "receiver_parameter");
        let of = parameter.child_by_field_name("type").or_else(|| children(parameter).into_iter().find(is_type));
        let Some(of) = of.filter(|_| parameter.kind() != "receiver_parameter") else { continue };
        let more = if has_token(parameter, "...") { "..." } else { "" };
        written.push(format!("{}{more}", reader.line(of)));
        member.mentions.extend(reader.uses(of));
    }
    member.member.parameters = Some(written);
    for thrown in child(node, "throws").map(children).unwrap_or_default() {
        member.mentions.extend(reader.uses(thrown));
    }
    member
}
