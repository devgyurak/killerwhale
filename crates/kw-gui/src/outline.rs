//! The declarations of a file, read with tree-sitter without a language server.
//!
//! The editor keeps its own syntax tree inside the library and does not hand it out. This module reads the text again
//! with a parser of its own, on another thread, using the guarded grammars of [`crate::syntax`].

use std::collections::HashSet;
use std::ops::{ControlFlow, Range};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use gpui_component::highlighter::LanguageRegistry;
use gpui_component::{Rope, RopeExt};
use kw_core::outline::{self as core_outline, Found, Kind, Language, Outline};
use tree_sitter::{
    Node, ParseOptions, Parser, Point, Query, QueryCursor, QueryCursorOptions, QueryError, StreamingIterator,
};

use crate::syntax;

/// Why an outline could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stuck {
    Timeout,
    Cancelled,
    Unavailable,
}

fn registry_name(language: Language) -> &'static str {
    match language {
        Language::Java => "java",
        Language::Kotlin => "kotlin",
        Language::CSharp => "csharp",
        Language::TypeScript => "typescript",
        Language::Tsx => "tsx",
        Language::JavaScript => "javascript",
        Language::Python => "python",
        Language::Cpp => "cpp",
        Language::Rust => "rust",
        Language::Go => "go",
        Language::Swift => "swift",
        Language::Php => "php",
        Language::Ruby => "ruby",
    }
}

const TS_JS_PATTERNS: &str = r#"
(function_declaration name: (identifier) @name) @decl
(generator_function_declaration name: (identifier) @name) @decl
(class_declaration name: [(type_identifier) (identifier)] @name) @decl
(abstract_class_declaration name: (type_identifier) @name) @decl
(interface_declaration name: (type_identifier) @name) @decl
(type_alias_declaration name: (type_identifier) @name) @decl
(enum_declaration name: (identifier) @name) @decl
(internal_module name: (identifier) @name) @decl
(module name: (identifier) @name) @decl
(method_definition name: (property_identifier) @name) @decl
(abstract_method_signature name: (property_identifier) @name) @decl
(public_field_definition name: (property_identifier) @field) @decl
(property_signature name: (property_identifier) @field) @decl
(method_signature name: (property_identifier) @name) @decl
(variable_declarator name: (identifier) @name) @decl
(variable_declarator name: (object_pattern (shorthand_property_identifier_pattern) @name)) @decl
(variable_declarator name: (object_pattern (pair_pattern value: (identifier) @name))) @decl
(variable_declarator name: (object_pattern (rest_pattern (identifier) @name))) @decl
(variable_declarator name: (object_pattern (object_assignment_pattern left: (shorthand_property_identifier_pattern) @name))) @decl
(variable_declarator name: (array_pattern (identifier) @name)) @decl
(variable_declarator name: (array_pattern (rest_pattern (identifier) @name))) @decl
(variable_declarator name: (array_pattern (assignment_pattern left: (identifier) @name))) @decl
(ambient_declaration (function_signature name: (identifier) @name) @decl)
(ambient_declaration (statement_block (function_signature name: (identifier) @name) @decl))
(ambient_declaration (statement_block (export_statement declaration: (function_signature name: (identifier) @name) @decl)))
(internal_module body: (statement_block (function_signature name: (identifier) @name) @decl))
(internal_module body: (statement_block (export_statement declaration: (function_signature name: (identifier) @name) @decl)))
(module body: (statement_block (function_signature name: (identifier) @name) @decl))
(module body: (statement_block (export_statement declaration: (function_signature name: (identifier) @name) @decl)))
"#;

const JS_PATTERNS: &str = r#"
(function_declaration name: (identifier) @name) @decl
(generator_function_declaration name: (identifier) @name) @decl
(class_declaration name: (identifier) @name) @decl
(method_definition name: (property_identifier) @name) @decl
(field_definition property: (property_identifier) @field) @decl
(variable_declarator name: (identifier) @name) @decl
(variable_declarator name: (object_pattern (shorthand_property_identifier_pattern) @name)) @decl
(variable_declarator name: (object_pattern (pair_pattern value: (identifier) @name))) @decl
(variable_declarator name: (object_pattern (rest_pattern (identifier) @name))) @decl
(variable_declarator name: (object_pattern (object_assignment_pattern left: (shorthand_property_identifier_pattern) @name))) @decl
(variable_declarator name: (array_pattern (identifier) @name)) @decl
(variable_declarator name: (array_pattern (rest_pattern (identifier) @name))) @decl
(variable_declarator name: (array_pattern (assignment_pattern left: (identifier) @name))) @decl
"#;

const PYTHON: &str = r#"
(function_definition name: (identifier) @name) @decl
(class_definition name: (identifier) @name) @decl
(module (expression_statement (assignment left: (identifier) @name) @decl))
(class_definition body: (block (expression_statement (assignment left: (identifier) @field) @decl)))
"#;

const GO: &str = r#"
(function_declaration name: (identifier) @name) @decl
(method_declaration name: (field_identifier) @name) @decl
(type_spec name: (type_identifier) @name) @decl
(const_spec name: (identifier) @name) @decl
(var_spec name: (identifier) @name) @decl
(field_declaration name: (field_identifier) @field) @decl
"#;

