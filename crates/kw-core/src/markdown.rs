//! Where the links in a Markdown file lead to, which places in it have a name, and whether it can be shown.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use html5ever::tendril::TendrilSink;
use markdown::mdast::{self, Node};
use markdown::{Constructs, ParseOptions, to_mdast};
use markup5ever_rcdom::RcDom;

use crate::path::decoded;

mod diagram;
mod github;

pub use diagram::{LONGEST_DIAGRAM, is_diagram, plain_diagram};
pub use github::{BESIDE, COLUMN, Cell, Fold, FoldHead, LETTER, Look, Shown, Table, fold_head, show, table};

const EXTENSIONS: [&str; 3] = ["md", "mdx", "markdown"];

pub fn is_markdown(path: &Path) -> bool {
    let extension = path.extension().unwrap_or_default();
    EXTENSIONS.iter().any(|own| extension.eq_ignore_ascii_case(own))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    /// A place in the same file, by its name. Without a name it is the beginning.
    Place(String),
    Web(String),
    File(FileLink),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLink {
    /// The whole path. Whether something is there is not known.
    pub path: PathBuf,
    /// Counted from 1, as the column.
    pub line: Option<u32>,
    pub column: Option<u32>,
    /// The name of a place in it.
    pub place: Option<String>,
}

type Position = (Option<u32>, Option<u32>);

/// Editors count from 1, so 0 is no line, and without a line there is no column.
fn position(line: &str, column: Option<&str>) -> Position {
    let read = |digits: &str| digits.parse().ok().filter(|number| *number > 0);
    let line = read(line);
    (line, line.and(column.and_then(read)))
}

fn is_number(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

/// `L10`, `L10C5`, and the first line of `L10-L20`.
fn of_fragment(fragment: &str) -> Option<Position> {
    let one = |text: &str| {
        let (line, column) = text.split_once(['C', 'c']).map_or((text, None), |(line, column)| (line, Some(column)));
        (is_number(line) && column.is_none_or(is_number)).then(|| position(line, column))
    };
    let (first, last) = fragment.split_once('-').map_or((fragment, None), |(first, last)| (first, Some(last)));
    let first = one(first.strip_prefix(['L', 'l'])?)?;
    let is_range = last.is_none_or(|last| one(last.strip_prefix(['L', 'l']).unwrap_or(last)).is_some());
    is_range.then_some(first)
}

/// `main.rs:12` and `main.rs:12:5`.
fn cut_position(path: &str) -> (&str, Option<Position>) {
    let cut = |text| -> Option<(&str, &str)> { str::rsplit_once(text, ':').filter(|(_, digits)| is_number(digits)) };
    let Some((rest, last)) = cut(path) else { return (path, None) };
    match cut(rest) {
        Some((rest, line)) => (rest, Some(position(line, Some(last)))),
        None => (rest, Some(position(last, None))),
    }
}

/// What stands before the first colon, when it is not the name of a file with a line behind it.
fn scheme(address: &str) -> Option<&str> {
    let (scheme, _) = address.split_once(':')?;
    let is_scheme = scheme.starts_with(|first: char| first.is_ascii_alphabetic())
        && scheme.chars().all(|letter| letter.is_ascii_alphanumeric() || "+-.".contains(letter));
    let (name, position) = cut_position(address);
    // `notes.md:12` and `Makefile:3`, but not `tel:123`.
    let is_file = position.is_some() && (name.contains('.') || name.starts_with(|first: char| first.is_uppercase()));
    (is_scheme && !is_file).then_some(scheme)
}

/// Nobody asks the disk: a link leads to where it says, not to where another link there would.
fn joined(folder: &Path, path: &str) -> PathBuf {
    let mut whole = if path.starts_with('/') { PathBuf::from("/") } else { folder.to_path_buf() };
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                whole.pop();
            }
            part => whole.push(part),
        }
    }
    whole
}

