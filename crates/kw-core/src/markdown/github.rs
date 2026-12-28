//! Makes of a text what GitHub shows of it, in a form that the parser of the window understands.
//!
//! The window draws HTML, but nothing that begins in one block of HTML and ends in another one, nothing that folds, and
//! only one of the pictures for a light and a dark page. Here such parts are written anew, and everything else stays as
//! it is, so that a place in the text can still be found in what is shown.

use std::collections::{BTreeSet, HashMap};
use std::ops::Range;
use std::panic::{AssertUnwindSafe, catch_unwind};

use html5ever::serialize::{SerializeOpts, TraversalScope, serialize};
use html5ever::tendril::TendrilSink;
use markdown::mdast::Node;
use markdown::{CompileOptions, Options, ParseOptions, to_html_with_options};
use markup5ever_rcdom::{Handle, NodeData, RcDom, SerializableHandle};

use super::{Obstacle, Places, examine};

/// What a part that folds begins with.
const FOLD: &str = "<div data-fold=";
/// What stands in the summary when nobody has written one.
const DETAILS: &str = "Details";
/// Of the lines that parts get for the names in them, in all of a text.
const MOST_GIVEN: usize = 1024 * 1024;
/// A letter without a width.
const NOTHING: &str = "\u{200b}";
/// Tables with more cells are left to the parser of the window.
const MOST_CELLS: usize = 400;
/// Wider columns do not become wider with more letters.
const WIDEST: usize = 60;
/// The width of the column with the text at the usual size. Longer lines are hard to read.
pub const COLUMN: f32 = 820.0;
/// About the width of a letter, and what a cell has beside its text, in the same measure.
pub const LETTER: f32 = 7.4;
pub const BESIDE: f32 = 27.0;
/// Blocks that hold others, and that GitHub shows in one piece whatever stands between their tags.
const HOLDERS: [&str; 5] = ["table", "ul", "ol", "dl", "blockquote"];

/// What can stand in a line, and in a cell together with text.
const IN_LINES: [&str; 22] = [
    "a", "b", "br", "code", "del", "em", "i", "img", "ins", "kbd", "mark", "q", "s", "samp", "small", "span", "strike",
    "strong", "sub", "sup", "u", "var",
];

/// How somebody looks at the text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Look {
    pub is_dark: bool,
    /// Parts that the reader has opened, or closed when the text has them open.
    pub turned: BTreeSet<String>,
}

/// A part that can be opened and closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fold {
    /// Its summary, and how many have had the same before.
    pub name: String,
    pub is_open: bool,
    /// In the text as it is written.
    pub place: Range<usize>,
}

/// A text as it is shown.
#[derive(Debug, Default)]
pub struct Shown {
    pub text: String,
    pub folds: Vec<Fold>,
    /// Pictures in the web that it names.
    pub web: BTreeSet<String>,
    /// Local pictures in text order, including HTML ones.
    pub pictures: Vec<String>,
    /// Where the names lead to in the text as it is written.
    pub places: Places,
    /// Places in the text and where they went, in this order.
    moves: Vec<(usize, usize)>,
}

impl Shown {
    /// Where a place of the text is shown.
    pub fn place(&self, at: usize) -> usize {
        let after = self.moves.partition_point(|(from, _)| *from <= at);
        let Some((from, to)) = after.checked_sub(1).map(|last| self.moves[last]) else { return at };
        let end = self.moves.get(after).map_or(self.text.len(), |(_, to)| *to);
        (to + (at - from)).min(end)
    }

    /// Closed parts that hide this place.
    pub fn hiding(&self, at: usize) -> impl Iterator<Item = &str> {
        self.folds.iter().filter(move |fold| !fold.is_open && fold.place.contains(&at)).map(|fold| fold.name.as_str())
    }
}

/// A tag of HTML and where it stands in the text.
#[derive(Debug, Clone)]
struct Tag<'a> {
    place: Range<usize>,
    name: String,
    is_end: bool,
    /// What is between the name and the end.
    attributes: &'a str,
    /// The block or the piece of a line it is in.
    piece: usize,
}

/// A block of HTML, or some of it in a line of Markdown.
#[derive(Debug, Clone)]
struct Piece {
    place: Range<usize>,
    /// The quote or the item of a list it is in. Whatever begins there ends with it.
    within: Range<usize>,
    is_in_line: bool,
}

/// The value of an attribute, as it is written.
fn attribute<'a>(attributes: &'a str, wanted: &str) -> Option<&'a str> {
    let mut rest = attributes;
    loop {
        rest = rest.trim_start_matches(|letter: char| letter.is_whitespace() || letter == '/');
        let end = rest.find(|letter: char| letter.is_whitespace() || letter == '=').unwrap_or(rest.len());
        let (name, after) = rest.split_at(end);
        if name.is_empty() && after.is_empty() {
            return None;
        }
        let after = after.trim_start();
        let value = if let Some(value) = after.strip_prefix('=') {
            let value = value.trim_start();
            let quote = value.chars().next().filter(|first| matches!(first, '"' | '\''));
            if let Some(quote) = quote {
                let (value, after) = value[1..].split_once(quote).unwrap_or((&value[1..], ""));
                rest = after;
                value
            } else {
                let (value, after) = value.split_at(value.find(char::is_whitespace).unwrap_or(value.len()));
                rest = after;
                value
            }
        } else {
            rest = after;
            ""
        };
        if name.eq_ignore_ascii_case(wanted) {
            return Some(value);
        }
    }
}

/// Where a tag ends that begins here. A sign in quotes does not end it, and only a value can be in quotes.
fn end_of_tag(text: &str) -> Option<usize> {
    let mut quote = None;
    let mut before = b' ';
    for (at, byte) in text.bytes().enumerate() {
        match (quote, byte) {
            (Some(open), byte) if open == byte => quote = None,
            (None, b'"' | b'\'') if before == b'=' => quote = Some(byte),
            (None, b'>') => return Some(at + 1),
            _ => {}
        }
        if !byte.is_ascii_whitespace() {
            before = byte;
        }
    }
    None
}

/// The tags in a piece of HTML, without comments. Says until where it could be read: a tag without an end takes
/// everything behind it.
fn tags_in<'a>(text: &'a str, place: Range<usize>, piece: usize, tags: &mut Vec<Tag<'a>>) -> usize {
    let mut at = place.start;
    while let Some(next) = text[at..place.end].find('<') {
        let start = at + next;
        let rest = &text[start..place.end];
        if rest.starts_with("<!--") {
            at = rest.find("-->").map_or(place.end, |end| start + end + 3);
            continue;
        }
        let (is_end, inner) = rest[1..].strip_prefix('/').map_or((false, &rest[1..]), |inner| (true, inner));
        let length = inner.bytes().take_while(u8::is_ascii_alphanumeric).count();
        if !inner.starts_with(|first: char| first.is_ascii_alphabetic()) {
            // These are comments as well.
            let is_comment = is_end || inner.starts_with(['?', '!']);
            let end = if is_comment { rest.find('>').map_or(rest.len(), |end| end + 1) } else { 1 };
            at = start + end;
            continue;
        }
        let Some(end) = end_of_tag(rest) else { return start };
        let own = start + usize::from(is_end) + 1 + length;
        tags.push(Tag {
            place: start..start + end,
            name: inner[..length].to_ascii_lowercase(),
            is_end,
            attributes: &text[own..start + end - 1],
            piece,
        });
        at = start + end;
    }
    place.end
}

/// What stands in front of something, with one more letter: as many blanks as it is wide, or the sign of a quote.
fn widened(margin: String, own: char) -> String {
    match own {
        '>' => margin + ">",
        // Up to the next column that four goes into.
        '\t' => format!("{margin}{}", " ".repeat(4 - margin.len() % 4)),
        _ => margin + " ",
    }
}

/// A line without what every line of its block begins with. What comes behind that stays as it is.
fn without_margin(line: &str, margin: &str) -> String {
    let mut rest = line.chars();
    let mut start = String::new();
    while start.len() < margin.len()
        && let Some(own) = rest.clone().next().filter(|own| *own == '>' || own.is_whitespace())
    {
        start = widened(start, own);
        rest.next();
    }
    let line = start + rest.as_str();
    let own = line.strip_prefix(margin).or_else(|| line.strip_prefix(margin.trim_end()));
    own.unwrap_or(&line).to_owned()
}

/// What the work gives, unless it ends in a panic. The library that reads Markdown does that with a few texts.
fn attempt<T>(work: impl FnOnce() -> T) -> Option<T> {
    // Nothing that it has changed is used afterwards.
    catch_unwind(AssertUnwindSafe(work)).ok()
}