const RUST: &str = r#"
(function_item name: (identifier) @name) @decl
(function_signature_item name: (identifier) @name) @decl
(struct_item name: (type_identifier) @name) @decl
(enum_item name: (type_identifier) @name) @decl
(trait_item name: (type_identifier) @name) @decl
(type_item name: (type_identifier) @name) @decl
(union_item name: (type_identifier) @name) @decl
(mod_item name: (identifier) @name) @decl
(const_item name: (identifier) @name) @decl
(static_item name: (identifier) @name) @decl
(macro_definition name: (identifier) @name) @decl
(impl_item type: (_) @name) @decl
(field_declaration name: (field_identifier) @field) @decl
(enum_variant name: (identifier) @field) @decl
"#;

const JAVA: &str = r#"
(class_declaration name: (identifier) @name) @decl
(interface_declaration name: (identifier) @name) @decl
(enum_declaration name: (identifier) @name) @decl
(record_declaration name: (identifier) @name) @decl
(annotation_type_declaration name: (identifier) @name) @decl
(method_declaration name: (identifier) @name) @decl
(constructor_declaration name: (identifier) @name) @decl
(field_declaration declarator: (variable_declarator name: (identifier) @field) @decl)
(constant_declaration declarator: (variable_declarator name: (identifier) @field) @decl)
"#;

const CPP: &str = r#"
(function_declarator declarator: (identifier) @name) @decl
(function_declarator declarator: (field_identifier) @name) @decl
(function_declarator declarator: (qualified_identifier name: (identifier) @name)) @decl
(function_declarator declarator: (destructor_name) @name) @decl
(function_declarator declarator: (qualified_identifier name: (destructor_name) @name)) @decl
(class_specifier name: (type_identifier) @name) @decl
(struct_specifier name: (type_identifier) @name) @decl
(enum_specifier name: (type_identifier) @name) @decl
(union_specifier name: (type_identifier) @name body: (_)) @decl
(type_definition declarator: (type_identifier) @name) @decl
(alias_declaration name: (type_identifier) @name) @decl
(namespace_definition name: (namespace_identifier) @name) @decl
(preproc_def name: (identifier) @name) @decl
(preproc_function_def name: (identifier) @name) @decl
(field_declaration declarator: (field_identifier) @field) @decl
(field_declaration declarator: (pointer_declarator declarator: (field_identifier) @field)) @decl
(field_declaration declarator: (reference_declarator (field_identifier) @field)) @decl
(field_declaration declarator: (array_declarator declarator: (field_identifier) @field)) @decl
(field_declaration declarator: (pointer_declarator declarator: (pointer_declarator declarator: (field_identifier) @field))) @decl
(field_declaration declarator: (pointer_declarator declarator: (array_declarator declarator: (field_identifier) @field))) @decl
(field_declaration declarator: (array_declarator declarator: (array_declarator declarator: (field_identifier) @field))) @decl
"#;

const CSHARP: &str = r#"
(class_declaration name: (identifier) @name) @decl
(struct_declaration name: (identifier) @name) @decl
(interface_declaration name: (identifier) @name) @decl
(enum_declaration name: (identifier) @name) @decl
(record_declaration name: (identifier) @name) @decl
(delegate_declaration name: (identifier) @name) @decl
(method_declaration name: (identifier) @name) @decl
(property_declaration name: (identifier) @name) @decl
(constructor_declaration name: (identifier) @name) @decl
(destructor_declaration name: (identifier) @name) @decl
(field_declaration (variable_declaration (variable_declarator name: (identifier) @field) @decl))
(event_field_declaration (variable_declaration (variable_declarator name: (identifier) @field) @decl))
(event_declaration name: (identifier) @name) @decl
"#;

const RUBY: &str = r#"
(method name: [(identifier) (operator) (setter)] @name) @decl
(singleton_method name: [(identifier) (operator) (setter)] @name) @decl
(class name: (constant) @name) @decl
(class name: (scope_resolution name: (constant) @name)) @decl
(module name: (constant) @name) @decl
(module name: (scope_resolution name: (constant) @name)) @decl
(assignment left: (constant) @name) @decl
"#;

const PHP: &str = r#"
(function_definition name: (name) @name) @decl
(method_declaration name: (name) @name) @decl
(class_declaration name: (name) @name) @decl
(interface_declaration name: (name) @name) @decl
(trait_declaration name: (name) @name) @decl
(enum_declaration name: (name) @name) @decl
(const_element (name) @name) @decl
(namespace_definition name: (namespace_name) @name) @decl
(property_element (variable_name) @field) @decl
"#;

const KOTLIN: &str = r#"
(class_declaration (type_identifier) @name) @decl
(object_declaration (type_identifier) @name) @decl
(companion_object (type_identifier) @name) @decl
(function_declaration (simple_identifier) @name) @decl
(property_declaration (variable_declaration (simple_identifier) @field)) @decl
(class_parameter [(binding_pattern_kind) (modifiers)] (simple_identifier) @field) @decl
(class_parameter (binding_pattern_kind) (simple_identifier) @field) @decl
(enum_entry (simple_identifier) @field) @decl
(type_alias (type_identifier) @name) @decl
"#;

