//! The declarations of a file, read with tree-sitter without a language server.
//!
//! The editor keeps its own syntax tree inside the library and does not hand it out. This module reads the text again
//! with a parser of its own, on another thread, using the guarded grammars of [`crate::syntax`].

use std::collections::{HashMap, HashSet};
use std::ops::{ControlFlow, Range};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gpui_component::highlighter::LanguageRegistry;
use gpui_component::{Rope, RopeExt};
use kw_core::outline::{self as core_outline, Found, Kind, Language, Outline};
use tree_sitter::{
    Node, ParseOptions, Parser, Point, Query, QueryCursor, QueryCursorOptions, QueryError, StreamingIterator, Tree,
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
(function_expression name: (identifier) @name) @decl
(generator_function_declaration name: (identifier) @name) @decl
(class_declaration name: [(type_identifier) (identifier)] @name) @decl
(abstract_class_declaration name: (type_identifier) @name) @decl
(interface_declaration name: (type_identifier) @name) @decl
(type_alias_declaration name: (type_identifier) @name) @decl
(enum_declaration name: (identifier) @name) @decl
(internal_module name: [(identifier) (string) (nested_identifier)] @name) @decl
(module name: [(identifier) (string) (nested_identifier)] @name) @decl
(function_signature name: (identifier) @name) @decl
(method_definition name: [(property_identifier) (private_property_identifier) (computed_property_name) (string) (number)] @name) @decl
(abstract_method_signature name: [(property_identifier) (private_property_identifier) (computed_property_name) (string) (number)] @name) @decl
(public_field_definition name: [(property_identifier) (private_property_identifier) (computed_property_name) (string) (number)] @field) @decl
(property_signature name: [(property_identifier) (private_property_identifier) (computed_property_name) (string) (number)] @field) @decl
(method_signature name: [(property_identifier) (private_property_identifier) (computed_property_name) (string) (number)] @name) @decl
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
(function_expression name: (identifier) @name) @decl
(generator_function_declaration name: (identifier) @name) @decl
(class_declaration name: (identifier) @name) @decl
(method_definition name: [(property_identifier) (private_property_identifier) (computed_property_name) (string) (number)] @name) @decl
(field_definition property: [(property_identifier) (private_property_identifier) (computed_property_name) (string) (number)] @field) @decl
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
(module (expression_statement (assignment) @py))
(class_definition body: (block (expression_statement (assignment) @py_field)))
"#;

const GO: &str = r#"
(function_declaration name: (identifier) @name) @decl
(method_declaration name: (field_identifier) @name) @decl
(type_spec name: (type_identifier) @name) @decl
(const_spec (identifier) @name) @decl
(var_spec (identifier) @name) @decl
(type_spec type: (struct_type (field_declaration_list (field_declaration name: (field_identifier) @field) @decl)))
(method_elem name: (field_identifier) @name) @decl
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
(class_specifier name: (type_identifier) @name body: (_)) @decl
(struct_specifier name: (type_identifier) @name body: (_)) @decl
(enum_specifier name: (type_identifier) @name body: (_)) @decl
(union_specifier name: (type_identifier) @name body: (_)) @decl
(declaration declarator: (identifier) @name) @decl
(declaration declarator: (init_declarator declarator: (identifier) @name)) @decl
(declaration declarator: (init_declarator declarator: (pointer_declarator declarator: (identifier) @name))) @decl
(declaration declarator: (init_declarator declarator: (array_declarator declarator: (identifier) @name))) @decl
(declaration declarator: (init_declarator declarator: (reference_declarator (identifier) @name))) @decl
(declaration declarator: (pointer_declarator declarator: (identifier) @name)) @decl
(declaration declarator: (pointer_declarator declarator: (pointer_declarator declarator: (identifier) @name))) @decl
(declaration declarator: (pointer_declarator declarator: (array_declarator declarator: (identifier) @name))) @decl
(declaration declarator: (array_declarator declarator: (identifier) @name)) @decl
(declaration declarator: (array_declarator declarator: (array_declarator declarator: (identifier) @name))) @decl
(declaration declarator: (reference_declarator (identifier) @name)) @decl
(declaration declarator: (pointer_declarator declarator: (reference_declarator (identifier) @name))) @decl
(declaration declarator: (reference_declarator (pointer_declarator declarator: (identifier) @name))) @decl
(declaration declarator: (init_declarator declarator: (pointer_declarator declarator: (reference_declarator (identifier) @name)))) @decl
(declaration declarator: (init_declarator declarator: (reference_declarator (pointer_declarator declarator: (identifier) @name)))) @decl
(declaration declarator: (init_declarator declarator: (attributed_declarator (identifier) @name))) @decl
(declaration declarator: (attributed_declarator (identifier) @name)) @decl
(declaration declarator: (init_declarator declarator: (structured_binding_declarator (identifier) @name))) @decl
(declaration declarator: (function_declarator declarator: (parenthesized_declarator (pointer_declarator declarator: (identifier) @name)))) @decl
(declaration declarator: (function_declarator declarator: (parenthesized_declarator (pointer_declarator declarator: (array_declarator declarator: (identifier) @name))))) @decl
(declaration declarator: (init_declarator declarator: (function_declarator declarator: (parenthesized_declarator (pointer_declarator declarator: (identifier) @name))))) @decl
(type_definition declarator: (function_declarator declarator: (parenthesized_declarator (pointer_declarator declarator: (type_identifier) @name)))) @decl
(type_definition declarator: (function_declarator declarator: (parenthesized_declarator (pointer_declarator declarator: (array_declarator declarator: (type_identifier) @name))))) @decl
(type_definition declarator: (function_declarator declarator: (type_identifier) @name)) @decl
(declaration declarator: (qualified_identifier scope: (namespace_identifier) name: (pointer_type_declarator declarator: (type_identifier) @name))) @decl
(operator_cast) @decl
(function_declarator declarator: (operator_name) @name) @decl
(function_declarator declarator: (qualified_identifier name: (operator_name) @name)) @decl
(type_definition declarator: (type_identifier) @name) @decl
(type_definition declarator: (pointer_declarator declarator: (type_identifier) @name)) @decl
(type_definition declarator: (array_declarator declarator: (type_identifier) @name)) @decl
(alias_declaration name: (type_identifier) @name) @decl
(namespace_definition name: (namespace_identifier) @name) @decl
(namespace_definition name: (nested_namespace_specifier) @name) @decl
(preproc_def name: (identifier) @name) @decl
(preproc_function_def name: (identifier) @name) @decl
(field_declaration declarator: (field_identifier) @field) @decl
(field_declaration declarator: (pointer_declarator declarator: (field_identifier) @field)) @decl
(field_declaration declarator: (reference_declarator (field_identifier) @field)) @decl
(field_declaration declarator: (array_declarator declarator: (field_identifier) @field)) @decl
(field_declaration declarator: (pointer_declarator declarator: (pointer_declarator declarator: (field_identifier) @field))) @decl
(field_declaration declarator: (pointer_declarator declarator: (array_declarator declarator: (field_identifier) @field))) @decl
(field_declaration declarator: (array_declarator declarator: (array_declarator declarator: (field_identifier) @field))) @decl
(field_declaration declarator: (function_declarator declarator: (parenthesized_declarator (pointer_declarator declarator: (field_identifier) @field)))) @decl
(field_declaration declarator: (function_declarator declarator: (parenthesized_declarator (pointer_declarator declarator: (array_declarator declarator: (field_identifier) @field))))) @decl
(field_declaration (ERROR) (bitfield_clause (pointer_expression argument: (subscript_expression argument: (identifier) @field)))) @decl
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
(class name: (scope_resolution) @name) @decl
(module name: (constant) @name) @decl
(module name: (scope_resolution) @name) @decl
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
(companion_object) @decl
(function_declaration (simple_identifier) @name) @decl
(property_declaration (variable_declaration (simple_identifier) @field)) @decl
(class_parameter (binding_pattern_kind) (simple_identifier) @field) @decl
(class_parameter (modifiers) (binding_pattern_kind) (simple_identifier) @field) @decl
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

/// How long one file may take to read before the outline says why it has none.
const PATIENCE: Duration = Duration::from_secs(5);

/// When a reading has to stop, and why.
struct Limit<'a> {
    deadline: Instant,
    cancel: &'a dyn Fn() -> bool,
}

impl Limit<'_> {
    fn reason(&self) -> Option<Stuck> {
        if (self.cancel)() {
            Some(Stuck::Cancelled)
        } else if Instant::now() >= self.deadline {
            Some(Stuck::Timeout)
        } else {
            None
        }
    }
}

/// One change of the text, as the editor reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edit {
    start_byte: usize,
    old_end_byte: usize,
    new_end_byte: usize,
    start_position: Point,
    old_end_position: Point,
    new_end_position: Point,
}

impl Edit {
    /// Converts an edit of the editor into one that tree-sitter can apply to its tree.
    pub fn from_input(edit: &gpui_component::input::InputEdit) -> Self {
        let point = |point: gpui_component::input::Point| Point::new(point.row, point.column);
        Self {
            start_byte: edit.start_byte,
            old_end_byte: edit.old_end_byte,
            new_end_byte: edit.new_end_byte,
            start_position: point(edit.start_position),
            old_end_position: point(edit.old_end_position),
            new_end_position: point(edit.new_end_position),
        }
    }

    fn as_tree_sitter(&self) -> tree_sitter::InputEdit {
        tree_sitter::InputEdit {
            start_byte: self.start_byte,
            old_end_byte: self.old_end_byte,
            new_end_byte: self.new_end_byte,
            start_position: self.start_position,
            old_end_position: self.old_end_position,
            new_end_position: self.new_end_position,
        }
    }
}

/// What a reading has to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Done { version: u64, outline: Outline },
    Stopped { version: u64, why: Stuck },
}

struct Feed {
    state: Mutex<State>,
    wake: Condvar,
    latest: AtomicU64,
    closed: AtomicBool,
}

struct State {
    revision: u64,
    text: Rope,
    edits: Vec<(u64, Vec<Edit>)>,
    /// Too many edits have collected while the parser was busy; the next reading starts from the whole text.
    reset: bool,
}

/// Reads one file in the background. A newer text stops the reading in progress and takes its place.
pub struct OutlineReader {
    feed: Arc<Feed>,
    answers: async_channel::Receiver<Answer>,
    thread: Option<JoinHandle<()>>,
    #[cfg(test)]
    parsing: Arc<AtomicBool>,
}

impl OutlineReader {
    pub fn start(language: Language, text: Rope) -> Self {
        Self::start_within(language, text, PATIENCE)
    }

    fn start_within(language: Language, text: Rope, patience: Duration) -> Self {
        let (sender, answers) = async_channel::unbounded();
        let feed = Arc::new(Feed {
            state: Mutex::new(State { revision: 0, text, edits: Vec::new(), reset: false }),
            wake: Condvar::new(),
            latest: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        });
        #[cfg(test)]
        let parsing = Arc::new(AtomicBool::new(false));
        let own = feed.clone();
        let worker_sender = sender.clone();
        #[cfg(test)]
        let own_parsing = parsing.clone();
        let thread = std::thread::Builder::new().name("outline".to_owned()).spawn(move || {
            work(
                own,
                worker_sender,
                language,
                patience,
                #[cfg(test)]
                own_parsing,
            );
        });
        let thread = match thread {
            Ok(thread) => Some(thread),
            Err(_) => {
                let _ = sender.try_send(Answer::Stopped { version: 0, why: Stuck::Unavailable });
                None
            }
        };
        Self {
            feed,
            answers,
            thread,
            #[cfg(test)]
            parsing,
        }
    }

    /// A copy of the stream of answers. Several may listen, and each gets every answer.
    pub fn answers(&self) -> async_channel::Receiver<Answer> {
        self.answers.clone()
    }

    /// The text changed. The edits are those since the last call, and the text is the whole new one.
    pub fn changed(&self, edits: Vec<Edit>, text: Rope) {
        let mut state = self.feed.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.revision = state.revision.saturating_add(1);
        let revision = state.revision;
        if state.edits.len() >= 4096 {
            state.edits.clear();
            state.reset = true;
        }
        state.edits.push((revision, edits));
        state.text = text;
        self.feed.latest.store(revision, Ordering::Relaxed);
        self.feed.wake.notify_all();
    }

    /// The reading in progress, for a test that wants to change the text while it runs.
    #[cfg(test)]
    fn is_parsing(&self) -> bool {
        self.parsing.load(Ordering::Relaxed)
    }
}

impl Drop for OutlineReader {
    fn drop(&mut self) {
        // Take the lock so a worker that is about to wait cannot miss the closing.
        let _state = self.feed.state.lock().unwrap_or_else(PoisonError::into_inner);
        self.feed.closed.store(true, Ordering::Relaxed);
        self.feed.wake.notify_all();
        drop(_state);
        if let Some(thread) = self.thread.take() {
            if thread.is_finished() {
                let _ = thread.join();
            } else {
                // Waiting for a parse here would hold up the window; let a helper wait for it to stop.
                let _ = std::thread::Builder::new().name("outline-end".to_owned()).spawn(move || {
                    let _ = thread.join();
                });
            }
        }
    }
}

fn work(
    feed: Arc<Feed>,
    sender: async_channel::Sender<Answer>,
    language: Language,
    patience: Duration,
    #[cfg(test)] parsing: Arc<AtomicBool>,
) {
    let (grammar, query) = match compile(language) {
        Ok(compiled) => compiled,
        Err(why) => {
            // Without a grammar there is nothing to parse, and later edits cannot change that.
            // The receiver may be gone already.
            let _ = sender.send_blocking(Answer::Stopped { version: 0, why });
            return;
        }
    };
    let mut parser = Parser::new();
    if parser.set_language(&grammar).is_err() {
        let _ = sender.send_blocking(Answer::Stopped { version: 0, why: Stuck::Unavailable });
        return;
    }
    let mut base: Option<(u64, Tree)> = None;
    let mut last_started: Option<u64> = None;
    loop {
        let (target, text, edits, reset) = {
            let mut state = feed.state.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if feed.closed.load(Ordering::Relaxed) {
                    return;
                }
                if last_started != Some(state.revision) {
                    let target = state.revision;
                    let text = state.text.clone();
                    let reset = state.reset;
                    let edits = match &base {
                        Some((base_revision, _)) if !reset && *base_revision < target => {
                            let mut all = Vec::new();
                            let mut expected = *base_revision + 1;
                            let mut ok = true;
                            for (revision, batch) in &state.edits {
                                if *revision <= *base_revision {
                                    continue;
                                }
                                if *revision > target {
                                    break;
                                }
                                if *revision != expected || batch.is_empty() {
                                    ok = false;
                                    break;
                                }
                                all.extend_from_slice(batch);
                                expected += 1;
                            }
                            (expected == target + 1 && ok).then_some(all)
                        }
                        _ => None,
                    };
                    break (target, text, edits, reset);
                }
                state = feed.wake.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        };
        last_started = Some(target);
        let deadline = Instant::now() + patience;
        let latest = &feed.latest;
        let closed = &feed.closed;
        let cancel = || closed.load(Ordering::Relaxed) || latest.load(Ordering::Relaxed) != target;
        let limit = Limit { deadline, cancel: &cancel };
        #[cfg(test)]
        parsing.store(true, Ordering::Relaxed);
        let tree = match (base.as_ref(), edits) {
            (Some((_, old)), Some(edits)) => {
                let mut edited = old.clone();
                for edit in &edits {
                    edited.edit(&edit.as_tree_sitter());
                }
                parse_tree(&mut parser, language, &text, Some(&edited), &limit)
            }
            _ => {
                // A reset asked for a new reading from the whole text.
                if reset {
                    let mut state = feed.state.lock().unwrap_or_else(PoisonError::into_inner);
                    state.reset = false;
                }
                parse_tree(&mut parser, language, &text, None, &limit)
            }
        };
        #[cfg(test)]
        parsing.store(false, Ordering::Relaxed);
        let parsed = match tree {
            Ok(parsed) => parsed,
            Err(why) => {
                if why != Stuck::Cancelled && latest.load(Ordering::Relaxed) == target {
                    let _ = sender.try_send(Answer::Stopped { version: target, why });
                }
                continue;
            }
        };
        // The unmasked tree describes the text at this version. Keep it for the next edit even when a newer one
        // already arrived, so the next reading stays incremental.
        let Parsed { base: base_tree, read: read_tree } = parsed;
        base = Some((target, base_tree));
        {
            let mut state = feed.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.edits.retain(|(revision, _)| *revision > target);
        }
        if closed.load(Ordering::Relaxed) || latest.load(Ordering::Relaxed) != target {
            continue;
        }
        let Some((_, base_tree)) = base.as_ref() else { continue };
        let tree = read_tree.as_ref().unwrap_or(base_tree);
        match extract(language, &query, tree, &text, &limit) {
            Ok(outline) => {
                if latest.load(Ordering::Relaxed) == target {
                    let _ = sender.try_send(Answer::Done { version: target, outline });
                }
            }
            Err(Stuck::Cancelled) => {}
            Err(why) => {
                if latest.load(Ordering::Relaxed) == target {
                    let _ = sender.try_send(Answer::Stopped { version: target, why });
                }
            }
        }
    }
}

