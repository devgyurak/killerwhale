//! Which drawings can be read although nobody knows who made them.

use std::collections::HashMap;

use roxmltree::{Document, Node, NodeId, ParsingOptions};

/// Of a drawing with all its copies, in bytes of its text. Whoever reads it needs about ten times as much memory.
const MOST_WEIGHT: usize = 8_000_000;
/// Of an element, whatever it says.
const ELEMENT: usize = 200;
/// Of a letter, which becomes a shape.
const LETTER: usize = 1000;
const MOST_NODES: u32 = 200_000;
/// Whoever reads or draws them goes down with every level.
const DEEPEST: usize = 200;
/// Names that the rules of a style sheet may use, as each can be for every element.
const MOST_IN_RULES: usize = 64;
/// Every rule is compared with every element, and may be copied to it.
const MOST_COMPARED: usize = 20_000_000;
const MOST_COPIED: usize = 64_000_000;
/// Of lists that every element below another one gets.
const LONGEST_LIST: usize = 512;
const MOST_STOPS: usize = 256;
/// They open files, or are drawn as often as nobody can tell before.
const REFUSED: [&str; 2] = ["image", "pattern"];
/// The steps of a filter whose cost is the same for each pixel, whatever they say. Shadows need no others.
const STEPS: [&str; 13] = [
    "feBlend",
    "feColorMatrix",
    "feComponentTransfer",
    "feComposite",
    "feDropShadow",
    "feFlood",
    "feFuncA",
    "feFuncB",
    "feFuncG",
    "feFuncR",
    "feGaussianBlur",
    "feMerge",
    "feMergeNode",
];
const OFFSET: &str = "feOffset";
/// Only they have markers.
const LINES: [&str; 4] = ["path", "line", "polyline", "polygon"];
const TEXTS: [&str; 5] = ["text", "tspan", "textPath", "tref", "a"];

/// Which copies of markers an element asks for, itself or for all that is below it.
#[derive(Default, Clone, Copy)]
struct Marks {
    at_ends: bool,
    at_points: bool,
}

struct Drawing<'a, 'input> {
    by_name: HashMap<&'a str, Node<'a, 'input>>,
    in_rules: Vec<Node<'a, 'input>>,
    /// The weight of all markers, and which of them any line may have.
    in_markers: usize,
    all: Marks,
    /// Weight and levels of what has been counted. None while that goes on.
    known: HashMap<NodeId, Option<(usize, usize)>>,
}

/// Can a drawing be read without opening files, and without using up the time, the stack, or the memory? Needs a thread
/// with a deep stack.
pub fn is_harmless(text: &str) -> bool {
    let options = ParsingOptions { allow_dtd: true, nodes_limit: MOST_NODES, ..ParsingOptions::default() };
    let Ok(document) = Document::parse_with_options(text, options) else { return false };
    let elements = || document.descendants().filter(Node::is_element);
    // Counting goes down, too.
    if elements().any(|element| is_refused(element) || element.ancestors().nth(DEEPEST).is_some()) {
        return false;
    }
    let sheets = elements().filter(|element| element.tag_name().name() == "style");
    let rules: Vec<_> = sheets.flat_map(|sheet| sheet.children()).filter_map(|rules| rules.text()).collect();
    let length: usize = rules.iter().map(|rules| rules.len()).sum();
    let count: usize = rules.iter().map(|rules| rules.matches(['{', ',']).count()).sum();
    let elements_in_all = elements().count();
    if count.saturating_mul(elements_in_all) > MOST_COMPARED || length.saturating_mul(elements_in_all) > MOST_COPIED {
        return false;
    }
    let by_name: HashMap<_, _> = elements().filter_map(|element| Some((element.attribute("id")?, element))).collect();
    let in_rules = rules.iter().flat_map(|rules| names(rules)).filter_map(|name| by_name.get(name).copied());
    let mut in_rules: Vec<_> = in_rules.collect();
    in_rules.sort();
    in_rules.dedup();
    let declarations: Vec<_> = rules.iter().flat_map(|rules| declarations(rules)).collect();
    if in_rules.len() > MOST_IN_RULES || declarations.iter().any(|(name, value)| is_long(name, value)) {
        return false;
    }
    let mut all = Marks::default();
    declarations.iter().for_each(|(name, _)| all.add(name));
    // Whatever is below a group with markers has them, too, and so has what `use` copies.
    for element in elements().filter(|element| !LINES.contains(&element.tag_name().name())) {
        all.add_all(element);
    }
    let mut drawing = Drawing { by_name, in_rules, in_markers: 0, all, known: HashMap::new() };
    let markers = elements().filter(|element| element.tag_name().name() == "marker");
    let in_markers = markers.fold(0_usize, |sum, marker| sum.saturating_add(drawing.count(marker, 0).0));
    drawing.in_markers = in_markers;
    // A marker has none itself, but the same shape elsewhere has.
    drawing.known.clear();
    let (weight, depth) = drawing.count(document.root_element(), 0);
    weight <= MOST_WEIGHT && depth <= DEEPEST
}

