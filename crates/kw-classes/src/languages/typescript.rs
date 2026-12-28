use kw_core::classes::{ClassKind, MemberKind, Visibility};
use tree_sitter::Node;

use super::javascript::{alias, names};
use super::visibility;
use crate::link::WHOLE;
use crate::source::{Alias, At, Bound, ReadMember, Reader, Super, child, children, has_token, joined};

pub(super) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    let at = reader.top();
    for node in children(root) {
        item(reader, &at, node, node);
    }
}

/// `span` is the whole statement, with `export` and decorators.
fn item(reader: &mut Reader<'_>, at: &At, span: Node<'_>, node: Node<'_>) {
    reader.deeper(|reader| {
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
                    item(reader, at, node, inner);
                } else if has_token(node, "=") {
                    whole(reader, at, node);
                } else if let Some(value) =
                    node.child_by_field_name("value").filter(|value| value.kind() == "identifier")
                {
                    reader.source.default = Some(reader.owned(value));
                } else if let Some(value) = node.child_by_field_name("value").filter(|value| value.kind() == "class") {
                    reader.source.default = reader.field(value, "name").or_else(|| Some(NAMELESS.to_owned()));
                    let name = name_of(reader, value);
                    class(reader, at, node, value, name);
                } else if let Some(list) = child(node, "export_clause") {
                    exported(reader, at, list);
                }
            }
            "ambient_declaration" | "expression_statement" => {
                for inner in children(node) {
                    item(reader, at, span, inner);
                }
            }
            "internal_module" | "module" => {
                let Some(name) = node.child_by_field_name("name") else { return };
                // `declare module "x"` is about another package.
                let is_other = name.kind() == "string";
                let path = if is_other { "\"\"".to_owned() } else { reader.split(name, '.').join("/") };
                let inner = At { space: joined(&at.space, &path), outer: None };
                for node in node.child_by_field_name("body").map(children).unwrap_or_default() {
                    item(reader, &inner, node, node);
                }
            }
            "class_declaration" | "abstract_class_declaration" | "interface_declaration" | "enum_declaration" => {
                let name = name_of(reader, node);
                class(reader, at, span, node, name);
            }
            "type_alias_declaration" => {
                let (Some(name), Some(value)) = (reader.field(node, "name"), node.child_by_field_name("value")) else {
                    return;
                };
                let hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
                let mentions = reader.mentions(value);
                reader.source.aliases.push(Alias { space: at.space.clone(), outer: None, name, hidden, mentions });
            }
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                let Some(name) = reader.field(node, "name") else { return };
                let member = function(reader, span, node, name, MemberKind::Method);
                reader.add_member(None, span, member);
            }
            "lexical_declaration" | "variable_declaration" => {
                for declared in children(node).into_iter().filter(|child| child.kind() == "variable_declarator") {
                    let Some(name) = declared.child_by_field_name("name").filter(|name| name.kind() == "identifier")
                    else {
                        continue;
                    };
                    let name = reader.owned(name);
                    // `const Order = class {}`
                    if let Some(value) = declared.child_by_field_name("value").filter(|value| value.kind() == "class") {
                        class(reader, at, span, value, name);
                        continue;
                    }
                    let function = declared.child_by_field_name("value").filter(|value| {
                        matches!(value.kind(), "arrow_function" | "function_expression" | "generator_function")
                    });
                    let member = match function {
                        Some(value) => self::function(reader, span, value, name, MemberKind::Method),
                        None => reader.member(span, name, MemberKind::Field),
                    };
                    reader.add_member(None, span, member);
                }
            }
            _ => {}
        }
    });
}

/// A class that others can only import as a whole.
pub(super) const NAMELESS: &str = "default";

fn name_of(reader: &Reader<'_>, class: Node<'_>) -> String {
    reader.field(class, "name").unwrap_or_else(|| NAMELESS.to_owned())
}

/// `export = Order`: what `require` gives, as with `module.exports` of JavaScript.
fn whole(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    let Some(value) = children(node).into_iter().find(|part| part.kind() != "comment") else { return };
    let path = if value.kind() == "class" {
        let name = name_of(reader, value);
        class(reader, at, node, value, name);
        Some(vec![reader.field(value, "name").unwrap_or_else(|| NAMELESS.to_owned())])
    } else {
        names(reader, value)
    };
    if let Some(path) = path {
        alias(reader, at, WHOLE.to_owned(), path);
    }
}

pub(super) fn module(reader: &Reader<'_>, node: Node<'_>) -> String {
    reader.written(node).trim_matches(['"', '\'', '`']).to_owned()
}

/// `{ A, B as C }`
fn specifiers(reader: &mut Reader<'_>, at: &At, list: Node<'_>, module: &str) {
    for part in children(list) {
        let Some(name) = reader.field(part, "name") else { continue };
        let bound = reader.field(part, "alias").unwrap_or_else(|| name.clone());
        reader.import(at, Bound::Name(vec![bound]), Some(module.to_owned()), vec![name]);
    }
}

