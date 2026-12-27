//! Diagrams that are written as text (Mermaid) in a text.

/// Letters of one, as in Orca.
pub const LONGEST_DIAGRAM: usize = 100_000;
/// Tags that only say how a word looks. Whoever draws the diagram would show them as letters.
const LOOKS: [&str; 13] = ["b", "strong", "i", "em", "u", "s", "code", "small", "big", "sub", "sup", "span", "font"];

/// Is a block of code in this language one? The rest of the line is for others.
pub fn is_diagram(language: Option<&str>) -> bool {
    let name = language.and_then(|language| language.split([' ', ',', '{']).next());
    name.is_some_and(|name| name.eq_ignore_ascii_case("mermaid"))
}

/// The name of the tag that begins a text, without the sign for its end, and how long the tag is.
fn tag(text: &str) -> Option<(&str, usize)> {
    let inner = text.strip_prefix('<')?;
    let end = inner.find(['>', '\n', '<']).filter(|end| inner[*end..].starts_with('>'))?;
    let own = inner[..end].trim_start_matches('/');
    let name = own.split_ascii_whitespace().next()?;
    LOOKS.into_iter().any(|look| name.eq_ignore_ascii_case(look)).then_some((name, end + 2))
}

/// The diagram without tags for the look of words. One that is never closed may be something else, such as a type.
pub fn plain_diagram(source: &str) -> String {
    let small = source.to_ascii_lowercase();
    let is_closed = |name: &str| small.contains(&format!("</{}>", name.to_ascii_lowercase()));
    let closed: Vec<_> = LOOKS.into_iter().filter(|name| is_closed(name)).collect();
    let mut plain = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find('<') {
        plain.push_str(&rest[..at]);
        rest = &rest[at..];
        let length = match tag(rest) {
            Some((name, length)) if closed.iter().any(|own| own.eq_ignore_ascii_case(name)) => length,
            _ => {
                plain.push('<');
                rest = &rest[1..];
                continue;
            }
        };
        rest = &rest[length..];
    }
    plain + rest
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::bold("A[Is <b>it</b>?]", "A[Is it?]")]
    #[case::attributes("A[<span style='color:red'>x</span>]", "A[x]")]
    #[case::new_line("A[one<br/>two]", "A[one<br/>two]")]
    #[case::arrows("A <|-- B\nA <--> B\na <<->> b", "A <|-- B\nA <--> B\na <<->> b")]
    #[case::type_of_something("+List<S> all", "+List<S> all")]
    #[case::without_an_end("A[<b", "A[<b")]
    #[case::large_letters("<B>x</b>", "x")]
    fn given_diagram_with_tags_when_making_it_plain_then_only_those_for_the_look_go(
        #[case] source: &str,
        #[case] expected: &str,
    ) {
        // Given
        let source = source.to_owned();

        // When
        let plain = plain_diagram(&source);

        // Then
        assert_eq!(plain, expected);
    }

    #[rstest]
    #[case::usual(Some("mermaid"), true)]
    #[case::with_more(Some("Mermaid {theme: x}"), true)]
    #[case::another(Some("rust"), false)]
    #[case::longer(Some("mermaidx"), false)]
    #[case::none(None, false)]
    fn given_language_of_a_block_when_asking_for_a_diagram_then_only_mermaid_is_one(
        #[case] language: Option<&str>,
        #[case] expected: bool,
    ) {
        // Given
        let block = language;

        // When
        let is_one = is_diagram(block);

        // Then
        assert_eq!(is_one, expected);
    }
}