/// Reads the declarations of a file. `cancel` is set when a newer text has arrived and this reading is no longer
/// wanted.
pub fn read(language: Language, text: &Rope, longest: Duration, cancel: &AtomicBool) -> Result<Outline, Stuck> {
    let deadline = Instant::now() + longest;
    let cancel = || cancel.load(Ordering::Relaxed);
    let limit = Limit { deadline, cancel: &cancel };
    let (grammar, query) = compile(language)?;
    let mut parser = Parser::new();
    parser.set_language(&grammar).map_err(|_| Stuck::Unavailable)?;
    let parsed = parse_tree(&mut parser, language, text, None, &limit)?;
    extract(language, &query, parsed.read(), text, &limit)
}

/// The tree to keep for incremental edits and the tree to read when a macro-masked second parse was used.
struct Parsed {
    base: Tree,
    read: Option<Tree>,
}

impl Parsed {
    fn read(&self) -> &Tree {
        self.read.as_ref().unwrap_or(&self.base)
    }
}

fn parse_tree(
    parser: &mut Parser,
    language: Language,
    text: &Rope,
    old_tree: Option<&Tree>,
    limit: &Limit<'_>,
) -> Result<Parsed, Stuck> {
    if language == Language::Cpp {
        let blanks = match macro_blanks(text, limit) {
            Ok(blanks) => blanks,
            Err(why) => {
                parser.reset();
                return Err(why);
            }
        };
        // Valid text is read as written; masks are used for syntax errors and for macros hiding a class head.
        let original = parse_cpp(parser, text, old_tree, &[], limit);
        if let Some(why) = limit.reason() {
            parser.reset();
            return Err(why);
        }
        let Some(original) = original else {
            parser.reset();
            return Err(Stuck::Unavailable);
        };
        let mut blanks = blanks;
        blanks.retain(|blank| {
            if !blank.in_head {
                return true;
            }
            if blank.enum_head {
                !is_named_type_definition(original.root_node(), blank)
            } else {
                !(is_ordinary_declarator(original.root_node(), blank)
                    || is_named_type_definition(original.root_node(), blank))
            }
        });
        let original_has_error = original.root_node().has_error();
        let needs_masks = original_has_error || blanks.iter().any(|blank| blank.in_head);
        if !needs_masks || blanks.is_empty() {
            return Ok(Parsed { base: original, read: None });
        }
        let masked = parse_cpp(parser, text, None, &blanks, limit);
        if let Some(why) = limit.reason() {
            parser.reset();
            return Err(why);
        }
        return match masked {
            Some(masked) if original_has_error || !masked.root_node().has_error() => {
                Ok(Parsed { base: original, read: Some(masked) })
            }
            Some(_) => Ok(Parsed { base: original, read: None }),
            None if !original_has_error => Ok(Parsed { base: original, read: None }),
            None => {
                parser.reset();
                Err(Stuck::Unavailable)
            }
        };
    }
    let len = text.len();
    let mut read_input = |offset: usize, _: Point| -> &[u8] {
        if offset >= len {
            return &[];
        }
        let (chunk, start) = text.chunk(offset);
        let from = offset.saturating_sub(start);
        &chunk.as_bytes()[from..]
    };
    let mut over =
        |_: &tree_sitter::ParseState| limit.reason().map_or(ControlFlow::Continue(()), |_| ControlFlow::Break(()));
    let options = ParseOptions::new().progress_callback(&mut over);
    let tree = parser.parse_with_options(&mut read_input, old_tree, Some(options));
    if let Some(why) = limit.reason() {
        parser.reset();
        return Err(why);
    }
    match tree {
        Some(tree) => Ok(Parsed { base: tree, read: None }),
        None => {
            parser.reset();
            Err(Stuck::Unavailable)
        }
    }
}

fn parse_cpp(
    parser: &mut Parser,
    text: &Rope,
    old_tree: Option<&Tree>,
    blanks: &[MacroBlank],
    limit: &Limit<'_>,
) -> Option<Tree> {
    let mut read_input = |offset: usize, _: Point| -> Vec<u8> {
        let end = offset.saturating_add(64 * 1024).min(text.len());
        let mut bytes = Vec::new();
        if offset < end {
            copy_bytes(text, offset..end, &mut bytes);
            if !blanks.is_empty() {
                let first = blanks.partition_point(|blank| blank.range.end <= offset);
                for blank in &blanks[first..] {
                    if blank.range.start >= end {
                        break;
                    }
                    let from = blank.range.start.max(offset) - offset;
                    let to = blank.range.end.min(end) - offset;
                    bytes[from..to].fill(b' ');
                }
            }
        }
        bytes
    };
    let mut over =
        |_: &tree_sitter::ParseState| limit.reason().map_or(ControlFlow::Continue(()), |_| ControlFlow::Break(()));
    let options = ParseOptions::new().progress_callback(&mut over);
    parser.parse_with_options(&mut read_input, old_tree, Some(options))
}