fn is_refused(element: Node) -> bool {
    let name = element.tag_name().name();
    let is_unknown_step = name.starts_with("fe") && name != OFFSET && !STEPS.contains(&name);
    // Every shape gets its own copy of a color with steps.
    let stops = element.children().filter(|child| child.tag_name().name() == "stop").count();
    REFUSED.contains(&name)
        || is_unknown_step
        || stops > MOST_STOPS
        || element.attributes().any(|attribute| match attribute.name() {
            "style" => declarations(attribute.value()).iter().any(|(name, value)| is_long(name, value)),
            name => is_long(name, attribute.value()),
        })
}

fn is_long(name: &str, value: &str) -> bool {
    value.len() > LONGEST_LIST && (name.contains("font") || name.contains("dasharray"))
}

impl Marks {
    fn add(&mut self, name: &str) {
        self.at_ends |= name.starts_with("marker");
        self.at_points |= name == "marker" || name == "marker-mid";
    }

    fn add_all(&mut self, element: Node) {
        for attribute in element.attributes() {
            if attribute.name() == "style" {
                declarations(attribute.value()).iter().for_each(|(name, _)| self.add(name));
            } else {
                self.add(attribute.name());
            }
        }
    }
}

impl<'a, 'input> Drawing<'a, 'input> {
    /// Weight and levels with everything that is named, such as what `use` copies, and masks.
    fn count(&mut self, element: Node<'a, 'input>, above: usize) -> (usize, usize) {
        const TOO_MUCH: (usize, usize) = (usize::MAX, usize::MAX);
        if above > DEEPEST {
            return TOO_MUCH;
        }
        match self.known.get(&element.id()) {
            Some(Some(known)) => return *known,
            // It names itself. Nobody draws that.
            Some(None) => return (0, 0),
            None => {}
        }
        self.known.insert(element.id(), None);
        let named: Vec<_> = element.attributes().flat_map(|attribute| names(attribute.value())).collect();
        let mut below: Vec<_> = named.into_iter().filter_map(|name| self.by_name.get(name).copied()).collect();
        below.extend(element.children().filter(Node::is_element));
        // Any rule may be for this element. Markers are counted with the lines that have them.
        below.extend(self.in_rules.iter().filter(|named| named.tag_name().name() != "marker"));
        let (mut weight, mut depth) = (self.own_weight(element), 0);
        for part in below {
            let (more, levels) = self.count(part, above + 1);
            weight = weight.saturating_add(more);
            depth = depth.max(levels);
        }
        let found = (weight, depth.saturating_add(1));
        self.known.insert(element.id(), Some(found));
        found
    }

    fn own_weight(&self, element: Node) -> usize {
        let name = element.tag_name().name();
        let mut weight = ELEMENT + element.attributes().map(|attribute| attribute.value().len()).sum::<usize>();
        if TEXTS.contains(&name) {
            let texts = element.children().filter(Node::is_text).filter_map(|text| text.text());
            weight += texts.map(|text| text.chars().count()).sum::<usize>().saturating_mul(LETTER);
        }
        if LINES.contains(&name) {
            let mut marks = self.all;
            marks.add_all(element);
            let copies = if marks.at_ends { 2 } else { 0 } + if marks.at_points { points(element) } else { 0 };
            weight = weight.saturating_add(copies.saturating_mul(self.in_markers));
        }
        weight
    }
}

