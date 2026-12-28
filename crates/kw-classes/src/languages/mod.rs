//! One reader for each language. They look at declarations only, never at what a function does.

mod cpp;
mod csharp;
mod go;
mod java;
mod javascript;
mod kotlin;
mod php;
mod python;
mod ruby;
mod rust;
mod swift;
mod typescript;

use kw_core::classes::{Member, MemberKind, Visibility};
use tree_sitter::Node;

use crate::Language;
use crate::source::{Path, ReadMember, Reader, child, children};
use crate::written::{Mention, mention, mentions};

pub(crate) fn read(reader: &mut Reader<'_>, root: Node<'_>) {
    match reader.source.language {
        Language::Java => java::read(reader, root),
        Language::Kotlin => kotlin::read(reader, root),
        Language::CSharp => csharp::read(reader, root),
        Language::TypeScript | Language::Tsx => typescript::read(reader, root),
        Language::JavaScript => javascript::read(reader, root),
        Language::Python => python::read(reader, root),
        Language::Cpp => cpp::read(reader, root),
        Language::Rust => rust::read(reader, root),
        Language::Go => go::read(reader, root),
        Language::Swift => swift::read(reader, root),
        Language::Php => php::read(reader, root),
        Language::Ruby => ruby::read(reader, root),
    }
}

impl Reader<'_> {
    fn mentions(&self, node: Node<'_>) -> Vec<Mention> {
        mentions(self.source.language, self.text, node)
    }

    fn mention(&self, node: Node<'_>) -> Option<Mention> {
        mention(self.source.language, self.text, node)
    }

    /// Types that a signature names.
    fn uses(&self, node: Node<'_>) -> Vec<Mention> {
        let mut named = self.mentions(node);
        for mention in &mut named {
            mention.is_direct = false;
        }
        named
    }

    fn split(&self, node: Node<'_>, by: char) -> Path {
        self.written(node).split(by).map(|name| name.trim().to_owned()).filter(|name| !name.is_empty()).collect()
    }

    /// The names of `<T, U>`.
    fn type_parameters(&self, list: Option<Node<'_>>) -> Vec<String> {
        let name = |parameter: Node<'_>| {
            let named = parameter.child_by_field_name("name").or_else(|| child(parameter, "type_identifier"));
            named.or_else(|| child(parameter, "identifier")).map(|name| self.owned(name))
        };
        list.map(children).unwrap_or_default().into_iter().filter_map(name).collect()
    }

    /// Words such as `public static`, without annotations.
    fn words(&self, node: Node<'_>) -> Vec<String> {
        let list = children(node).into_iter().filter(|child| matches!(child.kind(), "modifiers" | "modifier"));
        list.flat_map(|modifiers| {
            let mut words = Vec::new();
            if modifiers.child_count() == 0 {
                words.push(self.owned(modifiers));
            }
            for word in modifiers.children(&mut modifiers.walk()).filter(|word| !word.kind().contains("annotation")) {
                words.push(self.owned(word));
            }
            words
        })
        .collect()
    }
}

fn visibility(words: &[String], usual: Visibility) -> Visibility {
    let of = |word: &String| match word.as_str() {
        "public" => Some(Visibility::Public),
        "protected" => Some(Visibility::Protected),
        "internal" => Some(Visibility::Internal),
        "private" => Some(Visibility::Private),
        _ => None,
    };
    words.iter().find_map(of).unwrap_or(usual)
}

fn has(words: &[String], word: &str) -> bool {
    words.iter().any(|own| own == word)
}

/// A field that a constructor gives a value to. When the class names it already, this only says more about it.
fn attribute(reader: &mut Reader<'_>, own: usize, mut field: ReadMember, seen: Visibility) {
    let language = reader.source.language;
    let is_apart = |known: &Member| match language {
        // `@total` and a method `total` are two things.
        Language::Ruby => known.is_static || !matches!(known.kind, MemberKind::Field | MemberKind::Property),
        // `static item` belongs to the class, and `this.item` to each object.
        Language::JavaScript => known.is_static,
        _ => false,
    };
    let members = &mut reader.source.types[own].members;
    let is_known = |known: &&mut ReadMember| known.member.name == field.member.name && !is_apart(&known.member);
    if let Some(known) = members.iter_mut().find(is_known) {
        if known.member.kind != MemberKind::Method {
            known.member.of = known.member.of.take().or(field.member.of);
            field.mentions.retain(|mention| !known.mentions.contains(mention));
            known.mentions.append(&mut field.mentions);
        }
        return;
    }
    field.member.visibility = seen;
    // It is part of the constructor, which is covered as a whole.
    members.push(field);
}
