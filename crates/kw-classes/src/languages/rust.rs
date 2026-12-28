use kw_core::classes::{ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use crate::source::{Alias, At, Bound, Import, Path, ReadMember, Reader, Super, child, children, has_token, joined};

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let at = reader.top();
    for node in children(root) {
        item(reader, &at, node);
    }
}

fn item(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    reader.deeper(|reader| match node.kind() {
        "use_declaration" => {
            let is_passed_on = child(node, "visibility_modifier").is_some();
            if let Some(tree) = node.child_by_field_name("argument") {
                import(reader, at, is_passed_on, tree, &[]);
            }
        }
        "mod_item" => {
            let (Some(name), Some(body)) = (reader.field(node, "name"), node.child_by_field_name("body")) else {
                return;
            };
            let inner = At { space: joined(&at.space, &name), outer: None };
            for node in children(body) {
                item(reader, &inner, node);
            }
        }
        "struct_item" | "union_item" => {
            let kind = if node.kind() == "union_item" { ClassKind::Union } else { ClassKind::Struct };
            let Some(own) = declare(reader, at, node, kind) else { return };
            if let Some(body) = node.child_by_field_name("body") {
                fields(reader, own, body);
            }
        }
        "enum_item" => {
            let Some(own) = declare(reader, at, node, ClassKind::Enum) else { return };
            for variant in node.child_by_field_name("body").map(children).unwrap_or_default() {
                let Some(name) = reader.field(variant, "name").filter(|_| variant.kind() == "enum_variant") else {
                    continue;
                };
                let mut member = reader.member(variant, name, MemberKind::Constant);
                member.member.is_static = true;
                if let Some(body) = variant.child_by_field_name("body") {
                    member.member.of = Some(reader.line(body));
                    member.mentions = held(reader, body).into_iter().flat_map(|of| reader.mentions(of)).collect();
                }
                reader.add_member(Some(own), variant, member);
            }
        }
        "trait_item" => {
            let Some(own) = declare(reader, at, node, ClassKind::Trait) else { return };
            for bound in node.child_by_field_name("bounds").map(children).unwrap_or_default() {
                let named = if bound.kind() == "lifetime" { None } else { reader.mention(bound) };
                reader.source.types[own].supers.extend(named.map(|named| (Super::Extends, named)));
            }
            for (node, member) in members(reader, node, ClassKind::Trait) {
                reader.add_member(Some(own), node, member);
            }
        }
        "impl_item" => {
            let Some(owner) = node.child_by_field_name("type").and_then(|of| reader.mention(of)) else { return };
            let interface = node.child_by_field_name("trait");
            let shown = interface.map(|interface| reader.line(interface));
            let interface = interface.and_then(|interface| reader.mention(interface));
            let hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
            let mut members = members(reader, node, ClassKind::Struct);
            for (_, member) in &mut members {
                member.member.from.clone_from(&shown);
                if shown.is_some() {
                    member.member.visibility = Visibility::Public;
                }
            }
            let supers = interface.map(|interface| (Super::Implements, interface)).into_iter().collect();
            reader.add_detached(at, node, (owner, supers), hidden, members, &[]);
        }
        "type_item" => {
            let (Some(name), Some(of)) = (reader.field(node, "name"), node.child_by_field_name("type")) else { return };
            let hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
            let mentions = reader.mentions(of);
            reader.source.aliases.push(Alias { space: at.space.clone(), outer: None, name, hidden, mentions });
        }
        _ => {
            if let Some(member) = member(reader, node, ClassKind::File) {
                reader.add_member(None, node, member);
            }
        }
    });
}

fn declare(reader: &mut Reader<'_>, at: &At, node: Node<'_>, kind: ClassKind) -> Option<usize> {
    let name = reader.field(node, "name")?;
    let hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
    Some(reader.add_type(at, node, name, kind, hidden))
}

/// Follows `a::{self, B as C, d::*}` to its ends.
fn import(reader: &mut Reader<'_>, at: &At, is_passed_on: bool, node: Node<'_>, before: &[String]) {
    reader.deeper(|reader| {
        let path = |node: Option<Node<'_>>| -> Path {
            let own = node.map(|node| reader.split(node, ':')).unwrap_or_default();
            before.iter().cloned().chain(own).collect()
        };
        let (bound, path) = match node.kind() {
            "scoped_use_list" | "use_list" => {
                let path = path(node.child_by_field_name("path"));
                let list = node.child_by_field_name("list").unwrap_or(node);
                for part in children(list) {
                    import(reader, at, is_passed_on, part, &path);
                }
                return;
            }
            "use_wildcard" => (Bound::Wildcard, path(children(node).into_iter().next())),
            "use_as_clause" => {
                let Some(alias) = reader.field(node, "alias") else { return };
                (Bound::Name(vec![alias]), path(node.child_by_field_name("path")))
            }
            "self" => (Bound::Name(before.last().cloned().into_iter().collect()), before.to_vec()),
            _ => {
                let path = path(Some(node));
                (Bound::Name(path.last().cloned().into_iter().collect()), path)
            }
        };
        let space = at.space.clone();
        reader.source.imports.push(Import {
            space,
            bound,
            module: None,
            path,
            is_passed_on,
            is_for_others: false,
            is_global: false,
            is_required: false,
            only: None,
            block: 0,
        });
    });
}