fn extract(language: Language, query: &Query, tree: &Tree, text: &Rope, limit: &Limit<'_>) -> Result<Outline, Stuck> {
    let (found, hidden, omitted) = collect(language, query, tree.root_node(), text, limit)?;
    Ok(core_outline::build_counted_with_hidden(found, hidden, omitted, tree.root_node().has_error()))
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

/// One C++ macro word to blank for the parser, and whether it hid a class head.
struct MacroBlank {
    range: Range<usize>,
    in_head: bool,
    enum_head: bool,
}

fn still_allowed(limit: &Limit<'_>, visited: &mut usize) -> Result<(), Stuck> {
    if *visited & 0x3ff == 0
        && let Some(why) = limit.reason()
    {
        return Err(why);
    }
    *visited = visited.wrapping_add(1);
    Ok(())
}

fn clean_gap(rope: &Rope, from: usize, to: usize, limit: &Limit<'_>) -> Result<bool, Stuck> {
    if from > to || to > rope.len() {
        return Ok(false);
    }
    let mut chars = rope.slice(from..to).chars().peekable();
    let mut visited = 0usize;
    while let Some(letter) = chars.next() {
        still_allowed(limit, &mut visited)?;
        if letter.is_whitespace() {
            continue;
        }
        if letter != '/' {
            return Ok(false);
        }
        match chars.peek().copied() {
            Some('/') => {
                for next in chars.by_ref() {
                    still_allowed(limit, &mut visited)?;
                    if next == '\n' {
                        break;
                    }
                }
            }
            Some('*') => {
                chars.next();
                let mut before = ' ';
                for next in chars.by_ref() {
                    still_allowed(limit, &mut visited)?;
                    if before == '*' && next == '/' {
                        break;
                    }
                    before = next;
                }
            }
            _ => return Ok(false),
        }
    }
    Ok(true)
}

fn next_significant(rope: &Rope, from: usize, limit: &Limit<'_>) -> Result<Option<char>, Stuck> {
    if from >= rope.len() {
        return Ok(None);
    }
    let mut chars = rope.slice(from..rope.len()).chars().peekable();
    let mut visited = 0usize;
    loop {
        still_allowed(limit, &mut visited)?;
        let Some(letter) = chars.next() else { return Ok(None) };
        if letter.is_whitespace() {
            continue;
        }
        if letter == '/' {
            match chars.peek().copied() {
                Some('/') => {
                    chars.next();
                    for next in chars.by_ref() {
                        still_allowed(limit, &mut visited)?;
                        if next == '\n' {
                            break;
                        }
                    }
                    continue;
                }
                Some('*') => {
                    chars.next();
                    let mut before = ' ';
                    for next in chars.by_ref() {
                        still_allowed(limit, &mut visited)?;
                        if before == '*' && next == '/' {
                            break;
                        }
                        before = next;
                    }
                    continue;
                }
                _ => {}
            }
        }
        return Ok(Some(letter));
    }
}

fn skip_cpp_literal<I>(
    chars: &mut std::iter::Peekable<I>,
    quote: char,
    raw: bool,
    limit: &Limit<'_>,
) -> Result<(), Stuck>
where
    I: Iterator<Item = (usize, char)>,
{
    let mut visited = 0usize;
    if raw {
        let mut delimiter = Vec::new();
        loop {
            still_allowed(limit, &mut visited)?;
            match chars.next() {
                Some((_, '(')) => break,
                Some((_, letter))
                    if delimiter.len() < 16 && !letter.is_whitespace() && letter != '\\' && letter != ')' =>
                {
                    delimiter.push(letter);
                }
                _ => return Ok(()),
            }
        }
        let mut stage = 0usize;
        for (_, letter) in chars.by_ref() {
            still_allowed(limit, &mut visited)?;
            if stage == 0 {
                if letter == ')' {
                    stage = 1;
                }
            } else if stage <= delimiter.len() {
                if delimiter.get(stage - 1) == Some(&letter) {
                    stage += 1;
                } else if letter == ')' {
                    stage = 1;
                } else {
                    stage = 0;
                }
            } else if letter == '"' {
                break;
            } else if letter == ')' {
                stage = 1;
            } else {
                stage = 0;
            }
        }
    } else {
        let mut escaped = false;
        for (_, letter) in chars.by_ref() {
            still_allowed(limit, &mut visited)?;
            if escaped {
                escaped = false;
            } else if letter == '\\' {
                escaped = true;
            } else if letter == quote {
                break;
            }
        }
    }
    Ok(())
}

/// The C++ macro words that stand in the way of the parser, as blank as the class diagram reads them.
fn macro_blanks(rope: &Rope, limit: &Limit<'_>) -> Result<Vec<MacroBlank>, Stuck> {
    struct Word {
        start: usize,
        end: usize,
        text: String,
        gap_before: bool,
        in_directive: bool,
        enum_class: bool,
    }
    let mut blanks = Vec::new();
    let mut recent: Vec<Word> = Vec::with_capacity(2);
    let mut current: Option<(usize, usize, String, bool, bool)> = None;
    let mut gap_clean = true;
    let mut line_started = false;
    let mut in_directive = false;
    let mut checked = 0usize;
    let is_word = |letter: char| letter.is_ascii_alphanumeric() || letter == '_';
    let finish = |word: Word, recent: &mut Vec<Word>, blanks: &mut Vec<MacroBlank>| -> Result<(), Stuck> {
        if let [before, middle] = recent.as_slice() {
            let before_keyword =
                matches!(middle.text.as_str(), "class" | "struct" | "union" | "enum" | "namespace" | "template");
            if before_keyword
                && word_macro(&before.text)
                && !before.in_directive
                && middle.gap_before
                && clean_gap(rope, before.end, middle.start, limit)?
            {
                blanks.push(MacroBlank { range: before.start..before.end, in_head: false, enum_head: false });
            }
            let in_head = matches!(before.text.as_str(), "class" | "struct" | "union" | "enum") && middle.gap_before;
            let definition_like = matches!(next_significant(rope, word.end, limit)?, Some('{' | ':'));
            let head_name = if before.text == "enum" {
                definition_like
            } else {
                word.text.starts_with(|letter: char| letter.is_ascii_uppercase()) || definition_like
            };
            let hides_head = in_head && head_name;
            let enum_head = hides_head && (before.text == "enum" || before.enum_class);
            let is_marked = ["_EXPORT", "_API", "_DLL", "_PUBLIC"].iter().any(|end| middle.text.ends_with(end));
            let is_followed = word.text != "final";
            if !middle.in_directive
                && word.gap_before
                && is_followed
                && (hides_head || is_marked)
                && word_macro(&middle.text)
            {
                blanks.push(MacroBlank { range: middle.start..middle.end, in_head: hides_head, enum_head });
            }
        }
        let enum_class =
            word.text == "class" && word.gap_before && recent.last().is_some_and(|last| last.text == "enum");
        recent.push(Word { enum_class, ..word });
        if recent.len() > 2 {
            recent.remove(0);
        }
        Ok(())
    };
    let mut chars = rope.char_indices().peekable();
    while let Some((at, letter)) = chars.next() {
        if at >= checked {
            if let Some(why) = limit.reason() {
                return Err(why);
            }
            checked = at.saturating_add(4096);
        }
        let comment = if letter == '/' {
            match chars.peek() {
                Some((_, '/')) => Some('/'),
                Some((_, '*')) => Some('*'),
                _ => None,
            }
        } else {
            None
        };
        if let Some(kind) = comment {
            if let Some((start, _, text, gap_before, was_directive)) = current.take() {
                finish(
                    Word { start, end: at, text, gap_before, in_directive: was_directive, enum_class: false },
                    &mut recent,
                    &mut blanks,
                )?;
            }
            chars.next();
            let mut comment_seen = 0usize;
            if kind == '/' {
                for (_, next) in chars.by_ref() {
                    still_allowed(limit, &mut comment_seen)?;
                    if next == '\n' {
                        break;
                    }
                }
                line_started = false;
                in_directive = false;
            } else {
                let mut before = ' ';
                for (_, next) in chars.by_ref() {
                    still_allowed(limit, &mut comment_seen)?;
                    if next == '\n' {
                        line_started = false;
                        in_directive = false;
                    }
                    if before == '*' && next == '/' {
                        break;
                    }
                    before = next;
                }
            }
            gap_clean = true;
            continue;
        }
        let after_digit =
            current.as_ref().is_some_and(|(_, _, text, _, _)| text.starts_with(|first: char| first.is_ascii_digit()));
        if letter == '\'' && after_digit {
            // A C++14 digit separator, not the start of a character literal.
            continue;
        }
        if letter == '"' || letter == '\'' {
            let raw = letter == '"'
                && current
                    .as_ref()
                    .is_some_and(|(_, _, text, _, _)| matches!(text.as_str(), "R" | "LR" | "uR" | "UR" | "u8R"));
            if let Some((start, _, text, gap_before, was_directive)) = current.take()
                && !matches!(text.as_str(), "L" | "u" | "U" | "u8" | "R" | "LR" | "uR" | "UR" | "u8R")
            {
                finish(
                    Word { start, end: at, text, gap_before, in_directive: was_directive, enum_class: false },
                    &mut recent,
                    &mut blanks,
                )?;
            }
            skip_cpp_literal(&mut chars, letter, raw, limit)?;
            recent.push(Word {
                start: at,
                end: at,
                text: String::from("\"\""),
                gap_before: false,
                in_directive: false,
                enum_class: false,
            });
            if recent.len() > 2 {
                recent.remove(0);
            }
            line_started = true;
            gap_clean = false;
            continue;
        }
        if is_word(letter) {
            line_started = true;
            match &mut current {
                Some((_, _, text, _, _)) => text.push(letter),
                None => current = Some((at, at, letter.to_string(), gap_clean, in_directive)),
            }
        } else {
            if let Some((start, _, text, gap_before, was_directive)) = current.take() {
                finish(
                    Word { start, end: at, text, gap_before, in_directive: was_directive, enum_class: false },
                    &mut recent,
                    &mut blanks,
                )?;
                gap_clean = true;
            }
            if letter == '\n' || letter == '\r' {
                line_started = false;
                in_directive = false;
                gap_clean = true;
            } else if letter != ' ' && letter != '\t' {
                gap_clean = false;
                if !line_started {
                    line_started = true;
                    if letter == '#' {
                        in_directive = true;
                    }
                }
            }
        }
    }
    if let Some((start, _, text, gap_before, was_directive)) = current {
        finish(
            Word { start, end: rope.len(), text, gap_before, in_directive: was_directive, enum_class: false },
            &mut recent,
            &mut blanks,
        )?;
    }
    if let Some(why) = limit.reason() {
        return Err(why);
    }
    Ok(blanks)
}

fn is_named_type_definition(root: Node<'_>, blank: &MacroBlank) -> bool {
    let Some(node) = root.descendant_for_byte_range(blank.range.start, blank.range.end) else {
        return false;
    };
    let mut here = Some(node);
    while let Some(node) = here {
        if matches!(node.kind(), "class_specifier" | "struct_specifier" | "enum_specifier" | "union_specifier")
            && node.child_by_field_name("body").is_some()
        {
            return true;
        }
        if matches!(node.kind(), "translation_unit" | "function_definition") {
            break;
        }
        here = node.parent();
    }
    false
}

fn is_ordinary_declarator(root: Node<'_>, blank: &MacroBlank) -> bool {
    let Some(node) = root.descendant_for_byte_range(blank.range.start, blank.range.end) else {
        return false;
    };
    let mut here = Some(node);
    while let Some(node) = here {
        if node.kind() == "declaration" && node.child_by_field_name("declarator").is_some() {
            return true;
        }
        if matches!(
            node.kind(),
            "function_definition" | "field_declaration" | "translation_unit" | "namespace_definition"
        ) {
            break;
        }
        here = node.parent();
    }
    false
}

type Scope = (Kind, String, Vec<(Kind, String)>);

#[derive(Default)]
struct Retained {
    names: HashSet<String>,
    needed: HashMap<Scope, HashSet<String>>,
}

impl Retained {
    fn add(&mut self, item: &Found, path: Vec<(Kind, String)>) {
        self.names.insert(item.name.clone());
        self.needed.entry((item.kind, item.name.clone(), path)).or_default().insert(item.signature.clone());
    }
}

struct Active {
    span: Range<usize>,
    kind: Kind,
    name: String,
}

fn active_contains(outer: &Active, span: &Range<usize>) -> bool {
    outer.span.start <= span.start
        && span.end <= outer.span.end
        && (outer.span.start < span.start || span.end < outer.span.end)
}

fn path_of(active: &[Active]) -> Vec<(Kind, String)> {
    active.iter().map(|item| (item.kind, item.name.clone())).collect()
}

fn collect(
    language: Language,
    query: &Query,
    root: Node<'_>,
    rope: &Rope,
    limit: &Limit<'_>,
) -> Result<(Vec<Found>, Vec<core_outline::Hidden>, usize), Stuck> {
    let mut cursor = QueryCursor::new();
    let mut over = |_: &tree_sitter::QueryCursorState| {
        if limit.reason().is_some() { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
    };
    let options = QueryCursorOptions::new().progress_callback(&mut over);
    let names = query.capture_names();
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let mut hidden = HashSet::new();
    let mut retained = Retained::default();
    let mut active: Vec<Active> = Vec::new();
    let mut implementations: HashMap<(usize, usize, &'static str), HashSet<String>> = HashMap::new();
    let (mut primary_count, mut field_count, mut omitted) = (0usize, 0usize, 0usize);
    let mut matches = cursor.matches_with_options(query, root, |_: Node| std::iter::empty::<&[u8]>(), options);
    while let Some(matched) = matches.next() {
        let mut decl = None;
        let mut name_capture = None;
        let mut python = None;
        for capture in matched.captures() {
            let name = names.get(capture.index as usize).copied().unwrap_or_default();
            match name {
                "decl" => decl = Some(capture.node),
                "name" | "field" => name_capture = Some((capture.node, name == "field")),
                "py" => python = Some((capture.node, false)),
                "py_field" => python = Some((capture.node, true)),
                _ => {}
            }
        }
        let mut forced_name = None;
        if language == Language::Kotlin
            && name_capture.is_none()
            && let Some(decl_node) = decl.filter(|decl| decl.kind() == "companion_object")
        {
            let mut cursor = decl_node.walk();
            let name_node = decl_node.children(&mut cursor).find(|child| child.kind() == "type_identifier");
            match name_node {
                Some(name_node) => name_capture = Some((name_node, false)),
                None => {
                    name_capture = Some((decl_node, false));
                    let mut companion = String::from("companion");
                    companion.replace_range(..1, "C");
                    forced_name = Some(companion);
                }
            }
        }
        if let Some((assignment, is_field)) = python {
            let mut current = Some(assignment);
            while let Some(decl) = current {
                if let Some(why) = limit.reason() {
                    return Err(why);
                }
                if let Some(left) = decl.child_by_field_name("left") {
                    let targets = python_targets(left, limit)?;
                    let many = targets.len() > 1;
                    for target in targets {
                        let name = text_of(rope, target.byte_range());
                        record_found(
                            Language::Python,
                            decl,
                            target,
                            name,
                            is_field,
                            rope,
                            limit,
                            many,
                            &mut retained,
                            &mut hidden,
                            &mut active,
                            &mut seen,
                            &mut found,
                            &mut primary_count,
                            &mut field_count,
                            &mut omitted,
                        )?;
                    }
                }
                current = decl.child_by_field_name("right").filter(|right| right.kind() == "assignment");
            }
            continue;
        }
        let Some(decl) = decl else { continue };
        if language == Language::Cpp && name_capture.is_none() && decl.kind() == "operator_cast" {
            let Some(ty) = decl.child_by_field_name("type") else { continue };
            let ty = text_of(rope, ty.byte_range());
            let ty = ty.trim();
            if ty.is_empty() {
                continue;
            }
            let mut name = String::from("operator");
            name.push(' ');
            name.push_str(ty);
            forced_name = Some(name);
            name_capture = Some((decl, false));
        }
        let Some((node, is_field)) = name_capture else { continue };
        if language == Language::TypeScript || language == Language::Tsx || language == Language::JavaScript {
            if decl.kind() == "variable_declarator" && !include_js_variable(decl) {
                continue;
            }
            if matches!(decl.kind(), "function_signature" | "method_signature")
                && is_overload_signature(decl, root, rope, limit, &mut implementations)?
            {
                continue;
            }
            if decl.kind() == "function_expression" && ancestor(decl, &["ERROR"]).is_none() {
                continue;
            }
        }
        if language == Language::Kotlin && decl.kind() == "property_declaration" && !kotlin_property(decl) {
            continue;
        }
        if language == Language::Swift && decl.kind() == "property_declaration" && !swift_property(decl) {
            continue;
        }
        if language == Language::Go
            && matches!(decl.kind(), "var_spec" | "const_spec")
            && ancestor(decl, &["block"]).is_some()
        {
            continue;
        }
        if language == Language::Rust
            && matches!(decl.kind(), "const_item" | "static_item")
            && ancestor(decl, &["function_item", "block"]).is_some()
        {
            continue;
        }
        if language == Language::Cpp
            && decl.kind() == "function_declarator"
            && ancestor(decl, &["parameter_declaration"]).is_some()
        {
            continue;
        }
        if language == Language::Cpp
            && decl.kind() == "field_declaration"
            && node.kind() == "field_identifier"
            && decl.has_error()
            && starts_with_at(rope, node.end_byte(), "::")
        {
            continue;
        }
        if language == Language::Cpp
            && decl.kind() == "declaration"
            && ancestor(decl, &["function_definition", "compound_statement", "lambda_expression"]).is_some()
        {
            continue;
        }
        let is_field = match (language, decl.kind()) {
            (Language::Kotlin, "property_declaration") => kotlin_member_property(decl),
            (Language::Swift, "property_declaration") => swift_member_property(decl),
            _ => is_field,
        };
        let mut name = forced_name.unwrap_or_else(|| text_of(rope, node.byte_range()));
        if matches!(language, Language::TypeScript | Language::Tsx | Language::JavaScript) && node.kind() == "string" {
            let quoted = name.as_str();
            if let (Some(first), Some(last)) = (quoted.chars().next(), quoted.chars().last())
                && first == last
                && matches!(first, '"' | '\'')
                && quoted.len() >= 2
            {
                name = quoted[first.len_utf8()..quoted.len() - last.len_utf8()].to_owned();
            }
        }
        record_found(
            language,
            decl,
            node,
            name,
            is_field,
            rope,
            limit,
            false,
            &mut retained,
            &mut hidden,
            &mut active,
            &mut seen,
            &mut found,
            &mut primary_count,
            &mut field_count,
            &mut omitted,
        )?;
    }
    drop(matches);
    if let Some(why) = limit.reason() {
        return Err(why);
    }
    Ok((found, hidden.into_iter().collect(), omitted))
}

fn python_targets<'tree>(left: Node<'tree>, limit: &Limit<'_>) -> Result<Vec<Node<'tree>>, Stuck> {
    let mut targets = Vec::new();
    let mut stack = vec![left];
    let mut visited = 0usize;
    while let Some(node) = stack.pop() {
        if visited & 0x3ff == 0
            && let Some(why) = limit.reason()
        {
            return Err(why);
        }
        visited = visited.wrapping_add(1);
        match node.kind() {
            "identifier" => targets.push(node),
            "attribute" | "subscript" => {}
            _ => {
                let mut cursor = node.walk();
                let mut children: Vec<Node<'_>> = node.named_children(&mut cursor).collect();
                children.reverse();
                stack.extend(children);
            }
        }
    }
    Ok(targets)
}

#[expect(clippy::too_many_arguments, reason = "the shared list state of one outline reading")]
fn record_found(
    language: Language,
    decl: Node<'_>,
    node: Node<'_>,
    mut name: String,
    is_field: bool,
    rope: &Rope,
    limit: &Limit<'_>,
    many_python_targets: bool,
    retained: &mut Retained,
    hidden: &mut HashSet<core_outline::Hidden>,
    active: &mut Vec<Active>,
    seen: &mut HashSet<(usize, usize)>,
    found: &mut Vec<Found>,
    primary_count: &mut usize,
    field_count: &mut usize,
    omitted: &mut usize,
) -> Result<(), Stuck> {
    let range = node.byte_range();
    if !seen.insert((range.start, range.end)) {
        return Ok(());
    }
    if name.is_empty() {
        return Ok(());
    }
    if decl.kind() == "destructor_declaration" && !name.starts_with('~') {
        name = format!("~{name}");
    }
    if decl.kind() == "impl_item" {
        let mut shown = String::from("impl");
        shown.push(' ');
        if let Some(trait_node) = decl.child_by_field_name("trait") {
            shown.push_str(&node_text(rope, trait_node));
            shown.push(' ');
            shown.push_str("for");
            shown.push(' ');
        }
        shown.push_str(&name);
        name = shown;
    }
    if language == Language::Swift
        && decl.kind() == "class_declaration"
        && field_text(rope, decl, "declaration_kind").as_deref() == Some("extension")
    {
        let mut shown = String::from("extension");
        shown.push(' ');
        shown.push_str(&name);
        name = shown;
    }
    let (kind, is_field) = classify(language, decl, is_field, rope, &name);
    let span = span_of(language, decl, node, rope.len(), many_python_targets);
    while active.last().is_some_and(|outer| !active_contains(outer, &span)) {
        active.pop();
    }
    let full = if is_field { *field_count >= core_outline::MOST } else { *primary_count >= core_outline::MOST };
    if full {
        *omitted += 1;
        if retained.names.contains(&name) {
            let path = path_of(active);
            let scope = (kind, name.clone(), path);
            let signature = match retained.needed.get_mut(&scope) {
                Some(signatures) if !signatures.is_empty() => {
                    let signature = signature_of(language, rope, decl, node, limit)?;
                    signatures.remove(&signature).then_some(signature)
                }
                _ => None,
            };
            if let Some(signature) = signature {
                hidden.insert(core_outline::Hidden { kind, name: name.clone(), signature, path: scope.2 });
            }
        }
        active.push(Active { span, kind, name });
        return Ok(());
    }
    let path = path_of(active);
    let signature = signature_of(language, rope, decl, node, limit)?;
    let position = rope.offset_to_position(node.start_byte());
    let letters = u32::try_from(name.chars().count()).unwrap_or(u32::MAX);
    if is_field {
        *field_count += 1;
    } else {
        *primary_count += 1;
    }
    let item = Found {
        name,
        signature,
        kind,
        line: position.line.saturating_add(1),
        letter: position.character,
        letters,
        span: span.clone(),
        at: node.start_byte(),
        is_field,
    };
    retained.add(&item, path);
    active.push(Active { span, kind, name: item.name.clone() });
    found.push(item);
    Ok(())
}

fn text_of(rope: &Rope, range: Range<usize>) -> String {
    if range.end > rope.len() {
        return String::new();
    }
    rope.slice(range).to_string()
}

fn starts_with_at(rope: &Rope, from: usize, word: &str) -> bool {
    if from > rope.len() || !rope.is_char_boundary(from) {
        return false;
    }
    let mut chars = rope.slice(from..rope.len()).chars();
    word.chars().all(|wanted| chars.next() == Some(wanted))
}

fn starts_with_word(rope: &Rope, node: Node<'_>, word: &str) -> bool {
    let (start, end) = (node.start_byte(), node.end_byte().min(rope.len()));
    if start >= end || start > rope.len() || !rope.is_char_boundary(start) || !rope.is_char_boundary(end) {
        return false;
    }
    let mut chars = rope.slice(start..end).chars();
    word.chars().all(|wanted| chars.next() == Some(wanted))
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

fn classify(language: Language, decl: Node<'_>, is_field: bool, rope: &Rope, name: &str) -> (Kind, bool) {
    if is_field {
        let kind = match language {
            Language::Kotlin if decl.kind() == "enum_entry" => Kind::Constant,
            Language::Swift if decl.kind() == "enum_entry" => Kind::Constant,
            _ => Kind::Property,
        };
        return (kind, true);
    }
    let kind = match language {
        Language::TypeScript | Language::Tsx | Language::JavaScript => classify_script(decl, rope),
        Language::Python => classify_python(decl, name),
        Language::Go => classify_go(decl),
        Language::Rust => classify_rust(decl),
        Language::Java => classify_java(decl),
        Language::Cpp => classify_cpp(decl, rope),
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
        "function_declaration" | "generator_function_declaration" | "function_signature" | "function_expression" => {
            Kind::Function
        }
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
                    parent.kind() == "lexical_declaration" && starts_with_word(rope, parent, "const")
                });
                if is_const { Kind::Constant } else { Kind::Variable }
            }
        },
        _ => Kind::Variable,
    }
}

fn include_js_variable(decl: Node<'_>) -> bool {
    let Some(statement) = decl.parent() else { return false };
    let Some(scope) = statement.parent() else { return false };
    matches!(scope.kind(), "program" | "export_statement" | "module" | "internal_module" | "ambient_declaration")
        || scope.kind() == "statement_block"
            && scope
                .parent()
                .is_some_and(|parent| matches!(parent.kind(), "internal_module" | "module" | "ambient_declaration"))
}

fn kotlin_member_property(decl: Node<'_>) -> bool {
    decl.parent().is_some_and(|parent| matches!(parent.kind(), "class_body" | "enum_class_body"))
}

fn kotlin_property(decl: Node<'_>) -> bool {
    decl.parent().is_some_and(|parent| parent.kind() == "source_file") || kotlin_member_property(decl)
}

fn swift_member_property(decl: Node<'_>) -> bool {
    decl.parent().is_some_and(|parent| matches!(parent.kind(), "class_body" | "enum_class_body" | "protocol_body"))
}

fn swift_property(decl: Node<'_>) -> bool {
    decl.parent().is_some_and(|parent| parent.kind() == "source_file") || swift_member_property(decl)
}

fn is_body_node(kind: &str) -> bool {
    kind.ends_with("_body")
        || matches!(
            kind,
            "block"
                | "statement_block"
                | "compound_statement"
                | "declaration_list"
                | "field_declaration_list"
                | "enum_variant_list"
                | "method_spec_list"
                | "body_statement"
                | "accessor_list"
                | "computed_property"
                | "interface_type"
                | "property_delegate"
                | "willset_didset_block"
        )
}

/// Where the heading of a declaration ends, before its body.
fn heading_end(decl: Node<'_>) -> usize {
    let mut cut = decl.end_byte();
    for field in ["body", "value", "right", "initializer", "default_value"] {
        if let Some(child) = decl.child_by_field_name(field)
            && child.start_byte() > decl.start_byte()
        {
            cut = cut.min(child.start_byte());
        }
    }
    let mut cursor = decl.walk();
    let children: Vec<Node<'_>> = decl.children(&mut cursor).collect();
    for child in &children {
        if is_body_node(child.kind()) || matches!(child.kind(), "=" | "=>" | "{") {
            cut = cut.min(child.start_byte());
        }
    }
    for child in &children {
        let mut inner = child.walk();
        for grandchild in child.children(&mut inner) {
            if is_body_node(grandchild.kind()) {
                cut = cut.min(grandchild.start_byte());
            }
        }
    }
    cut.max(decl.start_byte())
}