/// What stands for an empty line would end the comment, and show the rest of it.
fn has_gap_in_a_comment(html: &str) -> bool {
    let inside = html.split("<!--").skip(1).map(|rest| rest.split("-->").next().unwrap_or(rest));
    // Nor is the last line an empty one, because the end of the comment is in it.
    let mut between = inside.filter_map(|own| Some(own.split_once('\n')?.1.rsplit_once('\n')?.0));
    between.any(|own| own.split('\n').any(|line| line.trim().is_empty()))
}

/// Another text for a part of the text.
#[derive(Debug, Clone)]
struct Edit {
    place: Range<usize>,
    text: String,
}

struct Writer<'a> {
    text: &'a str,
    look: &'a Look,
    /// Blocks and pieces of lines with HTML.
    pieces: Vec<Piece>,
    tags: Vec<Tag<'a>>,
    /// Which tag ends what each of them begins.
    ends: Vec<Option<usize>>,
    /// Small ones, that can also be in a part that is written anew as a whole.
    small: Vec<Edit>,
    large: Vec<Edit>,
    folds: Vec<Fold>,
    names: HashMap<String, usize>,
    web: BTreeSet<String>,
    pictures: Vec<(usize, String)>,
    image_references: Vec<(usize, String)>,
    /// Addresses that stand apart from what uses them, and the names under which pictures use them.
    addresses: HashMap<String, String>,
    used: BTreeSet<String>,
    /// The lines with these addresses, and where a name stands that is in one of them.
    lines: HashMap<String, &'a str>,
    references: Vec<(usize, String)>,
    /// Where something stands that belongs to the whole text: such a line, or a footnote.
    shared: Vec<Range<usize>>,
    /// Letters that have been given to parts for the names in them.
    given: usize,
    /// The words of an address that is a link by itself.
    is_address: bool,
}

fn is_web(address: &str) -> bool {
    address.get(..8).is_some_and(|start| start.eq_ignore_ascii_case("https://"))
}

/// What `50%` and the like are of the whole.
fn share(value: &str) -> Option<f32> {
    let share = value.trim().strip_suffix('%')?.trim().parse::<f32>().ok()? / 100.0;
    (share > 0.0).then_some(share.min(1.0))
}

/// The first of several addresses for screens that are more or less dense.
fn first_address(set: &str) -> &str {
    set.split_whitespace().next().unwrap_or_default().trim_end_matches(',')
}

impl<'a> Writer<'a> {
    fn new(text: &'a str, look: &'a Look) -> Self {
        Self {
            text,
            look,
            pieces: Vec::new(),
            tags: Vec::new(),
            ends: Vec::new(),
            small: Vec::new(),
            large: Vec::new(),
            folds: Vec::new(),
            names: HashMap::new(),
            web: BTreeSet::new(),
            pictures: Vec::new(),
            image_references: Vec::new(),
            addresses: HashMap::new(),
            used: BTreeSet::new(),
            lines: HashMap::new(),
            references: Vec::new(),
            shared: Vec::new(),
            given: 0,
            is_address: false,
        }
    }

    /// Is this a picture for the other kind of page? GitHub had this before it knew `<picture>`.
    fn is_for_others(&self, address: &str) -> bool {
        let own = if self.look.is_dark { "#gh-light-mode-only" } else { "#gh-dark-mode-only" };
        address.ends_with(own)
    }

    fn collect(&mut self, node: &Node, is_in_line: bool, within: &Range<usize>) {
        let place = node.position().map(|position| position.start.offset..position.end.offset);
        let place = place.filter(|place| self.text.get(place.clone()).is_some());
        let own = matches!(node, Node::Blockquote(_) | Node::ListItem(_) | Node::FootnoteDefinition(_));
        let within = &place.clone().filter(|_| own).unwrap_or_else(|| within.clone());
        // `<https://a.b/:x:>` leads to what is written, and so does the address without the signs.
        let is_address =
            matches!((node, &place), (Node::Link(_), Some(place)) if !self.text[place.clone()].starts_with('['));
        match (node, place) {
            (Node::Html(_), Some(place)) => {
                let piece = self.pieces.len();
                let first = self.tags.len();
                let end = tags_in(self.text, place.clone(), piece, &mut self.tags);
                self.name_emoji_between(first, place.start..end);
                self.pieces.push(Piece { place, within: within.clone(), is_in_line });
            }
            (Node::Image(image), Some(place)) => {
                if self.is_for_others(&image.url) {
                    self.small.push(Edit { place, text: String::new() });
                } else if is_web(&image.url) {
                    self.web.insert(image.url.clone());
                } else {
                    self.pictures.push((place.start, image.url.clone()));
                }
            }
            (Node::Definition(definition), Some(place)) => {
                self.addresses.entry(definition.identifier.clone()).or_insert_with(|| definition.url.clone());
                self.shared.push(place.clone());
                self.lines.entry(definition.identifier.clone()).or_insert(&self.text[place]);
            }
            (Node::ImageReference(image), Some(place)) => {
                self.used.insert(image.identifier.clone());
                self.references.push((place.start, image.identifier.clone()));
                self.image_references.push((place.start, image.identifier.clone()));
            }
            (Node::LinkReference(link), Some(place)) => self.references.push((place.start, link.identifier.clone())),
            (Node::FootnoteReference(_) | Node::FootnoteDefinition(_), Some(place)) => self.shared.push(place),
            (Node::Text(_), Some(place)) if !self.is_address => self.name_emoji(place),
            _ => {}
        }
        // A tag over several lines is a paragraph, but nothing stands beside it.
        let is_alone = matches!(node.children().map(Vec::as_slice), Some([Node::Html(_)]));
        let is_line = matches!(node, Node::Heading(_) | Node::TableCell(_));
        let is_in_line = is_in_line || is_line || (matches!(node, Node::Paragraph(_)) && !is_alone);
        let before = self.is_address;
        self.is_address |= is_address;
        node.children().into_iter().flatten().for_each(|child| self.collect(child, is_in_line, within));
        self.is_address = before;
    }

    /// The same between the tags of some HTML, unless there is code in it.
    fn name_emoji_between(&mut self, first: usize, place: Range<usize>) {
        if self.tags[first..].iter().any(|tag| matches!(tag.name.as_str(), "pre" | "code" | "script" | "style")) {
            return;
        }
        let ends = self.tags[first..].iter().map(|tag| tag.place.clone()).chain(std::iter::once(place.end..place.end));
        let between = ends.scan(place.start, |at, tag| Some(std::mem::replace(at, tag.end)..tag.start));
        between.collect::<Vec<_>>().into_iter().for_each(|between| self.name_emoji(between));
    }

    /// `:rocket:` and the like.
    fn name_emoji(&mut self, place: Range<usize>) {
        let own = &self.text[place.clone()];
        let mut at = 0;
        while let Some(open) = own[at..].find(':').map(|next| at + next) {
            let rest = &own[open + 1..];
            let is_letter = |letter: char| letter.is_ascii_alphanumeric() || matches!(letter, '_' | '-' | '+');
            let length = rest.find(|letter: char| !is_letter(letter)).unwrap_or(rest.len());
            let emoji = rest[length..].starts_with(':').then(|| emojis::get_by_shortcode(&rest[..length])).flatten();
            let Some(emoji) = emoji else {
                at = open + 1;
                continue;
            };
            let end = open + length + 2;
            self.small.push(Edit { place: place.start + open..place.start + end, text: emoji.as_str().to_owned() });
            at = end;
        }
    }

    /// Which tag ends which one. A quote and an item of a list end what has begun in them.
    fn pair(&mut self) {
        let mut open: HashMap<&str, Vec<usize>> = HashMap::new();
        self.ends = vec![None; self.tags.len()];
        for (at, tag) in self.tags.iter().enumerate() {
            let own = open.entry(&tag.name).or_default();
            if !tag.is_end {
                own.push(at);
                continue;
            }
            while let Some(start) = own.pop() {
                if self.pieces[self.tags[start].piece].within.contains(&tag.place.start) {
                    self.ends[start] = Some(at);
                    break;
                }
            }
        }
    }

    /// Whether a picture stands beside something else in a block of HTML. There it would be a line of its own.
    fn is_beside(&self, place: &Range<usize>, piece: usize) -> bool {
        let Piece { place: whole, is_in_line, .. } = &self.pieces[piece];
        !is_in_line && self.text[whole.clone()].trim().len() > place.len()
    }