/// The types in the braces or parentheses of a struct or a variant.
fn held<'t>(_: &Reader<'_>, body: Node<'t>) -> Vec<Node<'t>> {
    if body.kind() == "ordered_field_declaration_list" {
        return crate::source::fields(body, "type");
    }
    children(body).into_iter().filter_map(|field| field.child_by_field_name("type")).collect()
}

fn seen(reader: &Reader<'_>, modifier: Option<Node<'_>>) -> Visibility {
    match modifier.map(|modifier| reader.written(modifier)) {
        Some("pub") => Visibility::Public,
        Some(_) => Visibility::Internal,
        None => Visibility::Private,
    }
}

fn fields(reader: &mut Reader<'_>, own: usize, body: Node<'_>) {
    if body.kind() == "ordered_field_declaration_list" {
        for (index, of) in held(reader, body).into_iter().enumerate() {
            let mut member = reader.member(of, index.to_string(), MemberKind::Field);
            member.member.of = Some(reader.line(of));
            member.member.visibility =
                seen(reader, of.prev_named_sibling().filter(|before| before.kind() == "visibility_modifier"));
            member.mentions = reader.mentions(of);
            reader.add_member(Some(own), of, member);
        }
        return;
    }
    for field in children(body).into_iter().filter(|field| field.kind() == "field_declaration") {
        let (Some(name), Some(of)) = (reader.field(field, "name"), field.child_by_field_name("type")) else { continue };
        let mut member = reader.member(field, name, MemberKind::Field);
        member.member.of = Some(reader.line(of));
        member.member.visibility = seen(reader, child(field, "visibility_modifier"));
        member.mentions = reader.mentions(of);
        reader.add_member(Some(own), field, member);
    }
}

fn members<'t>(reader: &Reader<'_>, node: Node<'t>, owner: ClassKind) -> Vec<(Node<'t>, ReadMember)> {
    let body = node.child_by_field_name("body").map(children).unwrap_or_default();
    body.into_iter().filter_map(|node| Some((node, member(reader, node, owner)?))).collect()
}

/// A function, a constant, or a type of a trait.
fn member(reader: &Reader<'_>, node: Node<'_>, owner: ClassKind) -> Option<ReadMember> {
    let name = reader.field(node, "name")?;
    let mut member = match node.kind() {
        "function_item" | "function_signature_item" => {
            let mut member = reader.member(node, name, MemberKind::Method);
            member.hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
            let parameters = node.child_by_field_name("parameters").map(children).unwrap_or_default();
            member.member.is_static =
                !parameters.iter().any(|it| it.kind() == "self_parameter") && owner != ClassKind::File;
            let types: Vec<_> = parameters.into_iter().filter_map(|it| it.child_by_field_name("type")).collect();
            member.member.parameters = Some(types.iter().map(|of| reader.line(*of)).collect());
            member.mentions = types.into_iter().flat_map(|of| reader.uses(of)).collect();
            if let Some(of) = node.child_by_field_name("return_type") {
                member.member.of = Some(reader.line(of));
                member.mentions.extend(reader.uses(of));
            }
            member.member.is_abstract = node.kind() == "function_signature_item";
            member
        }
        "const_item" | "static_item" => {
            let mut member = reader.member(node, name, MemberKind::Constant);
            member.member.is_static = true;
            let of = node.child_by_field_name("type");
            member.member.of = of.map(|of| reader.line(of));
            member.mentions = of.map(|of| reader.uses(of)).unwrap_or_default();
            member
        }
        "associated_type" => {
            let mut member = reader.member(node, format!("type {name}"), MemberKind::Constant);
            member.member.is_abstract = true;
            member
        }
        "type_item" => {
            let mut member = reader.member(node, format!("type {name}"), MemberKind::Constant);
            member.member.of = node.child_by_field_name("type").map(|of| reader.line(of));
            member
        }
        "macro_definition" => reader.member(node, format!("{name}!"), MemberKind::Method),
        _ => return None,
    };
    let is_open = owner == ClassKind::Trait || has_token(node, "pub");
    member.member.visibility =
        if is_open { Visibility::Public } else { seen(reader, child(node, "visibility_modifier")) };
    Some(member)
}
