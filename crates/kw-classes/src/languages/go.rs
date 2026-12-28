use kw_core::classes::{ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use crate::source::{Alias, At, Bound, ReadMember, Reader, Super, child, children, fields};

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let at = reader.top();
    for node in children(root) {
        match node.kind() {
            "package_clause" => reader.source.package = children(node).first().map(|name| reader.owned(*name)),
            "import_declaration" => {
                let specs = children(node)
                    .into_iter()
                    .flat_map(|it| if it.kind() == "import_spec_list" { children(it) } else { vec![it] });
                for spec in specs.filter(|spec| spec.kind() == "import_spec") {
                    import(reader, &at, spec);
                }
            }
            "type_declaration" => {
                // A group shares nothing but the word, so the comment above one type belongs to it.
                let specs = children(node);
                let is_alone = specs.len() == 1;
                for spec in specs {
                    declaration(reader, &at, if is_alone { node } else { spec }, spec);
                }
            }
            "function_declaration" => {
                let Some(name) = reader.field(node, "name") else { continue };
                let member = function(reader, node, name);
                reader.add_member(None, node, member);
            }
            "method_declaration" => method(reader, &at, node),
            "var_declaration" | "const_declaration" => {
                let mut specs = children(node);
                if let Some(list) = child(node, "var_spec_list") {
                    specs = children(list);
                }
                let is_alone = specs.len() == 1;
                for spec in specs.into_iter().filter(|spec| matches!(spec.kind(), "var_spec" | "const_spec")) {
                    let kind = if spec.kind() == "const_spec" { MemberKind::Constant } else { MemberKind::Field };
                    let span = if is_alone { node } else { spec };
                    for name in fields(spec, "name").into_iter().filter(|name| name.is_named()) {
                        let name = reader.owned(name);
                        let mut member = reader.member(span, name.clone(), kind);
                        member.member.visibility = seen(&name);
                        member.member.of = spec.child_by_field_name("type").map(|of| reader.line(of));
                        reader.add_member(None, span, member);
                    }
                }
            }
            _ => {}
        }
    }
}

/// What begins with a capital letter is seen by other packages.
fn seen(name: &str) -> Visibility {
    if name.starts_with(char::is_uppercase) { Visibility::Public } else { Visibility::Internal }
}

fn import(reader: &mut Reader<'_>, at: &At, spec: Node<'_>) {
    let Some(module) = reader.field(spec, "path").map(|path| path.trim_matches(['"', '`']).to_owned()) else { return };
    let bound = match reader.field(spec, "name").as_deref() {
        None => Bound::Package,
        Some(".") => Bound::Wildcard,
        Some("_") => return,
        Some(name) => Bound::Name(vec![name.to_owned()]),
    };
    reader.import(at, bound, Some(module), vec![]);
}

fn declaration(reader: &mut Reader<'_>, at: &At, span: Node<'_>, node: Node<'_>) {
    let (Some(name), Some(of)) = (reader.field(node, "name"), node.child_by_field_name("type")) else { return };
    let hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
    if node.kind() == "type_alias" {
        let mentions = reader.mentions(of);
        reader.source.aliases.push(Alias { space: at.space.clone(), outer: None, name, hidden, mentions });
        return;
    }
    let kind = match of.kind() {
        "struct_type" => ClassKind::Struct,
        "interface_type" => ClassKind::Interface,
        _ => ClassKind::Class,
    };
    let own = reader.add_type(at, span, name.clone(), kind, hidden);
    match kind {
        ClassKind::Struct => {
            for field in child(of, "field_declaration_list").map(children).unwrap_or_default() {
                self::field(reader, own, field);
            }
        }
        ClassKind::Interface => {
            for part in children(of) {
                if let Some(name) = reader.field(part, "name") {
                    let mut member = function(reader, part, name);
                    member.member.is_abstract = true;
                    reader.add_member(Some(own), part, member);
                } else if let Some(named) = reader.mention(part).filter(|_| part.kind() == "type_elem") {
                    reader.source.types[own].supers.push((Super::Extends, named));
                }
            }
        }
        // `type Ids []Id`
        _ => {
            let mut member = reader.member(of, "underlying type".to_owned(), MemberKind::Field);
            member.member.of = Some(reader.line(of));
            member.member.visibility = seen(&name);
            member.mentions = reader.mentions(of);
            reader.add_member(Some(own), of, member);
        }
    }
}

fn field(reader: &mut Reader<'_>, own: usize, node: Node<'_>) {
    let Some(of) = node.child_by_field_name("type") else { return };
    let mut names: Vec<_> = fields(node, "name").into_iter().map(|name| reader.owned(name)).collect();
    if names.is_empty() {
        // An embedded type is a field with the name of the type.
        names.extend(reader.mention(of).and_then(|named| named.path.last().cloned()));
    }
    for name in names {
        let mut member = reader.member(node, name.clone(), MemberKind::Field);
        member.member.of = Some(reader.line(of));
        member.member.visibility = seen(&name);
        member.mentions = reader.mentions(of);
        reader.add_member(Some(own), node, member);
    }
}

fn method(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    let receiver = node.child_by_field_name("receiver").and_then(|list| children(list).into_iter().next());
    let of = receiver.and_then(|receiver| receiver.child_by_field_name("type"));
    let Some((owner, of)) = of.and_then(|of| Some((reader.mention(of)?, of))) else { return };
    let Some(name) = reader.field(node, "name") else { return };
    // `func (s Set[T]) Add(item T)`: names in the brackets are parameters.
    let hidden = reader.mentions(of).into_iter().skip(1).filter_map(|named| named.path.first().cloned()).collect();
    let member = function(reader, node, name);
    reader.add_detached(at, node, (owner, vec![]), hidden, vec![(node, member)], &[]);
}

fn function(reader: &Reader<'_>, node: Node<'_>, name: String) -> ReadMember {
    let mut member = reader.member(node, name.clone(), MemberKind::Method);
    member.member.visibility = seen(&name);
    member.hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
    let mut written = Vec::new();
    for parameter in node.child_by_field_name("parameters").map(children).unwrap_or_default() {
        let Some(of) = parameter.child_by_field_name("type") else { continue };
        let more = if parameter.kind() == "variadic_parameter_declaration" { "..." } else { "" };
        // `a, b Item`
        for _ in 0..fields(parameter, "name").iter().filter(|name| name.is_named()).count().max(1) {
            written.push(format!("{more}{}", reader.line(of)));
        }
        member.mentions.extend(reader.uses(of));
    }
    member.member.parameters = Some(written);
    if let Some(of) = node.child_by_field_name("result") {
        member.member.of = Some(reader.line(of));
        member.mentions.extend(reader.uses(of));
    }
    member
}