/// Notes what an `export` gives of the file itself.
pub(super) fn give(reader: &mut Reader<'_>, node: Node<'_>) {
    // In a file with only types everything is given, also without the word, and `export =` gives one thing as a whole.
    if [".d.ts", ".d.mts", ".d.cts"].iter().any(|end| reader.source.path.ends_with(end)) || has_token(node, "=") {
        return;
    }
    let mut names = Vec::new();
    let is_default = has_token(node, "default");
    if let Some(inner) = node.child_by_field_name("declaration").filter(|_| !is_default) {
        // `export const A = 1, B = 2` and `export declare class C {}` have them further in.
        let all = [inner].into_iter().chain(children(inner));
        names.extend(all.filter_map(|node| reader.field(node, "name")));
    } else if node.child_by_field_name("source").is_none()
        && let Some(list) = child(node, "export_clause")
    {
        let parts = children(list).into_iter();
        names.extend(parts.filter_map(|part| reader.field(part, "alias").or_else(|| reader.field(part, "name"))));
    }
    reader.source.given.get_or_insert_default().extend(names);
}

/// `export { A, B as C }`
pub(super) fn exported(reader: &mut Reader<'_>, at: &At, list: Node<'_>) {
    for part in children(list) {
        let Some(name) = part.child_by_field_name("name") else { continue };
        let Some(alias) = reader.field(part, "alias") else {
            let name = reader.owned(name);
            reader.source.exported.insert(name);
            continue;
        };
        if alias == "default" {
            reader.source.default = Some(reader.owned(name));
        } else {
            let (space, mentions) = (at.space.clone(), reader.mentions(name));
            reader.source.aliases.push(Alias { space, outer: None, name: alias, hidden: vec![], mentions });
        }
    }
}

pub(super) fn import(reader: &mut Reader<'_>, at: &At, node: Node<'_>) {
    // `import Order = require('./order')`
    if let Some(clause) = child(node, "import_require_clause") {
        let name = child(clause, "identifier").map(|name| reader.owned(name));
        if let (Some(name), Some(source)) = (name, clause.child_by_field_name("source")) {
            let module = self::module(reader, source);
            reader.import(at, Bound::Name(vec![name]), Some(module), vec![WHOLE.to_owned()]);
            reader.source.imports.last_mut().into_iter().for_each(|import| {
                (import.is_passed_on, import.is_required) = (false, true);
            });
        }
        return;
    }
    let Some(module) = node.child_by_field_name("source").map(|source| self::module(reader, source)) else { return };
    let before = reader.source.imports.len();
    for part in child(node, "import_clause").map(children).unwrap_or_default() {
        match part.kind() {
            "identifier" => {
                let name = reader.owned(part);
                reader.import(at, Bound::Name(vec![name]), Some(module.clone()), vec!["default".to_owned()]);
            }
            "namespace_import" => {
                let Some(name) = child(part, "identifier").map(|name| reader.owned(name)) else { continue };
                reader.import(at, Bound::Name(vec![name]), Some(module.clone()), vec![]);
            }
            "named_imports" => specifiers(reader, at, part, &module),
            _ => {}
        }
    }
    for import in &mut reader.source.imports[before..] {
        import.is_passed_on = false;
    }
}

/// `export { A } from './a'`, `export * from './b'`, `export * as c from './c'`
pub(super) fn passed_on(reader: &mut Reader<'_>, at: &At, node: Node<'_>, module: Node<'_>) {
    let module = self::module(reader, module);
    let before = reader.source.imports.len();
    if let Some(list) = child(node, "export_clause") {
        specifiers(reader, at, list, &module);
    } else if let Some(name) = child(node, "namespace_export").and_then(|part| children(part).into_iter().next()) {
        let name = reader.owned(name);
        reader.import(at, Bound::Name(vec![name]), Some(module), vec![]);
    } else {
        reader.import(at, Bound::Wildcard, Some(module), vec![]);
    }
    for import in &mut reader.source.imports[before..] {
        import.is_for_others = true;
    }
}

fn class(reader: &mut Reader<'_>, at: &At, span: Node<'_>, node: Node<'_>, name: String) {
    let kind = match node.kind() {
        "abstract_class_declaration" => ClassKind::AbstractClass,
        "interface_declaration" => ClassKind::Interface,
        "enum_declaration" => ClassKind::Enum,
        _ => ClassKind::Class,
    };
    let hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
    let own = reader.add_type(at, span, name, kind, hidden);
    let clauses = children(node)
        .into_iter()
        .flat_map(|part| if part.kind() == "class_heritage" { children(part) } else { vec![part] });
    for clause in clauses {
        let how = match clause.kind() {
            "extends_clause" | "extends_type_clause" => Super::Extends,
            "implements_clause" => Super::Implements,
            _ => continue,
        };
        let named = children(clause).into_iter().filter(|part| part.kind() != "type_arguments");
        let supers: Vec<_> = named.filter_map(|named| Some((how, reader.mention(named)?))).collect();
        reader.source.types[own].supers.extend(supers);
    }
    // Decorators of a member stand before it.
    let mut first = None;
    for part in node.child_by_field_name("body").map(children).unwrap_or_default() {
        if part.kind() == "decorator" {
            first = first.or(Some(part));
            continue;
        }
        if let Some(decorator) = first.take() {
            reader.cover(Some(own), decorator);
        }
        member(reader, own, kind, part);
    }
}

