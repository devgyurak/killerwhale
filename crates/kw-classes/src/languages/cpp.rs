use kw_core::classes::{Amount, ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use crate::source::{Alias, At, Bound, ReadMember, Reader, Super, child, children, fields, joined};
use crate::written::Mention;

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let at = reader.top();
    items(reader, &at, root);
}

fn items(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    for node in children(node) {
        item(reader, at, node, node, &[]);
    }
}

/// `hidden` are the parameters of the template around it, which is `span`.
fn item(reader: &mut Reader<'_>, at: &At, span: Node<'_>, node: Node<'_>, hidden: &[String]) {
    reader.deeper(|reader| {
        match node.kind() {
            "namespace_definition" => {
                // What has no name is seen as if it stood outside.
                let name = node.child_by_field_name("name").map(|name| reader.split(name, ':').join("/"));
                let space = name.map_or_else(|| at.space.clone(), |name| joined(&at.space, &name));
                if let Some(body) = node.child_by_field_name("body") {
                    items(reader, &At { space, outer: None }, body);
                }
            }
            "linkage_specification"
            | "declaration_list"
            | "preproc_if"
            | "preproc_ifdef"
            | "preproc_else"
            | "preproc_elif" => {
                items(reader, at, node);
            }
            "using_declaration" => {
                let Some(name) = children(node).into_iter().next_back() else { return };
                let path = reader.split(name, ':');
                let is_all = reader.written(node).split_whitespace().nth(1) == Some("namespace");
                let bound =
                    if is_all { Bound::Wildcard } else { Bound::Name(path.last().cloned().into_iter().collect()) };
                reader.import(at, bound, None, path);
            }
            "template_declaration" => {
                let hidden = template(reader, node);
                if let Some(inner) = children(node).into_iter().next_back() {
                    item(reader, at, node, inner, &hidden);
                }
            }
            "alias_declaration" | "type_definition" => alias(reader, at, span, node, hidden),
            "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier" => {
                class(reader, at, span, node, None, hidden);
            }
            "declaration" => {
                // `struct Point { … } origin;`
                if let Some(of) = node.child_by_field_name("type").filter(|of| of.child_by_field_name("body").is_some())
                {
                    class(reader, at, of, of, None, hidden);
                }
                function(reader, at, span, node, hidden);
            }
            "function_definition" => function(reader, at, span, node, hidden),
            _ => {}
        }
    });
}

fn template(reader: &Reader<'_>, node: Node<'_>) -> Vec<String> {
    let name = |parameter: Node<'_>| {
        let named = parameter.child_by_field_name("name").or_else(|| parameter.child_by_field_name("declarator"));
        named.or_else(|| child(parameter, "type_identifier")).map(|name| reader.owned(name))
    };
    let list = node.child_by_field_name("parameters").map(children).unwrap_or_default();
    list.into_iter().filter_map(name).collect()
}

fn alias(reader: &mut Reader<'_>, at: &At, span: Node<'_>, node: Node<'_>, hidden: &[String]) {
    let Some(of) = node.child_by_field_name("type") else { return };
    let name = node.child_by_field_name("name").or_else(|| node.child_by_field_name("declarator"));
    let Some(name) = name.and_then(|name| declared(reader, name).0) else { return };
    // `typedef struct { … } Point;` is how C names a struct.
    if of.child_by_field_name("body").is_some() {
        class(reader, at, span, of, Some(name), hidden);
        return;
    }
    let (space, mentions) = (at.space.clone(), reader.mentions(of));
    reader.source.aliases.push(Alias { space, outer: at.outer, name, hidden: hidden.to_vec(), mentions });
}