const SWIFT: &str = r#"
(class_declaration name: (type_identifier) @name) @decl
(class_declaration name: (user_type (type_identifier) @name)) @decl
(protocol_declaration name: (type_identifier) @name) @decl
(function_declaration name: (simple_identifier) @name) @decl
(init_declaration "init" @name) @decl
(deinit_declaration "deinit" @name) @decl
(subscript_declaration "subscript" @name) @decl
(property_declaration (pattern (simple_identifier) @field)) @decl
(protocol_property_declaration name: (pattern (simple_identifier) @field)) @decl
(protocol_function_declaration name: (simple_identifier) @name) @decl
(enum_entry name: (simple_identifier) @field) @decl
(typealias_declaration name: (type_identifier) @name) @decl
"#;

fn query_source(language: Language) -> &'static str {
    match language {
        Language::TypeScript | Language::Tsx => TS_JS_PATTERNS,
        Language::JavaScript => JS_PATTERNS,
        Language::Python => PYTHON,
        Language::Go => GO,
        Language::Rust => RUST,
        Language::Java => JAVA,
        Language::Cpp => CPP,
        Language::CSharp => CSHARP,
        Language::Ruby => RUBY,
        Language::Php => PHP,
        Language::Kotlin => KOTLIN,
        Language::Swift => SWIFT,
    }
}

fn compile(language: Language) -> Result<(tree_sitter::Language, Query), Stuck> {
    syntax::prepare();
    let name = registry_name(language);
    let known = LanguageRegistry::singleton().language(name).and_then(|config| config.language);
    let known = known.ok_or(Stuck::Unavailable)?;
    let query = Query::new(&known, query_source(language)).map_err(|_: QueryError| Stuck::Unavailable)?;
    Ok((known, query))
}

/// Reads the declarations of a file. `cancel` is set when a newer text has arrived and this reading is no longer
/// wanted.
pub fn read(language: Language, text: &Rope, longest: Duration, cancel: &AtomicBool) -> Result<Outline, Stuck> {
    let deadline = Instant::now() + longest;
    let (grammar, query) = compile(language)?;
    let mut parser = Parser::new();
    parser.set_language(&grammar).map_err(|_| Stuck::Unavailable)?;
    let tree = if language == Language::Cpp {
        let blanks = macro_blanks(text);
        let mut read_input = |offset: usize, _: Point| -> Vec<u8> {
            let end = offset.saturating_add(64 * 1024).min(text.len());
            let mut bytes = Vec::new();
            if offset < end {
                copy_bytes(text, offset..end, &mut bytes);
                let first = blanks.partition_point(|blank| blank.end <= offset);
                for blank in &blanks[first..] {
                    if blank.start >= end {
                        break;
                    }
                    let from = blank.start.max(offset) - offset;
                    let to = blank.end.min(end) - offset;
                    bytes[from..to].fill(b' ');
                }
            }
            bytes
        };
        let mut over = |_: &tree_sitter::ParseState| {
            stop(deadline, cancel).map_or(ControlFlow::Continue(()), |_| ControlFlow::Break(()))
        };
        let options = ParseOptions::new().progress_callback(&mut over);
        parser.parse_with_options(&mut read_input, None, Some(options))
    } else {
        let len = text.len();
        let mut read_input = |offset: usize, _: Point| -> &[u8] {
            if offset >= len {
                return &[];
            }
            let (chunk, start) = text.chunk(offset);
            let from = offset.saturating_sub(start);
            &chunk.as_bytes()[from..]
        };
        let mut over = |_: &tree_sitter::ParseState| {
            stop(deadline, cancel).map_or(ControlFlow::Continue(()), |_| ControlFlow::Break(()))
        };
        let options = ParseOptions::new().progress_callback(&mut over);
        parser.parse_with_options(&mut read_input, None, Some(options))
    };
    if let Some(why) = stop(deadline, cancel) {
        return Err(why);
    }
    let tree = tree.ok_or(Stuck::Unavailable)?;
    let found = collect(language, &query, tree.root_node(), text, deadline, cancel)?;
    Ok(core_outline::build(found, tree.root_node().has_error()))
}

fn stop(deadline: Instant, cancel: &AtomicBool) -> Option<Stuck> {
    if cancel.load(Ordering::Relaxed) {
        Some(Stuck::Cancelled)
    } else if Instant::now() >= deadline {
        Some(Stuck::Timeout)
    } else {
        None
    }
}

fn copy_bytes(rope: &Rope, range: Range<usize>, out: &mut Vec<u8>) {
    let mut at = range.start;
    while at < range.end {
        let (chunk, start) = rope.chunk(at);
        let from = at.saturating_sub(start);
        let take = (chunk.len() - from).min(range.end - at);
        out.extend_from_slice(&chunk.as_bytes()[from..from + take]);
        at += take;
    }
}

fn word_macro(word: &str) -> bool {
    word.len() > 2
        && word.starts_with(|first: char| first.is_ascii_uppercase())
        && word.chars().all(|letter| letter.is_ascii_uppercase() || letter.is_ascii_digit() || letter == '_')
}