/// What an address in a file of this folder leads to. None for those that nothing here can open.
pub fn link(address: &str, folder: &Path) -> Option<Link> {
    let address = address.trim();
    if let Some(place) = address.strip_prefix('#') {
        return Some(Link::Place(place.to_owned()));
    }
    let (path, fragment) = address.split_once('#').unwrap_or((address, ""));
    let path = path.split('?').next().unwrap_or_default();
    let path = match scheme(path).map(str::to_ascii_lowercase).as_deref() {
        Some("http" | "https") => return Some(Link::Web(address.to_owned())),
        Some("file") => {
            let rest = path.get("file:".len()..)?;
            let path = rest.strip_prefix("//localhost").or_else(|| rest.strip_prefix("//")).unwrap_or(rest);
            path.starts_with('/').then_some(path)?
        }
        Some(_) => return None,
        None => path,
    };
    // `//host/path` is on another computer.
    if path.is_empty() || path.starts_with("//") {
        return None;
    }
    let path = decoded(path);
    let (path, behind) = cut_position(&path);
    if behind.is_some() && (path.is_empty() || path.ends_with('/')) {
        return None;
    }
    let of_fragment = of_fragment(fragment);
    let (line, column) = of_fragment.or(behind).unwrap_or_default();
    let place = (of_fragment.is_none() && !fragment.is_empty()).then(|| fragment.to_owned());
    Some(Link::File(FileLink { path: joined(folder, path), line, column, place }))
}

/// The name that GitHub gives a heading.
fn slug(heading: &str) -> String {
    let letters = heading.trim().to_lowercase();
    let letters = letters.chars().filter(|letter| letter.is_alphanumeric() || matches!(letter, ' ' | '-' | '_'));
    letters.map(|letter| if letter == ' ' { '-' } else { letter }).collect()
}

/// What `id` and `name` of elements of HTML say.
fn names_of_html(html: &str) -> impl Iterator<Item = &str> {
    let attributes = ["id=", "name="]
        .into_iter()
        .flat_map(|attribute| html.match_indices(attribute).map(move |(at, _)| (at, at + attribute.len())));
    attributes.filter_map(|(at, end)| {
        let is_own = html[..at].ends_with(|before: char| before.is_ascii_whitespace());
        let value = &html[end..];
        let quote = value.chars().next().filter(|quote| is_own && matches!(quote, '"' | '\''))?;
        value[1..].split_once(quote).map(|(name, _)| name)
    })
}

fn write_text(node: &Node, text: &mut String) {
    match node {
        Node::Text(own) => text.push_str(&own.value),
        Node::InlineCode(own) => text.push_str(&own.value),
        Node::InlineMath(own) => text.push_str(&own.value),
        _ => node.children().into_iter().flatten().for_each(|child| write_text(child, text)),
    }
}

/// A heading, for the contents of a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heading {
    /// From 1, the largest.
    pub level: u8,
    pub text: String,
    /// Where it begins in the text.
    pub at: usize,
}

/// The places of a text that have a name.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Places {
    /// Where each begins. The first of a name wins, as in a browser.
    found: HashMap<String, usize>,
    /// How often a heading was called so before.
    repeated: HashMap<String, usize>,
    headings: Vec<Heading>,
}

impl Places {
    /// Where the place with this name begins in the text.
    pub fn find(&self, name: &str) -> Option<usize> {
        let clear = decoded(name);
        let is_top = clear.is_empty() || clear.eq_ignore_ascii_case("top");
        let found = [clear.as_str(), name, &clear.to_lowercase()].into_iter().find_map(|name| self.found.get(name));
        found.copied().or(is_top.then_some(0))
    }

    /// In the order of the text, those without words left out.
    pub fn headings(&self) -> &[Heading] {
        &self.headings
    }

    fn add_heading(&mut self, text: &str, at: usize) {
        let slug = slug(text);
        let mut name = slug.clone();
        while self.repeated.contains_key(&name) {
            let count = self.repeated.entry(slug.clone()).or_default();
            *count += 1;
            name = format!("{slug}-{count}");
        }
        self.repeated.insert(name.clone(), 0);
        self.found.entry(name).or_insert(at);
    }

    fn walk(&mut self, node: &Node) {
        let at = node.position().map_or(0, |position| position.start.offset);
        match node {
            Node::Heading(heading) => {
                let mut text = String::new();
                write_text(node, &mut text);
                self.add_heading(&text, at);
                let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
                if !text.is_empty() {
                    self.headings.push(Heading { level: heading.depth, text, at });
                }
            }
            Node::Html(html) => names_of_html(&html.value).for_each(|name| {
                self.found.entry(name.to_owned()).or_insert(at);
            }),
            _ => {}
        }
        node.children().into_iter().flatten().for_each(|child| self.walk(child));
    }
}

