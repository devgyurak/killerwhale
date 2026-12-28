//! What one file declares, before names are followed to other files.

use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;
use std::path::PathBuf;

use kw_core::classes::{ClassKind, Member, MemberKind, Place, Visibility};
use tree_sitter::Node;

use crate::Language;
use crate::written::Mention;

/// Names it is looked for under, from the outside in. `/` separates them in ids, as it is in no name of any language and
/// file names have it nowhere else.
pub(crate) type Path = Vec<String>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Bound {
    /// Usually one name. Python binds `a.b` with `import a.b`.
    Name(Path),
    /// Go calls a package what the package calls itself.
    Package,
    Wildcard,
}

/// Where a name comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Import {
    /// The block it holds in.
    pub space: String,
    pub bound: Bound,
    /// As written, where the language imports from files or packages.
    pub module: Option<String>,
    pub path: Path,
    /// Others can take the name from this file.
    pub is_passed_on: bool,
    /// Only others know the name: `export { Real as Order } from './real'` gives the file itself no `Order`.
    pub is_for_others: bool,
    /// Holds in all files of the project.
    pub is_global: bool,
    /// Made with `require`, for which a package can have other files.
    pub is_required: bool,
    /// Brings only this type: `import struct Shop.Order` of Swift.
    pub only: Option<String>,
    /// See [`Reader::block`].
    pub block: usize,
}

impl Import {
    /// Does it bring what has this name in the module, or only another one?
    pub fn brings(&self, name: &str) -> bool {
        self.only.as_deref().is_none_or(|only| only == name)
    }
}

/// Another name for types.
#[derive(Debug, Clone)]
pub(crate) struct Alias {
    pub space: String,
    pub outer: Option<usize>,
    pub name: String,
    pub hidden: Vec<String>,
    pub mentions: Vec<Mention>,
}

/// From where a type of Swift, or another name for one, can be named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reach {
    /// In its target, and where that is imported with `@testable`.
    Target,
    /// Also in the other targets of its package.
    Package,
    File,
}

/// The endings of files that are modules of JavaScript and TypeScript. A longer one comes before those it ends with.
pub(crate) const SCRIPTS: [&str; 11] =
    [".d.ts", ".d.mts", ".d.cts", ".tsx", ".ts", ".mts", ".cts", ".jsx", ".js", ".mjs", ".cjs"];

/// Something of a file by its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Item {
    Type(usize),
    Alias(usize),
}

/// `class Shop::Order` in a module of Ruby. Only all files together say which `Shop` is meant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Relative {
    /// The full name of `Shop` when it is in the module around.
    pub taken: String,
    /// What it can be, the first that there is.
    pub choices: Vec<String>,
    /// The one around, by its number. Until that is known, so are the names here.
    pub outer: Option<usize>,
}