    fn picture(&mut self, place: Range<usize>, piece: usize, attributes: &str, address: &str) {
        if self.is_for_others(address) {
            return self.small.push(Edit { place, text: String::new() });
        }
        let decoded = address.replace("&amp;", "&");
        if is_web(&decoded) {
            self.web.insert(decoded);
        } else {
            self.pictures.push((place.start, decoded));
        }
        let own = attribute(attributes, "src").unwrap_or_default();
        let is_part = ["width", "height"].map(|name| attribute(attributes, name).is_some_and(|own| own.ends_with('%')));
        let mut text = self.text[place.clone()].to_owned();
        if own != address || is_part.contains(&true) || text != format!("<img{attributes}>") {
            let kept = ["alt", "width", "height", "align", "title"].into_iter().filter_map(|name| {
                let value = attribute(attributes, name)?.replace('"', "&quot;");
                // The window would take it as a part of the height of a line.
                let value = match (name, share(&value)) {
                    ("width", Some(share)) => format!("{:.0}", share * COLUMN),
                    ("height", _) if value.ends_with('%') => return None,
                    _ => value,
                };
                Some(format!(" {name}=\"{value}\""))
            });
            let address = address.replace('"', "&quot;");
            text = format!("<img src=\"{address}\"{}>", kept.collect::<String>());
        }
        if self.is_beside(&place, piece) {
            let whole = &self.pieces[piece].place;
            let is_first = self.text[whole.start..place.start].trim().is_empty();
            // Only a tag alone in its line begins a block of HTML.
            let end = if is_first { format!("\n{}", self.margin(piece)) } else { String::new() };
            text = format!("<span>{end}{text}</span>");
        }
        if text != self.text[place.clone()] {
            self.small.push(Edit { place, text });
        }
    }

    /// Whether nothing but pictures stands between two tags. Anything else is shown on GitHub and must not get lost.
    fn is_choice(&self, start: usize, end: usize) -> bool {
        let piece = self.tags[start].piece;
        let tags = &self.tags[start..=end];
        let is_blank = |pair: &[Tag]| {
            let between = &self.text[pair[0].place.end..pair[1].place.start];
            self.blanks(between, piece) == between.len()
        };
        // The cheapest question first, because these can lie in each other.
        tags[1..tags.len() - 1].iter().all(|tag| matches!(tag.name.as_str(), "source" | "img"))
            && tags.iter().filter(|tag| tag.name == "img").count() == 1
            && tags.windows(2).all(is_blank)
    }

    /// One picture out of those for light and dark pages.
    fn choose(&mut self, start: usize, end: usize) {
        let scheme = if self.look.is_dark { "dark" } else { "light" };
        let tags = &self.tags[start..end];
        let Some(shown) = tags.iter().find(|tag| tag.name == "img") else { return };
        let is_own = |tag: &&Tag| {
            let media = attribute(tag.attributes, "media").unwrap_or_default();
            let media: String = media.to_lowercase().split_whitespace().collect();
            tag.name == "source" && media.contains(&format!("prefers-color-scheme:{scheme}"))
        };
        let own = tags.iter().find(is_own).and_then(|tag| attribute(tag.attributes, "srcset")).map(first_address);
        let address = own.or_else(|| attribute(shown.attributes, "src")).unwrap_or_default();
        let place = self.tags[start].place.start..self.tags[end].place.end;
        self.picture(place, self.tags[start].piece, shown.attributes, address);
    }

    /// The parser of the window forgets every blank between pictures but the first one, as long as there is no text.
    fn part(&mut self, last: usize) {
        let tag = &self.tags[last];
        let next = self.tags.get(last + 1).filter(|next| next.is_end && next.name == "a");
        let is_near = |next: &&Tag| self.text[tag.place.end..next.place.start].trim().is_empty();
        // In a link it would be underlined.
        let at = next.filter(is_near).unwrap_or(tag).place.end;
        let Piece { place, is_in_line, .. } = &self.pieces[tag.piece];
        let after = self.text.get(at..place.end).unwrap_or_default();
        let mut others = self.tags[last + 1..].iter().take_while(|other| other.piece == tag.piece);
        let is_followed = others.any(|other| !other.is_end && matches!(other.name.as_str(), "img" | "picture"));
        if !is_in_line && is_followed && after.starts_with(char::is_whitespace) {
            self.small.push(Edit { place: at..at, text: NOTHING.to_owned() });
        }
    }

    /// Pictures, wherever they are.
    fn pictures(&mut self) {
        let mut at = 0;
        while at < self.tags.len() {
            let tag = self.tags[at].clone();
            match (tag.name.as_str(), tag.is_end) {
                ("picture", false) => {
                    if let Some(end) = self.ends[at].filter(|end| self.is_choice(at, *end)) {
                        self.choose(at, end);
                        self.part(end);
                        at = end;
                    }
                }
                ("img", false) => {
                    let address = attribute(tag.attributes, "src").unwrap_or_default();
                    self.picture(tag.place, tag.piece, tag.attributes, address);
                    self.part(at);
                }
                _ => {}
            }
            at += 1;
        }
    }

    /// What each line of a block begins with, such as the sign of a quote or the indentation of an item.
    fn margin(&self, piece: usize) -> String {
        let Piece { place, is_in_line, .. } = &self.pieces[piece];
        let line = self.text[..place.start].rfind('\n').map_or(0, |end| end + 1);
        let before = self.text[line..place.start].chars();
        let is_sign = |letter: &char| *letter == '>' || letter.is_whitespace();
        before.take_while(|letter| !is_in_line || is_sign(letter)).fold(String::new(), widened)
    }

    /// Ends the block of HTML that is in front, unless nothing is.
    fn begin(&self, tag: &Tag) -> String {
        let before = &self.text[self.pieces[tag.piece].place.start..tag.place.start];
        if before.trim().is_empty() { String::new() } else { self.gap(tag.piece) }
    }

    fn gap(&self, piece: usize) -> String {
        let margin = self.margin(piece);
        format!("\n{margin}\n{margin}")
    }

    /// Nothing but blanks, and in a quote also its signs.
    fn blanks(&self, text: &str, piece: usize) -> usize {
        let is_quote = self.margin(piece).contains('>');
        text.len() - text.trim_start_matches(|letter: char| letter.is_whitespace() || (is_quote && letter == '>')).len()
    }

    /// Up to the first letter behind it. The next block would be a block of code with the blanks in front of it.
    fn with_blanks(&self, at: usize, piece: usize) -> usize {
        at + self.blanks(&self.text[at..self.pieces[piece].place.end.max(at)], piece)
    }