/// Why a text has no preview. Whoever draws one goes down with every level, and a text that is too deep ends the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum Obstacle {
    #[error("{}", t!("The file is larger than 1 MiB or has more than 20,000 lines"))]
    Large,
    #[error("{}", t!("One of its parts is too long, or has too much in it"))]
    Long,
    #[error("{}", t!("Its parts lie too deep in each other"))]
    Deep,
}

const LARGEST: usize = 1024 * 1024;
/// Lines with something in them. The time of the parser grows with the square of its paragraphs.
const MOST_LINES: usize = 20_000;
/// A part is laid out as a whole in every frame that shows some of it.
const LONGEST: usize = 128 * 1024;
/// A thread of macOS with 512 KiB reads about 100 levels. A list has two for each.
const DEEPEST: usize = 64;
/// Everything in one part, such as the cells of a table and the items of a list.
const MOST_PIECES: usize = 20_000;
/// More than this take the parser itself too long.
const MOST_MARKS: usize = 10_000;
const DEEPEST_LINE: usize = 200;

/// A stack that holds everything `read` lets through to the parser.
pub const STACK: usize = 256 * 1024 * 1024;

/// How deep a line is at most, by what it begins with: quotes, items, footnotes, and indentation.
fn depth_of_line(line: &str) -> usize {
    let mut rest = line;
    let (mut depth, mut blanks) = (0, 0);
    while let Some(first) = rest.chars().next() {
        let length = match first {
            ' ' | '\t' => {
                blanks += if first == ' ' { 1 } else { 4 };
                1
            }
            '>' | '-' | '+' | '*' => 1,
            '0'..='9' => {
                let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
                if !rest[digits..].starts_with(['.', ')']) {
                    break;
                }
                digits + 1
            }
            '[' => match rest.split_once("]:") {
                Some((name, _)) if name.starts_with("[^") => name.len() + 2,
                _ => break,
            },
            _ => break,
        };
        depth += usize::from(!matches!(first, ' ' | '\t'));
        rest = &rest[length..];
    }
    depth + blanks / 2
}

/// Is this too much for the parser, which needs time that grows with the square of these?
fn is_crowded(text: &str) -> bool {
    let mut marks = 0;
    text.lines().any(|line| {
        if line.trim().is_empty() {
            marks = 0;
        }
        marks += line.bytes().filter(|byte| matches!(byte, b'*' | b'_' | b'~' | b'[' | b'<')).count();
        marks > MOST_MARKS
    })
}

fn depth_of_html(html: &str) -> usize {
    let dom = html5ever::parse_document(RcDom::default(), html5ever::ParseOpts::default()).one(html);
    let mut deepest = 0;
    // A node takes everything below it along when it goes, so the document stays until the end.
    let mut open = vec![(dom.document.clone(), 0)];
    while let Some((node, depth)) = open.pop() {
        deepest = deepest.max(depth);
        open.extend(node.children.borrow().iter().map(|child| (child.clone(), depth + 1)));
    }
    deepest
}

/// The name of a tag that stands in a line, and whether it ends something.
fn tag(node: &Node) -> Option<(bool, String)> {
    let Node::Html(html) = node else { return None };
    let inner = html.value.trim().strip_prefix('<')?.strip_suffix('>')?;
    let (is_end, rest) = inner.strip_prefix('/').map_or((false, inner), |rest| (true, rest));
    let name: String = rest.chars().take_while(char::is_ascii_alphanumeric).collect();
    (!name.is_empty() && !inner.ends_with('/')).then(|| (is_end, name.to_ascii_lowercase()))
}

/// How many pairs of tags each of these nodes lies in. They stand beside each other, but are drawn in each other.
fn pairs_around(nodes: &[Node]) -> impl Iterator<Item = usize> {
    let mut changes = vec![0_isize; nodes.len() + 1];
    let mut open: Vec<(String, usize)> = Vec::new();
    for (index, node) in nodes.iter().enumerate() {
        match tag(node) {
            Some((false, name)) => open.push((name, index)),
            Some((true, name)) => {
                if let Some(at) = open.iter().rposition(|(open, _)| *open == name) {
                    let (_, start) = open.remove(at);
                    changes[start] += 1;
                    changes[index] -= 1;
                }
            }
            None => {}
        }
    }
    changes.into_iter().scan(0_isize, |depth, change| {
        *depth += change;
        Some(depth.unsigned_abs())
    })
}