/// Names and values of a style, in rules or not.
fn declarations(text: &str) -> Vec<(String, String)> {
    let mut plain = String::new();
    let mut rest = text;
    while let Some((before, comment)) = rest.split_once("/*") {
        plain.push_str(before);
        rest = comment.split_once("*/").map_or("", |(_, after)| after);
    }
    plain.push_str(rest);
    let pieces = plain.split([';', '{', '}']).filter_map(|piece| piece.split_once(':'));
    pieces.map(|(name, value)| (name.trim().to_owned(), value.trim().to_owned())).collect()
}

/// Of a line, or more. Numbers may follow each other without a blank, and some letters need none.
fn points(element: Node) -> usize {
    let texts = ["d", "points"].into_iter().filter_map(|name| element.attribute(name));
    let count = |text: &str| {
        let numbers = text.split(|letter: char| !letter.is_ascii_digit()).filter(|part| !part.is_empty()).count();
        numbers + text.chars().filter(char::is_ascii_alphabetic).count()
    };
    texts.map(count).sum()
}

/// What `url(#name)` and `#name` name.
fn names(text: &str) -> impl Iterator<Item = &str> {
    text.split('#').skip(1).filter_map(|rest| rest.split([')', '"', '\'', ' ', ';', ',']).next())
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn svg(content: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20">{content}</svg>"#)
    }

    fn read(text: String) -> bool {
        let thread = std::thread::Builder::new().stack_size(crate::markdown::STACK);
        thread.spawn(move || is_harmless(&text)).unwrap().join().unwrap()
    }

    #[rstest]
    #[case::shapes(svg(r##"<path d="M0 0h9v9z" fill="#fff"/><text x="1">a</text>"##))]
    #[case::mask_with_colors(svg(r##"<defs><linearGradient id="g"/><mask id="m"><path fill="url(#g)"/></mask></defs><g mask="url(#m)"><g opacity=".5"><path/></g></g>"##))]
    #[case::rules(svg(
        r##"<style>.a{clip-path:url(#c)}</style><clipPath id="c"><path/></clipPath><g class="a"><g><path/></g></g>"##
    ))]
    #[case::arrows(svg(&format!(r##"<marker id="m"><path d="M0 0L9 9"/></marker>{}"##, r##"<path d="M0 0L9 9L20 9" marker-end="url(#m)"/>"##.repeat(300))))]
    #[case::shadow(svg(r##"<filter id="f"><feOffset dy="2"/><feGaussianBlur stdDeviation="2"/><feBlend/></filter><path filter="url(#f)"/>"##))]
    #[case::class_with_the_name_of_a_marker(svg(&format!(r##"<style>.marker{{fill:#333}} .marker:hover{{fill:#444}}</style><marker id="m">{}</marker>{}"##, "<path/>".repeat(40), r#"<path d="M0 0L9 9L20 9L30 9"/>"#.repeat(400))))]
    #[case::embedded_font(svg(&format!("<style>@font-face{{font-family:a;src:url(data:font/woff2;base64,{})}}</style><text>a</text>", "A".repeat(90_000))))]
    #[case::sprites(svg(&format!(r##"<symbol id="s"><path/></symbol>{}"##, r##"<use href="#s"/>"##.repeat(400))))]
    fn given_usual_drawing_when_looking_at_it_then_it_can_be_read(#[case] text: String) {
        // Given
        let drawing = text;

        // When
        let is_harmless = read(drawing);

        // Then
        assert!(is_harmless);
    }

    #[rstest]
    #[case::picture(svg(r#"<image href="/etc/a.png"/>"#))]
    #[case::picture_of_a_filter(svg(r#"<feImage href="/etc/a.png"/>"#))]
    #[case::picture_with_a_prefix(r#"<s:svg xmlns:s="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><s:image/></s:svg>"#.into())]
    #[case::picture_in_an_entity(format!(r#"<!DOCTYPE svg [<!ENTITY e "<image href='/etc/a.png'/>">]>{}"#, svg("&e;")))]
    #[case::filter_with_a_cost_of_its_own(svg(r#"<filter><feMorphology radius="99"/></filter>"#))]
    #[case::pattern(svg("<pattern/>"))]
    #[case::deep(svg(&format!("{}{}", "<g>".repeat(300), "</g>".repeat(300))))]
    #[case::very_deep(svg(&format!("{}{}", "<g>".repeat(90_000), "</g>".repeat(90_000))))]
    #[case::chain_of_masks(svg(&(0..150).map(|mask| format!(r##"<mask id="m{mask}"><g mask="url(#m{})"/></mask>"##, mask + 1)).collect::<String>()))]
    #[case::many_rules(svg(&format!("<style>{}</style>{}", (0..70).map(|mask| format!(".a{mask}{{mask:url(#m{mask})}}")).collect::<String>(), (0..70).map(|mask| format!(r#"<mask id="m{mask}"/>"#)).collect::<String>())))]
    #[case::chain_of_rules(svg(&format!("<style>{}</style>{}", (0..60).map(|mask| format!(".a{mask}{{mask:url(#m{mask})}}")).collect::<String>(), (0..60).map(|mask| format!(r#"<mask id="m{mask}"><g><g><g class="a{}"/></g></g></mask>"#, mask + 1)).collect::<String>())))]
    #[case::copies_of_copies(svg(&format!(r##"<g id="s0"><path/></g>{}"##, (0..4).map(|level| format!(r##"<g id="s{}">{}</g>"##, level + 1, format!(r##"<use href="#s{level}"/>"##).repeat(25))).collect::<String>())))]
    #[case::copies_at_every_point(svg(&format!(r##"<marker id="m">{}</marker><path marker-mid="url(#m)" d="M0 0{}"/>"##, "<path/>".repeat(100), "h1".repeat(1_000))))]
    #[case::copies_by_a_rule(svg(&format!(r##"<style>path{{marker:url(#m)}}</style><marker id="m">{}</marker><path d="M0 0{}"/>"##, "<path/>".repeat(100), "h1".repeat(1_000))))]
    #[case::copies_through_use(svg(&format!(r##"<marker id="m">{}</marker><path id="p" d="M0 0{}"/>{}"##, "<path/>".repeat(30), "h1".repeat(300), r##"<use href="#p" marker-mid="url(#m)"/>"##.repeat(10))))]
    #[case::copies_of_a_shape_in_a_marker(svg(&format!(r##"<marker id="m">{}<use href="#p"/></marker><path id="p" marker-mid="url(#m)" d="M0 0{}"/>"##, "<path/>".repeat(100), "h1".repeat(1_000))))]
    #[case::copies_of_a_long_line(svg(&format!(r##"<path id="p" d="M0 0{}"/>{}"##, "h1".repeat(50_000), r##"<use href="#p"/>"##.repeat(100))))]
    #[case::copies_of_a_text(svg(&format!(r##"<text id="t">{}</text>{}"##, "a".repeat(2_000), r##"<use href="#t"/>"##.repeat(20))))]
    #[case::copies_by_rules(svg(&format!(r##"<style>g{{mask:url(#m)}}</style><mask id="m">{}</mask>{}"##, "<path/>".repeat(200), "<g/>".repeat(400))))]
    #[case::long_text(svg(&format!("<text>{}</text>", "a".repeat(20_000))))]
    #[case::list_for_every_element(svg(&format!(r#"<g stroke-dasharray="{}"/>"#, "1 ".repeat(300))))]
    #[case::list_behind_a_comment(svg(&format!("<style>g{{font-family/*;*/:{}}}</style>", "a,".repeat(300))))]
    #[case::steps_of_a_color(svg(&format!("<linearGradient>{}</linearGradient>", "<stop/>".repeat(300))))]
    #[case::many_rules_for_many_elements(svg(&format!("<style>{}</style>{}", ".a{}".repeat(10_000), "<g/>".repeat(10_000))))]
    #[case::many_elements(svg(&"<g/>".repeat(60_000)))]
    #[case::no_drawing("<svg".into())]
    fn given_drawing_that_opens_files_or_is_too_much_when_looking_at_it_then_it_is_refused(#[case] text: String) {
        // Given
        let drawing = text;

        // When
        let is_harmless = read(drawing);

        // Then
        assert!(!is_harmless);
    }
}