fn class(reader: &mut Reader<'_>, at: &At, span: Node<'_>, node: Node<'_>, name: Option<String>, hidden: &[String]) {
    reader.deeper(|reader| {
        let Some(body) = node.child_by_field_name("body") else { return };
        let named = node.child_by_field_name("name");
        // A specialization is another way to make the same template.
        if named.is_some_and(|named| named.kind() == "template_type") {
            return;
        }
        let mut at = at.clone();
        let name = match named.map(|named| reader.split(named, ':')) {
            // `struct Table::Rep { … }` belongs into `Table`.
            Some(mut path) => {
                let name = path.pop();
                if !path.is_empty() {
                    at = At { space: joined(&at.space, &path.join("/")), outer: None };
                }
                name
            }
            None => name,
        };
        let kind = match node.kind() {
            "struct_specifier" => ClassKind::Struct,
            "union_specifier" => ClassKind::Union,
            "enum_specifier" => ClassKind::Enum,
            _ => ClassKind::Class,
        };
        let Some(name) = name else {
            // The members of a union without a name are used as if they stood outside.
            if let (Some(outer), ClassKind::Union) = (at.outer, kind) {
                members(reader, &at, outer, body, Visibility::Public);
            }
            return;
        };
        let own = reader.add_type(&at, span, name, kind, hidden.to_vec());
        for base in child(node, "base_class_clause").map(children).unwrap_or_default() {
            if matches!(base.kind(), "type_identifier" | "qualified_identifier" | "template_type") {
                let named = reader.mention(base);
                reader.source.types[own].supers.extend(named.map(|named| (Super::Either, named)));
            }
        }
        let inner = At { space: at.space.clone(), outer: Some(own) };
        if kind == ClassKind::Enum {
            for constant in children(body).into_iter().filter(|child| child.kind() == "enumerator") {
                let Some(name) = reader.field(constant, "name") else { continue };
                let mut member = reader.member(constant, name, MemberKind::Constant);
                member.member.is_static = true;
                reader.add_member(Some(own), constant, member);
            }
            return;
        }
        let usual = if kind == ClassKind::Class { Visibility::Private } else { Visibility::Public };
        members(reader, &inner, own, body, usual);
        let class = &mut reader.source.types[own];
        let is_state = |member: &&ReadMember| member.member.kind == MemberKind::Field && !member.member.is_static;
        let methods = || class.members.iter().filter(|member| member.member.kind == MemberKind::Method);
        if methods().any(|method| method.member.is_abstract) {
            let is_only_abstract =
                methods().all(|method| method.member.is_abstract || method.member.name.starts_with('~'));
            let has_state = class.members.iter().any(|member| is_state(&member));
            class.kind = if is_only_abstract && !has_state { ClassKind::Interface } else { ClassKind::AbstractClass };
        }
    });
}

fn members(reader: &mut Reader<'_>, at: &At, own: usize, body: Node<'_>, usual: Visibility) {
    let mut seen = usual;
    for node in children(body) {
        if node.kind() == "access_specifier" {
            seen = match reader.written(node).trim_end_matches(':').trim() {
                "public" => Visibility::Public,
                "protected" => Visibility::Protected,
                _ => Visibility::Private,
            };
        } else if node.kind().starts_with("preproc_") {
            members(reader, at, own, node, seen);
        } else {
            member(reader, at, own, node, node, seen, &[]);
        }
    }
}

fn member(
    reader: &mut Reader<'_>,
    at: &At,
    own: usize,
    span: Node<'_>,
    node: Node<'_>,
    seen: Visibility,
    hidden: &[String],
) {
    match node.kind() {
        "template_declaration" => {
            let hidden = template(reader, node);
            if let Some(inner) = children(node).into_iter().next_back() {
                member(reader, at, own, node, inner, seen, &hidden);
            }
        }
        "alias_declaration" | "type_definition" => alias(reader, at, span, node, hidden),
        "class_specifier" | "struct_specifier" | "union_specifier" | "enum_specifier" => {
            class(reader, at, span, node, None, hidden);
        }
        "field_declaration" | "function_definition" | "declaration" => {
            if let Some(of) = node.child_by_field_name("type").filter(|of| of.child_by_field_name("body").is_some()) {
                class(reader, at, of, of, None, hidden);
            }
            let class = reader.source.types[own].name.clone();
            for declarator in fields(node, "declarator") {
                let Some((_, mut member)) = self::declarator(reader, span, node, declarator, Some(&class)) else {
                    continue;
                };
                member.member.visibility = seen;
                member.hidden = hidden.to_vec();
                reader.add_member(Some(own), span, member);
            }
        }
        _ => {}
    }
}

