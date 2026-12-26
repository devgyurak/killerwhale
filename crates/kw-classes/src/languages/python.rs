use kw_core::classes::{ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use crate::source::{Alias, At, Bound, ReadMember, Reader, Super, child, children, fields};

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let at = reader.top();
    items(reader, &at, root);
}

fn items(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    for node in children(node) {
        item(reader, at, node);
    }
}

fn item(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    reader.deeper(|reader| {
        match node.kind() {
            "import_from_statement" | "import_statement" => import(reader, at, node),
            // `if TYPE_CHECKING:` and `try:` around imports and classes
            "if_statement" | "try_statement" | "block" | "else_clause" | "elif_clause" | "except_clause" => {
                items(reader, at, node)
            }
            "expression_statement" => items(reader, at, node),
            "decorated_definition" => {
                if let Some(inner) = node.child_by_field_name("definition") {
                    definition(reader, at, node, inner);
                }
            }
            "class_definition" | "function_definition" => definition(reader, at, node, node),
            "assignment" => assignment(reader, at, node),
            "type_alias_statement" => {
                let (Some(name), Some(value)) = (node.child_by_field_name("left"), node.child_by_field_name("right"))
                else {
                    return;
                };
                let (Some(name), mentions) = (reader.mention(name), reader.mentions(value)) else { return };
                let (space, name) = (at.space.clone(), name.path.join("."));
                reader.source.aliases.push(Alias { space, outer: at.outer, name, hidden: vec![], mentions });
            }
            _ => {}
        }
    });
}

fn import(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    let module = node.child_by_field_name("module_name").map(|module| reader.owned(module));
    if child(node, "wildcard_import").is_some() {
        reader.import(at, Bound::Wildcard, module, vec![]);
        return;
    }
    for name in fields(node, "name") {
        let (name, alias) = match name.kind() {
            "aliased_import" => (name.child_by_field_name("name").unwrap_or(name), reader.field(name, "alias")),
            _ => (name, None),
        };
        let path = reader.split(name, '.');
        let bound = alias.map_or_else(|| path.clone(), |alias| vec![alias]);
        match &module {
            Some(module) => reader.import(at, Bound::Name(bound), Some(module.clone()), path),
            None => reader.import(at, Bound::Name(bound), Some(path.join(".")), vec![]),
        }
    }
}

fn definition(reader: &mut Reader<'_>, at: &At, span: Node<'_>, node: Node<'_>) {
    let Some(name) = reader.field(node, "name") else { return };
    if node.kind() == "function_definition" {
        let member = function(reader, span, node, name, at.outer);
        reader.add_member(at.outer, span, member);
        return;
    }
    let hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
    let own = reader.add_type(at, span, name, ClassKind::Class, hidden);
    for base in node.child_by_field_name("superclasses").map(children).unwrap_or_default() {
        if !matches!(base.kind(), "identifier" | "attribute" | "subscript") {
            continue;
        }
        let Some(named) = reader.mention(base) else { continue };
        let kind = match named.path.last().map(String::as_str) {
            Some("Protocol") => ClassKind::Interface,
            Some("ABC") => ClassKind::AbstractClass,
            Some("Enum" | "IntEnum" | "StrEnum" | "Flag" | "IntFlag") => ClassKind::Enum,
            Some("NamedTuple" | "TypedDict") => ClassKind::Record,
            Some("Generic" | "object") => continue,
            _ => {
                reader.source.types[own].supers.push((Super::Either, named));
                continue;
            }
        };
        reader.source.types[own].kind = kind;
    }
    let inner = At { space: at.space.clone(), outer: Some(own) };
    if let Some(body) = node.child_by_field_name("body") {
        items(reader, &inner, body);
        if let Some(start) = initializer(reader, body) {
            attributes(reader, own, start);
        }
    }
    let class = &mut reader.source.types[own];
    if class.kind == ClassKind::Class && class.members.iter().any(|member| member.member.is_abstract) {
        class.kind = ClassKind::AbstractClass;
    }
    let is_enum = class.kind == ClassKind::Enum;
    for member in class.members.iter_mut().filter(|member| member.member.kind == MemberKind::Field) {
        if is_enum && member.member.is_static && !member.member.name.starts_with('_') {
            member.member.kind = MemberKind::Constant;
        }
    }
}

fn seen(name: &str) -> Visibility {
    match name {
        name if name.starts_with("__") && !name.ends_with("__") => Visibility::Private,
        name if name.starts_with('_') && !name.starts_with("__") => Visibility::Protected,
        _ => Visibility::Public,
    }
}

