//! Which drawings can be read although nobody knows who made them.

use std::collections::HashMap;

use roxmltree::{Document, Node, NodeId, ParsingOptions};

/// Copies counted.
const MOST_ELEMENTS: usize = 50_000;
/// Whoever reads or draws them goes down with every level.
const DEEPEST: usize = 200;
/// Names that the rules of a style sheet may use, as each can be for every element.
const MOST_IN_RULES: usize = 64;
/// Every rule is compared with every element.
const MOST_COMPARED: usize = 20_000_000;
/// They open files, or need a picture of their own for every step, whose size and time nobody can tell before.
const REFUSED: [&str; 4] = ["image", "feImage", "filter", "pattern"];

struct Drawing<'a, 'input> {
    by_name: HashMap<&'a str, Node<'a, 'input>>,
    in_rules: Vec<Node<'a, 'input>>,
    /// Elements that each point of a line may copy, and whether any line may have them.
    in_markers: usize,
    are_all_marked: bool,
    /// Elements and levels of what has been counted. None while that goes on.
    known: HashMap<NodeId, Option<(usize, usize)>>,
}

/// Can a drawing be read without opening files, and without using up the time, the stack, or the memory? Needs a thread
/// with a deep stack.
pub fn is_harmless(text: &str) -> bool {
    let most = u32::try_from(MOST_ELEMENTS * 4).unwrap_or(u32::MAX);
    let options = ParsingOptions { allow_dtd: true, nodes_limit: most, ..ParsingOptions::default() };
    let Ok(document) = Document::parse_with_options(text, options) else { return false };
    let elements = || document.descendants().filter(Node::is_element);
    if elements().any(|element| REFUSED.contains(&element.tag_name().name())) {
        return false;
    }
    // Counting goes down, too.
    if elements().any(|element| element.ancestors().nth(DEEPEST).is_some()) {
        return false;
    }
    let by_name: HashMap<_, _> = elements().filter_map(|element| Some((element.attribute("id")?, element))).collect();
    let rules = || {
        let sheets = elements().filter(|element| element.tag_name().name() == "style");
        sheets.flat_map(|sheet| sheet.children()).filter_map(|rules| rules.text())
    };
    let count_of_rules: usize = rules().map(|rules| rules.matches(['{', ',']).count()).sum();
    if count_of_rules.saturating_mul(elements().count()) > MOST_COMPARED {
        return false;
    }
    let mut in_rules: Vec<_> = rules().flat_map(names).filter_map(|name| by_name.get(name).copied()).collect();
    in_rules.sort();
    in_rules.dedup();
    if in_rules.len() > MOST_IN_RULES {
        return false;
    }
    // Whatever is below a group with markers has them, too.
    let are_all_marked = rules().any(|rules| rules.contains("marker"))
        || elements().any(|element| is_marked(element) && element.has_children());
    let mut drawing = Drawing { by_name, in_rules, in_markers: 0, are_all_marked, known: HashMap::new() };
    let markers = elements().filter(|element| element.tag_name().name() == "marker");
    let in_markers = markers.fold(0_usize, |sum, marker| sum.saturating_add(drawing.count(marker, 0).0));
    drawing.in_markers = in_markers;
    let (count, depth) = drawing.count(document.root_element(), 0);
    count <= MOST_ELEMENTS && depth <= DEEPEST
}

impl<'a, 'input> Drawing<'a, 'input> {
    /// Elements and levels with everything that is named, such as what `use` copies, and masks.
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
        let (mut count, mut depth) = (1_usize, 0);
        if self.are_all_marked || is_marked(element) {
            count = count.saturating_add(points(element).saturating_mul(self.in_markers));
        }
        for part in below {
            let (more, levels) = self.count(part, above + 1);
            count = count.saturating_add(more);
            depth = depth.max(levels);
        }
        for index in 0..self.in_rules.len() {
            let (_, levels) = self.count(self.in_rules[index], above + 1);
            depth = depth.max(levels);
        }
        let found = (count, depth.saturating_add(1));
        self.known.insert(element.id(), Some(found));
        found
    }
}

fn is_marked(element: Node) -> bool {
    element.attributes().any(|attribute| {
        attribute.name().starts_with("marker-") || attribute.name() == "style" && attribute.value().contains("marker")
    })
}

/// Of a line, or more. Every point has two numbers, except in lines that go straight up or to the side.
fn points(element: Node) -> usize {
    let texts = ["d", "points"].into_iter().filter_map(|name| element.attribute(name));
    let count = |text: &str| {
        let is_part = |letter: char| letter.is_ascii_digit() || letter == '.';
        text.split(|letter| !is_part(letter)).filter(|part| !part.is_empty()).count()
    };
    texts.map(count).sum::<usize>() + 2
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
    #[case::filter(svg("<filter/>"))]
    #[case::pattern(svg("<pattern/>"))]
    #[case::deep(svg(&format!("{}{}", "<g>".repeat(300), "</g>".repeat(300))))]
    #[case::very_deep(svg(&format!("{}{}", "<g>".repeat(90_000), "</g>".repeat(90_000))))]
    #[case::chain_of_masks(svg(&(0..150).map(|mask| format!(r##"<mask id="m{mask}"><g mask="url(#m{})"/></mask>"##, mask + 1)).collect::<String>()))]
    #[case::many_rules(svg(&format!("<style>{}</style>{}", (0..70).map(|mask| format!(".a{mask}{{mask:url(#m{mask})}}")).collect::<String>(), (0..70).map(|mask| format!(r#"<mask id="m{mask}"/>"#)).collect::<String>())))]
    #[case::chain_of_rules(svg(&format!("<style>{}</style>{}", (0..60).map(|mask| format!(".a{mask}{{mask:url(#m{mask})}}")).collect::<String>(), (0..60).map(|mask| format!(r#"<mask id="m{mask}"><g><g><g class="a{}"/></g></g></mask>"#, mask + 1)).collect::<String>())))]
    #[case::copies_of_copies(svg(&format!(r##"<g id="s0"><path/></g>{}"##, (0..4).map(|level| format!(r##"<g id="s{}">{}</g>"##, level + 1, format!(r##"<use href="#s{level}"/>"##).repeat(25))).collect::<String>())))]
    #[case::copies_at_every_point(svg(&format!(r##"<marker id="m">{}</marker><path marker-mid="url(#m)" d="M0 0{}"/>"##, "<path/>".repeat(100), "h1".repeat(1_000))))]
    #[case::copies_by_a_rule(svg(&format!(r##"<style>path{{marker:url(#m)}}</style><marker id="m">{}</marker><path d="M0 0{}"/>"##, "<path/>".repeat(100), "h1".repeat(1_000))))]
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
