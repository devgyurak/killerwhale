//! Which drawings can be drawn although nobody knows who made them.

use std::collections::{HashMap, HashSet};

use roxmltree::{Document, Node, ParsingOptions};

const MOST_ELEMENTS: u32 = 50_000;
const MOST_USES: usize = 500;
/// Steps of one filter. Each keeps a picture of its own.
const MOST_STEPS: usize = 32;
/// Pictures that may be drawn in each other at the same time.
const MOST_LAYERS: usize = 64;

/// The size of a drawing, in pixels. None when it could load other files, or use up the stack or the memory.
pub fn harmless_size(text: &str) -> Option<(f32, f32)> {
    let options = ParsingOptions { allow_dtd: true, nodes_limit: MOST_ELEMENTS, ..ParsingOptions::default() };
    let document = Document::parse_with_options(text, options).ok()?;
    let elements = || document.descendants().filter(Node::is_element);
    let count = |name: &str| elements().filter(|element| element.tag_name().name() == name).count();
    // Whoever draws it would read the file they name.
    let loads = count("image") + count("feImage") > 0;
    let has_long_filter = elements().any(|element| {
        element.tag_name().name() == "filter" && element.children().filter(Node::is_element).count() > MOST_STEPS
    });
    if loads || has_long_filter || count("use") > MOST_USES || layers(&document) > MOST_LAYERS {
        return None;
    }
    size(document.root_element())
}

/// How many parts can lie in each other at most, with those that are only named, such as masks.
fn layers(document: &Document) -> usize {
    let elements = || document.descendants().filter(Node::is_element);
    let by_name: HashMap<&str, Node> =
        elements().filter_map(|element| Some((element.attribute("id")?, element))).collect();
    let named = |text| {
        let targets = names(text).filter_map(|name| by_name.get(name));
        targets.filter(|target| !target.tag_name().name().ends_with("Gradient")).map(|target| target.id())
    };
    let mut targets = HashSet::new();
    // Elements that name another one, themselves or with something in them.
    let mut naming = HashSet::new();
    let mut deepest = 0;
    let mut open = vec![(document.root_element(), 1)];
    while let Some((element, depth)) = open.pop() {
        deepest = deepest.max(depth);
        let mut names_something = false;
        for attribute in element.attributes() {
            for target in named(attribute.value()) {
                targets.insert(target);
                names_something = true;
            }
        }
        if names_something {
            for above in element.ancestors() {
                if !naming.insert(above.id()) {
                    break;
                }
            }
        }
        open.extend(element.children().filter(Node::is_element).map(|child| (child, depth + 1)));
    }
    // A rule of a style sheet can be for every element.
    let rules = elements()
        .filter(|element| element.tag_name().name() == "style")
        .flat_map(|style| style.children())
        .filter_map(|text| text.text());
    let by_rules: HashSet<_> = rules.flat_map(named).collect();
    let links = targets.intersection(&naming).filter(|target| !by_rules.contains(target)).count() + by_rules.len();
    // The part itself, one that it names, and one more for each that names another.
    let parts = if targets.is_empty() && by_rules.is_empty() { 1 } else { 2 + links };
    deepest * parts
}

/// What `url(#name)` and `#name` name.
fn names(text: &str) -> impl Iterator<Item = &str> {
    text.split('#').skip(1).filter_map(|rest| rest.split([')', '"', '\'', ' ', ';', ',']).next())
}

fn size(root: Node) -> Option<(f32, f32)> {
    let numbers = root.attribute("viewBox").map(|text| {
        text.split([' ', ',', '\n', '\t']).filter_map(|number| number.parse::<f32>().ok()).collect::<Vec<_>>()
    });
    let (wide, high) = match numbers.as_deref() {
        Some([_, _, wide, high]) => (*wide, *high),
        _ => (100.0, 100.0),
    };
    let own = |name| root.attribute(name).map_or(Some(None), |text| pixels(text).map(Some));
    let (width, height) = match (own("width")?, own("height")?) {
        (Some(width), Some(height)) => (width, height),
        (Some(width), None) => (width, width * high / wide),
        (None, Some(height)) => (height * wide / high, height),
        (None, None) => (wide, high),
    };
    let is_size = |length: f32| length.is_finite() && length > 0.0;
    (is_size(width) && is_size(height)).then_some((width, height))
}