fn member(reader: &mut Reader<'_>, own: usize, owner: ClassKind, node: Node<'_>) {
    if owner == ClassKind::Enum {
        let name = node.child_by_field_name("name").unwrap_or(node);
        if matches!(name.kind(), "property_identifier" | "string") {
            let name = reader.written(name).trim_matches(['"', '\'']).to_owned();
            let mut member = reader.member(node, name, MemberKind::Constant);
            member.member.is_static = true;
            reader.add_member(Some(own), node, member);
        }
        return;
    }
    let Some(name) = reader.field(node, "name") else { return };
    let mut member = match node.kind() {
        "public_field_definition" | "property_signature" => {
            let value = node.child_by_field_name("value").filter(|value| value.kind() == "arrow_function");
            match value.filter(|_| node.child_by_field_name("type").is_none()) {
                Some(value) => function(reader, node, value, name, MemberKind::Method),
                None => {
                    let mut member = reader.member(node, name, MemberKind::Field);
                    of(reader, &mut member, node, "type", true);
                    member
                }
            }
        }
        "method_definition" | "method_signature" | "abstract_method_signature" => {
            if has_token(node, "get") || has_token(node, "set") {
                let mut member = reader.member(node, name, MemberKind::Property);
                of(reader, &mut member, node, "return_type", false);
                member.member.parameters = has_token(node, "set").then(Vec::new);
                member
            } else {
                let is_constructor = name == "constructor";
                let kind = if is_constructor { MemberKind::Constructor } else { MemberKind::Method };
                if is_constructor {
                    parameter_properties(reader, own, node);
                }
                function(reader, node, node, name, kind)
            }
        }
        _ => return,
    };
    member.member.visibility = seen(reader, node, &member.member.name);
    member.member.is_static = has_token(node, "static");
    member.member.is_abstract = node.kind() == "abstract_method_signature"
        || has_token(node, "abstract")
        || owner == ClassKind::Interface && member.member.kind == MemberKind::Method;
    reader.add_member(Some(own), node, member);
}

fn seen(reader: &Reader<'_>, node: Node<'_>, name: &str) -> Visibility {
    if name.starts_with('#') {
        return Visibility::Private;
    }
    let word: Vec<_> = child(node, "accessibility_modifier").map(|word| reader.owned(word)).into_iter().collect();
    visibility(&word, Visibility::Public)
}

/// `constructor(private readonly gateway: Gateway)`
fn parameter_properties(reader: &mut Reader<'_>, own: usize, node: Node<'_>) {
    for parameter in node.child_by_field_name("parameters").map(children).unwrap_or_default() {
        let is_property = child(parameter, "accessibility_modifier").is_some() || has_token(parameter, "readonly");
        let Some(name) = reader.field(parameter, "pattern").filter(|_| is_property) else { continue };
        let mut member = reader.member(parameter, name, MemberKind::Field);
        of(reader, &mut member, parameter, "type", true);
        member.member.visibility = seen(reader, parameter, "");
        // It is part of the constructor, which is covered as a whole.
        reader.source.types[own].members.push(member);
    }
}

/// Takes the type that stands behind a colon.
fn of(reader: &Reader<'_>, member: &mut ReadMember, node: Node<'_>, field: &str, is_held: bool) {
    let Some(written) = node.child_by_field_name(field) else { return };
    member.member.of = Some(reader.line(written).trim_start_matches(':').trim().to_owned());
    member.mentions = if is_held { reader.mentions(written) } else { reader.uses(written) };
    // `name?: Type`
    if is_held && has_token(node, "?") {
        for mention in &mut member.mentions {
            mention.amount = mention.amount.and(kw_core::classes::Amount::Optional);
        }
    }
}

fn function(reader: &Reader<'_>, span: Node<'_>, node: Node<'_>, name: String, kind: MemberKind) -> ReadMember {
    let mut member = reader.member(span, name, kind);
    member.hidden = reader.type_parameters(node.child_by_field_name("type_parameters"));
    of(reader, &mut member, node, "return_type", false);
    let mut written = Vec::new();
    for parameter in node.child_by_field_name("parameters").map(children).unwrap_or_default() {
        if parameter.kind() == "comment" {
            continue;
        }
        let of = parameter.child_by_field_name("type");
        let name = parameter.child_by_field_name("pattern");
        written
            .push(of.or(name).map(|it| reader.line(it).trim_start_matches(':').trim().to_owned()).unwrap_or_default());
        member.mentions.extend(of.map(|of| reader.uses(of)).unwrap_or_default());
    }
    member.member.parameters = Some(written);
    member
}