#[derive(Debug, Clone)]
pub(crate) struct ReadMember {
    pub member: Member,
    pub mentions: Vec<Mention>,
    /// Type parameters.
    pub hidden: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Super {
    Extends,
    Implements,
    /// The source looks the same for both, so what it names decides.
    Either,
    /// The same, and named in the body of the type, which sees what is in the type.
    Within,
    /// The same, for what only the class itself gets, not its objects. Names are not looked for in there.
    Beside,
}

impl Super {
    pub fn is_within(self) -> bool {
        matches!(self, Self::Within | Self::Beside)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ReadType {
    pub name: String,
    pub outer: Option<usize>,
    pub space: String,
    pub kind: ClassKind,
    pub hidden: Vec<String>,
    pub supers: Vec<(Super, Mention)>,
    pub members: Vec<ReadMember>,
    pub place: Place,
    pub outline: u64,
    /// Is it written in several parts on purpose?
    pub is_partial: bool,
    /// See [`Reader::block`].
    pub block: usize,
    bytes: Range<usize>,
    /// Text of members and of types inside.
    covered: Vec<Range<usize>>,
}

/// Members written outside of the type they belong to.
#[derive(Debug, Clone)]
pub(crate) struct Detached {
    pub space: String,
    pub owner: Mention,
    pub hidden: Vec<String>,
    pub supers: Vec<(Super, Mention)>,
    pub members: Vec<ReadMember>,
    pub outline: u64,
    pub place: Place,
}

#[derive(Debug, Clone)]
pub(crate) struct Source {
    pub path: String,
    pub language: Language,
    pub space: String,
    /// What a Go package calls itself.
    pub package: Option<String>,
    pub imports: Vec<Import>,
    pub aliases: Vec<Alias>,
    pub types: Vec<ReadType>,
    pub detached: Vec<Detached>,
    /// The modules of Ruby that are written around a type of this number, from the inside out, where its full name says
    /// something else: `class Shop::Order` does not see what is in `Shop`.
    pub nesting: HashMap<usize, Vec<String>>,
    /// Full names of the modules and classes of Ruby that are certain.
    pub certain: HashSet<String>,
    pub relatives: Vec<Relative>,
    /// Full names of modules and classes that are certain once the relative with this number is.
    pub awaited: Vec<(String, usize)>,
    /// The one that a type of this number is in.
    pub relative_of: HashMap<usize, usize>,
    /// What cannot be named from everywhere.
    pub reach: HashMap<Item, Reach>,
    /// Modules of Swift that are imported with `@testable`.
    pub testable: HashSet<String>,
    /// Functions and constants outside of types.
    pub loose: Vec<ReadMember>,
    pub outline: u64,
    pub lines: u32,
    /// The name of what `import x from` takes.
    pub default: Option<String>,
    /// `export { Order }`: also what the file itself has from an import.
    pub exported: HashSet<String>,
    /// Its own names that `export` gives to others. None when the file has no `export`, or none is needed there.
    pub given: Option<HashSet<String>>,
    /// What is known to stand beside `module.exports` itself, such as `module.exports.Order = Order`.
    pub beside: HashSet<String>,
    /// Parts of it could not be parsed.
    pub has_errors: bool,
    pub is_given_up: bool,
    covered: Vec<Range<usize>>,
}

/// Where in a file something is declared.
#[derive(Debug, Clone, Default)]
pub(crate) struct At {
    pub space: String,
    pub outer: Option<usize>,
}

pub(crate) fn joined(space: &str, name: &str) -> String {
    if space.is_empty() { name.to_owned() } else { format!("{space}/{name}") }
}

pub(crate) fn number(of: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    hasher.finish()
}

pub(crate) fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk()).collect()
}

pub(crate) fn child<'t>(node: Node<'t>, kind: &str) -> Option<Node<'t>> {
    children(node).into_iter().find(|child| child.kind() == kind)
}

pub(crate) fn fields<'t>(node: Node<'t>, name: &str) -> Vec<Node<'t>> {
    node.children_by_field_name(name, &mut node.walk()).collect()
}

/// Comments and attributes inside of it, in their order.
fn remarks(node: Node<'_>) -> Vec<Range<usize>> {
    let (mut found, mut open) = (Vec::new(), vec![node]);
    while let Some(node) = open.pop() {
        if node.kind().contains("comment") || node.kind() == "attribute_item" {
            found.push(node.byte_range());
        } else {
            let from = open.len();
            open.extend(node.named_children(&mut node.walk()));
            open[from..].reverse();
        }
    }
    found
}

/// Has it this keyword or sign directly?
pub(crate) fn has_token(node: Node<'_>, token: &str) -> bool {
    node.children(&mut node.walk()).any(|child| !child.is_named() && child.kind() == token)
}