/// Checks everything below a node, which has this many levels above it.
fn check(node: &Node, depth: usize) -> Result<(), Obstacle> {
    if depth > DEEPEST {
        return Err(Obstacle::Deep);
    }
    let is_long = match node {
        Node::Paragraph(_) | Node::Heading(_) | Node::Table(_) => {
            let mut text = String::new();
            write_text(node, &mut text);
            text.len() > LONGEST
        }
        Node::Html(html) => html.value.len() > LONGEST,
        // Lines of code are laid out one by one.
        Node::Code(mdast::Code { value, .. })
        | Node::Yaml(mdast::Yaml { value, .. })
        | Node::Toml(mdast::Toml { value, .. }) => value.lines().any(|line| line.len() > LONGEST),
        Node::Math(math) => math.value.len() > LONGEST,
        _ => false,
    };
    if is_long {
        return Err(Obstacle::Long);
    }
    if let Node::Html(html) = node
        && depth + depth_of_html(&html.value) > DEEPEST
    {
        return Err(Obstacle::Deep);
    }
    let children = node.children().map_or(&[][..], Vec::as_slice);
    children.iter().zip(pairs_around(children)).try_for_each(|(child, pairs)| check(child, depth + 1 + pairs))
}

fn check_all(root: &Node) -> Result<(), Obstacle> {
    check(root, 0)?;
    let is_long = root.children().into_iter().flatten().any(|part| count(part) > MOST_PIECES);
    if is_long { Err(Obstacle::Long) } else { Ok(()) }
}

fn count(node: &Node) -> usize {
    1 + node.children().into_iter().flatten().map(count).sum::<usize>()
}

/// The whole text as gpui-component reads it. With other options the check would see another text than the window.
fn tree(text: &str, frontmatter: bool) -> Option<Node> {
    let constructs = Constructs { frontmatter, math_text: true, math_flow: true, ..Constructs::gfm() };
    let options = ParseOptions { constructs, ..ParseOptions::gfm() };
    // Only MDX can be wrong, and it is not read as such.
    let mut root = to_mdast(text, &options).ok()?;
    let constructs = Constructs { math_text: false, math_flow: false, ..options.constructs };
    read_prose(&mut root, text, &ParseOptions { constructs, ..options });
    Some(root)
}

/// What is between two dollar signs is read once more, as nobody draws formulas: "$5 and *$10*".
fn read_prose(node: &mut Node, text: &str, options: &ParseOptions) {
    let Some(children) = node.children_mut() else { return };
    for mut child in std::mem::take(children) {
        if let Some(prose) = prose(&child, text, options) {
            children.extend(prose);
        } else {
            read_prose(&mut child, text, options);
            children.push(child);
        }
    }
}

fn prose(node: &Node, text: &str, options: &ParseOptions) -> Option<Vec<Node>> {
    let Node::InlineMath(math) = node else { return None };
    let position = math.position.as_ref()?;
    let start = position.start.offset;
    let Node::Root(root) = to_mdast(text.get(start..position.end.offset)?, options).ok()? else { return None };
    let [part]: [Node; 1] = root.children.try_into().ok()?;
    let Node::Paragraph(paragraph) = part else { return None };
    let mut children = paragraph.children;
    children.iter_mut().for_each(|child| shift(child, start));
    Some(children)
}

fn shift(node: &mut Node, by: usize) {
    if let Some(position) = node.position_mut() {
        position.start.offset += by;
        position.end.offset += by;
    }
    node.children_mut().into_iter().flatten().for_each(|child| shift(child, by));
}