    /// Without the empty lines at its end.
    fn without_end<'b>(&self, text: &'b str, piece: usize) -> &'b str {
        let mut own = text;
        while let Some((rest, _)) = own.rsplit_once('\n').filter(|(_, last)| self.blanks(last, piece) == last.len()) {
            own = rest;
        }
        own.trim_end()
    }

    /// Everything of a part, with the small changes in it.
    fn rewritten(&self, place: Range<usize>) -> String {
        let mut text = String::new();
        let mut at = place.start;
        let first = self.small.partition_point(|edit| edit.place.start < at);
        for edit in self.small[first..].iter().take_while(|edit| edit.place.end <= place.end) {
            if edit.place.start >= at {
                text.push_str(&self.text[at..edit.place.start]);
                text.push_str(&edit.text);
                at = edit.place.end;
            }
        }
        text + &self.text[at..place.end]
    }

    fn shared_in(&self, place: &Range<usize>) -> &[Range<usize>] {
        let from = self.shared.partition_point(|own| own.start < place.start);
        let until = self.shared.partition_point(|own| own.start < place.end);
        &self.shared[from..until]
    }

    /// The lines that say where the names in a part lead to. None when the part cannot stand alone, because the rest of
    /// the text needs something in it, or when it would take too much.
    fn names_in(&mut self, place: &Range<usize>) -> Option<String> {
        if !self.shared_in(place).is_empty() {
            return None;
        }
        let first = self.references.partition_point(|(at, _)| *at < place.start);
        let own = self.references[first..].iter().take_while(|(at, _)| *at < place.end);
        let names: BTreeSet<&str> = own.map(|(_, name)| name.as_str()).collect();
        let mut text = String::new();
        for line in names.into_iter().filter_map(|name| self.lines.get(name)) {
            self.given += line.len();
            // Over several lines it has the signs of its quote in it.
            if line.contains('\n') || self.given > MOST_GIVEN {
                return None;
            }
            text.push_str(line);
            text.push_str("\n\n");
        }
        Some(text)
    }

    /// Whether Markdown reads what is between two tags in the same way without the rest of the text.
    fn stands_alone(&self, first: &Tag, last: &Tag) -> bool {
        // The rest of its paragraph may say what the line is, and what is around it, such as <pre>, may go on behind empty
        // lines. A line right behind the part would become a part of the HTML, unless it is outside of the
        // quote or item that the part is in.
        let piece = &self.pieces[last.piece];
        let until = if piece.is_in_line { piece.within.end } else { piece.place.end };
        let is_empty = |line: &str| self.blanks(line, last.piece) == line.len();
        let rest = self.text[last.place.end..until.max(last.place.end)].lines();
        let is_end = if piece.is_in_line { rest.take(1).all(is_empty) } else { !rest.skip(1).any(is_empty) };
        let end = if piece.is_in_line { last.place.end } else { until.max(last.place.end) };
        let next = self.text[end..].find('\n').map_or(self.text.len(), |at| end + at + 1);
        let is_outside = next >= self.pieces[first.piece].within.end;
        let is_free = is_outside || self.text[end..].lines().nth(1).is_none_or(is_empty);
        let own = &self.text[first.place.start..self.pieces[first.piece].place.end];
        is_end && is_free && own.lines().all(|line| self.blanks(line, first.piece) < line.len())
    }

    /// HTML with Markdown in it as one block of HTML.
    fn hold(&mut self, start: usize, end: usize) {
        let (first, last) = (self.tags[start].clone(), self.tags[end].clone());
        let own = self.rewritten(first.place.start..last.place.end);
        let margin = self.margin(first.piece);
        let lines = own.lines().map(|line| without_margin(line, &margin));
        let own = lines.collect::<Vec<_>>().join("\n");
        let is_whole = !own.lines().any(|line| line.trim().is_empty());
        let html = if is_whole {
            own
        } else {
            if !self.stands_alone(&first, &last) {
                return;
            }
            let parse = ParseOptions::gfm();
            let compile = CompileOptions { allow_dangerous_html: true, ..CompileOptions::gfm() };
            let Some(names) = self.names_in(&(first.place.start..last.place.end)) else { return };
            let own = names + &own;
            // Only MDX can be wrong.
            let html = attempt(|| to_html_with_options(&own, &Options { parse, compile }));
            let Some(Ok(html)) = html else { return };
            if has_gap_in_a_comment(&html) {
                return;
            }
            // An empty line would end the block, also in the middle of some code.
            let lines = html.trim().lines().map(|line| if line.trim().is_empty() { "<!-- -->" } else { line });
            lines.collect::<Vec<_>>().join("\n")
        };
        let is_table = first.name == "table";
        let own_margin = format!("\n{margin}");
        let html = html.replace('\n', &own_margin);
        let after = self.with_blanks(last.place.end, last.piece);
        let is_last = after >= self.pieces[last.piece].place.end;
        let place = first.place.start..if is_table && !is_last { after } else { last.place.end };
        let begin = if is_table { self.begin(&first) } else { String::new() };
        let gap = if is_table && !is_last { self.gap(last.piece) } else { String::new() };
        if is_whole && begin.is_empty() && gap.is_empty() {
            // The small changes do it.
            return;
        }
        self.large.push(Edit { place, text: format!("{begin}{html}{gap}") });
    }

    fn fold(&mut self, start: usize, end: usize) -> Option<usize> {
        let (first, last) = (self.tags[start].clone(), self.tags[end].clone());
        let is_blank = |from: usize, to: usize| self.blanks(&self.text[from..to], first.piece) == to - from;
        let summary = (start + 1..end).next().filter(|at| {
            let tag = &self.tags[*at];
            tag.name == "summary" && !tag.is_end && is_blank(first.place.end, tag.place.start)
        });
        let summary = summary.and_then(|at| Some((at, self.ends[at].filter(|close| *close < end)?)));
        let (title, inner) = match summary {
            Some((open, close)) => {
                let title = self.rewritten(self.tags[open].place.end..self.tags[close].place.start);
                (title.split_whitespace().collect::<Vec<_>>().join(" "), close)
            }
            None => (DETAILS.to_owned(), start),
        };
        let count = self.names.entry(title.clone()).or_default();
        let name = format!("{title}#{count}");
        *count += 1;
        let is_open = attribute(first.attributes, "open").is_some() != self.look.turned.contains(&name);
        let sign = if is_open { " data-open" } else { "" };
        let head = format!("{}{FOLD}\"{}\"{sign}>{title}</div>", self.begin(&first), self.folds.len());
        self.folds.push(Fold { name, is_open, place: first.place.start..last.place.end });
        let piece = self.tags[inner].piece;
        if !is_open {
            let after = self.with_blanks(last.place.end, last.piece);
            let gap = self.gap(last.piece);
            let mut text = head + &gap;
            let mut until = first.place.start;
            // The rest of the text needs them, and they are not a part of what is hidden. Over several lines they have the
            // signs of what they are in.
            for place in self.shared_in(&(first.place.start..last.place.end)) {
                let own = self.text[place.clone()].trim_end();
                if place.start >= until && own.contains("]:") && !own.contains('\n') {
                    text += own;
                    text += &gap;
                    until = place.end;
                }
            }
            self.large.push(Edit { place: first.place.start..after, text });
            // Those in it have a name all the same, or the next ones would get theirs.
            return Some(inner);
        }
        let body = self.with_blanks(self.tags[inner].place.end, piece);
        let until = self.pieces[piece].place.end.min(last.place.start).max(body);
        let own = &self.text[body..until];
        // Markdown is not read in the same block as a tag.
        let is_plain = self.blanks(own, piece) < own.len() && !own.starts_with('<');
        let wrap = if is_plain { "<div>" } else { "" };
        self.large.push(Edit { place: first.place.start..body, text: head + &self.gap(piece) + wrap });
        let own_end = body + self.without_end(own, piece).len();
        let closes = if is_plain { "</div>" } else { "" };
        let after = self.with_blanks(last.place.end, last.piece);
        let gap = self.gap(last.piece);
        if own_end < last.place.start && last.piece != piece {
            if is_plain {
                self.large.push(Edit { place: own_end..own_end, text: closes.to_owned() });
            }
            self.large.push(Edit { place: last.place.start..after, text: gap });
        } else {
            self.large.push(Edit { place: own_end.min(last.place.start)..after, text: closes.to_owned() + &gap });
        }
        Some(inner)
    }

    /// Everything that has to be a block of its own.
    fn blocks(&mut self) {
        // Until where nothing folds, because it is written as one block.
        let mut held = 0;
        let mut at = 0;
        while at < self.tags.len() {
            let tag = self.tags[at].clone();
            let is_start = !tag.is_end && !self.pieces[tag.piece].is_in_line && at >= held;
            let name = tag.name.as_str();
            if is_start && HOLDERS.contains(&name) {
                if let Some(end) = self.ends[at] {
                    self.hold(at, end);
                    held = end;
                    at = end;
                }
            } else if is_start && name == "details" {
                if let Some(end) = self.ends[at]
                    && let Some(next) = self.fold(at, end)
                {
                    at = next;
                }
            } else if is_start && name == "hr" {
                let text = format!("{}***{}", self.begin(&tag), self.gap(tag.piece));
                let end = self.with_blanks(tag.place.end, tag.piece);
                self.large.push(Edit { place: tag.place.start..end, text });
            } else if is_start
                && name == "img"
                && self.text[self.pieces[tag.piece].place.clone()].trim().len() == tag.place.len()
            {
                // A picture beside the text stands above it, but on its side.
                let side = attribute(tag.attributes, "align").filter(|side| side.eq_ignore_ascii_case("right"));
                if side.is_some() {
                    let own = self.rewritten(tag.place.clone());
                    self.large.push(Edit { place: tag.place, text: format!("<div align=\"right\">{own}</div>") });
                }
            }
            at += 1;
        }
    }

    fn write(mut self, places: Places) -> Shown {
        let used = self.used.iter().filter_map(|name| self.addresses.get(name));
        self.web.extend(used.filter(|address| is_web(address)).cloned());
        for (at, name) in std::mem::take(&mut self.image_references) {
            if let Some(address) = self.addresses.get(&name)
                && !is_web(address)
            {
                self.pictures.push((at, address.clone()));
            }
        }
        self.pictures.sort_by_key(|(at, _)| *at);
        let mut seen = BTreeSet::new();
        let pictures: Vec<String> = self
            .pictures
            .into_iter()
            .filter_map(|(_, address)| seen.insert(address.clone()).then_some(address))
            .collect();
        let mut edits = std::mem::take(&mut self.large);
        edits.append(&mut self.small);
        // The larger one of two at the same place holds the other one.
        edits.sort_by_key(|edit| (edit.place.start, std::cmp::Reverse(edit.place.end)));
        let (mut text, mut moves, mut at) = (String::with_capacity(self.text.len()), Vec::new(), 0);
        for edit in edits {
            if edit.place.start < at {
                continue;
            }
            text.push_str(&self.text[at..edit.place.start]);
            moves.push((edit.place.start, text.len()));
            // Whatever was in it is shown where it begins.
            text.push_str(&edit.text);
            at = edit.place.end;
            moves.push((at, text.len()));
        }
        text.push_str(&self.text[at..]);
        Shown { text, folds: self.folds, web: self.web, pictures, places, moves }
    }
}