/// A fingerprint of the declaration's heading with whitespace between tokens made one, without its body or
/// initializer. Whitespace inside string, character, and other literal tokens stays part of the fingerprint.
fn first_field_declarator<'tree>(holder: Node<'tree>, limit: &Limit<'_>) -> Result<Option<Node<'tree>>, Stuck> {
    let mut stack = vec![holder];
    let mut visited = 0usize;
    while let Some(node) = stack.pop() {
        still_allowed(limit, &mut visited)?;
        if matches!(node.kind(), "variable_declarator" | "property_element") {
            return Ok(Some(node));
        }
        let mut cursor = node.walk();
        let children: Vec<_> = node.named_children(&mut cursor).collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    Ok(None)
}

fn signature_of(
    language: Language,
    rope: &Rope,
    decl: Node<'_>,
    node: Node<'_>,
    limit: &Limit<'_>,
) -> Result<String, Stuck> {
    let field_holder = match (language, decl.kind()) {
        (Language::Java, "variable_declarator") => ancestor(decl, &["field_declaration", "constant_declaration"]),
        (Language::CSharp, "variable_declarator") => ancestor(decl, &["field_declaration", "event_field_declaration"]),
        (Language::Php, "property_element") => ancestor(decl, &["property_declaration"]),
        _ => None,
    };
    let mut segments = Vec::new();
    if language == Language::Cpp && matches!(decl.kind(), "function_declarator" | "operator_cast") {
        let holder = owner(language, decl);
        segments.push((holder, holder.start_byte()..decl.end_byte().min(rope.len())));
    } else if language == Language::Cpp && matches!(decl.kind(), "declaration" | "field_declaration") {
        if let Some(template) = decl.parent().filter(|parent| parent.kind() == "template_declaration")
            && template.start_byte() < decl.start_byte()
        {
            segments.push((template, template.start_byte()..decl.start_byte()));
        }
        let mut declarators = Vec::new();
        {
            let mut cursor = decl.walk();
            declarators.extend(decl.children_by_field_name("declarator", &mut cursor));
        }
        if let Some(first) = declarators.first() {
            if decl.start_byte() < first.start_byte() {
                segments.push((decl, decl.start_byte()..first.start_byte()));
            }
            let current = declarators
                .iter()
                .copied()
                .find(|child| child.start_byte() <= node.start_byte() && node.end_byte() <= child.end_byte())
                .unwrap_or(*first);
            let end = heading_end(current).min(rope.len());
            if current.start_byte() < end {
                segments.push((current, current.start_byte()..end));
            }
        } else {
            let end = heading_end(decl).min(rope.len());
            if decl.start_byte() < end {
                segments.push((decl, decl.start_byte()..end));
            }
        }
    } else if let Some(holder) = field_holder {
        let prefix_end = first_field_declarator(holder, limit)?.map_or(holder.start_byte(), |first| first.start_byte());
        if holder.start_byte() < prefix_end {
            segments.push((holder, holder.start_byte()..prefix_end));
        }
        let end = heading_end(decl).min(rope.len());
        if decl.start_byte() < end {
            segments.push((decl, decl.start_byte()..end));
        }
    } else {
        if language == Language::Cpp
            && let Some(template) = decl.parent().filter(|parent| parent.kind() == "template_declaration")
            && template.start_byte() < decl.start_byte()
        {
            segments.push((template, template.start_byte()..decl.start_byte()));
        }
        let end = if decl.kind() == "variable_declarator" {
            decl.child_by_field_name("value")
                .filter(|value| {
                    let kind = value.kind();
                    kind.contains("function") || kind.contains("arrow") || kind.contains("class")
                })
                .map(heading_end)
                .unwrap_or_else(|| heading_end(decl))
        } else {
            heading_end(decl)
        }
        .min(rope.len());
        if decl.start_byte() < end {
            segments.push((decl, decl.start_byte()..end));
        }
    }
    if segments.is_empty() {
        return Ok(String::new());
    }
    let mut signer = Signer::new();
    let mut visited = 0usize;
    for (root, range) in segments {
        let mut literals = Vec::new();
        literal_ranges(root, range.start, range.end, limit, &mut literals)?;
        let mut cursor = range.start;
        for literal in literals {
            if literal.end <= cursor {
                continue;
            }
            let from = literal.start.max(cursor);
            for letter in rope.slice(cursor..from).chars() {
                still_allowed(limit, &mut visited)?;
                signer.ordinary(letter);
            }
            for letter in rope.slice(from..literal.end).chars() {
                still_allowed(limit, &mut visited)?;
                signer.exact(letter);
            }
            cursor = literal.end;
        }
        for letter in rope.slice(cursor..range.end).chars() {
            still_allowed(limit, &mut visited)?;
            signer.ordinary(letter);
        }
    }
    Ok(format!("{:016x}", signer.hash))
}

fn literal_ranges(
    node: Node<'_>,
    start: usize,
    end: usize,
    limit: &Limit<'_>,
    out: &mut Vec<Range<usize>>,
) -> Result<(), Stuck> {
    let mut stack = vec![node];
    let mut visited = 0usize;
    while let Some(node) = stack.pop() {
        if visited & 0x3ff == 0
            && let Some(why) = limit.reason()
        {
            return Err(why);
        }
        visited = visited.wrapping_add(1);
        if node.end_byte() <= start || node.start_byte() >= end {
            continue;
        }
        let kind = node.kind();
        let is_literal =
            kind.contains("string") || kind.contains("char") || kind.contains("regex") || kind.contains("heredoc");
        if is_literal {
            out.push(node.start_byte().max(start)..node.end_byte().min(end));
            continue;
        }
        let mut cursor = node.walk();
        let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    Ok(())
}

struct Signer {
    hash: u64,
    any: bool,
    space: bool,
}

impl Signer {
    fn new() -> Self {
        Self { hash: 0xcbf2_9ce4_8422_2325, any: false, space: false }
    }

    fn pending_space(&mut self) {
        if self.space {
            self.hash ^= u64::from(b' ');
            self.hash = self.hash.wrapping_mul(0x100_0000_01b3);
            self.space = false;
        }
    }

    fn byte(&mut self, byte: u8) {
        self.hash ^= u64::from(byte);
        self.hash = self.hash.wrapping_mul(0x100_0000_01b3);
    }

    fn ordinary(&mut self, letter: char) {
        if letter.is_whitespace() {
            if self.any {
                self.space = true;
            }
            return;
        }
        self.pending_space();
        let mut bytes = [0u8; 4];
        for byte in letter.encode_utf8(&mut bytes).as_bytes() {
            self.byte(*byte);
        }
        self.any = true;
    }

    fn exact(&mut self, letter: char) {
        self.pending_space();
        let mut bytes = [0u8; 4];
        for byte in letter.encode_utf8(&mut bytes).as_bytes() {
            self.byte(*byte);
        }
        self.any = true;
    }
}

fn implementation_names(
    scope: Node<'_>,
    implementation: &'static str,
    rope: &Rope,
    limit: &Limit<'_>,
) -> Result<HashSet<String>, Stuck> {
    let mut names = HashSet::new();
    let mut stack = vec![scope];
    let mut visited = 0usize;
    while let Some(node) = stack.pop() {
        still_allowed(limit, &mut visited)?;
        if node.id() != scope.id()
            && matches!(
                node.kind(),
                "class_body"
                    | "interface_body"
                    | "statement_block"
                    | "internal_module"
                    | "module"
                    | "ambient_declaration"
            )
        {
            continue;
        }
        if node.kind() == implementation {
            if let Some(name) = node.child_by_field_name("name") {
                names.insert(text_of(rope, name.byte_range()));
            }
            continue;
        }
        if matches!(
            node.kind(),
            "function_declaration"
                | "function_expression"
                | "arrow_function"
                | "generator_function_declaration"
                | "method_definition"
                | "class"
                | "class_declaration"
                | "abstract_class_declaration"
                | "class_expression"
        ) {
            continue;
        }
        let mut cursor = node.walk();
        let children: Vec<_> = node.children(&mut cursor).collect();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    Ok(names)
}

fn is_overload_signature(
    decl: Node<'_>,
    root: Node<'_>,
    rope: &Rope,
    limit: &Limit<'_>,
    cache: &mut HashMap<(usize, usize, &'static str), HashSet<String>>,
) -> Result<bool, Stuck> {
    if !matches!(decl.kind(), "function_signature" | "method_signature") {
        return Ok(false);
    }
    let Some(name) = decl.child_by_field_name("name").map(|node| text_of(rope, node.byte_range())) else {
        return Ok(false);
    };
    let scope = {
        let mut here = decl.parent();
        let mut found = root;
        while let Some(parent) = here {
            if matches!(
                parent.kind(),
                "class_body"
                    | "interface_body"
                    | "statement_block"
                    | "internal_module"
                    | "module"
                    | "ambient_declaration"
            ) {
                found = parent;
                break;
            }
            here = parent.parent();
        }
        found
    };
    let implementation = if decl.kind() == "function_signature" { "function_declaration" } else { "method_definition" };
    let key = (scope.start_byte(), scope.end_byte(), implementation);
    if let std::collections::hash_map::Entry::Vacant(entry) = cache.entry(key) {
        let names = implementation_names(scope, implementation, rope, limit)?;
        entry.insert(names);
    }
    Ok(cache.get(&key).is_some_and(|names| names.contains(&name)))
}

fn classify_python(decl: Node<'_>, name: &str) -> Kind {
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
            if in_class {
                Kind::Property
            } else {
                let is_constant =
                    name.chars().any(char::is_alphabetic) && !name.chars().any(|letter| letter.is_lowercase());
                if is_constant { Kind::Constant } else { Kind::Variable }
            }
        }
        _ => Kind::Variable,
    }
}

fn classify_go(decl: Node<'_>) -> Kind {
    match decl.kind() {
        "function_declaration" => Kind::Function,
        "method_declaration" | "method_elem" => Kind::Method,
        "const_spec" => Kind::Constant,
        "var_spec" => Kind::Variable,
        "type_spec" => match decl.child_by_field_name("type").map(|mut of| {
            while of.kind() == "parenthesized_type" {
                let mut cursor = of.walk();
                let Some(inner) = of.named_children(&mut cursor).find(|child| child.kind() != "comment") else {
                    break;
                };
                of = inner;
            }
            of.kind()
        }) {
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
        "const_item" | "static_item" => Kind::Constant,
        "macro_definition" => Kind::Function,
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

fn cpp_is_constant(decl: Node<'_>, rope: &Rope) -> bool {
    let end = decl
        .child_by_field_name("declarator")
        .map(|declarator| declarator.start_byte())
        .unwrap_or_else(|| decl.start_byte());
    if end <= decl.start_byte() {
        return false;
    }
    let head = text_of(rope, decl.start_byte()..end.min(rope.len()));
    head.split(|letter: char| !letter.is_ascii_alphanumeric() && letter != '_')
        .any(|word| matches!(word, "const" | "constexpr" | "consteval" | "constinit"))
}

fn classify_cpp(decl: Node<'_>, rope: &Rope) -> Kind {
    match decl.kind() {
        "function_declarator" | "operator_cast" => {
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
        "preproc_def" => Kind::Constant,
        "preproc_function_def" => Kind::Function,
        "declaration" => {
            if cpp_is_constant(decl, rope) {
                Kind::Constant
            } else {
                Kind::Variable
            }
        }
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
        "trait_declaration" => Kind::Interface,
        "enum_declaration" => Kind::Enum,
        "function_definition" => Kind::Function,
        "method_declaration" => Kind::Method,
        "const_element" => Kind::Constant,
        "namespace_definition" => Kind::Module,
        _ => Kind::Variable,
    }
}

fn classify_kotlin(decl: Node<'_>, rope: &Rope) -> Kind {
    match decl.kind() {
        "class_declaration" => {
            let (mut is_interface, mut is_enum, mut is_data) = (false, false, false);
            let mut cursor = decl.walk();
            for child in decl.children(&mut cursor) {
                if child.kind() == "interface" {
                    is_interface = true;
                } else if child.kind() == "enum" {
                    is_enum = true;
                } else if child.kind() == "modifiers" {
                    let mut inner = child.walk();
                    for modifier in child.children(&mut inner) {
                        if modifier.kind() == "class_modifier" && node_text(rope, modifier).trim() == "data" {
                            is_data = true;
                        }
                    }
                }
            }
            if is_interface {
                Kind::Interface
            } else if is_enum {
                Kind::Enum
            } else if is_data {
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
                let mut cursor = decl.walk();
                let is_val = decl
                    .children(&mut cursor)
                    .any(|child| child.kind() == "binding_pattern_kind" && node_text(rope, child).trim() == "val");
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
            } else if swift_is_let(decl, rope) {
                Kind::Constant
            } else {
                Kind::Variable
            }
        }
        "typealias_declaration" => Kind::Type,
        _ => Kind::Variable,
    }
}

fn swift_is_let(decl: Node<'_>, rope: &Rope) -> bool {
    let pattern = {
        let mut cursor = decl.walk();
        decl.named_children(&mut cursor).find(|child| child.kind() == "value_binding_pattern")
    };
    let Some(pattern) = pattern else { return false };
    let is_let = {
        let mut cursor = pattern.walk();
        pattern.children(&mut cursor).any(|child| child.kind() == "let")
    };
    is_let || node_text(rope, pattern).trim_start().starts_with("let")
}

fn under_declaration<'tree>(mut node: Node<'tree>, decl: Node<'tree>) -> Node<'tree> {
    while let Some(parent) = node.parent() {
        if parent.id() == decl.id() {
            break;
        }
        node = parent;
    }
    node
}

fn php_namespace_end(decl: Node<'_>, rope_len: usize) -> usize {
    let mut sibling = decl.next_named_sibling();
    while let Some(node) = sibling {
        if node.kind() == "namespace_definition" {
            return node.start_byte();
        }
        sibling = node.next_named_sibling();
    }
    rope_len
}

fn span_of(
    language: Language,
    decl: Node<'_>,
    node: Node<'_>,
    rope_len: usize,
    many_python_targets: bool,
) -> Range<usize> {
    if language == Language::Php && decl.kind() == "namespace_definition" && decl.child_by_field_name("body").is_none()
    {
        return decl.start_byte()..php_namespace_end(decl, rope_len);
    }
    if language == Language::Python && decl.kind() == "assignment" {
        let chained = decl.child_by_field_name("right").is_some_and(|right| right.kind() == "assignment")
            || decl.parent().is_some_and(|parent| parent.kind() == "assignment");
        return if many_python_targets || chained { node.byte_range() } else { decl.byte_range() };
    }
    if matches!(language, Language::TypeScript | Language::Tsx | Language::JavaScript)
        && decl.kind() == "variable_declarator"
        && decl
            .child_by_field_name("name")
            .is_some_and(|name| matches!(name.kind(), "object_pattern" | "array_pattern"))
    {
        return node.byte_range();
    }
    if language == Language::Cpp && decl.kind() == "field_declaration" {
        let mut cursor = decl.walk();
        if decl.children_by_field_name("declarator", &mut cursor).count() > 1 {
            return under_declaration(node, decl).byte_range();
        }
        return decl.byte_range();
    }
    if language == Language::Cpp
        && decl.kind() == "declaration"
        && node.parent().is_some_and(|parent| parent.kind() == "structured_binding_declarator")
    {
        return node.byte_range();
    }
    if language == Language::Cpp && decl.kind() == "declaration" {
        let mut cursor = decl.walk();
        if decl.children_by_field_name("declarator", &mut cursor).count() > 1 {
            return under_declaration(node, decl).byte_range();
        }
        return decl.byte_range();
    }
    if language == Language::Cpp && decl.kind() == "function_declarator" {
        let holder = owner(language, decl);
        if holder.kind() == "function_definition" {
            return holder.byte_range();
        }
        let mut cursor = holder.walk();
        let many = holder
            .children_by_field_name("declarator", &mut cursor)
            .filter(|child| child.kind().contains("function_declarator"))
            .count()
            > 1;
        return if many { decl.byte_range() } else { holder.byte_range() };
    }
    if language == Language::Go && matches!(decl.kind(), "field_declaration" | "var_spec" | "const_spec") {
        let mut cursor = decl.walk();
        if decl.children_by_field_name("name", &mut cursor).count() > 1 {
            return node.byte_range();
        }
        return decl.byte_range();
    }
    if language == Language::Swift
        && matches!(decl.kind(), "enum_entry" | "property_declaration" | "protocol_property_declaration")
    {
        let mut cursor = decl.walk();
        let many = matches!(decl.kind(), "enum_entry" | "property_declaration")
            && decl.children_by_field_name("name", &mut cursor).count() > 1;
        return if many { node.byte_range() } else { decl.byte_range() };
    }
    if matches!(language, Language::Java | Language::CSharp)
        && decl.kind() == "variable_declarator"
        && let Some(span) = field_span(language, decl)
    {
        return span;
    }
    owner(language, decl).byte_range()
}

fn field_span(language: Language, decl: Node<'_>) -> Option<Range<usize>> {
    let parent = decl.parent()?;
    match language {
        Language::Java if matches!(parent.kind(), "field_declaration" | "constant_declaration") => {
            let mut cursor = parent.walk();
            let many =
                parent.named_children(&mut cursor).filter(|child| child.kind() == "variable_declarator").count() > 1;
            Some(if many { decl.byte_range() } else { parent.byte_range() })
        }
        Language::CSharp => {
            let holder = if parent.kind() == "variable_declaration" { parent.parent()? } else { parent };
            if !matches!(holder.kind(), "field_declaration" | "event_field_declaration") {
                return None;
            }
            let mut cursor = parent.walk();
            let many =
                parent.named_children(&mut cursor).filter(|child| child.kind() == "variable_declarator").count() > 1;
            Some(if many { decl.byte_range() } else { holder.byte_range() })
        }
        _ => None,
    }
}

fn owner(language: Language, decl: Node<'_>) -> Node<'_> {
    if language == Language::Cpp && matches!(decl.kind(), "function_declarator" | "operator_cast") {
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
            ["App\\Shop:Module", " Repo:Class", "  $name:Property", "  LIMIT:Constant", "  find:Method",]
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
    fn given_cpp_pointer_reference_and_array_fields_when_reading_then_all_of_them_are_listed() {
        // Given
        let code = "class W {\n  int count;\n  static const char* name;\n  int& ref;\n  char** argv;\n  int* items[4];\n  int grid[2][3];\n};\nstruct Point { int x, y; };\n";

        // When
        let outline = outline_of("w.hpp", code);

        // Then
        let fields: Vec<_> = outline
            .symbols
            .iter()
            .filter(|symbol| symbol.kind == Kind::Property)
            .map(|symbol| symbol.name.as_str())
            .collect();
        assert_eq!(fields, ["count", "name", "ref", "argv", "items", "grid", "x", "y"]);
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
        assert_eq!((outline.symbols.len(), outline.omitted), (500, 300));
    }

    fn replacement(code: &str, old: &str, new: &str) -> (Vec<Edit>, Rope) {
        let start = code.find(old).expect("the old text");
        let start_position = position_of(code, start);
        let old_end = start + old.len();
        let old_end_position = position_of(code, old_end);
        let mut text = code.to_owned();
        text.replace_range(start..old_end, new);
        let new_end = start + new.len();
        let new_end_position = position_of(&text, new_end);
        let edit = Edit {
            start_byte: start,
            old_end_byte: old_end,
            new_end_byte: new_end,
            start_position,
            old_end_position,
            new_end_position,
        };
        (vec![edit], Rope::from(text))
    }

    fn position_of(text: &str, at: usize) -> Point {
        let before = &text[..at];
        let line = before.bytes().filter(|byte| *byte == b'\n').count();
        let start = before.rfind('\n').map_or(0, |at| at + 1);
        Point::new(line, at - start)
    }

    fn insertion(code: &str, at: usize, extra: &str) -> (Vec<Edit>, Rope) {
        let position = position_of(code, at);
        let old_end_position = position;
        let mut text = code.to_owned();
        text.insert_str(at, extra);
        let new_end_position = position_of(&text, at + extra.len());
        let edit = Edit {
            start_byte: at,
            old_end_byte: at,
            new_end_byte: at + extra.len(),
            start_position: position,
            old_end_position,
            new_end_position,
        };
        (vec![edit], Rope::from(text))
    }

    fn wait_until(what: &str, check: impl Fn() -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            if check() {
                return true;
            }
            std::thread::yield_now();
        }
        panic!("waited in vain: {what}");
    }

    fn version_of(answer: &Answer) -> u64 {
        match answer {
            Answer::Done { version, .. } | Answer::Stopped { version, .. } => *version,
        }
    }

    fn wait_for_version(answers: &async_channel::Receiver<Answer>, version: u64) -> Answer {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            match answers.try_recv() {
                Ok(answer) => {
                    if version_of(&answer) >= version {
                        return answer;
                    }
                }
                Err(async_channel::TryRecvError::Empty) => {
                    assert!(Instant::now() < until, "no answer for version {version}");
                    std::thread::yield_now();
                }
                Err(async_channel::TryRecvError::Closed) => panic!("no answer for version {version}: closed"),
            }
        }
    }

    fn wait_for_done(answers: &async_channel::Receiver<Answer>, version: u64) -> Vec<Answer> {
        let until = Instant::now() + Duration::from_secs(60);
        let mut seen = Vec::new();
        loop {
            match answers.try_recv() {
                Ok(answer) => {
                    let done = matches!(&answer, Answer::Done { version: got, .. } if *got >= version);
                    seen.push(answer);
                    if done {
                        return seen;
                    }
                }
                Err(async_channel::TryRecvError::Empty) => {
                    assert!(Instant::now() < until, "no done answer for version {version}");
                    std::thread::yield_now();
                }
                Err(async_channel::TryRecvError::Closed) => panic!("no done answer for version {version}: closed"),
            }
        }
    }

    #[test]
    fn given_reader_when_a_name_is_replaced_then_the_new_outline_arrives() {
        // Given
        let code = "fn first() {}\n";
        let reader = OutlineReader::start(Language::Rust, Rope::from(code));
        let answers = reader.answers();
        wait_for_version(&answers, 0);

        // When
        let (edits, text) = replacement(code, "first", "second");
        reader.changed(edits, text);
        let answer = wait_for_version(&answers, 1);

        // Then
        let Answer::Done { version, outline } = answer else { panic!("not done: {answer:?}") };
        assert_eq!(version, 1);
        assert_eq!(outline.symbols[0].name, "second");
    }

    #[test]
    fn given_reader_when_a_line_is_inserted_above_then_lines_move_in_the_new_outline() {
        // Given
        let code = "fn first() {}\n";
        let reader = OutlineReader::start(Language::Rust, Rope::from(code));
        let answers = reader.answers();
        wait_for_version(&answers, 0);

        // When
        let (edits, text) = insertion(code, 0, "// new\n");
        reader.changed(edits, text);
        let answer = wait_for_version(&answers, 1);

        // Then
        let Answer::Done { outline, .. } = answer else { panic!("not done: {answer:?}") };
        assert_eq!(outline.symbols[0].line, 2);
    }

    #[test]
    fn given_large_text_being_read_when_the_text_changes_then_the_old_read_stops_and_only_the_latest_arrives() {
        // Given
        let code = "fn f() {}\n".repeat(150_000);
        let reader =
            Arc::new(OutlineReader::start_within(Language::Rust, Rope::from(code.clone()), Duration::from_secs(30)));
        let answers = reader.answers();
        assert!(wait_until("the first read to begin", || reader.is_parsing()));

        // When
        let (edits, text) = insertion(&code, code.len(), "// new\n");
        reader.changed(edits, text);
        let answered = wait_for_done(&answers, 1);

        // Then
        assert_eq!(answered.len(), 1, "{answered:?}");
        assert!(matches!(answered[0], Answer::Done { version: 1, .. }));
    }

    #[test]
    fn given_ten_megabytes_of_text_when_the_text_changes_then_the_call_returns_without_copying_it() {
        // Given
        let code = "fn f() {}\n".repeat(1_000_000);
        let reader = OutlineReader::start_within(Language::Rust, Rope::from(code.clone()), Duration::from_secs(10));
        let (edits, text) = insertion(&code, code.len(), "// new\n");

        // When
        let kept = text.clone();
        reader.changed(edits, text);
        let stored = reader.feed.state.lock().unwrap();
        let shared =
            kept.chunks().next().map(|part| part.as_ptr()) == stored.text.chunks().next().map(|part| part.as_ptr());
        drop(stored);

        // Then
        assert!(shared);
    }

    #[test]
    fn given_reader_that_takes_too_long_when_reading_then_it_says_that_the_time_limit_was_reached() {
        // Given
        let code = format!("{}fn x() {{}}", "(".repeat(200_000));
        let reader = OutlineReader::start_within(Language::Rust, Rope::from(code), Duration::from_millis(1));
        let answers = reader.answers();

        // When
        let answer = wait_for_version(&answers, 0);

        // Then
        assert_eq!(answer, Answer::Stopped { version: 0, why: Stuck::Timeout });
    }

    #[test]
    fn given_unclosed_call_when_reading_then_declarations_after_it_are_still_shown() {
        // Given
        let code = "function broken( {\n}\nfunction after() {}\n";

        // When
        let outline = outline_of("broken.js", code);

        // Then
        assert!(outline.has_errors);
        assert!(outline.symbols.iter().any(|symbol| symbol.name == "after"));
    }

    #[test]
    fn given_half_typed_function_when_reading_then_earlier_and_later_declarations_are_still_shown() {
        // Given
        let code = "def first():\n    pass\n\ndef half(:\n    pass\n\ndef after():\n    pass\n";

        // When
        let outline = outline_of("half.py", code);

        // Then
        assert!(outline.has_errors);
        assert!(outline.symbols.iter().any(|symbol| symbol.name == "first"));
        assert!(outline.symbols.iter().any(|symbol| symbol.name == "half"));
        assert!(outline.symbols.iter().any(|symbol| symbol.name == "after"));
    }

    fn type_five_times(reader: &Arc<OutlineReader>, code: &str) -> async_channel::Receiver<Answer> {
        let answers = reader.answers();
        let mut text = code.to_owned();
        for _ in 0..5 {
            let at = text.len();
            let (edits, rope) = insertion(&text, at, "// x\n");
            text.push_str("// x\n");
            reader.changed(edits, rope);
        }
        answers
    }

    #[test]
    fn given_many_edits_while_a_large_file_is_read_when_it_finishes_then_the_newest_version_arrives() {
        // Given
        let code = "fn f() {}\n".repeat(80_000);
        let reader =
            Arc::new(OutlineReader::start_within(Language::Rust, Rope::from(code.clone()), Duration::from_secs(30)));
        assert!(wait_until("the first read to begin", || reader.is_parsing()));

        // When
        let answers = type_five_times(&reader, &code);
        let answer = wait_for_version(&answers, 5);

        // Then
        assert_eq!(version_of(&answer), 5);
    }

    #[test]
    fn given_ten_megabytes_of_text_when_reading_begins_then_it_returns_without_parsing_it_first() {
        // Given
        let code = "fn f() {}\n".repeat(1_000_000);

        // When
        let began = Instant::now();
        let reader = OutlineReader::start_within(Language::Rust, Rope::from(code), Duration::from_secs(10));
        let spent = began.elapsed();

        // Then
        assert!(spent < Duration::from_millis(250), "starting took {spent:?}");
        drop(reader);
    }

    #[test]
    fn given_python_module_assignments_when_reading_then_upper_case_is_a_constant_and_other_names_are_variables() {
        // Given
        let code = "MAX_ITEMS = 10\nname = 'shop'\n";

        // When
        let outline = outline_of("config.py", code);

        // Then
        assert_eq!(names(&outline), ["MAX_ITEMS:Constant", "name:Variable"]);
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

    fn kotlin_with_locals(count: usize) -> String {
        let mut code = String::from("class Settings {\n    fun boot() {\n");
        for at in 0..count {
            code.push_str(&format!("        val local{at} = {at}\n"));
        }
        code.push_str("    }\n    val port = 8080\n}\n");
        code
    }

    fn swift_with_locals(count: usize) -> String {
        let mut code = String::from("struct Settings {\n    func boot() {\n");
        for at in 0..count {
            code.push_str(&format!("        let local{at} = {at}\n"));
        }
        code.push_str("    }\n    let port = 8080\n}\n");
        code
    }

    fn cpp_blank_words(text: &str) -> Vec<String> {
        let rope = Rope::from(text);
        let never = || false;
        let limit = Limit { deadline: Instant::now() + Duration::from_secs(10), cancel: &never };
        macro_blanks(&rope, &limit).unwrap().into_iter().map(|blank| rope.slice(blank.range).to_string()).collect()
    }

    fn kotlin_bindings_and_functions(bindings: usize, functions: usize) -> String {
        let mut code = String::new();
        for at in 0..bindings {
            code.push_str(&format!("val v{at} = {at}\n"));
        }
        for at in 0..functions {
            code.push_str(&format!("fun f{at}() {{}}\n"));
        }
        code
    }

    fn swift_bindings_and_functions(bindings: usize, functions: usize) -> String {
        let mut code = String::new();
        for at in 0..bindings {
            code.push_str(&format!("let v{at} = {at}\n"));
        }
        for at in 0..functions {
            code.push_str(&format!("func f{at}() {{}}\n"));
        }
        code
    }

    fn breadcrumb_names(outline: &Outline, offset: usize) -> Vec<String> {
        outline
            .breadcrumb(offset)
            .into_iter()
            .filter_map(|at| outline.symbols.get(at).map(|symbol| symbol.name.clone()))
            .collect()
    }

    fn keeps_identity(before: &Outline, after: &Outline, name: &str) -> bool {
        let Some(at) = before.symbols.iter().position(|symbol| symbol.name == name) else {
            return false;
        };
        let Some(identity) = before.identity(at) else {
            return false;
        };
        after.find(&identity).is_some()
    }

    #[test]
    fn given_kotlin_and_swift_locals_when_reading_then_members_stay_and_locals_fill_nothing() {
        // Given
        let kotlin = kotlin_with_locals(500);
        let swift = swift_with_locals(500);

        // When
        let kotlin_outline = outline_of("Settings.kt", &kotlin);
        let swift_outline = outline_of("Settings.swift", &swift);

        // Then
        assert_eq!(names(&kotlin_outline), ["Settings:Class", " boot:Method", " port:Property"]);
        assert_eq!(names(&swift_outline), ["Settings:Struct", " boot:Method", " port:Property"]);
        assert_eq!((kotlin_outline.omitted, swift_outline.omitted), (0, 0));
    }

    #[test]
    fn given_javascript_local_function_binding_when_reading_then_it_is_left_out() {
        // Given
        let code = "const top = () => {};\nfunction outer() { const local = () => {}; return local; }\n";

        // When
        let outline = outline_of("app.js", code);

        // Then
        assert_eq!(names(&outline), ["top:Function", "outer:Function"]);
    }

    #[test]
    fn given_go_local_anonymous_struct_and_local_declarations_when_reading_then_they_are_left_out() {
        // Given
        let code = "package p\ntype Server struct {\n  Name string\n}\nfunc (s *Server) Start() {\n  cases := []struct{ name string }{}\n  var local int\n  const inner = 2\n  _ = cases\n}\nconst LIMIT = 1\n";

        // When
        let outline = outline_of("server.go", code);

        // Then
        assert_eq!(names(&outline), ["Server:Struct", " Name:Property", "Start:Method", "LIMIT:Constant"]);
    }

    #[test]
    fn given_go_parenthesized_struct_when_reading_then_it_is_a_struct() {
        // Given
        let code = "package p\ntype Config (struct { Port int })\n";

        // When
        let outline = outline_of("config.go", code);

        // Then
        assert_eq!(names(&outline), ["Config:Struct"]);
    }

    #[test]
    fn given_kotlin_class_names_with_modifier_words_when_reading_then_only_real_modifiers_change_the_kind() {
        // Given
        let code =
            "class Metadata {}\nclass Myenum {}\ndata class Row(val id: Int)\nenum class Color {}\ninterface Api {}\n";

        // When
        let outline = outline_of("Kinds.kt", code);

        // Then
        assert_eq!(
            names(&outline),
            ["Metadata:Class", "Myenum:Class", "Row:Struct", " id:Property", "Color:Enum", "Api:Interface"]
        );
    }

    #[test]
    fn given_many_duplicate_kotlin_constructor_captures_when_reading_then_omitted_counts_each_declaration_once() {
        // Given
        let parameters: Vec<String> = (0..501).map(|at| format!("val p{at}: Int")).collect();
        let code = format!("class Many({})\n", parameters.join(", "));

        // When
        let outline = outline_of("Many.kt", &code);

        // Then
        assert_eq!((outline.symbols.len(), outline.omitted), (500, 2));
    }

    #[test]
    fn given_php_top_level_function_when_reading_then_it_is_a_function_and_a_method_stays_a_method() {
        // Given
        let code = "<?php\nfunction helper() {}\nclass Repo { public function find() {} }\n";

        // When
        let outline = outline_of("repo.php", code);

        // Then
        assert_eq!(names(&outline), ["helper:Function", "Repo:Class", " find:Method"]);
    }

    #[test]
    fn given_cpp_macros_after_punctuation_when_reading_then_they_are_blanked_as_in_the_class_diagram() {
        // Given
        let text = "class SHOP_EXPORT Order {\npublic:\n    SHOP_API void draw();\n};\n";

        // When
        let blanked = cpp_blank_words(text);

        // Then
        assert_eq!(blanked, ["SHOP_EXPORT", "SHOP_API"]);
    }

    #[test]
    fn given_two_cpp_fields_in_one_declaration_when_looking_at_each_name_then_each_has_its_own_breadcrumb() {
        // Given
        let code = "class W {\n  int x, y;\n};\n";
        let outline = outline_of("w.hpp", code);
        let x = code.find("x,").unwrap();
        let y = code.find("y;").unwrap();
        let at = |offset| -> Vec<String> {
            outline
                .breadcrumb(offset)
                .into_iter()
                .filter_map(|index| outline.symbols.get(index).map(|symbol| symbol.name.clone()))
                .collect()
        };

        // When
        let at_x = at(x);
        let at_y = at(y);

        // Then
        assert_eq!(at_x, ["W", "x"]);
        assert_eq!(at_y, ["W", "y"]);
    }

    #[test]
    fn given_aborted_parse_when_the_same_parser_reads_a_changed_prefix_then_the_new_declarations_are_read() {
        // Given
        let language = Language::Rust;
        let (grammar, query) = compile(language).unwrap();
        let mut parser = Parser::new();
        parser.set_language(&grammar).unwrap();
        let old = Rope::from("fn old() {}\n".repeat(20_000));
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let cancel = || calls.fetch_add(1, Ordering::Relaxed) >= 1;
        let limit = Limit { deadline: Instant::now() + Duration::from_secs(10), cancel: &cancel };
        let aborted = parse_tree(&mut parser, language, &old, None, &limit);
        let fresh = Rope::from("fn fresh() {}\n".repeat(20_000));
        let never = || false;
        let limit = Limit { deadline: Instant::now() + Duration::from_secs(10), cancel: &never };

        // When
        let parsed = parse_tree(&mut parser, language, &fresh, None, &limit).unwrap();
        let outline = extract(language, &query, parsed.read(), &fresh, &limit).unwrap();

        // Then
        assert!(matches!(aborted, Err(Stuck::Cancelled)));
        assert_eq!(outline.symbols.first().map(|symbol| symbol.name.as_str()), Some("fresh"));
        assert!(!outline.symbols.iter().any(|symbol| symbol.name == "old"));
    }

    #[test]
    fn given_kotlin_and_swift_top_level_bindings_when_reading_then_they_are_constants_and_variables() {
        // Given
        let kotlin = "val MAX = 10\nvar count = 0\nclass Box { val port = 80 }\n";
        let swift = "let MAX = 10\nvar count = 0\nstruct Box { let port = 80 }\n";

        // When
        let kotlin_outline = outline_of("Config.kt", kotlin);
        let swift_outline = outline_of("Config.swift", swift);

        // Then
        assert_eq!(names(&kotlin_outline), ["MAX:Constant", "count:Variable", "Box:Class", " port:Property"]);
        assert_eq!(names(&swift_outline), ["MAX:Constant", "count:Variable", "Box:Struct", " port:Property"]);
    }

    #[test]
    fn given_kotlin_constructor_parameters_without_val_or_var_when_reading_then_only_properties_are_listed() {
        // Given
        let code = "class Login(val name: String, @Inject tag: Int, private val count: Int, private other: Int)\n";

        // When
        let outline = outline_of("Login.kt", code);

        // Then
        assert_eq!(names(&outline), ["Login:Class", " name:Property", " count:Property"]);
    }

    #[test]
    fn given_many_kotlin_and_swift_top_level_bindings_when_reading_then_they_use_the_primary_quota() {
        // Given
        let kotlin = kotlin_bindings_and_functions(501, 499);
        let swift = swift_bindings_and_functions(501, 499);

        // When
        let kotlin_outline = outline_of("Many.kt", &kotlin);
        let swift_outline = outline_of("Many.swift", &swift);

        // Then
        assert_eq!((kotlin_outline.symbols.len(), kotlin_outline.omitted), (500, 500));
        assert_eq!((swift_outline.symbols.len(), swift_outline.omitted), (500, 500));
        assert_eq!(
            (
                kotlin_outline.symbols.first().map(|symbol| symbol.name.as_str()),
                kotlin_outline.symbols.last().map(|symbol| symbol.name.as_str()),
            ),
            (Some("v0"), Some("v499"))
        );
        assert_eq!(
            (
                swift_outline.symbols.first().map(|symbol| symbol.name.as_str()),
                swift_outline.symbols.last().map(|symbol| symbol.name.as_str()),
            ),
            (Some("v0"), Some("v499"))
        );
        assert!(kotlin_outline.symbols.iter().all(|symbol| symbol.kind == Kind::Constant));
        assert!(swift_outline.symbols.iter().all(|symbol| symbol.kind == Kind::Constant));
    }

    #[test]
    fn given_sibling_names_in_one_declaration_when_looking_at_each_name_then_each_has_its_own_breadcrumb() {
        // Given
        let go = "package p\ntype S struct {\n  alpha, beta int\n}\nvar gamma, delta int\n";
        let go_outline = outline_of("values.go", go);
        let swift = "enum E {\n  case one, two\n}\nstruct S {\n  let first = 1, second = 2\n}\n";
        let swift_outline = outline_of("values.swift", swift);
        let cpp = "void foo(), bar();\n";
        let cpp_outline = outline_of("values.cpp", cpp);

        // When
        let at = |code: &str, name: &str| code.find(name).unwrap();
        let go_alpha = breadcrumb_names(&go_outline, at(go, "alpha"));
        let go_beta = breadcrumb_names(&go_outline, at(go, "beta"));
        let go_gamma = breadcrumb_names(&go_outline, at(go, "gamma"));
        let go_delta = breadcrumb_names(&go_outline, at(go, "delta"));
        let swift_one = breadcrumb_names(&swift_outline, at(swift, "one"));
        let swift_two = breadcrumb_names(&swift_outline, at(swift, "two"));
        let swift_first = breadcrumb_names(&swift_outline, at(swift, "first"));
        let swift_second = breadcrumb_names(&swift_outline, at(swift, "second"));
        let cpp_foo = breadcrumb_names(&cpp_outline, at(cpp, "foo"));
        let cpp_bar = breadcrumb_names(&cpp_outline, at(cpp, "bar"));

        // Then
        assert_eq!(go_alpha, ["S", "alpha"]);
        assert_eq!(go_beta, ["S", "beta"]);
        assert_eq!(go_gamma, ["gamma"]);
        assert_eq!(go_delta, ["delta"]);
        assert_eq!(swift_one, ["E", "one"]);
        assert_eq!(swift_two, ["E", "two"]);
        assert_eq!(swift_first, ["S", "first"]);
        assert_eq!(swift_second, ["S", "second"]);
        assert_eq!(cpp_foo, ["foo"]);
        assert_eq!(cpp_bar, ["bar"]);
    }

    #[test]
    fn given_php_trait_rust_macro_and_cpp_function_macro_when_reading_then_their_kinds_match_their_roles() {
        // Given
        let php = "<?php\ntrait Share {}\n";
        let rust = "macro_rules! example { () => {}; }\n";
        let cpp = "#define MAX(a, b) ((a) > (b) ? (a) : (b))\n#define LIMIT 10\n";

        // When
        let php_outline = outline_of("Share.php", php);
        let rust_outline = outline_of("lib.rs", rust);
        let cpp_outline = outline_of("limits.hpp", cpp);

        // Then
        assert_eq!(names(&php_outline), ["Share:Interface"]);
        assert_eq!(names(&rust_outline), ["example:Function"]);
        assert_eq!(names(&cpp_outline), ["MAX:Function", "LIMIT:Constant"]);
    }

    #[test]
    fn given_same_method_in_different_rust_traits_when_finding_by_identity_then_the_trait_is_kept() {
        // Given
        let before = outline_of("lib.rs", "impl Alpha for T {\n    fn run() {}\n}\n");
        let after = outline_of("lib.rs", "impl Bravo for T {\n    fn run() {}\n}\n");

        // When / Then
        assert_eq!(names(&before), ["impl Alpha for T:Module", " run:Method"]);
        assert_eq!(names(&after), ["impl Bravo for T:Module", " run:Method"]);
        assert!(!keeps_identity(&before, &after, "run"));
    }

    #[test]
    fn given_preprocessor_macro_named_like_an_export_macro_when_reading_then_the_define_keeps_its_name() {
        // Given
        let code = "#define SHOP_API visibility\nclass Order {\n  SHOP_API void draw();\n};\n";

        // When
        let outline = outline_of("order.h", code);
        let blanks = cpp_blank_words("#define SHOP_API visibility\n");

        // Then
        assert_eq!(names(&outline), ["SHOP_API:Constant", "Order:Class", " draw:Method"]);
        assert_eq!(blanks, Vec::<String>::new());
    }

    #[test]
    fn given_cancelled_read_when_scanning_cpp_macros_then_it_stops_as_cancelled() {
        // Given
        let rope = Rope::from(format!("#define X {}\n", "A ".repeat(100_000)));
        let cancel = AtomicBool::new(true);
        let limit =
            Limit { deadline: Instant::now() + Duration::from_secs(10), cancel: &|| cancel.load(Ordering::Relaxed) };

        // When
        let result = macro_blanks(&rope, &limit);

        // Then
        assert!(matches!(result, Err(Stuck::Cancelled)));
    }

    #[test]
    fn given_javascript_destructured_siblings_when_looking_at_each_name_then_each_has_its_own_breadcrumb() {
        // Given
        let code = "const { alpha, beta } = config;\nconst [gamma, delta] = items;\n";

        // When
        let outline = outline_of("app.js", code);
        let at = |name: &str| code.find(name).unwrap();
        let crumbs = [
            breadcrumb_names(&outline, at("alpha")),
            breadcrumb_names(&outline, at("beta")),
            breadcrumb_names(&outline, at("gamma")),
            breadcrumb_names(&outline, at("delta")),
        ];

        // Then
        assert_eq!(names(&outline), ["alpha:Constant", "beta:Constant", "gamma:Constant", "delta:Constant"]);
        assert_eq!(crumbs, [["alpha"], ["beta"], ["gamma"], ["delta"]]);
    }

    #[test]
    fn given_python_tuple_and_chained_assignments_when_reading_then_all_targets_are_listed() {
        // Given
        let code = "a, b = pair\nc = d = 1\nclass Box:\n    left, right = pair\n    x = y = 2\n";

        // When
        let outline = outline_of("values.py", code);

        // Then
        assert_eq!(
            names(&outline),
            [
                "a:Variable",
                "b:Variable",
                "c:Variable",
                "d:Variable",
                "Box:Class",
                " left:Property",
                " right:Property",
                " x:Property",
                " y:Property",
            ]
        );
    }

    #[test]
    fn given_expression_bodies_and_initializers_when_only_their_values_change_then_identity_stays() {
        // Given
        let pairs = [
            ("A.cs", "class A { int F() => 1; }\n", "class A { int F() => 2; }\n", "F"),
            ("app.ts", "const runTask = () => doThing();\n", "const runTask = () => doOther();\n", "runTask"),
            ("app.ts", "const MAX = 10;\n", "const MAX = 20;\n", "MAX"),
            ("lib.rs", "const MAX: usize = 10;\n", "const MAX: usize = 20;\n", "MAX"),
            ("lib.rs", "macro_rules! example { () => { 1 }; }\n", "macro_rules! example { () => { 2 }; }\n", "example"),
            ("config.py", "MAX = 10\n", "MAX = 20\n", "MAX"),
            ("limits.hpp", "#define MAX 10\n", "#define MAX 20\n", "MAX"),
            ("Config.kt", "val MAX = 10\n", "val MAX = 20\n", "MAX"),
            ("Config.swift", "let MAX = 10\n", "let MAX = 20\n", "MAX"),
            (
                "config.go",
                "type Reader interface {\n\tRead() error\n}\n",
                "type Reader interface {\n\tRead() error\n\tClose() error\n}\n",
                "Reader",
            ),
            ("limits.hpp", "struct C { int count{1}; };\n", "struct C { int count{2}; };\n", "count"),
            ("Config.kt", "class B { val count by lazy { 1 } }\n", "class B { val count by lazy { 2 } }\n", "count"),
            (
                "Config.swift",
                "struct B { var count: Int { didSet { print(1) } } }\n",
                "struct B { var count: Int { didSet { print(2) } } }\n",
                "count",
            ),
        ];

        // When
        let kept: Vec<bool> = pairs
            .iter()
            .map(|(path, before, after, name)| {
                keeps_identity(&outline_of(path, before), &outline_of(path, after), name)
            })
            .collect();

        // Then
        assert_eq!(kept, [true; 13]);
    }

    #[test]
    fn given_typescript_function_binding_when_parameter_types_change_then_identity_is_not_kept() {
        // Given
        let before = outline_of("app.ts", "const run = (x: number) => x;\n");
        let after = outline_of("app.ts", "const run = (x: string) => x;\n");

        // When
        let kept = keeps_identity(&before, &after, "run");

        // Then
        assert!(!kept);
    }

    #[test]
    fn given_php_semicolon_namespaces_when_the_first_declaration_is_gone_then_identity_stays_in_its_namespace() {
        // Given
        let before = outline_of("a.php", "<?php\nnamespace A;\nfunction run() {}\nnamespace B;\nfunction run() {}\n");
        let after = outline_of("a.php", "<?php\nnamespace A;\nnamespace B;\nfunction run() {}\n");

        // When
        let kept = keeps_identity(&before, &after, "run");

        // Then
        assert_eq!(names(&before), ["A:Module", " run:Function", "B:Module", " run:Function"]);
        assert!(!kept);
    }

    #[test]
    fn given_cpp_valid_struct_variable_when_reading_then_no_phantom_struct_is_listed() {
        // Given
        let lower = "struct ITEM {};\nstruct ITEM item;\n";
        let upper = "struct ITEM {};\nstruct ITEM VALUE;\n";

        // When
        let lower_outline = outline_of("item.h", lower);
        let upper_outline = outline_of("item.h", upper);

        // Then
        assert!(!lower_outline.has_errors);
        assert_eq!(names(&lower_outline), ["ITEM:Struct", "item:Variable"]);
        assert_eq!(names(&upper_outline), ["ITEM:Struct", "VALUE:Variable"]);
    }

    #[test]
    fn given_a_method_with_a_long_parameter_list_when_the_last_parameter_changes_then_identity_is_not_kept() {
        // Given
        let parameters: Vec<String> = (0..80).map(|at| format!("int p{at}")).collect();
        let before = format!("class A {{\n  void run({}, int last) {{}}\n}}\n", parameters.join(", "));
        let after = format!("class A {{\n  void run({}, long last) {{}}\n}}\n", parameters.join(", "));

        // When
        let kept = keeps_identity(&outline_of("A.java", &before), &outline_of("A.java", &after), "run");

        // Then
        assert!(!kept);
    }

    #[test]
    fn given_cpp_elaborated_types_when_reading_then_they_are_not_listed_as_declarations() {
        // Given
        let code = "struct stat { int x; };\nint f(struct stat s);\nclass Foo {};\nclass Foo *make();\n";

        // When
        let outline = outline_of("types.hpp", code);

        // Then
        assert_eq!(names(&outline), ["stat:Struct", " x:Property", "f:Function", "Foo:Class", "make:Function"]);
    }

    #[test]
    fn given_cpp_top_level_variables_and_constants_when_reading_then_they_are_listed_without_locals() {
        // Given
        let code = "int retries = 3;\nconstexpr int max_retries = 5;\nconst int limit = 2;\nvoid f() { int local = 1; }\nnamespace N { int count = 2; }\n";

        // When
        let outline = outline_of("limits.hpp", code);

        // Then
        assert_eq!(
            names(&outline),
            ["retries:Variable", "max_retries:Constant", "limit:Constant", "f:Function", "N:Module", " count:Variable",]
        );
    }

    #[test]
    fn given_cpp_macro_head_with_comments_or_line_breaks_when_reading_then_the_class_name_is_read() {
        // Given
        let cases =
            ["class API /* note */ Foo { int x; };\n", "class\nAPI Foo { int x; };\n", "class API\nFoo { int x; };\n"];

        // When
        let outlines: Vec<_> = cases.iter().map(|code| outline_of("head.hpp", code)).collect();

        // Then
        assert!(outlines.iter().all(|outline| names(outline) == ["Foo:Class", " x:Property"]));
        let variable = outline_of("head.hpp", "struct API {}; struct API Response;\n");
        assert_eq!(names(&variable), ["API:Struct", "Response:Variable"]);
    }

    #[test]
    fn given_single_initialized_and_computed_declarations_when_looking_inside_them_then_the_crumb_keeps_the_name() {
        // Given
        let cpp = "class W { int count = compute(); };\n";
        let cpp_outline = outline_of("w.hpp", cpp);
        let swift = "struct Order { var full: String { let a = \"x\"; return a } }\n";
        let swift_outline = outline_of("Order.swift", swift);
        let go = "package p\ntype S struct {\n  Name string\n}\n";
        let go_outline = outline_of("s.go", go);
        let java = "class Box { int left, right; int count = 3; }\n";
        let java_outline = outline_of("Box.java", java);
        let csharp = "class Box { int left, right; int count = 3; }\n";
        let csharp_outline = outline_of("Box.cs", csharp);
        let cpp_proto = "class W { void draw(); int x; };\nvoid foo();\n";
        let cpp_proto_outline = outline_of("w.hpp", cpp_proto);
        let python = "class Repo:\n    name = load()\nMAX = compute()\n";
        let python_outline = outline_of("repo.py", python);

        // When / Then
        assert_eq!(breadcrumb_names(&cpp_outline, cpp.find("count").unwrap()), ["W", "count"]);
        assert_eq!(breadcrumb_names(&cpp_outline, cpp.find("compute").unwrap()), ["W", "count"]);
        assert_eq!(breadcrumb_names(&swift_outline, swift.find("full").unwrap()), ["Order", "full"]);
        assert_eq!(breadcrumb_names(&swift_outline, swift.find("return").unwrap()), ["Order", "full"]);
        assert_eq!(breadcrumb_names(&go_outline, go.find("string").unwrap()), ["S", "Name"]);
        assert_eq!(breadcrumb_names(&java_outline, java.find("left").unwrap()), ["Box", "left"]);
        assert_eq!(breadcrumb_names(&java_outline, java.find("right").unwrap()), ["Box", "right"]);
        assert_eq!(breadcrumb_names(&java_outline, java.find("3").unwrap()), ["Box", "count"]);
        assert_eq!(breadcrumb_names(&csharp_outline, csharp.find("left").unwrap()), ["Box", "left"]);
        assert_eq!(breadcrumb_names(&csharp_outline, csharp.find("right").unwrap()), ["Box", "right"]);
        assert_eq!(breadcrumb_names(&csharp_outline, csharp.find("3").unwrap()), ["Box", "count"]);
        assert_eq!(breadcrumb_names(&cpp_proto_outline, cpp_proto.find("void").unwrap()), ["W", "draw"]);
        assert_eq!(breadcrumb_names(&cpp_proto_outline, cpp_proto.rfind("void").unwrap()), ["foo"]);
        assert_eq!(breadcrumb_names(&python_outline, python.find("load").unwrap()), ["Repo", "name"]);
        assert_eq!(breadcrumb_names(&python_outline, python.find("compute").unwrap()), ["MAX"]);
    }

    #[test]
    fn given_rust_local_constants_and_statics_when_reading_then_only_top_level_and_associated_ones_are_listed() {
        // Given
        let code = "const TOP: i32 = 1;\nstatic GLOBAL: i32 = 2;\nfn f() { const LOCAL: i32 = 1; static LOCAL2: i32 = 2; }\nstruct S;\nimpl S { const ASSOC: i32 = 3; }\n";

        // When
        let outline = outline_of("lib.rs", code);

        // Then
        assert_eq!(
            names(&outline),
            ["TOP:Constant", "GLOBAL:Constant", "f:Function", "S:Struct", "impl S:Module", " ASSOC:Constant",]
        );
    }

    #[test]
    fn given_kotlin_named_and_unnamed_companion_objects_when_reading_then_both_are_listed() {
        // Given
        let code = "class Foo {\n    companion object {\n        fun create() {}\n    }\n}\nclass Bar {\n    companion object Factory {\n        fun make() {}\n    }\n}\n";

        // When
        let outline = outline_of("Companions.kt", code);

        // Then
        assert_eq!(
            names(&outline),
            ["Foo:Class", " Companion:Class", "  create:Method", "Bar:Class", " Factory:Class", "  make:Method",]
        );
    }

    #[test]
    fn given_cpp_all_caps_classes_with_labels_constructors_or_bases_when_reading_then_they_keep_their_names() {
        // Given
        let cases = [
            ("class API {\npublic:\n    void f();\n};\n", vec!["API:Class", " f:Method"]),
            ("struct API {\npublic:\n    int x;\n};\n", vec!["API:Struct", " x:Property"]),
            ("class API {\n  API();\n};\n", vec!["API:Class", " API:Method"]),
            ("class URL :\n    Base {};\n", vec!["URL:Class"]),
        ];

        // When
        let outlines: Vec<_> = cases.iter().map(|(code, _)| outline_of("allcaps.hpp", code)).collect();

        // Then
        assert_eq!(
            outlines.iter().map(names).collect::<Vec<_>>(),
            cases.iter().map(|(_, expected)| expected.clone()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn given_cpp_common_declarator_forms_when_reading_then_variables_aliases_macros_and_operators_are_listed() {
        // Given
        let code = "static const char* kName = \"x\";\nint a[2] = {1, 2};\nint& r = value;\nint** pp;\ntypedef struct Node* NodeRef;\nint (*fp)(int);\nint (*fp2)(int) = 0;\ntypedef int (*Fn)(int);\nauto [left, right] = pair;\nint retries [[maybe_unused]] = 3;\nint*& ref_ptr = p;\nint&* ptr_ref = p;\n#ifdef X\nint flags = 1;\n#endif\nextern \"C\" { int c_var = 1; }\ntemplate<class T> constexpr T value = 0;\nclass A { bool operator==(const A&) const; int (A::*member_fp)(int); };\n";

        // When
        let outline = outline_of("forms.hpp", code);

        // Then
        assert_eq!(
            names(&outline),
            [
                "kName:Constant",
                "a:Variable",
                "r:Variable",
                "pp:Variable",
                "NodeRef:Type",
                "fp:Variable",
                "fp2:Variable",
                "Fn:Type",
                "left:Variable",
                "right:Variable",
                "retries:Variable",
                "ref_ptr:Variable",
                "ptr_ref:Variable",
                "flags:Variable",
                "c_var:Variable",
                "value:Constant",
                "A:Class",
                " operator==:Method",
                " member_fp:Property",
            ]
        );
    }

    #[test]
    fn given_cpp_enum_head_macros_when_reading_then_the_enum_is_read() {
        // Given
        let cases = [
            "enum Color { Red };\n",
            "enum MY_API Color { Red };\n",
            "enum Q_DECL_EXPORT Color { Red };\n",
            "enum API Color { Red };\n",
            "enum class MY_API Color { Red };\n",
            "enum API : int { Red };\n",
            "enum class Status : int { Ready };\n",
        ];

        // When
        let outlines: Vec<_> = cases.iter().map(|code| outline_of("color.hpp", code)).collect();

        // Then
        let mut expected = vec![vec!["Color:Enum".to_owned()]; 5];
        expected.push(vec!["API:Enum".to_owned()]);
        expected.push(vec!["Status:Enum".to_owned()]);
        assert_eq!(outlines.iter().map(names).collect::<Vec<_>>(), expected);
    }

    #[test]
    fn given_cpp_function_type_parameters_when_reading_then_they_are_not_declarations() {
        // Given
        let code = "void f(void cb(int));\nclass A {\n  void draw(void cb(int));\n};\nint (*fp)(int);\n";

        // When
        let outline = outline_of("params.hpp", code);

        // Then
        assert_eq!(names(&outline), ["f:Function", "A:Class", " draw:Method", "fp:Variable"]);
        assert_eq!(breadcrumb_names(&outline, code.find("cb").unwrap()), ["f"]);
        assert_eq!(breadcrumb_names(&outline, code.rfind("cb").unwrap()), ["A", "draw"]);
    }

    #[test]
    fn given_cpp_comment_markers_inside_literals_when_reading_then_macros_after_them_are_still_blanked() {
        // Given
        let cases = [
            (
                "const char* glob = \"**/*.rs\";\nclass MY_EXPORT Order { int x; };\n",
                vec!["glob:Constant", "Order:Class", " x:Property"],
            ),
            (
                "const char* url = \"http://example\";\nclass MY_EXPORT Order { int x; };\n",
                vec!["url:Constant", "Order:Class", " x:Property"],
            ),
            (
                "char slash = '/'; const char* s = \"/*\";\nclass MY_EXPORT Order { int x; };\n",
                vec!["slash:Variable", "s:Constant", "Order:Class", " x:Property"],
            ),
            (
                "const char* raw = R\"(/* //)\";\nclass MY_EXPORT Order { int x; };\n",
                vec!["raw:Constant", "Order:Class", " x:Property"],
            ),
        ];

        // When
        let outlines: Vec<_> = cases.iter().map(|(code, _)| outline_of("strings.hpp", code)).collect();

        // Then
        assert_eq!(
            outlines.iter().map(names).collect::<Vec<_>>(),
            cases.iter().map(|(_, expected)| expected.clone()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn given_cpp_function_type_typedef_and_conversion_operators_when_reading_then_both_are_listed() {
        // Given
        let code = "typedef int Fn(int);\ntypedef int (*Fp)(int);\nclass A {\n  operator int() const;\n  operator bool() const { return true; }\n};\n";

        // When
        let outline = outline_of("ops.hpp", code);

        // Then
        assert_eq!(
            names(&outline),
            ["Fn:Type", "Fp:Type", "A:Class", " operator int:Method", " operator bool:Method",]
        );
    }

    #[test]
    fn given_cpp_masked_read_when_editing_then_the_unmasked_tree_stays_the_base() {
        // Given
        let language = Language::Cpp;
        let (grammar, _) = compile(language).unwrap();
        let mut parser = Parser::new();
        parser.set_language(&grammar).unwrap();
        let never = || false;
        let limit = Limit { deadline: Instant::now() + Duration::from_secs(10), cancel: &never };
        let text = Rope::from("class API Foo { int x; };\n");

        // When
        let parsed = parse_tree(&mut parser, language, &text, None, &limit).unwrap();
        let mut fresh_parser = Parser::new();
        fresh_parser.set_language(&grammar).unwrap();
        let unmasked = parse_cpp(&mut fresh_parser, &text, None, &[], &limit).unwrap();

        // Then
        assert!(parsed.read.is_some());
        assert_eq!(parsed.base.root_node().to_sexp(), unmasked.root_node().to_sexp());
        assert_ne!(parsed.base.root_node().to_sexp(), parsed.read().root_node().to_sexp());
    }

    #[test]
    fn given_script_overloads_with_different_string_literal_spacing_when_text_changes_then_each_signature_stays() {
        // Given
        let before =
            outline_of("lib.ts", "declare function run(x: \"a b\"): void;\ndeclare function run(x: \"a  b\"): void;\n");
        let first = before.identity(0).unwrap();
        let second = before.identity(1).unwrap();
        let after = outline_of(
            "lib.ts",
            "\ndeclare function run(x: \"a b\"): void;\ndeclare function run(x: \"a  b\"): void;\n",
        );

        // When
        let found = (after.find_after_change(&first), after.find_after_change(&second));
        let spaced = outline_of("lib.ts", "declare  function\nrun(x: number): void;\n");
        let tight = outline_of("lib.ts", "declare function run(x: number): void;\n");

        // Then
        assert_ne!(before.symbols[0].signature, before.symbols[1].signature);
        assert_eq!(found, (Some(0), Some(1)));
        assert_eq!(spaced.symbols[0].signature, tight.symbols[0].signature);
    }

    #[test]
    fn given_swift_top_level_bindings_with_modifiers_when_reading_then_let_is_a_constant() {
        // Given
        let code = "let A = 1\nprivate let B = 2\n@MainActor let C = 3\npublic static let D = 4\nprivate var E = 5\nstruct S {\n  private let x = 1\n}\n";

        // When
        let outline = outline_of("Config.swift", code);

        // Then
        assert_eq!(
            names(&outline),
            ["A:Constant", "B:Constant", "C:Constant", "D:Constant", "E:Variable", "S:Struct", " x:Property",]
        );
    }

    #[test]
    fn given_deep_expression_inside_signature_when_reading_then_it_does_not_overflow() {
        // Given
        let expression = "1 + ".repeat(100_000) + "1";
        let code = format!("fn run(x: [u8; {expression}]) {{}}\n");

        // When
        let outline = outline_of("deep_signature.rs", &code);

        // Then
        assert_eq!(names(&outline), ["run:Function"]);
    }

    #[test]
    fn given_cpp_constrained_function_when_requires_clause_changes_then_identity_is_not_kept() {
        // Given
        let before = outline_of("constraint.hpp", "template<class T> requires Integral<T> void run(T x) {}\n");
        let wanted = before.identity(0).unwrap();
        let after = outline_of("constraint.hpp", "template<class T> requires Floating<T> void run(T x) {}\n");
        let moved = outline_of("constraint.hpp", "\ntemplate<class T> requires Integral<T> void run(T x) {}\n");

        // When
        let changed = after.find_after_change(&wanted);
        let shifted = moved.find_after_change(&wanted);

        // Then
        assert_eq!(names(&before), ["run:Function"]);
        assert_eq!(changed, None);
        assert_eq!(shifted, Some(0));
    }

    #[test]
    fn given_python_mixed_case_tuple_assignment_when_reading_then_each_target_has_its_own_kind() {
        // Given
        let code = "MAX, name = 1, 2\n";

        // When
        let outline = outline_of("values.py", code);

        // Then
        assert_eq!(names(&outline), ["MAX:Constant", "name:Variable"]);
    }

    #[test]
    fn given_cpp_constraint_with_string_literal_when_its_spacing_changes_then_identity_is_not_kept() {
        // Given
        let before =
            outline_of("constraint.hpp", "template<class T> requires (sizeof(\"a  b\") == 4) void run(T x) {}\n");
        let wanted = before.identity(0).unwrap();
        let after =
            outline_of("constraint.hpp", "template<class T> requires (sizeof(\"a b\") == 4) void run(T x) {}\n");

        // When
        let kept = after.find_after_change(&wanted);

        // Then
        assert_eq!(names(&before), ["run:Function"]);
        assert_eq!(kept, None);
    }

    #[test]
    fn given_ruby_qualified_classes_when_finding_after_change_then_each_method_keeps_its_scope() {
        // Given
        let before = "class A::Worker\n  def run\n  end\nend\nclass B::Worker\n  def run\n  end\nend\n";
        let outline = outline_of("workers.rb", before);
        let after = outline_of("workers.rb", &format!("# note\n{before}"));

        // When
        let found: Vec<_> = (0..outline.symbols.len())
            .filter(|&at| outline.symbols[at].name == "run")
            .map(|at| after.find_after_change(&outline.identity(at).unwrap()))
            .collect();

        // Then
        assert_eq!(names(&outline), ["A::Worker:Class", " run:Method", "B::Worker:Class", " run:Method"]);
        assert_eq!(found, [Some(1), Some(3)]);
    }

    fn ruby_with_hidden_twin() -> String {
        let mut code = String::from("class C\n  def run()\n  end\nend\n");
        for at in 0..498 {
            code.push_str(&format!("class F{at}\nend\n"));
        }
        code.push_str("class C\n  def run()\n  end\nend\n");
        code
    }

    #[test]
    fn given_visible_declaration_with_twin_beyond_limit_when_finding_after_change_then_none() {
        // Given
        let code = ruby_with_hidden_twin();

        // When
        let outline = outline_of("many.rb", &code);
        let run = outline.symbols.iter().position(|symbol| symbol.name == "run").unwrap();
        let wanted = outline.identity(run).unwrap();
        let found = outline.find_after_change(&wanted);

        // Then
        assert_eq!(outline.symbols.len(), 500);
        assert_eq!(outline.omitted, 2);
        assert_eq!(found, None);
    }

    #[test]
    fn given_cancelled_wide_python_targets_when_scanning_then_it_stops_as_cancelled() {
        // Given
        let code = format!("{} = 1\n", vec!["name"; 1_000].join(", "));
        let (grammar, _) = compile(Language::Python).unwrap();
        let mut parser = Parser::new();
        parser.set_language(&grammar).unwrap();
        let tree = parser.parse(&code, None).unwrap();
        let statement = tree.root_node().named_child(0).unwrap();
        let assignment = statement.named_child(0).unwrap();
        let left = assignment.child_by_field_name("left").unwrap();
        let cancel = AtomicBool::new(true);
        let limit =
            Limit { deadline: Instant::now() + Duration::from_secs(10), cancel: &|| cancel.load(Ordering::Relaxed) };

        // When
        let targets = python_targets(left, &limit);

        // Then
        assert!(matches!(targets, Err(Stuck::Cancelled)));
    }

    #[test]
    fn given_hidden_run_in_dropped_unique_class_when_finding_visible_run_after_change_then_it_stays() {
        // Given
        let fillers: String = (0..499).map(|at| format!("def fill{at}\nend\n")).collect();
        let code = format!("def run\nend\n{fillers}class D\n  def run\n  end\nend\n");

        // When
        let outline = outline_of("unique.rb", &code);
        let run = outline.symbols.iter().position(|symbol| symbol.name == "run").unwrap();
        let found = outline.find_after_change(&outline.identity(run).unwrap());

        // Then
        assert_eq!((outline.symbols.len(), outline.omitted), (500, 2));
        assert_eq!(found, Some(run));
    }

    #[test]
    fn given_typescript_string_named_ambient_module_when_reading_then_module_and_members_are_nested() {
        // Given
        let code = "declare module \"pkg\" {\n  export function f(): void;\n  export interface X { y: number }\n}\n";

        // When
        let outline = outline_of("pkg.ts", code);

        // Then
        assert_eq!(names(&outline), ["pkg:Module", " f:Function", " X:Interface", "  y:Property"]);
    }

    #[test]
    fn given_cancelled_scan_inside_cpp_literal_when_scanning_then_it_stops_as_cancelled() {
        // Given
        let rope = Rope::from(format!("const char* s = \"{}\";\n", "a".repeat(100_000)));
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let cancel = || calls.fetch_add(1, Ordering::Relaxed) >= 2;
        let limit = Limit { deadline: Instant::now() + Duration::from_secs(10), cancel: &cancel };

        // When
        let result = macro_blanks(&rope, &limit);

        // Then
        assert!(matches!(result, Err(Stuck::Cancelled)));
    }

    #[test]
    fn given_typescript_ambient_declarations_when_reading_then_all_their_members_are_listed() {
        // Given
        let code = "declare const __DEV__: boolean;\ndeclare function pkgFn(): void;\ndeclare namespace NS {\n  function nsFn(): void;\n  const nsExp: number;\n}\ndeclare module \"pkg\" {\n  export function localFn(): void;\n  export interface Inner { value: number }\n}\n";

        // When
        let outline = outline_of("ambient.ts", code);

        // Then
        assert_eq!(
            names(&outline),
            [
                "__DEV__:Constant",
                "pkgFn:Function",
                "NS:Module",
                " nsFn:Function",
                " nsExp:Constant",
                "pkg:Module",
                " localFn:Function",
                " Inner:Interface",
                "  value:Property",
            ]
        );
    }

    #[test]
    fn given_cpp_macro_before_type_head_at_start_when_reading_then_the_type_is_read() {
        // Given
        let cases = [
            "MY_EXPORT struct Foo { int x; };\n",
            "// license\nMY_EXPORT class Foo { void f(); };\n",
            "MY_API enum class Color { Red };\n",
            "MY_API namespace N { int x; }\n",
            "MY_API template<class T> T value();\n",
        ];

        // When
        let outlines: Vec<_> = cases.iter().map(|code| outline_of("start.hpp", code)).collect();

        // Then
        assert!(outlines[0].symbols.iter().any(|symbol| symbol.name == "Foo"));
        assert!(outlines[1].symbols.iter().any(|symbol| symbol.name == "Foo"));
        assert!(outlines[2].symbols.iter().any(|symbol| symbol.name == "Color"));
        assert!(outlines[3].symbols.iter().any(|symbol| symbol.name == "N"));
        assert!(outlines[4].symbols.iter().any(|symbol| symbol.name == "value"), "{:?}", names(&outlines[4]));
    }

    #[test]
    fn given_field_or_property_type_when_it_changes_then_identity_is_not_kept() {
        // Given
        let cases = [
            ("Field.java", "class A { int count = 0; }\n", "class A { long count = 0; }\n", "count"),
            ("Field.cs", "class A { int count = 0; }\n", "class A { long count = 0; }\n", "count"),
            (
                "field.php",
                "<?php class A { public int $count = 0; }\n",
                "<?php class A { public string $count = 0; }\n",
                "$count",
            ),
        ];

        // When
        let kept: Vec<_> = cases
            .iter()
            .map(|(path, before, after, name)| {
                let old = outline_of(path, before);
                let at = old.symbols.iter().position(|symbol| symbol.name == *name);
                let wanted = at.and_then(|at| old.identity(at));
                let new = outline_of(path, after);
                wanted.and_then(|identity| new.find_after_change(&identity))
            })
            .collect();

        // Then
        assert_eq!(kept, [None, None, None]);
    }

    #[test]
    fn given_cpp_function_pointer_and_member_pointer_arrays_when_reading_then_they_are_listed() {
        // Given
        let code =
            "int (*fps[2])(int);\ntypedef int (*FnArray[2])(int);\nint A::*ptr;\nclass A { int A::*ptrs[2]; };\n";

        // When
        let outline = outline_of("arrays.hpp", code);

        // Then
        assert_eq!(names(&outline), ["fps:Variable", "FnArray:Type", "ptr:Variable", "A:Class", " ptrs:Property"]);
    }

    #[test]
    fn given_typescript_unicode_identifier_after_let_when_reading_then_kinds_are_read_without_panicking() {
        // Given
        let code = "let 서울 = 1;\nconst 부산 = 2;\nlet\t대구 = 3;\n";

        // When
        let outline = outline_of("names.ts", code);

        // Then
        assert_eq!(names(&outline), ["서울:Variable", "부산:Constant", "대구:Variable"]);
    }

    #[test]
    fn given_cpp_malformed_field_before_multibyte_text_when_reading_then_it_does_not_panic() {
        // Given
        let cases = ["class A { int x😀; };\n", "struct S { int a…b; };\n"];

        // When
        let outlines: Vec<_> = cases.iter().map(|code| outline_of("broken.hpp", code)).collect();

        // Then
        assert!(outlines.iter().all(|outline| outline.has_errors));
        assert!(outlines[0].symbols.iter().any(|symbol| symbol.name == "A"));
        assert!(outlines[1].symbols.iter().any(|symbol| symbol.name == "S"));
    }

    #[test]
    fn given_cpp_all_caps_variable_before_type_head_when_masking_then_the_variable_stays() {
        // Given
        let cases = [
            "int MAX;\nstruct API Foo { int x; };\n",
            "int MAX;\nclass Foo { int x; };\nfn broken( {\n",
            "const char* NAME;\nstruct API Foo { int x; };\n",
        ];

        // When
        let outlines: Vec<_> = cases.iter().map(|code| outline_of("mask.hpp", code)).collect();

        // Then
        assert!(outlines.iter().all(|outline| outline.symbols.iter().any(|symbol| symbol.name == "MAX")
            || outline.symbols.iter().any(|symbol| symbol.name == "NAME")));
        assert!(outlines.iter().all(|outline| outline.symbols.iter().any(|symbol| symbol.name == "Foo")));
    }

    #[test]
    fn given_multi_declarator_field_when_sibling_initializer_changes_then_identity_stays() {
        // Given
        let cases = [
            ("Multi.java", "class A { int a = 1, b = 2; }\n", "class A { int a = 3, b = 2; }\n", "b"),
            ("Multi.cs", "class A { int a = 1, b = 2; }\n", "class A { int a = 3, b = 2; }\n", "b"),
            (
                "multi.php",
                "<?php class A { public int $a = 1, $b = 2; }\n",
                "<?php class A { public int $a = 3, $b = 2; }\n",
                "$b",
            ),
        ];

        // When
        let kept: Vec<_> = cases
            .iter()
            .map(|(path, before, after, name)| {
                let old = outline_of(path, before);
                let at = old.symbols.iter().position(|symbol| symbol.name == *name);
                let wanted = at.and_then(|at| old.identity(at));
                let new = outline_of(path, after);
                wanted.and_then(|identity| new.find_after_change(&identity))
            })
            .collect();

        // Then
        assert_eq!(kept, [Some(2), Some(2), Some(2)]);
    }

    #[test]
    fn given_javascript_and_typescript_private_and_computed_members_when_reading_then_they_are_listed() {
        // Given
        let code = "class Store {\n  count = 1\n  #secret = 2\n  load() {}\n  #hide() {}\n  [computed]() {}\n}\n";

        // When
        let outlines: Vec<_> = ["store.js", "store.ts"].iter().map(|path| outline_of(path, code)).collect();

        // Then
        let expected = vec![
            "Store:Class",
            " count:Property",
            " #secret:Property",
            " load:Method",
            " #hide:Method",
            " [computed]:Method",
        ];
        assert_eq!(outlines.iter().map(names).collect::<Vec<_>>(), vec![expected.clone(), expected]);
    }

    #[test]
    fn given_typescript_declaration_file_functions_when_reading_then_they_are_listed() {
        // Given
        let code = "export function foo(): void;\nfunction top(): void;\nexport namespace NS { function inner(): void; }\nexport default function def(): void;\n";

        // When
        let outline = outline_of("index.d.ts", code);

        // Then
        assert_eq!(names(&outline), ["foo:Function", "top:Function", "NS:Module", " inner:Function", "def:Function"]);
    }

    #[test]
    fn given_typescript_overloads_with_an_implementation_when_reading_then_only_the_implementation_is_listed() {
        // Given
        let code = "export function run(x: string): void;\nexport function run(x: number): void;\nexport function run(x: any): void {}\n";

        // When
        let outline = outline_of("overloads.ts", code);

        // Then
        assert_eq!(names(&outline), ["run:Function"]);
    }

    #[test]
    fn given_go_interface_method_when_reading_then_it_is_nested_under_the_interface() {
        // Given
        let code = "package p\ntype Reader interface { Read() error }\n";

        // When
        let outline = outline_of("reader.go", code);

        // Then
        assert_eq!(names(&outline), ["Reader:Interface", " Read:Method"]);
    }

    #[test]
    fn given_javascript_and_typescript_string_and_number_member_names_when_reading_then_they_are_listed() {
        // Given
        let code = "class Store { \"quoted\"() {} 0() {} \"field\" = 1; }\ninterface Api { \"quotedMethod\"(): void; 0(): void; }\n";

        // When
        let outlines: Vec<_> = ["more.js", "more.ts", "more.tsx"].iter().map(|path| outline_of(path, code)).collect();

        // Then
        assert_eq!(names(&outlines[0]), ["Store:Class", " quoted:Method", " 0:Method", " field:Property"]);
        assert_eq!(names(&outlines[1]), names(&outlines[2]));
        assert_eq!(
            names(&outlines[1]),
            [
                "Store:Class",
                " quoted:Method",
                " 0:Method",
                " field:Property",
                "Api:Interface",
                " quotedMethod:Method",
                " 0:Method",
            ]
        );
    }

    #[test]
    fn given_cpp_variable_initializer_when_it_changes_then_identity_stays() {
        // Given
        let before = outline_of("vars.hpp", "int retries = 3;\nint a{1};\n");
        let after = outline_of("vars.hpp", "int retries = 4;\nint a{2};\n");
        let wanted: Vec<_> = ["retries", "a"]
            .iter()
            .map(|name| {
                let at = before.symbols.iter().position(|symbol| symbol.name == *name).unwrap();
                before.identity(at).unwrap()
            })
            .collect();

        // When
        let found: Vec<_> = wanted.iter().map(|identity| after.find_after_change(identity)).collect();

        // Then
        assert_eq!(found, [Some(0), Some(1)]);
    }

    #[test]
    fn given_cpp_class_template_parameters_when_they_change_then_identity_is_not_kept() {
        // Given
        let before = outline_of("tpl.hpp", "template<typename T> class Box {};\n");
        let at = before.symbols.iter().position(|symbol| symbol.name == "Box").unwrap();
        let wanted = before.identity(at).unwrap();
        let after = outline_of("tpl.hpp", "template<typename T, int N> class Box {};\n");

        // When
        let found = after.find_after_change(&wanted);

        // Then
        assert_eq!(found, None);
    }

    #[test]
    fn given_typescript_overloads_when_reading_then_only_implementations_in_the_same_scope_are_listed() {
        // Given
        let class_code = "class A { run(x: string): void; run(x: number): void; run(x: any) {} }\n";
        let namespace_code =
            "namespace A { export function run(x: string): void; }\nnamespace B { export function run(x: any) {} }\n";

        // When
        let class_outline = outline_of("overloads.ts", class_code);
        let namespace_outline = outline_of("overloads.ts", namespace_code);

        // Then
        assert_eq!(names(&class_outline), ["A:Class", " run:Method"]);
        assert_eq!(names(&namespace_outline), ["A:Module", " run:Function", "B:Module", " run:Function"]);
    }

    #[test]
    fn given_cpp_nested_namespace_when_reading_then_its_contents_are_nested_under_the_full_name() {
        // Given
        let code = "namespace A::B { class X {}; }\n";

        // When
        let outline = outline_of("nested.hpp", code);

        // Then
        assert_eq!(names(&outline), ["A::B:Module", " X:Class"]);
    }

    #[test]
    fn given_go_multiple_const_and_var_names_when_reading_then_each_name_is_listed() {
        // Given
        let code = "package p\nconst A, B = 1, 2\nvar alpha, beta int\n";

        // When
        let outline = outline_of("names.go", code);

        // Then
        assert_eq!(names(&outline), ["A:Constant", "B:Constant", "alpha:Variable", "beta:Variable"]);
    }

    #[test]
    fn given_cpp_class_template_member_when_another_member_changes_then_identity_stays() {
        // Given
        let before =
            outline_of("box.hpp", "template<class T> class Box { int x = 1; void run() { x = 1; } int y; };\n");
        let y = before.symbols.iter().position(|symbol| symbol.name == "y").unwrap();
        let wanted = before.identity(y).unwrap();
        let after_body =
            outline_of("box.hpp", "template<class T> class Box { int x = 1; void run() { x = 2; } int y; };\n");
        let after_init =
            outline_of("box.hpp", "template<class T> class Box { int x = 2; void run() { x = 1; } int y; };\n");

        // When
        let found = (after_body.find_after_change(&wanted), after_init.find_after_change(&wanted));

        // Then
        assert_eq!(found, (Some(3), Some(3)));
    }

    #[test]
    fn given_typescript_signature_with_implementation_in_another_scope_when_reading_then_both_are_listed() {
        // Given
        let code = "export function run(x: string): void;\nnamespace N { export function run(x: any) {} }\n";

        // When
        let outline = outline_of("scopes.ts", code);

        // Then
        assert_eq!(names(&outline), ["run:Function", "N:Module", " run:Function"]);
    }

    #[test]
    fn given_rust_enum_with_variants_when_reading_then_only_the_enum_is_listed() {
        // Given
        let code = "enum E { One, Two(u32) }\n";

        // When
        let outline = outline_of("kind.rs", code);

        // Then
        assert_eq!(names(&outline), ["E:Enum"]);
    }
}