/// The byte ranges of C++ macro words that stand in the way of the parser, as blank as the class diagram reads them.
fn macro_blanks(rope: &Rope) -> Vec<Range<usize>> {
    struct Word {
        start: usize,
        end: usize,
        text: String,
        gap_before: bool,
    }
    let mut blanks = Vec::new();
    let mut recent: Vec<Word> = Vec::with_capacity(2);
    let mut current: Option<(usize, usize, String, bool)> = None;
    let mut gap_clean = true;
    let is_word = |letter: char| letter.is_ascii_alphanumeric() || letter == '_';
    let finish = |word: Word, recent: &mut Vec<Word>, blanks: &mut Vec<Range<usize>>| {
        if let [before, middle] = recent.as_slice() {
            let in_head = matches!(before.text.as_str(), "class" | "struct" | "union");
            let is_marked = ["_EXPORT", "_API", "_DLL", "_PUBLIC"].iter().any(|end| middle.text.ends_with(end));
            let is_followed = word.text != "final";
            if middle.gap_before && word.gap_before && is_followed && (in_head || is_marked) && word_macro(&middle.text)
            {
                blanks.push(middle.start..middle.end);
            }
        }
        recent.push(word);
        if recent.len() > 2 {
            recent.remove(0);
        }
    };
    for (at, letter) in rope.char_indices() {
        if is_word(letter) {
            match &mut current {
                Some((_, _, text, _)) => text.push(letter),
                None => current = Some((at, at, letter.to_string(), gap_clean)),
            }
        } else {
            if let Some((start, _, text, gap_before)) = current.take() {
                finish(Word { start, end: at, text, gap_before }, &mut recent, &mut blanks);
                gap_clean = true;
            }
            if letter != ' ' && letter != '\t' {
                gap_clean = false;
            }
        }
    }
    if let Some((start, _, text, gap_before)) = current {
        finish(Word { start, end: rope.len(), text, gap_before }, &mut recent, &mut blanks);
    }
    blanks
}

fn collect(
    language: Language,
    query: &Query,
    root: Node<'_>,
    rope: &Rope,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<Vec<Found>, Stuck> {
    let mut cursor = QueryCursor::new();
    let mut over = |_: &tree_sitter::QueryCursorState| {
        if stop(deadline, cancel).is_some() { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    };
    let options = QueryCursorOptions::new().progress_callback(&mut over);
    let names = query.capture_names();
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let mut matches = cursor.matches_with_options(query, root, |_: Node| std::iter::empty::<&[u8]>(), options);
    while let Some(matched) = matches.next() {
        let mut decl = None;
        let mut captured = Vec::new();
        for capture in matched.captures() {
            let name = names.get(capture.index as usize).copied().unwrap_or_default();
            match name {
                "decl" => decl = Some(capture.node),
                "name" | "field" => captured.push((capture.node, name == "field")),
                _ => {}
            }
        }
        let Some(decl) = decl else { continue };
        for (node, is_field) in captured {
            let range = node.byte_range();
            if !seen.insert((range.start, range.end)) {
                continue;
            }
            let mut name = text_of(rope, node.byte_range());
            if name.is_empty() {
                continue;
            }
            if decl.kind() == "destructor_declaration" && !name.starts_with('~') {
                name = format!("~{name}");
            }
            if decl.kind() == "impl_item" {
                name = format!("impl {name}");
            }
            if language == Language::Swift
                && decl.kind() == "class_declaration"
                && field_text(rope, decl, "declaration_kind").as_deref() == Some("extension")
            {
                name = format!("extension {name}");
            }
            if language == Language::TypeScript || language == Language::Tsx || language == Language::JavaScript {
                if decl.kind() == "variable_declarator" && !include_js_variable(decl, rope) {
                    continue;
                }
                if decl.kind() == "function_signature" && is_overload_signature(decl) {
                    continue;
                }
            }
            let (kind, is_field) = classify(language, decl, is_field, rope);
            let owner = owner(language, decl);
            let position = rope.offset_to_position(node.start_byte());
            let letters = u32::try_from(name.chars().count()).unwrap_or(u32::MAX);
            found.push(Found {
                name,
                kind,
                line: position.line.saturating_add(1),
                letter: position.character,
                letters,
                span: owner.byte_range(),
                at: node.start_byte(),
                is_field,
            });
        }
    }
    drop(matches);
    if let Some(why) = stop(deadline, cancel) {
        return Err(why);
    }
    Ok(found)
}

fn text_of(rope: &Rope, range: Range<usize>) -> String {
    if range.end > rope.len() {
        return String::new();
    }
    rope.slice(range).to_string()
}

fn node_text(rope: &Rope, node: Node<'_>) -> String {
    text_of(rope, node.byte_range())
}

fn field_text(rope: &Rope, node: Node<'_>, field: &str) -> Option<String> {
    let child = node.child_by_field_name(field)?;
    Some(node_text(rope, child))
}

fn ancestor<'tree>(node: Node<'tree>, kinds: &[&str]) -> Option<Node<'tree>> {
    let mut here = node.parent();
    while let Some(parent) = here {
        if kinds.contains(&parent.kind()) {
            return Some(parent);
        }
        here = parent.parent();
    }
    None
}

fn inside_body(node: Node<'_>) -> bool {
    let mut here = node.parent();
    while let Some(parent) = here {
        if matches!(parent.kind(), "class_body" | "enum_class_body" | "protocol_body" | "field_declaration_list") {
            return true;
        }
        if matches!(
            parent.kind(),
            "function_body" | "function_definition" | "source_file" | "program" | "translation_unit"
        ) {
            return false;
        }
        here = parent.parent();
    }
    false
}