/// What is shown of a text. Needs a thread with a stack of `STACK`.
pub fn show(text: &str, look: &Look) -> Result<Shown, Obstacle> {
    let (root, places) = examine(text)?;
    let Some(root) = root else { return Ok(Shown { text: text.to_owned(), places, ..Shown::default() }) };
    let mut writer = Writer::new(text, look);
    writer.collect(&root, false, &(0..text.len()));
    writer.references.sort_unstable();
    writer.shared.sort_unstable_by_key(|own| own.start);
    writer.pair();
    writer.pictures();
    writer.small.sort_by_key(|edit| edit.place.start);
    writer.blocks();
    let shown = writer.write(places);
    if shown.text == text {
        return Ok(shown);
    }
    match attempt(|| examine(&shown.text)) {
        Some(Ok(_)) => Ok(shown),
        // What has been read is no worse than before.
        _ => Ok(Shown {
            text: text.to_owned(),
            places: shown.places,
            web: shown.web,
            pictures: shown.pictures,
            ..Shown::default()
        }),
    }
}

/// The head of a part that folds, in what is shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoldHead {
    /// Which of the folds.
    pub index: usize,
    pub is_open: bool,
    /// Of the summary.
    pub html: String,
    pub text: String,
}

pub fn fold_head(html: &str) -> Option<FoldHead> {
    let rest = html.trim().strip_prefix(FOLD)?.strip_prefix('"')?.strip_suffix("</div>")?;
    let (index, rest) = rest.split_once('"')?;
    let (sign, html) = rest.split_once('>')?;
    let is_open = sign.trim() == "data-open";
    Some(FoldHead { index: index.parse().ok()?, is_open, html: html.to_owned(), text: words(&dom(html).document) })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Side {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub column: usize,
    pub columns: usize,
    pub rows: usize,
    pub is_head: bool,
    /// Of what is in it, with the side it is on.
    pub html: String,
    pub text: String,
}

/// A table of HTML.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    /// About how many letters each column needs for its longest line, up to `WIDEST`.
    pub widths: Vec<usize>,
    pub rows: Vec<Vec<Cell>>,
}

fn dom(html: &str) -> RcDom {
    html5ever::parse_document(RcDom::default(), html5ever::ParseOpts::default()).one(html)
}

fn name_of(node: &Handle) -> Option<&str> {
    let NodeData::Element { name, .. } = &node.data else { return None };
    Some(&name.local)
}

fn value_of(node: &Handle, wanted: &str) -> Option<String> {
    let NodeData::Element { attrs, .. } = &node.data else { return None };
    let attributes = attrs.borrow();
    attributes.iter().find(|own| &*own.name.local == wanted).map(|own| own.value.to_string())
}

/// Every node of this name below one, but not below another one of these.
fn below(node: &Handle, name: &str, found: &mut Vec<Handle>) {
    for child in node.children.borrow().iter() {
        match name_of(child) {
            Some(own) if own == name => found.push(child.clone()),
            Some("table") => {}
            _ => below(child, name, found),
        }
    }
}