/// None for a unit that depends on something else.
fn pixels(text: &str) -> Option<f32> {
    const UNITS: [(&str, f32); 6] =
        [("px", 1.0), ("pt", 4.0 / 3.0), ("pc", 16.0), ("mm", 96.0 / 25.4), ("cm", 96.0 / 2.54), ("in", 96.0)];
    let text = text.trim();
    let (number, unit) =
        UNITS.iter().find_map(|(unit, size)| Some((text.strip_suffix(unit)?, *size))).unwrap_or((text, 1.0));
    Some(number.trim().parse::<f32>().ok()? * unit)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn svg(content: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 40 20">{content}</svg>"#)
    }

    #[rstest]
    #[case::shapes(svg(r##"<path d="M0 0h9v9z" fill="#fff"/><text x="1">a</text>"##))]
    #[case::mask_with_colors(svg(r##"<defs><linearGradient id="g"/><mask id="m"><path fill="url(#g)"/></mask></defs><g mask="url(#m)"><g opacity=".5"><path/></g></g>"##))]
    #[case::rules(svg(
        r##"<style>.a{clip-path:url(#c)}</style><clipPath id="c"><path/></clipPath><g class="a"><g><path/></g></g>"##
    ))]
    #[case::sprites(svg(&format!(r##"<symbol id="s"><path/></symbol>{}"##, r##"<use href="#s"/>"##.repeat(400))))]
    fn given_usual_drawing_when_asking_for_its_size_then_it_can_be_drawn(#[case] text: String) {
        // Given
        let drawing = text.as_str();

        // When
        let size = harmless_size(drawing);

        // Then
        assert_eq!(size, Some((40.0, 20.0)));
    }

    #[rstest]
    #[case::picture(svg(r#"<image href="/etc/a.png"/>"#))]
    #[case::picture_of_a_filter(svg(r#"<filter><feImage href="/etc/a.png"/></filter>"#))]
    #[case::picture_with_a_prefix(r#"<s:svg xmlns:s="http://www.w3.org/2000/svg" viewBox="0 0 1 1"><s:image/></s:svg>"#.into())]
    #[case::picture_in_an_entity(format!(r#"<!DOCTYPE svg [<!ENTITY e "<image href='/etc/a.png'/>">]>{}"#, svg("&e;")))]
    #[case::deep(svg(&format!("{}{}", "<g opacity='.5'>".repeat(100), "</g>".repeat(100))))]
    #[case::chain_of_masks(svg(&(0..70).map(|mask| format!(r##"<mask id="m{mask}"><g mask="url(#m{})"/></mask>"##, mask + 1)).collect::<String>()))]
    #[case::chain_of_rules(svg(&format!("<style>{}</style>{}", (0..70).map(|mask| format!(".a{mask}{{mask:url(#m{mask})}}")).collect::<String>(), (0..70).map(|mask| format!(r#"<mask id="m{mask}"><g class="a{}"/></mask>"#, mask + 1)).collect::<String>())))]
    #[case::copies(svg(&format!(r##"<g id="s"/>{}"##, r##"<use href="#s"/>"##.repeat(501))))]
    #[case::long_filter(svg(&format!("<filter>{}</filter>", "<feOffset/>".repeat(33))))]
    #[case::many_elements(svg(&"<g/>".repeat(60_000)))]
    #[case::no_drawing("<svg".into())]
    fn given_drawing_that_loads_files_or_is_too_much_when_asking_for_its_size_then_it_has_none(#[case] text: String) {
        // Given
        let drawing = text.as_str();

        // When
        let size = harmless_size(drawing);

        // Then
        assert_eq!(size, None);
    }

    #[rstest]
    #[case::own_size(r#"width="30" height="10px" viewBox="0 0 1 1""#, Some((30.0, 10.0)))]
    #[case::one_length(r#"width="80" viewBox="0 0 40 20""#, Some((80.0, 40.0)))]
    #[case::inches(r#"width="1in" height="2.54cm""#, Some((96.0, 96.0)))]
    #[case::nothing("", Some((100.0, 100.0)))]
    #[case::part_of_the_page(r#"width="1e6em" height="10""#, None)]
    #[case::not_a_number(r#"width="NaN" height="10""#, None)]
    fn given_drawing_when_asking_for_its_size_then_it_is_the_one_a_browser_uses(
        #[case] attributes: &str,
        #[case] expected: Option<(f32, f32)>,
    ) {
        // Given
        let text = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" {attributes}/>"#);

        // When
        let size = harmless_size(&text);

        // Then
        assert_eq!(size, expected);
    }
}