fn classify(language: Language, decl: Node<'_>, is_field: bool, rope: &Rope) -> (Kind, bool) {
    if is_field {
        let kind = match language {
            Language::Kotlin if decl.kind() == "enum_entry" => Kind::Constant,
            Language::Rust if decl.kind() == "enum_variant" => Kind::Constant,
            Language::Swift if decl.kind() == "enum_entry" => Kind::Constant,
            _ => Kind::Property,
        };
        return (kind, true);
    }
    let kind = match language {
        Language::TypeScript | Language::Tsx | Language::JavaScript => classify_script(decl, rope),
        Language::Python => classify_python(decl),
        Language::Go => classify_go(decl),
        Language::Rust => classify_rust(decl),
        Language::Java => classify_java(decl),
        Language::Cpp => classify_cpp(decl),
        Language::CSharp => classify_csharp(decl),
        Language::Ruby => classify_ruby(decl),
        Language::Php => classify_php(decl),
        Language::Kotlin => classify_kotlin(decl, rope),
        Language::Swift => classify_swift(decl, rope),
    };
    (kind, false)
}

fn classify_script(decl: Node<'_>, rope: &Rope) -> Kind {
    match decl.kind() {
        "function_declaration" | "generator_function_declaration" | "function_signature" => Kind::Function,
        "class_declaration" | "abstract_class_declaration" => Kind::Class,
        "interface_declaration" => Kind::Interface,
        "enum_declaration" => Kind::Enum,
        "type_alias_declaration" => Kind::Type,
        "internal_module" | "module" => Kind::Module,
        "method_definition" | "abstract_method_signature" | "method_signature" => Kind::Method,
        "public_field_definition" | "field_definition" | "property_signature" => Kind::Property,
        "variable_declarator" => match decl.child_by_field_name("value").map(|value| value.kind()) {
            Some("arrow_function" | "function_expression" | "function" | "generator_function") => Kind::Function,
            Some("class" | "class_expression") => Kind::Class,
            _ => {
                let is_const = decl.parent().is_some_and(|parent| {
                    parent.kind() == "lexical_declaration" && node_text(rope, parent).trim_start().starts_with("const")
                });
                if is_const { Kind::Constant } else { Kind::Variable }
            }
        },
        _ => Kind::Variable,
    }
}

fn include_js_variable(decl: Node<'_>, rope: &Rope) -> bool {
    if let Some(value) = decl.child_by_field_name("value") {
        let kind = value.kind();
        if kind.contains("function") || kind.contains("arrow") || kind.contains("class") {
            return true;
        }
    }
    let Some(statement) = decl.parent() else { return false };
    let _ = rope;
    let Some(scope) = statement.parent() else { return false };
    matches!(scope.kind(), "program" | "export_statement" | "module" | "internal_module" | "ambient_declaration")
        || scope.kind() == "statement_block"
            && scope
                .parent()
                .is_some_and(|parent| matches!(parent.kind(), "internal_module" | "module" | "ambient_declaration"))
}

fn is_overload_signature(decl: Node<'_>) -> bool {
    decl.kind() == "function_signature" && ancestor(decl, &["ambient_declaration"]).is_none()
}

fn classify_python(decl: Node<'_>) -> Kind {
    match decl.kind() {
        "class_definition" => Kind::Class,
        "function_definition" => {
            let body = if decl.parent().is_some_and(|parent| parent.kind() == "decorated_definition") {
                decl.parent().and_then(|parent| parent.parent())
            } else {
                decl.parent()
            };
            if body.is_some_and(|block| {
                block.kind() == "block" && block.parent().is_some_and(|parent| parent.kind() == "class_definition")
            }) {
                Kind::Method
            } else {
                Kind::Function
            }
        }
        "assignment" => {
            let in_class = decl.parent().is_some_and(|statement| {
                statement.kind() == "expression_statement"
                    && statement.parent().is_some_and(|block| {
                        block.kind() == "block"
                            && block.parent().is_some_and(|parent| parent.kind() == "class_definition")
                    })
            });
            if in_class { Kind::Property } else { Kind::Constant }
        }
        _ => Kind::Variable,
    }
}

fn classify_go(decl: Node<'_>) -> Kind {
    match decl.kind() {
        "function_declaration" => Kind::Function,
        "method_declaration" => Kind::Method,
        "const_spec" => Kind::Constant,
        "var_spec" => Kind::Variable,
        "type_spec" => match decl.child_by_field_name("type").map(|of| of.kind()) {
            Some("struct_type") => Kind::Struct,
            Some("interface_type") => Kind::Interface,
            _ => Kind::Type,
        },
        _ => Kind::Variable,
    }
}

fn classify_rust(decl: Node<'_>) -> Kind {
    match decl.kind() {
        "function_item" | "function_signature_item" => {
            if ancestor(decl, &["impl_item", "trait_item"]).is_some() && ancestor(decl, &["function_item"]).is_none() {
                Kind::Method
            } else {
                Kind::Function
            }
        }
        "struct_item" | "union_item" => Kind::Struct,
        "enum_item" => Kind::Enum,
        "trait_item" => Kind::Interface,
        "type_item" => Kind::Type,
        "mod_item" => Kind::Module,
        "impl_item" => Kind::Module,
        "const_item" | "static_item" | "macro_definition" => Kind::Constant,
        _ => Kind::Variable,
    }
}