/// The name under pointers and parameters, whether it is a function, and whether it is an array.
fn declared<'t>(reader: &Reader<'_>, node: Node<'t>) -> (Option<String>, Option<Node<'t>>, bool) {
    let (mut node, mut function, mut is_array) = (node, None, false);
    loop {
        match node.kind() {
            "identifier"
            | "field_identifier"
            | "type_identifier"
            | "destructor_name"
            | "operator_name"
            | "qualified_identifier"
            | "template_function" => return (Some(reader.line(node)), function, is_array),
            "operator_cast" => {
                let name = reader.line(node).split('(').next().map(|name| name.trim().to_owned());
                return (name, child(node, "abstract_function_declarator").or(Some(node)), is_array);
            }
            // `void (*callback)(int)` is a field.
            "function_declarator" => {
                let inner = node.child_by_field_name("declarator");
                if inner.is_none_or(|inner| inner.kind() != "parenthesized_declarator") {
                    function = Some(node);
                }
            }
            "array_declarator" => is_array = true,
            _ => {}
        }
        let next = node.child_by_field_name("declarator").or_else(|| {
            children(node).into_iter().find(|it| it.kind().ends_with("declarator") || it.kind().ends_with("identifier"))
        });
        match next {
            Some(next) => node = next,
            None => return (None, function, is_array),
        }
    }
}

/// The path before the name, and what it declares.
fn declarator(
    reader: &Reader<'_>,
    span: Node<'_>,
    node: Node<'_>,
    declarator: Node<'_>,
    class: Option<&str>,
) -> Option<(Vec<String>, ReadMember)> {
    let (name, function, is_array) = declared(reader, declarator);
    let mut path: Vec<_> = without_arguments(&name?).split("::").map(|part| part.trim().to_owned()).collect();
    let name = path.pop()?;
    let class = path.last().map(String::as_str).or(class);
    let of = node.child_by_field_name("type");
    let kind = match function {
        Some(_) if of.is_none() && class == Some(name.as_str()) => MemberKind::Constructor,
        Some(_) => MemberKind::Method,
        None => MemberKind::Field,
    };
    let mut member = reader.member(span, name, kind);
    if let Some(of) = of {
        member.member.of = Some(match of.child_by_field_name("body") {
            Some(_) => reader.field(of, "name").unwrap_or_default(),
            None => reader.line(of) + sign(reader, declarator),
        });
        member.mentions = if function.is_some() { reader.uses(of) } else { reader.mentions(of) };
    }
    if is_array {
        for mention in &mut member.mentions {
            mention.amount = mention.amount.and(Amount::Many);
        }
    }
    if let Some(function) = function {
        let mut written = Vec::new();
        for parameter in function.child_by_field_name("parameters").map(children).unwrap_or_default() {
            let Some(of) = parameter.child_by_field_name("type") else { continue };
            if reader.written(parameter) == "void" {
                continue;
            }
            let sign = parameter.child_by_field_name("declarator").map_or("", |it| sign(reader, it));
            written.push(reader.line(of) + sign);
            member.mentions.extend(reader.uses(of));
        }
        member.member.parameters = Some(written);
    }
    let text = reader.written(node);
    member.member.is_static = children(node).iter().any(|word| reader.written(*word) == "static");
    let is_pure =
        text.trim_end_matches(';').trim_end().ends_with('0') && text.contains("virtual") && function.is_some();
    member.member.is_abstract = is_pure && node.child_by_field_name("body").is_none();
    Some((path, member))
}

fn sign(reader: &Reader<'_>, declarator: Node<'_>) -> &'static str {
    let text = reader.written(declarator).trim_start();
    match text.as_bytes() {
        [b'*', ..] => "*",
        [b'&', b'&', ..] => "&&",
        [b'&', ..] => "&",
        _ => "",
    }
}

/// `Cache<T>::get` as `Cache::get`
fn without_arguments(name: &str) -> String {
    let mut depth = 0_usize;
    let is_operator = name.contains("operator");
    name.chars()
        .filter(|letter| {
            match letter {
                '<' if !is_operator => depth += 1,
                '>' if !is_operator => {
                    depth = depth.saturating_sub(1);
                    return false;
                }
                _ => {}
            }
            depth == 0
        })
        .collect()
}

/// Outside of a class: a function of its own, or one that a class declares.
fn function(reader: &mut Reader<'_>, at: &At, span: Node<'_>, node: Node<'_>, hidden: &[String]) {
    for declarator in fields(node, "declarator") {
        let Some((path, mut member)) = self::declarator(reader, span, node, declarator, None) else { continue };
        member.hidden = hidden.to_vec();
        if path.is_empty() {
            reader.add_member(None, span, member);
        } else {
            let owner = Mention { path, amount: Amount::One, is_direct: true };
            reader.add_detached(at, span, (owner, vec![]), hidden.to_vec(), vec![(span, member)], &[]);
        }
    }
}