/// `../pay` from a folder. None when it leads out of the repository.
pub(crate) fn relative(folder: &str, path: &str) -> Option<String> {
    let mut parts: Vec<_> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in path.split('/') {
        match part {
            "." | "" => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

fn row(at: usize) -> u32 {
    u32::try_from(at).unwrap_or(u32::MAX).saturating_add(1)
}

/// Declarations inside of more others are left out. Only text made by a program, or to do harm, has them.
pub(crate) const DEEPEST: usize = 60;
/// More supertypes of one type are left out. Each is looked through for every name.
pub(crate) const MOST_SUPERS: usize = 200;

pub(crate) struct Reader<'s> {
    pub text: &'s str,
    pub source: Source,
    /// Which part of the file is read. PHP can declare one namespace several times, each with imports of its own.
    pub block: usize,
    depth: usize,
}

impl<'s> Reader<'s> {
    pub fn new(path: &str, language: Language, space: String, text: &'s str) -> Self {
        let source = Source {
            path: path.to_owned(),
            language,
            space,
            package: None,
            imports: Vec::new(),
            aliases: Vec::new(),
            types: Vec::new(),
            detached: Vec::new(),
            nesting: HashMap::new(),
            certain: HashSet::new(),
            relatives: Vec::new(),
            awaited: Vec::new(),
            relative_of: HashMap::new(),
            reach: HashMap::new(),
            testable: HashSet::new(),
            loose: Vec::new(),
            outline: 0,
            lines: u32::try_from(text.lines().count()).unwrap_or(u32::MAX),
            default: None,
            exported: HashSet::new(),
            given: None,
            beside: HashSet::new(),
            has_errors: false,
            is_given_up: false,
            covered: Vec::new(),
        };
        Self { text, source, block: 0, depth: 0 }
    }

    /// For whatever can have itself inside, so that the stack does not run out.
    pub fn deeper(&mut self, read: impl FnOnce(&mut Self)) {
        if self.depth >= DEEPEST {
            self.source.has_errors = true;
            return;
        }
        self.depth += 1;
        read(self);
        self.depth -= 1;
    }

    pub fn top(&self) -> At {
        At { space: self.source.space.clone(), outer: None }
    }

    pub fn written(&self, node: Node<'_>) -> &'s str {
        self.text.get(node.byte_range()).unwrap_or_default()
    }

    pub fn owned(&self, node: Node<'_>) -> String {
        self.written(node).to_owned()
    }

    /// On one line, without comments and attributes between its parts.
    pub fn line(&self, node: Node<'_>) -> String {
        let written = self.written(node);
        let mut parts = Vec::new();
        let mut from = node.start_byte();
        if written.contains(['/', '#']) {
            for remark in remarks(node) {
                parts.extend(self.text.get(from..remark.start));
                from = remark.end;
            }
        }
        parts.extend(self.text.get(from..node.end_byte()));
        let line = parts.iter().flat_map(|part| part.split_whitespace()).collect::<Vec<_>>().join(" ");
        if !written.contains('\n') {
            return line;
        }
        // A list with a row for each part ends with a comma.
        let ends = [(", }", " }"), (", )", ")"), (", ]", "]"), (", >", ">"), (" )", ")"), (" ]", "]"), (" >", ">")];
        let begins = [("( ", "("), ("[ ", "["), ("< ", "<")];
        ends.into_iter().chain(begins).fold(line, |line, (long, short)| line.replace(long, short))
    }

    pub fn field(&self, node: Node<'_>, name: &str) -> Option<String> {
        node.child_by_field_name(name).map(|child| self.owned(child))
    }

    /// Where it begins with the comments and attributes that stand directly above it.
    fn first_of<'t>(&self, node: Node<'t>) -> Node<'t> {
        let mut first = node;
        // Python and Ruby have a remark above the first statement of a block before the block.
        let above = |node: Node<'t>| {
            let block = || {
                node.parent()
                    .filter(|parent| matches!(parent.kind(), "block" | "body_statement"))
                    .and_then(|it| it.prev_named_sibling())
            };
            node.prev_named_sibling().or_else(block)
        };
        while let Some(before) = above(first) {
            let is_lead = before.kind().contains("comment") || before.kind() == "attribute_item";
            // Some grammars take the line break into a comment.
            let end = before.start_position().row + self.written(before).trim_end().lines().count().max(1) - 1;
            let is_next = first.start_position().row <= end + 1;
            let trails =
                before.prev_sibling().is_some_and(|other| other.end_position().row == before.start_position().row);
            if !is_lead || !is_next || trails && before.start_position().column > 0 && self.is_after_code(before) {
                break;
            }
            first = before;
        }
        first
    }

    fn is_after_code(&self, node: Node<'_>) -> bool {
        let line = self.text.get(..node.start_byte()).unwrap_or_default().rsplit('\n').next().unwrap_or_default();
        !line.trim().is_empty()
    }

    pub fn place(&self, node: Node<'_>) -> Place {
        let last = node.end_position();
        // A node that takes the line break with it ends where it began.
        let last = if last.column == 0 && last.row > node.start_position().row { last.row - 1 } else { last.row };
        Place {
            path: PathBuf::from(&self.source.path),
            first: row(self.first_of(node).start_position().row),
            last: row(last),
        }
    }

    fn range(&self, node: Node<'_>) -> Range<usize> {
        self.first_of(node).start_byte()..node.end_byte()
    }

    /// The same for the same text at another depth. Other white space is another text, as it may mean something.
    pub fn number(&self, node: Node<'_>) -> u64 {
        let first = self.first_of(node);
        let column = first.start_position().column;
        let text = self.text.get(first.start_byte()..node.end_byte()).unwrap_or_default();
        let mut lines = text.lines();
        let mut kept = vec![lines.next().unwrap_or_default().trim_end()];
        kept.extend(lines.map(|line| {
            let depth = line.bytes().take(column).take_while(u8::is_ascii_whitespace).count();
            line.get(depth..).unwrap_or(line).trim_end()
        }));
        number(kept)
    }

    /// Text outside of these ranges, without white space and what separates things.
    fn rest(&self, whole: Range<usize>, covered: &[Range<usize>]) -> u64 {
        // Some parts of a type are written outside of it.
        let within = |range: &&Range<usize>| range.start < whole.end && range.end > whole.start;
        let mut covered: Vec<_> = covered.iter().filter(within).cloned().collect();
        covered.sort_by_key(|range| (range.start, range.end));
        let mut rest = String::new();
        let mut at = whole.start;
        for range in covered {
            rest.push_str(self.text.get(at..range.start.max(at)).unwrap_or_default());
            at = at.max(range.end);
        }
        rest.push_str(self.text.get(at..whole.end.max(at)).unwrap_or_default());
        rest.retain(|letter| !letter.is_whitespace() && letter != ',' && letter != ';');
        number(rest)
    }

    pub fn cover(&mut self, outer: Option<usize>, node: Node<'_>) {
        let range = self.range(node);
        match outer.and_then(|outer| self.source.types.get_mut(outer)) {
            Some(outer) => outer.covered.push(range),
            None => self.source.covered.push(range),
        }
    }

    /// `span` is the type with everything that belongs to it, such as decorators.
    pub fn add_type(&mut self, at: &At, span: Node<'_>, name: String, kind: ClassKind, hidden: Vec<String>) -> usize {
        self.cover(at.outer, span);
        self.source.types.push(ReadType {
            name,
            outer: at.outer,
            space: at.space.clone(),
            kind,
            hidden,
            supers: Vec::new(),
            members: Vec::new(),
            place: self.place(span),
            outline: 0,
            is_partial: false,
            block: self.block,
            bytes: self.range(span),
            covered: Vec::new(),
        });
        self.source.types.len() - 1
    }

    pub fn member(&self, span: Node<'_>, name: String, kind: MemberKind) -> ReadMember {
        ReadMember {
            member: Member {
                name,
                kind,
                of: None,
                parameters: None,
                from: None,
                visibility: Visibility::Public,
                is_static: false,
                is_abstract: false,
                places: vec![self.place(span)],
                text: self.number(span),
            },
            mentions: Vec::new(),
            hidden: Vec::new(),
        }
    }

    /// To a type, or to the file when it is in none.
    pub fn add_member(&mut self, outer: Option<usize>, span: Node<'_>, member: ReadMember) {
        self.cover(outer, span);
        match outer.and_then(|outer| self.source.types.get_mut(outer)) {
            Some(outer) => outer.members.push(member),
            None => self.source.loose.push(member),
        }
    }

    pub fn add_detached(
        &mut self,
        at: &At,
        span: Node<'_>,
        (owner, supers): (Mention, Vec<(Super, Mention)>),
        hidden: Vec<String>,
        members: Vec<(Node<'_>, ReadMember)>,
        types: &[Node<'_>],
    ) {
        self.cover(None, span);
        let inside = members.iter().map(|(node, _)| node).chain(types);
        let covered: Vec<_> = inside.map(|node| self.range(*node)).collect();
        let outline = self.rest(self.range(span), &covered);
        let place = self.place(span);
        let members = members.into_iter().map(|(_, member)| member).collect();
        self.source.detached.push(Detached { space: at.space.clone(), owner, hidden, supers, members, outline, place });
    }

    pub fn import(&mut self, at: &At, bound: Bound, module: Option<String>, path: Path) {
        let space = at.space.clone();
        self.source.imports.push(Import {
            space,
            bound,
            module,
            path,
            is_passed_on: true,
            is_for_others: false,
            is_global: false,
            is_required: false,
            only: None,
            block: self.block,
        });
    }

    pub fn finish(mut self) -> Source {
        let outlines: Vec<_> =
            self.source.types.iter().map(|class| self.rest(class.bytes.clone(), &class.covered)).collect();
        for (class, outline) in self.source.types.iter_mut().zip(outlines) {
            class.outline = outline;
        }
        let of_types = self.source.types.iter_mut().map(|class| &mut class.supers);
        for own in of_types.chain(self.source.detached.iter_mut().map(|detached| &mut detached.supers)) {
            let mut supers = Vec::new();
            for named in own.drain(..) {
                if supers.len() == MOST_SUPERS {
                    self.source.has_errors = true;
                    break;
                }
                if !supers.contains(&named) {
                    supers.push(named);
                }
            }
            *own = supers;
        }
        let exported = &self.source.exported;
        for import in &mut self.source.imports {
            if let Bound::Name(bound) = &import.bound
                && bound.first().is_some_and(|name| exported.contains(name))
            {
                import.is_passed_on = true;
            }
        }
        self.source.outline = self.rest(0..self.text.len(), &self.source.covered);
        self.source
    }
}