fn classify_java(decl: Node<'_>) -> Kind {
    match decl.kind() {
        "class_declaration" => Kind::Class,
        "interface_declaration" | "annotation_type_declaration" => Kind::Interface,
        "enum_declaration" => Kind::Enum,
        "record_declaration" => Kind::Struct,
        "method_declaration" | "constructor_declaration" => Kind::Method,
        _ => Kind::Variable,
    }
}

fn classify_cpp(decl: Node<'_>) -> Kind {
    match decl.kind() {
        "function_declarator" => {
            const WRAPPERS: &[&str] = &[
                "declaration",
                "field_declaration",
                "function_definition",
                "pointer_declarator",
                "reference_declarator",
                "template_declaration",
                "preproc_if",
                "preproc_ifdef",
                "preproc_else",
                "preproc_elif",
                "preproc_elifdef",
            ];
            let mut container = decl.parent();
            while let Some(node) = container {
                if !WRAPPERS.contains(&node.kind()) {
                    break;
                }
                container = node.parent();
            }
            if container.is_some_and(|node| {
                node.kind() == "field_declaration_list"
                    && node.parent().is_some_and(|parent| {
                        matches!(parent.kind(), "class_specifier" | "struct_specifier" | "union_specifier")
                    })
            }) {
                Kind::Method
            } else {
                Kind::Function
            }
        }
        "class_specifier" => Kind::Class,
        "struct_specifier" | "union_specifier" => Kind::Struct,
        "enum_specifier" => Kind::Enum,
        "namespace_definition" => Kind::Module,
        "type_definition" | "alias_declaration" => Kind::Type,
        "preproc_def" | "preproc_function_def" => Kind::Constant,
        _ => Kind::Variable,
    }
}

fn classify_csharp(decl: Node<'_>) -> Kind {
    match decl.kind() {
        "class_declaration" => Kind::Class,
        "struct_declaration" | "record_declaration" => Kind::Struct,
        "interface_declaration" => Kind::Interface,
        "enum_declaration" => Kind::Enum,
        "delegate_declaration" => Kind::Type,
        "method_declaration" | "constructor_declaration" | "destructor_declaration" => Kind::Method,
        "property_declaration" | "event_declaration" => Kind::Property,
        _ => Kind::Variable,
    }
}

fn classify_ruby(decl: Node<'_>) -> Kind {
    match decl.kind() {
        "class" => Kind::Class,
        "module" => Kind::Module,
        "method" | "singleton_method" => Kind::Method,
        "assignment" => Kind::Constant,
        _ => Kind::Variable,
    }
}

fn classify_php(decl: Node<'_>) -> Kind {
    match decl.kind() {
        "class_declaration" => Kind::Class,
        "interface_declaration" => Kind::Interface,
        "trait_declaration" => Kind::Module,
        "enum_declaration" => Kind::Enum,
        "function_definition" | "method_declaration" => Kind::Method,
        "const_element" => Kind::Constant,
        "namespace_definition" => Kind::Module,
        _ => Kind::Variable,
    }
}

fn classify_kotlin(decl: Node<'_>, rope: &Rope) -> Kind {
    match decl.kind() {
        "class_declaration" => {
            let head = node_text(rope, decl);
            let head = head.split('{').next().unwrap_or(&head);
            let head = head.split('(').next().unwrap_or(head);
            if head.contains("interface") {
                Kind::Interface
            } else if head.contains("enum") {
                Kind::Enum
            } else if head.contains("data") {
                Kind::Struct
            } else {
                Kind::Class
            }
        }
        "object_declaration" | "companion_object" => Kind::Class,
        "function_declaration" => {
            if inside_body(decl) {
                Kind::Method
            } else {
                Kind::Function
            }
        }
        "property_declaration" => {
            if ancestor(decl, &["class_body", "enum_class_body"]).is_some() {
                Kind::Property
            } else {
                let binding = decl.child_by_field_name("binding_pattern_kind");
                let is_val = binding
                    .map(|binding| node_text(rope, binding))
                    .is_some_and(|text| text.trim() == "val" || node_text(rope, decl).contains("const val"));
                if is_val { Kind::Constant } else { Kind::Variable }
            }
        }
        "type_alias" => Kind::Type,
        _ => Kind::Variable,
    }
}

fn classify_swift(decl: Node<'_>, rope: &Rope) -> Kind {
    match decl.kind() {
        "class_declaration" => match field_text(rope, decl, "declaration_kind").as_deref() {
            Some("struct") => Kind::Struct,
            Some("enum") => Kind::Enum,
            Some("extension") => Kind::Module,
            _ => Kind::Class,
        },
        "protocol_declaration" => Kind::Interface,
        "function_declaration"
        | "protocol_function_declaration"
        | "init_declaration"
        | "deinit_declaration"
        | "subscript_declaration" => {
            if inside_body(decl) {
                Kind::Method
            } else {
                Kind::Function
            }
        }
        "property_declaration" | "protocol_property_declaration" => {
            if inside_body(decl) {
                Kind::Property
            } else if node_text(rope, decl).trim_start().starts_with("let") {
                Kind::Constant
            } else {
                Kind::Variable
            }
        }
        "typealias_declaration" => Kind::Type,
        _ => Kind::Variable,
    }
}