fn words(node: &Handle) -> String {
    let mut text = String::new();
    let mut open = vec![node.clone()];
    while let Some(node) = open.pop() {
        if let NodeData::Text { contents } = &node.data {
            text.push_str(&contents.borrow());
        }
        if matches!(name_of(&node), Some("br" | "p" | "li" | "td" | "div")) {
            text.push(' ');
        }
        open.extend(node.children.borrow().iter().rev().cloned());
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// About how many letters fit into the width of the pictures in it.
fn width_of_pictures(node: &Handle) -> usize {
    let mut pictures = Vec::new();
    below(node, "img", &mut pictures);
    let width = |picture: &Handle| value_of(picture, "width")?.trim_end_matches("px").parse::<usize>().ok();
    pictures.iter().map(|picture| width(picture).map_or(20, |width| width / 7 + 1)).max().unwrap_or(0)
}

fn side(node: &Handle) -> Option<Side> {
    let style = value_of(node, "style").unwrap_or_default().replace(' ', "");
    let side =
        value_of(node, "align").or_else(|| Some(style.split_once("text-align:")?.1.split(';').next()?.into()))?;
    match side.to_ascii_lowercase().as_str() {
        "center" => Some(Side::Center),
        "right" => Some(Side::Right),
        "left" => Some(Side::Left),
        _ => None,
    }
}

fn cell(node: &Handle, row_side: Option<Side>, column: usize, most_rows: usize) -> Option<Cell> {
    let is_head = name_of(node) == Some("th");
    let options = SerializeOpts { traversal_scope: TraversalScope::ChildrenOnly(None), ..SerializeOpts::default() };
    let mut html = Vec::new();
    let own: SerializableHandle = node.clone().into();
    serialize(&mut html, &own, options).ok()?;
    let html = String::from_utf8(html).ok()?;
    let html = html.trim();
    let usual = if is_head { Side::Center } else { Side::Left };
    let side = match side(node).or(row_side).unwrap_or(usual) {
        Side::Left => "",
        Side::Center => " align=\"center\"",
        Side::Right => " align=\"right\"",
    };
    let is_line = |child: &Handle| name_of(child).is_none_or(|name| IN_LINES.contains(&name));
    let html = if node.children.borrow().iter().all(is_line) {
        // A picture and the text below it would be parts of their own if they were not in something else.
        format!("<p{side}><span>{html}</span></p>")
    } else {
        format!("<div{side}>{html}</div>")
    };
    let columns = value_of(node, "colspan").and_then(|own| own.parse().ok()).unwrap_or(1).clamp(1, MOST_CELLS);
    let rows = value_of(node, "rowspan").and_then(|own| own.parse().ok()).unwrap_or(1).clamp(1, most_rows);
    Some(Cell { column, columns, rows, is_head, html, text: words(node) })
}

/// Gives columns the part of the table that they want. The table is as wide as it has to be for that, and no wider than
/// the text.
fn give_shares(widths: &mut [usize], shares: &[Option<f32>]) {
    let sum = shares.iter().flatten().sum::<f32>().max(1.0);
    let whole = |letters: usize| letters as f32 * LETTER + BESIDE;
    let letters = |width: f32| ((width - BESIDE) / LETTER).round().max(1.0) as usize;
    let wanted = widths.iter().zip(shares).filter_map(|(own, share)| Some(whole(*own) / ((*share)? / sum)));
    let width = wanted.fold(0.0, f32::max).min(COLUMN);
    for (own, share) in widths.iter_mut().zip(shares) {
        if let Some(share) = share {
            *own = letters(share / sum * width);
        }
    }
}

/// Whether every word is in a cell. A browser shows the others above the table.
fn has_only_cells(node: &Handle) -> bool {
    let is_right = |child: &Handle| match (&child.data, name_of(child)) {
        (NodeData::Text { contents }, _) => contents.borrow().trim().is_empty(),
        (_, Some("td" | "th" | "colgroup")) => true,
        (_, Some("html" | "head" | "body" | "table" | "thead" | "tbody" | "tfoot" | "tr")) => has_only_cells(child),
        (_, name) => name.is_none(),
    };
    node.children.borrow().iter().all(is_right)
}

/// Reads a block of HTML that is a table and nothing else.
pub fn table(html: &str) -> Option<Table> {
    let html = html.trim();
    if !html.get(..6)?.eq_ignore_ascii_case("<table") || !html.to_ascii_lowercase().ends_with("</table>") {
        return None;
    }
    let dom = dom(html);
    let mut tables = Vec::new();
    below(&dom.document, "table", &mut tables);
    let [own] = tables.as_slice() else { return None };
    if !has_only_cells(&dom.document) {
        return None;
    }
    let mut lines = Vec::new();
    below(own, "tr", &mut lines);
    let mut widths: Vec<usize> = Vec::new();
    let mut shares: Vec<Option<f32>> = Vec::new();
    let mut rows = Vec::new();
    // Until which row the cells above reach.
    let mut taken: Vec<usize> = Vec::new();
    let mut count = 0;
    for (row, line) in lines.iter().enumerate() {
        let mut cells = Vec::new();
        let mut column = 0;
        for child in line.children.borrow().iter().filter(|child| matches!(name_of(child), Some("td" | "th"))) {
            while taken.get(column).is_some_and(|until| *until > row) {
                column += 1;
            }
            let cell = cell(child, side(line), column, lines.len() - row)?;
            count += cell.columns;
            let end = column + cell.columns;
            if count > MOST_CELLS || end > MOST_CELLS {
                return None;
            }
            taken.resize(taken.len().max(end), 0);
            taken[column..end].fill(row + cell.rows);
            widths.resize(widths.len().max(end), 1);
            shares.resize(widths.len(), None);
            if cell.columns == 1 {
                let own = cell.text.chars().count().max(width_of_pictures(child)).min(WIDEST);
                widths[column] = widths[column].max(own);
                let share = value_of(child, "width").and_then(|own| share(&own));
                shares[column] = shares[column].or(share);
            }
            column = end;
            cells.push(cell);
        }
        rows.push(cells);
    }
    give_shares(&mut widths, &shares);
    (!widths.is_empty()).then_some(Table { widths, rows })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn shown(text: &str) -> Shown {
        show(text, &Look::default()).unwrap()
    }

    fn dark(text: &str) -> String {
        show(text, &Look { is_dark: true, ..Look::default() }).unwrap().text
    }

    #[rstest]
    #[case::source_for_dark_pages(
        "<picture>\n<source media=\"(prefers-color-scheme: dark)\" srcset=\"d.png 1x, d2.png 2x\">\n<img src=\"l.png\" width=\"9\">\n</picture>",
        "<img src=\"l.png\" width=\"9\">",
        "<img src=\"d.png\" width=\"9\">"
    )]
    #[case::source_for_light_pages(
        "a <picture><source media=\"(prefers-color-scheme:light)\" srcset=\"l.png\"><img src=\"d.png\" alt=\"A > B\"></picture> b",
        "a <img src=\"l.png\" alt=\"A > B\"> b",
        "a <img src=\"d.png\" alt=\"A > B\"> b"
    )]
    #[case::address_with_a_sign(
        "![a](l.png#gh-light-mode-only)![b](d.png#gh-dark-mode-only)",
        "![a](l.png#gh-light-mode-only)",
        "![b](d.png#gh-dark-mode-only)"
    )]
    #[case::address_with_a_sign_in_html(
        "<p><img src=\"d.png#gh-dark-mode-only\"></p>",
        "<p></p>",
        "<p><span><img src=\"d.png#gh-dark-mode-only\"></span></p>"
    )]
    #[case::plain_picture("<img src='a.png' width=9 />", "<img src='a.png' width=9 />", "<img src='a.png' width=9 />")]
    fn given_pictures_for_two_kinds_of_pages_when_showing_a_text_then_the_one_for_this_page_is_there(
        #[case] text: &str,
        #[case] light: &str,
        #[case] expected_dark: &str,
    ) {
        // Given
        let light_look = Look::default();

        // When
        let own = show(text, &light_look).unwrap().text;

        // Then
        assert_eq!((own.as_str(), dark(text).as_str()), (light, expected_dark));
    }

    #[rstest]
    #[case::name("Go :rocket: and :+1:", "Go \u{1f680} and \u{1f44d}")]
    #[case::unknown_name("a :no_such_thing: b, 10:30:45", "a :no_such_thing: b, 10:30:45")]
    #[case::code("`:rocket:`\n\n    :rocket:\n", "`:rocket:`\n\n    :rocket:\n")]
    #[case::html("<p title=\":rocket:\">:rocket:</p>", "<p title=\":rocket:\">\u{1f680}</p>")]
    #[case::code_in_html("<p><code>:rocket:</code></p>", "<p><code>:rocket:</code></p>")]
    #[case::address("[:rocket:](a:rocket:b)", "[\u{1f680}](a:rocket:b)")]
    fn given_name_of_an_emoji_when_showing_a_text_then_the_emoji_is_there_but_not_in_code(
        #[case] text: &str,
        #[case] expected: &str,
    ) {
        // Given
        let look = Look::default();

        // When
        let own = show(text, &look).unwrap();

        // Then
        assert_eq!(own.text, expected);
    }

    #[rstest]
    #[case::rule_between_html("<p>a</p>\n<hr>\n<p>b</p>", "<p>a</p>\n\n\n***\n\n<p>b</p>")]
    #[case::picture_on_the_right(
        "<img align=\"right\" src=\"a.png\">\n\nText",
        "<div align=\"right\"><img align=\"right\" src=\"a.png\"></div>\n\nText"
    )]
    #[case::table_with_markdown(
        "<table><tr><td>\n\n**a**\n\n</td></tr></table>\n",
        "<table><tr><td>\n<p><strong>a</strong></p>\n</td></tr></table>\n"
    )]
    #[case::table_in_a_quote(
        "> <table><tr><td>\n>\n> *a*\n>\n> </td></tr></table>\n",
        "> <table><tr><td>\n> <p><em>a</em></p>\n> </td></tr></table>\n"
    )]
    #[case::code_with_an_empty_line_in_a_table(
        "<table><tr><td>\n\n```\na\n\nb\n```\n\n</td></tr></table>",
        "<table><tr><td>\n<pre><code>a\n<!-- -->\nb\n</code></pre>\n</td></tr></table>"
    )]
    #[case::whole_table("<table><tr><td>a</td></tr></table>", "<table><tr><td>a</td></tr></table>")]
    #[case::text_behind_a_table(
        "<table><tr><td>a</td></tr></table>\n<p>b</p>",
        "<table><tr><td>a</td></tr></table>\n\n<p>b</p>"
    )]
    #[case::table_without_an_end("<table><tr><td>\n\n**a**", "<table><tr><td>\n\n**a**")]
    #[case::comment("<!-- <hr> <details> -->", "<!-- <hr> <details> -->")]
    fn given_html_around_markdown_when_showing_a_text_then_each_part_is_a_block_that_the_window_can_read(
        #[case] text: &str,
        #[case] expected: &str,
    ) {
        // Given
        let look = Look::default();

        // When
        let own = show(text, &look).unwrap();

        // Then
        assert_eq!(own.text, expected);
    }

    const DETAILS_WITH_MARKDOWN: &str =
        "a\n\n<details>\n<summary>More <b>of</b> it</summary>\n\n## Inside\n\n- b\n\n</details>\n\nc\n";

    #[rstest]
    #[case::closed(DETAILS_WITH_MARKDOWN, &[], "a\n\n<div data-fold=\"0\">More <b>of</b> it</div>\n\n\n\nc\n")]
    #[case::opened(
        DETAILS_WITH_MARKDOWN,
        &["More <b>of</b> it#0"],
        "a\n\n<div data-fold=\"0\" data-open>More <b>of</b> it</div>\n\n\n\n## Inside\n\n- b\n\n\n\n\n\nc\n"
    )]
    #[case::open_from_the_start(
        "<details open><summary>S</summary>plain</details>",
        &[],
        "<div data-fold=\"0\" data-open>S</div>\n\n<div>plain</div>\n\n"
    )]
    #[case::closed_by_the_reader("<details open><summary>S</summary>plain</details>", &["S#0"], "<div data-fold=\"0\">S</div>\n\n")]
    #[case::without_a_summary("<details>\n\na\n\n</details>", &[], "<div data-fold=\"0\">Details</div>\n\n")]
    #[case::in_a_quote("> <details>\n> <summary>S</summary>\n>\n> a\n> </details>\n>\n> b", &[], "> <div data-fold=\"0\">S</div>\n> \n> \n>\n> b")]
    #[case::open_in_a_quote(
        "> <details open><summary>S</summary>\n> a\n> </details>\n",
        &[],
        "> <div data-fold=\"0\" data-open>S</div>\n> \n> <div>a</div>\n> \n> \n"
    )]
    #[case::in_an_item(
        "- <details>\n  <summary>S</summary>\n\n  a\n\n  </details>\n\n  b",
        &["S#0"],
        "- <div data-fold=\"0\" data-open>S</div>\n  \n  \n\n  a\n\n  \n  \n  \n\n  b"
    )]
    #[case::same_summary_in_a_closed_one(
        "<details><summary>S</summary>\n\n<details><summary>S</summary>x</details>\n\n</details>\n\n<details><summary>S</summary>y</details>",
        &["S#2"],
        "<div data-fold=\"0\">S</div>\n\n\n\n<div data-fold=\"2\" data-open>S</div>\n\n<div>y</div>\n\n"
    )]
    #[case::without_an_end("<details>\n<summary>S</summary>\n\na", &[], "<details>\n<summary>S</summary>\n\na")]
    fn given_part_that_folds_when_showing_a_text_then_its_content_is_there_only_when_it_is_open(
        #[case] text: &str,
        #[case] turned: &[&str],
        #[case] expected: &str,
    ) {
        // Given
        let look = Look { turned: turned.iter().map(|name| (*name).to_owned()).collect(), ..Look::default() };

        // When
        let own = show(text, &look).unwrap();

        // Then
        assert_eq!(own.text, expected);
    }

    #[test]
    fn given_heading_in_a_closed_part_when_looking_for_it_then_the_part_that_hides_it_is_known() {
        // Given
        let own = shown(DETAILS_WITH_MARKDOWN);

        // When
        let at = own.places.find("inside").unwrap();

        // Then
        assert_eq!((at, own.hiding(at).collect::<Vec<_>>()), (51, vec!["More <b>of</b> it#0"]));
    }

    #[rstest]
    #[case::in_front(0, "a")]
    #[case::behind(DETAILS_WITH_MARKDOWN.len() - 2, "c")]
    fn given_part_that_folds_when_looking_for_a_place_then_it_is_found_in_what_is_shown(
        #[case] at: usize,
        #[case] expected: &str,
    ) {
        // Given
        let own = shown(DETAILS_WITH_MARKDOWN);

        // When
        let place = own.place(at);

        // Then
        assert_eq!(&own.text[place..=place], expected);
    }

    #[test]
    fn given_pictures_of_the_web_when_showing_a_text_then_their_addresses_are_known_and_no_other_ones() {
        // Given
        let text = "![a](https://a.org/a.png) ![b][b] [l](https://l.org) ![c](c.png) <img src=\"https://d.org/?a=1&amp;b\">\n\n\
            ![d](http://e.org/e.png)\n\n[b]: https://b.org/b.png\n[x]: https://x.org\n";

        // When
        let own = shown(text);

        // Then
        let web: Vec<_> = own.web.iter().map(String::as_str).collect();
        assert_eq!(web, ["https://a.org/a.png", "https://b.org/b.png", "https://d.org/?a=1&b"]);
    }

    #[rstest]
    #[case::open("<div data-fold=\"3\" data-open>More <b>of</b> it</div>", Some((3, true, "More <b>of</b> it", "More of it")))]
    #[case::closed("<div data-fold=\"0\">S</div>\n", Some((0, false, "S", "S")))]
    #[case::other_block("<div align=\"center\">S</div>", None)]
    #[case::no_number("<div data-fold=\"x\">S</div>", None)]
    fn given_block_of_html_when_asking_whether_it_folds_then_only_heads_say_so(
        #[case] html: &str,
        #[case] expected: Option<(usize, bool, &str, &str)>,
    ) {
        // Given
        let expected = expected.map(|(index, is_open, html, text)| FoldHead {
            index,
            is_open,
            html: html.into(),
            text: text.into(),
        });

        // When
        let head = fold_head(html);

        // Then
        assert_eq!(head, expected);
    }

    #[test]
    fn given_table_with_wide_and_high_cells_when_reading_it_then_each_cell_knows_its_columns() {
        // Given
        let html = "<table><tr><th rowspan=\"2\">H</th><td align=\"right\" colspan=\"2\"><b>a</b></td></tr>\
            <tr><td>longer</td><td style=\"text-align: center\">c</td></tr></table>";

        // When
        let table = table(html).unwrap();

        // Then
        let cells: Vec<_> = table
            .rows
            .iter()
            .flatten()
            .map(|cell| (cell.column, cell.columns, cell.rows, cell.html.as_str()))
            .collect();
        assert_eq!(table.widths, [1, 6, 1]);
        assert_eq!(
            cells,
            [
                (0, 1, 2, "<p align=\"center\"><span>H</span></p>"),
                (1, 2, 1, "<p align=\"right\"><span><b>a</b></span></p>"),
                (1, 1, 1, "<p><span>longer</span></p>"),
                (2, 1, 1, "<p align=\"center\"><span>c</span></p>"),
            ]
        );
    }

    #[rstest]
    #[case::other_html("<p>a</p>")]
    #[case::more_behind_it("<table><tr><td>a</td></tr></table><p>b</p>")]
    #[case::two("<table><tr><td>a</td></tr></table><table><tr><td>a</td></tr></table>")]
    #[case::with_a_title("<table><caption>T</caption><tr><td>a</td></tr></table>")]
    #[case::words_outside_of_cells("<table>a<tr><td>b</td></tr></table>")]
    #[case::paragraph_outside_of_cells("<table><tr><td>b</td></tr><p>a</p></table>")]
    #[case::too_wide("<table><tr><td colspan=\"401\">a</td><td>b</td></tr></table>")]
    #[case::empty("<table></table>")]
    fn given_html_that_is_more_or_less_than_a_table_when_reading_it_then_it_is_left_to_others(#[case] html: &str) {
        // Given
        let own = html;

        // When
        let table = table(own);

        // Then
        assert_eq!(table, None);
    }

    #[rstest]
    #[case::part_of_the_column("<img src=\"a.png\" width=\"50%\">", "<img src=\"a.png\" width=\"410\">")]
    #[case::part_of_the_height("<img src=\"a.png\" height=\"50%\">", "<img src=\"a.png\">")]
    #[case::beside_a_link(
        "<p>\n<a href=\"b\"><img src=\"b.png\"></a>\n<img src=\"a.png\">\n</p>",
        "<p>\n<a href=\"b\"><span><img src=\"b.png\"></span></a>\u{200b}\n<span><img src=\"a.png\"></span>\n</p>"
    )]
    #[case::first_of_a_block(
        "> <img src=\"a.png\">\n> <a href=\"b\">b</a>",
        "> <span>\n> <img src=\"a.png\"></span>\n> <a href=\"b\">b</a>"
    )]
    #[case::beside_the_text_over_several_lines(
        "<img\n  src=\"a.png\"\n  align=\"right\"\n/>\n\nText",
        "<div align=\"right\"><img\n  src=\"a.png\"\n  align=\"right\"\n/></div>\n\nText"
    )]
    #[case::in_a_line("a <img src=\"a.png\"> b", "a <img src=\"a.png\"> b")]
    #[case::alone("<img src=\"a.png\">", "<img src=\"a.png\">")]
    fn given_picture_in_html_when_showing_a_text_then_it_has_its_size_and_stays_in_its_line(
        #[case] text: &str,
        #[case] expected: &str,
    ) {
        // Given
        let written = text;

        // When
        let shown = shown(written).text;

        // Then
        assert_eq!(shown, expected);
    }

    #[rstest]
    #[case::halves_with_little_in_them("50%", "50%", "ab", [4, 4])]
    #[case::halves_with_much_in_them("50%", "50%", "abcdefghijklmnopqrstuvwxyz abcdefghijklmnopqrstuvwxyz abcdefghijklmnopqrstuvwxyz", [52, 52])]
    #[case::more_than_everything("100%", "300%", "ab", [4, 4])]
    #[case::no_number("wide", "-3%", "ab", [2, 4])]
    fn given_columns_that_want_a_part_of_the_table_when_reading_it_then_they_get_it(
        #[case] first: &str,
        #[case] second: &str,
        #[case] content: &str,
        #[case] expected: [usize; 2],
    ) {
        // Given
        let html =
            format!("<table><tr><td width=\"{first}\">{content}</td><td width=\"{second}\">abcd</td></tr></table>");

        // When
        let table = table(&html).unwrap();

        // Then
        assert_eq!(table.widths, expected);
    }

    /// Whatever GitHub shows is there. Each of these had lost or changed something.
    #[rstest]
    #[case::picture_with_a_chapter_in_it(
        "a <picture> and\n\n# Chapter\n\n<img src=\"x.png\">\n\n</picture>\n\nEnd",
        "a <picture> and\n\n# Chapter\n\n<img src=\"x.png\">\n\n</picture>\n\nEnd"
    )]
    #[case::address_with_a_name(
        "https://e.com/a:x:b and <https://e.com/:100:/y>",
        "https://e.com/a:x:b and <https://e.com/:100:/y>"
    )]
    #[case::name_in_a_link("[:x:](https://e.com/:x:)", "[\u{274c}](https://e.com/:x:)")]
    #[case::sign_in_an_address(
        "<p><a href=https://e.com/it's/:x:/>a</a></p>",
        "<p><a href=https://e.com/it's/:x:/>a</a></p>"
    )]
    #[case::part_that_ends_with_its_quote(
        "> <details><summary>A</summary>\n> b\n\nOutside\n\n</details>",
        "> <details><summary>A</summary>\n> b\n\nOutside\n\n</details>"
    )]
    #[case::part_that_ends_with_its_item(
        "- <details><summary>A</summary>\n\n  b\n\nOutside\n\n</details>",
        "- <details><summary>A</summary>\n\n  b\n\nOutside\n\n</details>"
    )]
    #[case::tags_in_comments("<?x <details> ?>\n\na\n\n<!X </details> >", "<?x <details> ?>\n\na\n\n<!X </details> >")]
    #[case::name_from_the_end_of_the_text(
        "<table><tr><td>\n\n[docs][url]\n\n</td></tr></table>\n\n[url]: https://e.com",
        "<table><tr><td>\n<p><a href=\"https://e.com\">docs</a></p>\n</td></tr></table>\n\n[url]: https://e.com"
    )]
    #[case::name_for_the_rest_of_the_text(
        "<table><tr><td>\n\n[url]: https://e.com\n\n</td></tr></table>\n\n[docs][url]",
        "<table><tr><td>\n\n[url]: https://e.com\n\n</td></tr></table>\n\n[docs][url]"
    )]
    #[case::text_that_ends_the_library("---\n<hr>> -->", "---\n<hr>> -->")]
    #[case::line_that_goes_on_behind_the_tag("<ul>\n\n```WORDS </ul> `\n\nAfter", "<ul>\n\n```WORDS </ul> `\n\nAfter")]
    #[case::link_that_goes_on_behind_the_tag(
        "<ul>\n\n[a </ul> b](https://e.com)",
        "<ul>\n\n[a </ul> b](https://e.com)"
    )]
    #[case::paragraph_that_goes_on_in_the_next_line(
        "<ul>\n\na </ul>\n`<b>` and <https://e.com>\n\nAfter",
        "<ul>\n\na </ul>\n`<b>` and <https://e.com>\n\nAfter"
    )]
    #[case::code_that_goes_on_behind_the_tag(
        "<ul>\n\n<pre>\nx </ul>\n\n[url]: a\n</pre>",
        "<ul>\n\n<pre>\nx </ul>\n\n[url]: a\n</pre>"
    )]
    #[case::end_of_a_paragraph_in_a_quote(
        "> <ul>\n>\n> **a** </ul>\n>\n> b",
        "> <ul>\n> <p><strong>a</strong> </ul></p>\n>\n> b"
    )]
    #[case::code_with_a_tab(
        "-\t<ul>\n\n\t```\n\t\tx\n\t```\n\n\t</ul>",
        "-\t<ul>\n    <pre><code>\tx\n    </code></pre>\n    </ul>"
    )]
    #[case::item_with_a_chapter_right_behind_it(
        "<ul>\n\n- one\n- two</ul>\n## Heading `<b>`\n\nAfter",
        "<ul>\n\n- one\n- two</ul>\n## Heading `<b>`\n\nAfter"
    )]
    #[case::code_with_a_line_right_behind_it(
        "<blockquote>\n\na\n\n<pre>\nb\n</pre></blockquote>\nMore `<b>` and <https://e.com>.",
        "<blockquote>\n\na\n\n<pre>\nb\n</pre></blockquote>\nMore `<b>` and <https://e.com>."
    )]
    #[case::comment_with_an_empty_line(
        "<table><tr><td>\n\n<!--\na\n\nb\n-->\n\n**c**\n\n</td></tr></table>",
        "<table><tr><td>\n\n<!--\na\n\nb\n-->\n\n**c**\n\n</td></tr></table>"
    )]
    #[case::comment_over_several_lines(
        "<table><tr><td>\n\n<!--\na\n-->\n\n**c**\n\n</td></tr></table>",
        "<table><tr><td>\n<!--\na\n-->\n<p><strong>c</strong></p>\n</td></tr></table>"
    )]
    #[case::comment_with_blanks_before_its_end(
        "<table><tr><td>\n\n<!--\na\n  -->\n\n**c**\n\n</td></tr></table>",
        "<table><tr><td>\n<!--\na\n  -->\n<p><strong>c</strong></p>\n</td></tr></table>"
    )]
    #[case::list_in_an_item_before_the_next_one(
        "1. a\n\n   <ul>\n\n   **b**\n\n   </ul>\n2. c",
        "1. a\n\n   <ul>\n   <p><strong>b</strong></p>\n   </ul>\n2. c"
    )]
    #[case::list_in_a_quote_before_a_chapter(
        "> <ul>\n>\n> **b**\n>\n> </ul>\n## c",
        "> <ul>\n> <p><strong>b</strong></p>\n> </ul>\n## c"
    )]
    #[case::table_in_code(
        "<pre>\n<table>\n\n# no chapter\n</table>\n</pre>",
        "<pre>\n<table>\n\n# no chapter\n</table>\n</pre>"
    )]
    #[case::end_tag_of_a_picture("a </img> b", "a </img> b")]
    #[case::name_before_code_that_never_ends(
        "<table><tr><td>\n\n[docs][url]\n\n<pre>\n</td></tr></table>\n</pre>\n\n[url]: https://e.com",
        "<table><tr><td>\n<p><a href=\"https://e.com\">docs</a></p>\n<pre>\n</td></tr></table>\n\n</pre>\n\n[url]: https://e.com"
    )]
    #[case::table_in_an_item_with_tabs(
        "-\t<table><tr><td>\n\n\t**b**\n\n\t</td></tr></table>",
        "-\t<table><tr><td>\n    <p><strong>b</strong></p>\n    </td></tr></table>"
    )]
    #[case::item_with_a_tab(
        "-\t<img src=\"a.png\">\n\t<b>b</b>",
        "-\t<span>\n    <img src=\"a.png\"></span>\n\t<b>b</b>"
    )]
    fn given_text_that_looks_like_something_else_when_showing_it_then_nothing_is_lost(
        #[case] text: &str,
        #[case] expected: &str,
    ) {
        // Given
        let written = text;

        // When
        let shown = shown(written).text;

        // Then
        assert_eq!(shown, expected);
    }

    #[test]
    fn given_names_in_a_part_that_is_closed_when_showing_a_text_then_the_rest_of_the_text_still_knows_them() {
        // Given
        let text = "<details>\n<summary>S</summary>\n\nhidden\n\n[url]: https://e.com\n\n[^1]: Note.\n\n[^2]: Long\n    note.\n\n</details>\n\n[docs][url] [^1]";

        // When
        let shown = shown(text).text;

        // Then
        let head = r#"<div data-fold="0">S</div>"#;
        assert_eq!(shown, format!("{head}\n\n[url]: https://e.com\n\n[^1]: Note.\n\n\n\n[docs][url] [^1]"));
    }

    /// Each of these looked for its end in all of the rest.
    #[rstest]
    #[case::tags("<pre\n", "<a ", 8, "\"</pre>")]
    #[case::pictures("<pre>", "<IMG>", 3, "</pre>")]
    fn given_many_tags_without_an_end_when_showing_a_text_then_it_does_not_take_long(
        #[case] start: &str,
        #[case] tag: &str,
        #[case] times: usize,
        #[case] end: &str,
    ) {
        // Given
        let tags = format!("{}\n\n", tag.repeat(5_000)).repeat(times);
        let text = format!("{start}{tags}{end}\n\n").repeat(8);

        // When
        let begin = std::time::Instant::now();
        let is_there = show(&text, &Look::default()).is_ok();

        // Then
        assert!(is_there);
        assert!(begin.elapsed() < std::time::Duration::from_secs(8), "{:?}", begin.elapsed());
    }

    #[test]
    fn given_many_parts_without_an_end_when_showing_a_text_then_it_stays_as_it_is() {
        // Given
        let text = "<details>\n\n<table>\n\n".repeat(5_000);
        let thread = std::thread::Builder::new().stack_size(super::super::STACK);

        // When
        let own = thread.spawn(move || show(&text, &Look::default()).map(|own| own.text == text)).unwrap().join();

        // Then
        assert_eq!(own.unwrap(), Ok(true));
    }

    #[test]
    fn given_markdown_and_html_pictures_when_showing_a_text_then_local_addresses_are_decoded_in_text_order() {
        // Given
        let text = "![a](a.png)\n\n<img src=\"a&amp;b.png\">\n\n![c][ref]\n\n[ref]: c.png\n";

        // When
        let own = shown(text);

        // Then
        assert_eq!(own.pictures, vec!["a.png", "a&b.png", "c.png"]);
    }
}