/// Reads a text that is to be shown, and says where its places are. Needs a thread with a stack of `STACK`.
fn examine(text: &str) -> Result<(Option<Node>, Places), Obstacle> {
    let lines = text.lines().filter(|line| !line.trim().is_empty()).count();
    if text.len() > LARGEST || lines > MOST_LINES {
        return Err(Obstacle::Large);
    }
    if text.lines().any(|line| depth_of_line(line) > DEEPEST_LINE) {
        return Err(Obstacle::Deep);
    }
    if is_crowded(text) {
        return Err(Obstacle::Long);
    }
    let mut places = Places::default();
    let Some(root) = tree(text, true) else { return Ok((None, places)) };
    check_all(&root)?;
    // gpui-component reads a new text before it hears of front matter, and only the end of one that has grown.
    let first = root.children().and_then(|parts| parts.first());
    if matches!(first, Some(Node::Yaml(_) | Node::Toml(_)))
        && let Some(root) = tree(text, false)
    {
        check_all(&root)?;
    }
    places.walk(&root);
    Ok((Some(root), places))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn read(text: &str) -> Result<Places, Obstacle> {
        examine(text).map(|(_, places)| places)
    }

    fn place(text: &str, name: &str) -> Option<usize> {
        read(text).unwrap().find(name)
    }

    /// As the window reads it.
    fn read_deep(text: String) -> Option<Obstacle> {
        let thread = std::thread::Builder::new().stack_size(STACK);
        thread.spawn(move || read(&text).err()).unwrap().join().unwrap()
    }

    #[rstest]
    #[case::quotes(format!("{}a", ">".repeat(50_000)))]
    #[case::quotes_the_parser_can_read(format!("{}a", "> ".repeat(100)))]
    #[case::items_in_a_line(format!("{}a", "- ".repeat(100)))]
    #[case::items_below_each_other((0..100).map(|depth| format!("{}- a\n", "  ".repeat(depth))).collect())]
    #[case::numbers_and_quotes(format!("{}a", "1. > ".repeat(40)))]
    #[case::footnotes(format!("{}a", "[^a]: ".repeat(300)))]
    #[case::emphasis(format!("{}a{}", "*a ".repeat(100), "*".repeat(100)))]
    #[case::most_emphasis(format!("{}a{}", "*a ".repeat(5_000), "*".repeat(5_000)))]
    #[case::emphasis_in_quotes(format!("{}{}a{}", "> ".repeat(40), "*a ".repeat(40), "*".repeat(40)))]
    #[case::block_of_html(format!("{}a", "<div>".repeat(1_000)))]
    #[case::html_that_ends_other_tags(format!("{}a", "<div><b></i></b>".repeat(100)))]
    #[case::html_with_blank_lines(format!("<pre>\n\n{}", "<b><i>\n\n".repeat(100)))]
    #[case::html_in_a_line(format!("x {}a{}", "<b>".repeat(100), "</b>".repeat(100)))]
    #[case::behind_a_fence_in_a_formula(format!("$$\n~~~\n$$\n{}a", ">".repeat(200)))]
    #[case::items_behind_a_fence_in_a_formula(format!("$$\n~~~\n$$\n{}", (0..200).map(|depth| format!("{}- a\n", "  ".repeat(depth))).collect::<String>()))]
    #[case::behind_code_that_a_formula_begins_in(format!("$`$ {}a{} `", "*a ".repeat(200), "*".repeat(200)))]
    #[case::in_a_formula_that_is_none(format!("$ {}a{} $", "*a ".repeat(200), "*".repeat(200)))]
    #[case::in_front_matter(format!("---\n{}a{}\n---\n", "*a ".repeat(200), "*".repeat(200)))]
    #[case::in_front_matter_of_the_other_kind(format!("+++\n{}a\n+++\n", ">".repeat(200)))]
    #[case::behind_a_fence_that_ended_with_its_quote(format!("> ```\n\n{}a", "> ".repeat(100)))]
    fn given_text_with_parts_deep_in_each_other_when_reading_it_then_it_is_not_shown(#[case] text: String) {
        // Given
        let text = text + "\n";

        // When
        let obstacle = read_deep(text);

        // Then
        assert_eq!(obstacle, Some(Obstacle::Deep));
    }

    #[rstest]
    #[case::large("a long line of words\n".repeat(60_000), Obstacle::Large)]
    #[case::few_lines("word ".repeat(300_000), Obstacle::Large)]
    #[case::many_lines("a\n\n".repeat(20_001), Obstacle::Large)]
    #[case::long_paragraph("word ".repeat(30_000), Obstacle::Long)]
    #[case::long_table(format!("|a|\n|-|\n{}", format!("|{}|\n", "word ".repeat(30)).repeat(1_000)), Obstacle::Long)]
    #[case::long_list("- a\n".repeat(8_000), Obstacle::Long)]
    #[case::line_of_code(format!("```\n{}\n```", "a".repeat(140_000)), Obstacle::Long)]
    #[case::line_of_front_matter(format!("---\n- {}\n---\n", "word ".repeat(30_000)), Obstacle::Long)]
    #[case::brackets("[".repeat(20_000), Obstacle::Long)]
    fn given_text_that_takes_too_long_when_reading_it_then_it_is_not_shown(
        #[case] text: String,
        #[case] expected: Obstacle,
    ) {
        // Given
        let text = text + "\n";

        // When
        let obstacle = read_deep(text);

        // Then
        assert_eq!(obstacle, Some(expected));
    }

    #[rstest]
    #[case::long_code(format!("```\n{}```\n", "let a = \"a longer text\";\n".repeat(10_000)))]
    #[case::many_paragraphs("word\n\n".repeat(3_000))]
    #[case::patterns_in_a_table(format!("|a|\n|-|\n{}", "|`src/**/*.rs` and **b**|\n".repeat(300)))]
    #[case::tags_that_never_end(format!("a {}", "b<br>".repeat(300)))]
    #[case::pictures_of_people(format!("<table>\n{}</table>", "<tr><td><a href=\"a\"><b>b</b></a></td></tr>\n".repeat(300)))]
    #[case::prices("It costs $5, *not* $10 or $`a`$. ".repeat(100))]
    #[case::picture_in_the_text(format!("a ![b](data:image/png;base64,{}) c", "A".repeat(300_000)))]
    #[case::keys("Press <kbd>a</kbd>. ".repeat(300))]
    #[case::rules_and_stars(format!("{}\n\n{}", "* ".repeat(60), "-".repeat(150)))]
    #[case::code_far_to_the_right(format!("{}a", " ".repeat(300)))]
    #[case::items((0..20).map(|depth| format!("{}- a\n", "  ".repeat(depth))).collect())]
    fn given_text_as_people_write_it_when_reading_it_then_it_is_shown(#[case] text: String) {
        // Given
        let text = text + "\n";

        // When
        let obstacle = read_deep(text);

        // Then
        assert_eq!(obstacle, None);
    }

    fn file(path: &str, line: Option<u32>, column: Option<u32>, place: Option<&str>) -> Option<Link> {
        Some(Link::File(FileLink { path: path.into(), line, column, place: place.map(str::to_owned) }))
    }

    // Orca: src/renderer/src/components/editor/markdown/link-routing/markdown-internal-links.test.ts
    #[rstest]
    #[case::range_of_lines("src/a.ts#L10-L20", file("/repo/docs/src/a.ts", Some(10), None, None))]
    #[case::range_with_column("b.md#L5C3-9", file("/repo/docs/b.md", Some(5), Some(3), None))]
    #[case::heading_like_a_line("b.md#L10-install", file("/repo/docs/b.md", None, None, Some("L10-install")))]
    #[case::heading("guide.md#install", file("/repo/docs/guide.md", None, None, Some("install")))]
    #[case::empty_fragment("guide.md#", file("/repo/docs/guide.md", None, None, None))]
    #[case::fragment_wins("a.ts:30:5#L10", file("/repo/docs/a.ts", Some(10), None, None))]
    #[case::bare_percent("100%.md", file("/repo/docs/100%.md", None, None, None))]
    #[case::escaped("John%20Smith/a%C3%A9.ts", file("/repo/docs/John Smith/a\u{e9}.ts", None, None, None))]
    #[case::line_in_same_folder("notes.md:12", file("/repo/docs/notes.md", Some(12), None, None))]
    #[case::line_without_extension("Makefile:3:5", file("/repo/docs/Makefile", Some(3), Some(5), None))]
    #[case::line_zero("mod.py:0", file("/repo/docs/mod.py", None, None, None))]
    #[case::line_too_large("a.py:99999999999", file("/repo/docs/a.py", None, None, None))]
    #[case::folder_above("../README.md", file("/repo/README.md", None, None, None))]
    #[case::above_everything("../../../../etc/hosts", file("/etc/hosts", None, None, None))]
    #[case::whole_path("/repo/a.rs", file("/repo/a.rs", None, None, None))]
    #[case::address_of_a_file("file:///repo/a%20b.rs#L3", file("/repo/a b.rs", Some(3), None, None))]
    #[case::question("a.md?plain=1", file("/repo/docs/a.md", None, None, None))]
    #[case::backslash("a\\b.md", file("/repo/docs/a\\b.md", None, None, None))]
    #[case::same_file("#install", Some(Link::Place("install".into())))]
    #[case::beginning("#", Some(Link::Place(String::new())))]
    #[case::web("HTTPS://example.com/a#b", Some(Link::Web("HTTPS://example.com/a#b".into())))]
    #[case::mail("mailto:a@example.com", None)]
    #[case::phone("tel:123", None)]
    #[case::script("javascript:alert(1)", None)]
    #[case::file_of_another_computer("file://server/share/a.md", None)]
    #[case::another_computer("//example.com/a.md", None)]
    #[case::no_name(":30#L5", None)]
    #[case::folder_with_a_line("docs/:30", None)]
    #[case::empty("", None)]
    fn given_address_in_a_file_when_reading_it_then_it_is_known_where_it_leads(
        #[case] address: &str,
        #[case] expected: Option<Link>,
    ) {
        // Given
        let folder = Path::new("/repo/docs");

        // When
        let link = link(address, folder);

        // Then
        assert_eq!(link, expected);
    }

    const TEXT: &str = "---\ntitle: x\n---\n# Read `me` first!\n\n## Install\n\n```sh\n# Not a heading\n```\n\n\
        <a id=\"by-hand\"></a>\n\nInstall\n-------\n\n### \u{c124}\u{ce58} \u{bc29}\u{bc95}\n\n## Snake_case & more\n\n\
        ## $5 *and* $10\n\n$5 <b id=\"price\">a</b> $10\n";

    #[rstest]
    #[case::code_in_heading("read-me-first", Some("# Read"))]
    #[case::first_of_two("install", Some("## Install"))]
    #[case::second_of_two("install-1", Some("Install\n---"))]
    #[case::other_letter_case("Install", Some("## Install"))]
    #[case::other_alphabet("\u{c124}\u{ce58}-\u{bc29}\u{bc95}", Some("### \u{c124}"))]
    #[case::escaped("%EC%84%A4%EC%B9%98-%EB%B0%A9%EB%B2%95", Some("### \u{c124}"))]
    #[case::left_out_letters("snake_case--more", Some("## Snake"))]
    #[case::html("by-hand", Some("<a id"))]
    #[case::beginning("", Some("---\ntitle"))]
    #[case::top("TOP", Some("---\ntitle"))]
    #[case::comment_in_code("not-a-heading", None)]
    #[case::unknown("usage", None)]
    #[case::between_dollar_signs("5-and-10", Some("## $5"))]
    #[case::anchor_between_dollar_signs("price", Some("<b id"))]
    fn given_text_when_looking_for_a_place_then_it_is_where_a_browser_would_go(
        #[case] name: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let text = TEXT;

        // When
        let place = place(text, name);

        // Then
        let begins = expected.is_none_or(|expected| place.is_some_and(|at| text[at..].starts_with(expected)));
        assert!(begins && place.is_some() == expected.is_some(), "{place:?}");
    }

    /// `Install 1` comes after a second `Install` has taken its name.
    #[test]
    fn given_heading_with_the_name_of_a_repeated_one_when_looking_for_it_then_each_has_its_own() {
        // Given
        let text = "# A\n# A\n# A 1\n";

        // When
        let places = ["a", "a-1", "a-1-1"].map(|name| place(text, name));

        // Then
        assert_eq!(places, [Some(0), Some(4), Some(8)]);
    }

    #[test]
    fn given_text_with_headings_when_reading_it_then_its_contents_are_in_their_order() {
        // Given
        let text = "# One `code`\n\n```\n# not one\n```\n\nTwo\nlines\n---\n\n#\n\n> ### In a *quote*\n";

        // When
        let places = read(text).unwrap();

        // Then
        let headings: Vec<_> =
            places.headings().iter().map(|own| (own.level, own.text.as_str(), &text[own.at..][..3])).collect();
        assert_eq!(headings, [(1, "One code", "# O"), (2, "Two lines", "Two"), (3, "In a quote", "###")]);
    }

    #[rstest]
    #[case::usual("README.md", true)]
    #[case::other_letter_case("a.MDX", true)]
    #[case::long("a.markdown", true)]
    #[case::text("a.txt", false)]
    #[case::no_extension("md", false)]
    fn given_name_of_a_file_when_asking_for_markdown_then_its_extension_decides(
        #[case] path: &str,
        #[case] expected: bool,
    ) {
        // Given
        let path = Path::new(path);

        // When
        let is_markdown = is_markdown(path);

        // Then
        assert_eq!(is_markdown, expected);
    }
}