fn owner(language: Language, decl: Node<'_>) -> Node<'_> {
    if language == Language::Cpp && decl.kind() == "function_declarator" {
        let mut current = decl;
        while let Some(parent) = current.parent() {
            if matches!(parent.kind(), "function_definition" | "field_declaration" | "declaration") {
                current = parent;
                if let Some(template) = current.parent().filter(|parent| parent.kind() == "template_declaration") {
                    current = template;
                }
                break;
            }
            if parent.kind() == "template_declaration" {
                current = parent;
                break;
            }
            current = parent;
        }
        return current;
    }
    decl
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn outline_of(path: &str, code: &str) -> Outline {
        let language = Language::of(std::path::Path::new(path)).expect("a listed language");
        let cancel = AtomicBool::new(false);
        read(language, &Rope::from(code), Duration::from_secs(10), &cancel).expect("an outline")
    }

    fn names(outline: &Outline) -> Vec<String> {
        outline
            .symbols
            .iter()
            .map(|symbol| format!("{}{}:{:?}", " ".repeat(symbol.depth as usize), symbol.name, symbol.kind))
            .collect()
    }

    #[test]
    fn given_rust_file_when_reading_then_types_impl_methods_and_fields_are_nested() {
        // Given
        let code =
            "struct Order {\n    id: u64,\n}\nimpl Order {\n    fn total(&self) -> u64 { self.id }\n}\nfn save() {}\n";

        // When
        let outline = outline_of("src/order.rs", code);

        // Then
        assert_eq!(
            names(&outline),
            ["Order:Struct", " id:Property", "impl Order:Module", " total:Method", "save:Function"]
        );
    }

    #[test]
    fn given_go_file_when_reading_then_struct_fields_and_methods_are_found() {
        // Given
        let code =
            "package p\ntype Order struct {\n  ID int\n  total int\n}\nfunc (o *Order) Save() {}\nfunc helper() {}\n";

        // When
        let outline = outline_of("order.go", code);

        // Then
        assert_eq!(
            names(&outline),
            ["Order:Struct", " ID:Property", " total:Property", "Save:Method", "helper:Function"]
        );
    }

    #[test]
    fn given_python_file_when_reading_then_class_methods_and_fields_are_nested() {
        // Given
        let code = "class Repo:\n    name = 'x'\n    def save(self):\n        pass\ndef helper():\n    pass\n";

        // When
        let outline = outline_of("repo.py", code);

        // Then
        assert_eq!(names(&outline), ["Repo:Class", " name:Property", " save:Method", "helper:Function"]);
    }

    #[test]
    fn given_java_file_when_reading_then_nested_types_fields_and_methods_are_found() {
        // Given
        let code = "public class Repo {\n  private int count = 0;\n  public Repo() {}\n  public void save() {}\n  record Point(int x, int y) {}\n}\n";

        // When
        let outline = outline_of("Repo.java", code);

        // Then
        assert_eq!(names(&outline), ["Repo:Class", " count:Property", " Repo:Method", " save:Method", " Point:Struct"]);
    }

    #[test]
    fn given_csharp_file_when_reading_then_fields_properties_and_methods_are_found() {
        // Given
        let code = "public class Store {\n  private string name;\n  public event EventHandler Changed;\n  public void Save() {}\n  ~Store() {}\n}\n";

        // When
        let outline = outline_of("Store.cs", code);

        // Then
        assert_eq!(
            names(&outline),
            ["Store:Class", " name:Property", " Changed:Property", " Save:Method", " ~Store:Method"]
        );
    }

    #[test]
    fn given_typescript_file_when_reading_then_nested_interface_and_arrow_function_are_found() {
        // Given
        let code = "export interface Config { id: string }\nexport const runTask = () => { const local = 1; return local }\nexport const MAX = 10;\n";

        // When
        let outline = outline_of("app.ts", code);

        // Then
        assert_eq!(names(&outline), ["Config:Interface", " id:Property", "runTask:Function", "MAX:Constant"]);
    }

    #[test]
    fn given_tsx_file_when_reading_then_components_are_functions() {
        // Given
        let code = "export function Card() { return <div /> }\nexport const Badge = () => <span />;\n";

        // When
        let outline = outline_of("card.tsx", code);

        // Then
        assert_eq!(names(&outline), ["Card:Function", "Badge:Function"]);
    }

    #[test]
    fn given_javascript_file_when_reading_then_class_methods_and_arrow_function_are_found() {
        // Given
        let code = "class Store { load() {} }\nconst save = () => 1;\nfunction boot() { const local = 2; }\n";

        // When
        let outline = outline_of("store.js", code);

        // Then
        assert_eq!(names(&outline), ["Store:Class", " load:Method", "save:Function", "boot:Function"]);
    }

    #[test]
    fn given_kotlin_file_when_reading_then_class_methods_properties_and_objects_are_found() {
        // Given
        let code = "class Login(val name: String) {\n    val count = 1\n    fun redirect() {}\n}\nobject Routes {\n    fun path() {}\n}\nfun helper() {}\n";

        // When
        let outline = outline_of("Login.kt", code);

        // Then
        assert_eq!(
            names(&outline),
            [
                "Login:Class",
                " name:Property",
                " count:Property",
                " redirect:Method",
                "Routes:Class",
                " path:Method",
                "helper:Function"
            ]
        );
    }

    #[test]
    fn given_swift_file_when_reading_then_extension_methods_are_found() {
        // Given
        let code = "struct Order {\n    let id: Int\n    func total() -> Int { id }\n}\nextension Order {\n    func save() {}\n}\n";

        // When
        let outline = outline_of("Order.swift", code);

        // Then
        assert_eq!(
            names(&outline),
            ["Order:Struct", " id:Property", " total:Method", "extension Order:Module", " save:Method"]
        );
    }

    #[test]
    fn given_php_file_when_reading_then_class_fields_constants_and_methods_are_found() {
        // Given
        let code = "<?php\nnamespace App\\Shop;\nclass Repo {\n  public string $name;\n  public const LIMIT = 1;\n  public function find() {}\n}\n";

        // When
        let outline = outline_of("Repo.php", code);

        // Then
        assert_eq!(
            names(&outline),
            ["App\\Shop:Module", "Repo:Class", " $name:Property", " LIMIT:Constant", " find:Method"]
        );
    }

    #[test]
    fn given_ruby_file_when_reading_then_reopened_classes_and_methods_are_found() {
        // Given
        let code = "class Client\n  def fetch\n  end\nend\nclass Client\n  def save\n  end\nend\n";

        // When
        let outline = outline_of("client.rb", code);

        // Then
        assert_eq!(names(&outline), ["Client:Class", " fetch:Method", "Client:Class", " save:Method"]);
    }

    #[test]
    fn given_cpp_file_when_reading_then_macros_and_out_of_line_methods_are_read() {
        // Given
        let code = "class API Order {\n  int count;\n  void draw();\n};\nvoid Order::draw() {}\n";

        // When
        let outline = outline_of("order.h", code);

        // Then
        assert_eq!(names(&outline), ["Order:Class", " count:Property", " draw:Method", "draw:Function"]);
    }

    #[test]
    fn given_missing_brace_when_reading_then_what_was_read_is_still_shown() {
        // Given
        let code = "fn broken() {\n    let x = 1;\nfn next() {}\n";

        // When
        let outline = outline_of("broken.rs", code);

        // Then
        assert!(outline.symbols.iter().any(|symbol| symbol.name == "next"));
        assert!(outline.has_errors);
    }

    #[test]
    fn given_hangul_and_emoji_before_names_when_reading_then_lines_and_letters_are_counted_for_people() {
        // Given
        let code = "const one = \"\u{d55c}\u{ae00}\u{1f600}\"; function after() {}\nclass \u{d55c}\u{ae00} { void \u{c774}\u{b984}() {} }\n";

        // When
        let outline = outline_of("a.js", code);

        // Then
        assert_eq!(
            outline.symbols.iter().map(|s| (s.name.as_str(), s.line, s.letter, s.letters)).collect::<Vec<_>>(),
            [("one", 1, 6, 3), ("after", 1, 28, 5), ("\u{d55c}\u{ae00}", 2, 6, 2), ("\u{c774}\u{b984}", 2, 16, 2),]
        );
    }

    #[test]
    fn given_crlf_text_when_reading_then_lines_and_columns_are_right() {
        // Given
        let code = "class A {\r\n  void run() {}\r\n}\r\n";

        // When
        let outline = outline_of("A.java", code);

        // Then
        assert_eq!(
            outline.symbols.iter().map(|s| (s.name.as_str(), s.line, s.letter)).collect::<Vec<_>>(),
            [("A", 1, 6), ("run", 2, 7)]
        );
    }

    #[rstest]
    #[case::yaml_in_ruby("a.rb", format!("print(<<{0}, 1)\n{0}\n", "A".repeat(300)))]
    #[case::kotlin_strings("a.kt", format!("class A {{ val s = \"{}\"; fun run() {{}} }}", "\"${".repeat(2_000)))]
    fn given_text_that_ends_a_plain_parser_when_reading_then_it_returns(#[case] path: &str, #[case] code: String) {
        // Given
        let language = Language::of(std::path::Path::new(path)).unwrap();
        let cancel = AtomicBool::new(false);

        // When
        let result = read(language, &Rope::from(code), Duration::from_secs(10), &cancel);

        // Then
        assert!(result.is_ok());
    }

    #[test]
    fn given_deeply_nested_functions_when_reading_then_it_does_not_overflow() {
        // Given
        let code = format!("{}fn inner() {{}}{}", "function outer() {".repeat(800), "}".repeat(800));

        // When
        let outline = outline_of("deep.js", &code);

        // Then
        assert!(outline.symbols.len() >= 500);
    }

    #[test]
    fn given_text_that_takes_too_long_when_reading_then_it_reports_the_time_limit() {
        // Given
        let code = format!("{}fn x() {{}}", "(".repeat(1_000_000));
        let language = Language::Rust;
        let cancel = AtomicBool::new(false);

        // When
        let result = read(language, &Rope::from(code), Duration::ZERO, &cancel);

        // Then
        assert_eq!(result, Err(Stuck::Timeout));
    }
}