fn assignment(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    let Some(name) = node.child_by_field_name("left").filter(|left| left.kind() == "identifier") else { return };
    let name = reader.owned(name);
    let written = node.child_by_field_name("type");
    let mut member = reader.member(node, name.clone(), MemberKind::Field);
    member.member.visibility = seen(&name);
    if let Some(of) = written {
        member.member.of = Some(reader.line(of));
        member.mentions = reader.mentions(of);
    }
    // Without a type, or with this one, all instances share it.
    member.member.is_static =
        member.member.of.as_ref().is_none_or(|of| {
            of.trim_matches(['"', '\'']).rsplit('.').next().is_some_and(|of| of.starts_with("ClassVar"))
        });
    reader.add_member(at.outer, node, member);
}

fn function(reader: &Reader<'_>, span: Node<'_>, node: Node<'_>, name: String, outer: Option<usize>) -> ReadMember {
    let decorators: Vec<_> = children(span).into_iter().filter(|part| part.kind() == "decorator").collect();
    let has = |name: &str| {
        let last =
            |decorator: &Node<'_>| reader.written(*decorator).rsplit(['.', '@']).next().map(|it| it.trim() == name);
        decorators.iter().any(|decorator| last(decorator) == Some(true))
    };
    let kind = if name == "__init__" && outer.is_some() {
        MemberKind::Constructor
    } else if has("property") || has("cached_property") {
        MemberKind::Property
    } else {
        MemberKind::Method
    };
    let mut member = reader.member(span, name.clone(), kind);
    member.hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
    member.member.visibility = seen(&name);
    member.member.is_static = has("staticmethod") || has("classmethod");
    member.member.is_abstract =
        has("abstractmethod") || outer.is_some_and(|outer| reader.source.types[outer].kind == ClassKind::Interface);
    if let Some(of) = node.child_by_field_name("return_type") {
        member.member.of = Some(reader.line(of));
        member.mentions = reader.uses(of);
    }
    let mut written = Vec::new();
    for (index, parameter) in
        node.child_by_field_name("parameters").map(children).unwrap_or_default().into_iter().enumerate()
    {
        if index == 0 && outer.is_some() && matches!(reader.written(parameter), "self" | "cls") {
            continue;
        }
        match parameter.child_by_field_name("type") {
            Some(of) => {
                written.push(reader.line(of));
                member.mentions.extend(reader.uses(of));
            }
            None => written.push(reader.line(parameter.child_by_field_name("name").unwrap_or(parameter))),
        }
    }
    member.member.parameters = (kind != MemberKind::Property).then_some(written);
    member
}

fn initializer<'t>(reader: &Reader<'_>, body: Node<'t>) -> Option<Node<'t>> {
    let definitions = children(body).into_iter().map(|node| node.child_by_field_name("definition").unwrap_or(node));
    let mut functions = definitions.filter(|node| node.kind() == "function_definition");
    functions.find(|node| reader.field(*node, "name").as_deref() == Some("__init__"))
}

/// What `__init__` gives to `self`. A parameter that is only passed on gives its type.
fn attributes(reader: &mut Reader<'_>, own: usize, start: Node<'_>) {
    let parameters = start.child_by_field_name("parameters").map(children).unwrap_or_default();
    let typed: Vec<_> = parameters
        .into_iter()
        .filter_map(|parameter| {
            let name = parameter.child_by_field_name("name").or_else(|| child(parameter, "identifier"))?;
            Some((reader.owned(name), parameter.child_by_field_name("type")?))
        })
        .collect();
    let mut open: Vec<_> = start.child_by_field_name("body").into_iter().collect();
    let mut found = Vec::new();
    while let Some(node) = open.pop() {
        match node.kind() {
            "assignment" => found.push(node),
            "function_definition" | "class_definition" | "lambda" | "decorated_definition" => {}
            _ => open.extend(children(node).into_iter().rev()),
        }
    }
    for node in found {
        let Some(left) = node.child_by_field_name("left").filter(|left| left.kind() == "attribute") else { continue };
        let is_own = left.child_by_field_name("object").is_some_and(|object| reader.written(object) == "self");
        let Some(name) = reader.field(left, "attribute").filter(|_| is_own) else { continue };
        if reader.source.types[own].members.iter().any(|member| member.member.name == name) {
            continue;
        }
        let passed = node.child_by_field_name("right").map(|value| reader.written(value));
        let passed = typed.iter().find(|(name, _)| Some(name.as_str()) == passed).map(|(_, of)| *of);
        let mut member = reader.member(node, name.clone(), MemberKind::Field);
        member.member.visibility = seen(&name);
        if let Some(of) = node.child_by_field_name("type").or(passed) {
            member.member.of = Some(reader.line(of));
            member.mentions = reader.mentions(of);
        }
        // It is part of `__init__`, which is covered as a whole.
        reader.source.types[own].members.push(member);
    }
}
