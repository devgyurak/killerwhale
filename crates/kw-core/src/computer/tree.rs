//! A window as agents read it: one element per line, indented, with a number to act on it. Based on
//! `SnapshotRendering.swift`, `StableElementIndexes.swift`, `computer-snapshot-tree-diff.ts`, and
//! `computer-tree-query.ts` of Orca.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use super::{Changes, Rect, plain, safety};

/// Of one name or value. An editor may hold a whole book.
const LONGEST_TEXT: usize = 2000;
/// A row of tabs this long shows only the one in front.
const MANY_TABS: usize = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    Button,
    CheckBox,
    ComboBox,
    Disclosure,
    /// Something that only holds others.
    Group,
    Heading,
    Image,
    Link,
    Menu,
    MenuBarItem,
    MenuButton,
    MenuItem,
    /// A button that opens a menu to choose from.
    PopUpButton,
    RadioButton,
    Row,
    ScrollArea,
    ScrollBar,
    Slider,
    StaticText,
    Tab,
    TabBar,
    TextArea,
    TextField,
    WebArea,
    #[default]
    Other,
}

impl Kind {
    #[must_use]
    pub fn takes_text(self) -> bool {
        matches!(self, Self::TextField | Self::TextArea | Self::ComboBox)
    }

    /// Has two positions, so a press can be checked by its value.
    #[must_use]
    pub fn is_toggle(self) -> bool {
        matches!(self, Self::CheckBox | Self::RadioButton | Self::Disclosure)
    }

    /// The name says it all, so what is inside is left out.
    fn is_compact(self) -> bool {
        matches!(
            self,
            Self::Button
                | Self::CheckBox
                | Self::ComboBox
                | Self::Disclosure
                | Self::Heading
                | Self::MenuItem
                | Self::PopUpButton
                | Self::RadioButton
                | Self::StaticText
                | Self::Tab
                | Self::Link
        )
    }
}

/// One element as an adapter reads it.
#[derive(Debug, Clone, PartialEq, Default)]
#[allow(clippy::struct_excessive_bools, reason = "independent facts about an element")]
pub struct Node {
    /// Names the element as long as it exists.
    pub element: u64,
    /// Parents come before their children, which are one deeper.
    pub depth: usize,
    pub kind: Kind,
    /// What people call it, like `text field`.
    pub role: String,
    pub title: Option<String>,
    pub label: Option<String>,
    pub value: Option<String>,
    pub placeholder: Option<String>,
    pub url: Option<String>,
    pub is_selected: bool,
    pub is_expanded: bool,
    pub is_disabled: bool,
    /// Its value can be written.
    pub is_settable: bool,
    /// The system says that its text is secret.
    pub is_protected: bool,
    /// A click can be asked for without the pointer.
    pub can_press: bool,
    /// It is part of a web page.
    pub is_in_page: bool,
    /// More than a click, by the names agents use.
    pub actions: Vec<String>,
    /// On the screen.
    pub frame: Option<Rect>,
    /// Children that were not read because there are too many.
    pub unread: usize,
}

fn clean(text: Option<&String>) -> Option<String> {
    let text = text?.trim();
    let mut short: String =
        text.chars().take(LONGEST_TEXT).map(|char| if char.is_control() { ' ' } else { char }).collect();
    if short.len() < text.len() && text.chars().nth(LONGEST_TEXT).is_some() {
        short.push_str("...");
    }
    (!short.is_empty()).then_some(short)
}

impl Node {
    #[must_use]
    pub fn is_secret(&self) -> bool {
        let about = [Some(&self.role), self.title.as_ref(), self.label.as_ref(), self.placeholder.as_ref()];
        self.is_protected
            || self.kind.takes_text() && safety::is_secret(about.into_iter().flatten().map(String::as_str))
    }

    /// The value as it may be shown.
    fn shown_value(&self) -> Option<String> {
        let value = clean(self.value.as_ref())?;
        Some(if self.is_secret() { "[redacted]".to_owned() } else { value })
    }

    #[must_use]
    pub fn name(&self) -> Option<String> {
        if let Some(title) = clean(self.title.as_ref()) {
            return Some(title);
        }
        let label = clean(self.label.as_ref());
        if self.kind == Kind::Link
            && let Some(url) = clean(self.url.as_ref())
            && let Some(text) = label.clone().or_else(|| self.shown_value())
        {
            let text = text.replace('\\', "\\\\").replace('[', "\\[").replace(']', "\\]");
            return Some(format!("[{text}]({url})"));
        }
        label.or_else(|| self.shown_value().filter(|_| self.kind == Kind::WebArea))
    }

    fn says_nothing(&self, children: usize) -> bool {
        self.kind == Kind::Group
            && self.name().is_none()
            && self.actions.is_empty()
            && self.unread == 0
            && !(self.is_selected || self.is_expanded || self.is_disabled)
            && !(self.is_in_page && children > 1)
    }

    fn hides_children(&self) -> bool {
        self.kind == Kind::MenuBarItem || self.kind.is_compact() && self.name().is_some()
    }

    fn describe(&self) -> String {
        let mut parts = Vec::new();
        match self.kind {
            Kind::MenuBarItem => {}
            Kind::Group => parts.push("container".to_owned()),
            Kind::Link => parts.push("link".to_owned()),
            _ => parts.push(plain(&self.role.to_lowercase())),
        }
        let traits = [
            (self.is_selected, "selected"),
            (self.is_expanded, "expanded"),
            (self.is_disabled, "disabled"),
            (
                self.is_settable && (self.kind.takes_text() || self.kind.is_toggle() || self.kind == Kind::Slider),
                "settable",
            ),
        ];
        let traits: Vec<_> = traits.into_iter().filter_map(|(is_so, name)| is_so.then_some(name)).collect();
        if !traits.is_empty() {
            parts.push(format!("({})", traits.join(", ")));
        }
        let name = self.name();
        parts.extend(name.clone());
        let mut line = parts.join(" ");
        let mut add = |what: &str, text: Option<String>| {
            if let Some(text) = text.filter(|text| Some(text) != name.as_ref()) {
                let _ = write!(line, ", {what}: {text}");
            }
        };
        if self.kind != Kind::Link {
            add("Description", clean(self.label.as_ref()));
        }
        let value = self.shown_value();
        let is_level = self.kind == Kind::Heading && value.as_ref().is_some_and(|value| value.parse::<u32>().is_ok());
        add("Value", value.filter(|_| !is_level && self.kind != Kind::Link));
        add("Placeholder", clean(self.placeholder.as_ref()).filter(|text| Some(text) != self.value.as_ref()));
        add("Secondary Actions", (!self.actions.is_empty()).then(|| plain(&self.actions.join(", "))));
        line
    }

    /// Whether this can still be what the agent has read about. Values change all the time and do not count.
    #[must_use]
    pub fn is_still(&self, now: &Self) -> bool {
        (self.kind, &self.role, &self.title, &self.label, &self.url, &self.actions)
            == (now.kind, &now.role, &now.title, &now.label, &now.url, &now.actions)
    }
}

/// Numbers stay with their elements, and are never given to another one.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Numbers {
    known: HashMap<u64, usize>,
    next: usize,
}

impl Numbers {
    fn of(&mut self, element: u64) -> usize {
        *self.known.entry(element).or_insert_with(|| {
            self.next += 1;
            self.next - 1
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub index: usize,
    pub depth: usize,
    pub node: Node,
    text: String,
    /// What was left out below it.
    notes: Vec<String>,
}

impl Line {
    fn write(&self, mark: &str, out: &mut Vec<String>) {
        let tabs = "\t".repeat(self.depth);
        out.push(format!("{mark}{tabs}{}", self.numbered()));
        out.extend(self.notes.iter().map(|note| format!("{mark}{tabs}\t{note}")));
    }

    #[must_use]
    pub fn numbered(&self) -> String {
        if self.text.is_empty() { self.index.to_string() } else { format!("{} {}", self.index, self.text) }
    }
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tree {
    pub lines: Vec<Line>,
    pub is_truncated: bool,
}

impl Tree {
    /// Leaves out what says nothing. With `is_part`, elements elsewhere in the window keep their numbers.
    #[must_use]
    pub fn arrange(nodes: Vec<Node>, numbers: &mut Numbers, is_part: bool) -> Self {
        let mut children = vec![0_usize; nodes.len()];
        let mut tabs: HashMap<usize, (usize, bool)> = HashMap::new();
        let mut parents = vec![None; nodes.len()];
        let mut path: Vec<usize> = Vec::new();
        for (at, node) in nodes.iter().enumerate() {
            path.truncate(node.depth);
            if let Some(&parent) = path.last() {
                parents[at] = Some(parent);
                children[parent] += 1;
                if node.kind == Kind::Tab && matches!(nodes[parent].kind, Kind::ScrollArea | Kind::TabBar) {
                    let (count, has_selected) = tabs.entry(parent).or_default();
                    *count += 1;
                    *has_selected |= node.is_selected;
                }
            }
            path.push(at);
        }
        tabs.retain(|_, (count, has_selected)| *count >= MANY_TABS && *has_selected);

        let is_truncated = nodes.iter().any(|node| node.unread > 0);
        let mut lines: Vec<Line> = Vec::new();
        // For each open element, how many levels are left out above its children.
        let mut above: Vec<usize> = Vec::new();
        let mut hidden_below: Option<usize> = None;
        for (at, node) in nodes.into_iter().enumerate() {
            above.truncate(node.depth);
            let left_out = above.last().copied().unwrap_or(0);
            if hidden_below.is_some_and(|depth| node.depth > depth) {
                continue;
            }
            hidden_below = None;
            let is_quiet_tab = node.kind == Kind::Tab
                && !node.is_selected
                && parents[at].is_some_and(|parent| tabs.contains_key(&parent));
            if is_quiet_tab || node.hides_children() {
                hidden_below = Some(node.depth);
            }
            let is_left_out = is_quiet_tab || node.says_nothing(children[at]);
            above.push(left_out + usize::from(is_left_out));
            if is_left_out {
                continue;
            }
            let mut notes = Vec::new();
            if node.unread > 0 {
                notes.push(format!("... {} more not shown (snapshot limit)", node.unread));
            }
            if let Some((count, _)) = tabs.get(&at) {
                notes.push(format!("... {} inactive browser tabs omitted", count - 1));
            }
            let (index, depth) = (numbers.of(node.element), node.depth - left_out);
            lines.push(Line { index, depth, text: node.describe(), node, notes });
        }
        if !is_part {
            let present: HashSet<_> = lines.iter().map(|line| line.node.element).collect();
            numbers.known.retain(|element, _| present.contains(element));
        }
        Self { lines, is_truncated }
    }

    #[must_use]
    pub fn get(&self, index: usize) -> Option<&Line> {
        self.lines.iter().find(|line| line.index == index)
    }

    #[must_use]
    pub fn index_of(&self, element: u64) -> Option<usize> {
        self.lines.iter().find(|line| line.node.element == element).map(|line| line.index)
    }

    #[must_use]
    pub fn disabled(&self) -> Vec<usize> {
        self.lines.iter().filter(|line| line.node.is_disabled).map(|line| line.index).collect()
    }

    #[must_use]
    pub fn text(&self) -> String {
        let mut out = Vec::new();
        self.lines.iter().for_each(|line| line.write("", &mut out));
        out.join("\n")
    }

    /// Elements whose line contains this, in any letter case.
    #[must_use]
    pub fn matching(&self, query: &str) -> Vec<&Line> {
        let query = query.to_lowercase();
        self.lines.iter().filter(|line| line.text.to_lowercase().contains(&query)).collect()
    }

    /// Elements that match with those around them, and at most so many.
    #[must_use]
    pub fn filtered(&self, query: Option<&str>, most: Option<usize>) -> String {
        let found: Vec<_> = query.map_or_else(|| self.lines.iter().collect(), |query| self.matching(query));
        let (total, count) = (self.lines.len(), found.len());
        let shown: HashSet<_> = found.into_iter().take(most.unwrap_or(usize::MAX)).map(|line| line.index).collect();
        let mut out = Vec::new();
        match query {
            Some(query) if count == 0 => out.push(format!("No elements match \"{query}\".")),
            Some(query) => {
                let which = if shown.len() == count { "them".to_owned() } else { format!("the first {}", shown.len()) };
                out.push(format!(
                    "{count} of {total} elements match \"{query}\"; showing {which} with their ancestors."
                ));
            }
            None if shown.len() < total => out.push(format!("Showing the first {} of {total} elements.", shown.len())),
            None => {}
        }
        // Lines above the current one that were not written yet.
        let mut path: Vec<(usize, Option<&Line>)> = Vec::new();
        for line in &self.lines {
            path.retain(|(depth, _)| *depth < line.depth);
            if shown.contains(&line.index) {
                for (depth, above) in &mut path {
                    out.extend(above.take().map(|above| format!("{}{}", "\t".repeat(*depth), above.numbered())));
                }
                line.write("", &mut out);
                path.push((line.depth, None));
            } else {
                path.push((line.depth, Some(line)));
            }
        }
        out.join("\n")
    }

    fn parents(&self) -> HashMap<usize, Option<usize>> {
        let mut path: Vec<(usize, usize)> = Vec::new();
        let parent = |line: &Line| {
            path.retain(|(depth, _)| *depth < line.depth);
            let parent = path.last().map(|(_, index)| *index);
            path.push((line.depth, line.index));
            (line.index, parent)
        };
        self.lines.iter().map(parent).collect()
    }

    /// Only what has changed. None when something was added or moved, or when nearly all is different: then the whole
    /// tree is easier to read.
    #[must_use]
    pub fn changes_since(&self, before: &Self) -> Option<(String, Changes)> {
        if self.lines.is_empty() || before.lines.is_empty() {
            return None;
        }
        let present: HashSet<_> = self.lines.iter().map(|line| line.index).collect();
        let kept: Vec<_> = before.lines.iter().filter(|line| present.contains(&line.index)).collect();
        let (old_parents, parents) = (before.parents(), self.parents());
        let is_in_place = |(line, old): (&Line, &&Line)| {
            (line.index, line.depth) == (old.index, old.depth)
                && parents.get(&line.index) == old_parents.get(&line.index)
        };
        if kept.len() != self.lines.len() || !self.lines.iter().zip(&kept).all(is_in_place) {
            return None;
        }
        let mut out = Vec::new();
        let mut changed = 0;
        for (line, old) in self.lines.iter().zip(&kept) {
            if (&line.text, &line.notes) != (&old.text, &old.notes) {
                changed += 1;
                line.write("~ ", &mut out);
            }
        }
        let mut removed: Vec<_> =
            before.lines.iter().map(|line| line.index).filter(|index| !present.contains(index)).collect();
        removed.sort_unstable();
        if !removed.is_empty() {
            out.push(format!("- {}", ranges(&removed)));
        }
        let changes = Changes { changed, removed: removed.len() };
        if out.is_empty() {
            return Some(("No change in the accessibility tree since the previous snapshot.".to_owned(), changes));
        }
        let text = format!(
            "Changes since the previous snapshot (~ changed, - removed). Unchanged elements are omitted and keep their \
             indexes.\n{}",
            out.join("\n")
        );
        (text.len() * 2 <= self.text().len()).then_some((text, changes))
    }
}

fn ranges(sorted: &[usize]) -> String {
    let parts = sorted.chunk_by(|one, next| one + 1 == *next).filter_map(|run| {
        let (first, last) = (run.first()?, run.last()?);
        Some(if first == last { first.to_string() } else { format!("{first}-{last}") })
    });
    parts.collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn node(element: u64, depth: usize, kind: Kind, role: &str, title: &str) -> Node {
        let title = (!title.is_empty()).then(|| title.to_owned());
        Node { element, depth, kind, role: role.to_owned(), title, ..Node::default() }
    }

    fn window() -> Vec<Node> {
        vec![
            node(100, 0, Kind::Other, "standard window", "Settings"),
            node(101, 1, Kind::Group, "group", ""),
            node(102, 2, Kind::Button, "button", "Save"),
            node(103, 3, Kind::StaticText, "text", "Save"),
            node(104, 2, Kind::TextField, "text field", "Name"),
            node(105, 1, Kind::StaticText, "text", "Ready"),
            node(106, 1, Kind::StaticText, "text", "All of the changes are kept in the file settings.json"),
        ]
    }

    fn arrange(nodes: Vec<Node>) -> Tree {
        Tree::arrange(nodes, &mut Numbers::default(), false)
    }

    #[test]
    fn given_window_when_arranged_then_groups_without_a_name_and_labels_of_buttons_are_left_out() {
        // Given
        let nodes = window();
        // When
        let tree = arrange(nodes);
        // Then
        assert_eq!(
            tree.text(),
            "0 standard window Settings\n\t1 button Save\n\t2 text field Name\n\t3 text Ready\n\t4 text All of the \
             changes are kept in the file settings.json"
        );
    }

    #[rstest]
    #[case::traits(
        Node { is_disabled: true, is_selected: true, ..node(1, 0, Kind::Button, "Button", "Save") },
        "0 button (selected, disabled) Save"
    )]
    #[case::value(
        Node { value: Some("Ada\nLovelace".to_owned()), is_settable: true, ..node(1, 0, Kind::TextField, "text field", "Name") },
        "0 text field (settable) Name, Value: Ada Lovelace"
    )]
    #[case::secret_by_name(
        Node { value: Some("hunter2".to_owned()), ..node(1, 0, Kind::TextField, "text field", "Password") },
        "0 text field Password, Value: [redacted]"
    )]
    #[case::secret_by_system(
        Node { value: Some("hunter2".to_owned()), is_protected: true, ..node(1, 0, Kind::TextField, "text field", "Login") },
        "0 text field Login, Value: [redacted]"
    )]
    #[case::link(
        Node { label: Some("a [b]".to_owned()), url: Some("https://example.com/".to_owned()), ..node(1, 0, Kind::Link, "link", "") },
        "0 link [a \\[b\\]](https://example.com/)"
    )]
    #[case::heading(
        Node { value: Some("2".to_owned()), ..node(1, 0, Kind::Heading, "heading", "News") },
        "0 heading News"
    )]
    #[case::actions(
        Node { actions: vec!["scroll up".to_owned(), "Copy".to_owned()], ..node(1, 0, Kind::ScrollArea, "scroll area", "") },
        "0 scroll area, Secondary Actions: scroll up, Copy"
    )]
    #[case::placeholder(
        Node { placeholder: Some("Search".to_owned()), ..node(1, 0, Kind::TextField, "search text field", "") },
        "0 search text field, Placeholder: Search"
    )]
    #[case::menu(node(1, 0, Kind::MenuBarItem, "menu bar item", "File"), "0 File")]
    #[case::switch(Node { is_settable: true, ..node(1, 0, Kind::CheckBox, "check box", "Wrap") }, "0 check box (settable) Wrap")]
    #[case::slider(Node { is_settable: true, ..node(1, 0, Kind::Slider, "slider", "Volume") }, "0 slider (settable) Volume")]
    #[case::button(Node { is_settable: true, ..node(1, 0, Kind::Button, "button", "Save") }, "0 button Save")]
    #[case::page(
        Node { value: Some("News".to_owned()), ..node(1, 0, Kind::WebArea, "web area", "") },
        "0 web area News"
    )]
    #[case::selected_group(Node { is_selected: true, ..node(1, 0, Kind::Group, "group", "") }, "0 container (selected)")]
    #[case::disabled_group(Node { is_disabled: true, ..node(1, 0, Kind::Group, "group", "") }, "0 container (disabled)")]
    fn given_element_when_written_then_its_line_says_what_matters(#[case] node: Node, #[case] expected: &str) {
        // Given
        let nodes = vec![node];
        // When
        let text = arrange(nodes).text();
        // Then
        assert_eq!(text, expected);
    }

    #[test]
    fn given_very_long_text_when_written_then_it_is_cut() {
        // Given
        let value = Some("é".repeat(5000));
        let field = Node { value, ..node(1, 0, Kind::TextArea, "text area", "Body") };
        // When
        let text = arrange(vec![field]).text();
        // Then
        assert_eq!(text, format!("0 text area Body, Value: {}...", "é".repeat(2000)));
    }

    #[test]
    fn given_many_tabs_when_arranged_then_only_the_one_in_front_is_shown() {
        // Given
        let mut nodes = vec![node(1, 0, Kind::TabBar, "tab bar", "Tabs")];
        nodes.extend((2..14).map(|element| Node {
            is_selected: element == 5,
            ..node(element, 1, Kind::Tab, "tab", &format!("Page {element}"))
        }));
        nodes.push(node(20, 1, Kind::Button, "button", "New Tab"));
        // When
        let text = arrange(nodes).text();
        // Then
        assert_eq!(
            text,
            "0 tab bar Tabs\n\t... 11 inactive browser tabs omitted\n\t1 tab (selected) Page 5\n\t2 button New Tab"
        );
    }

    #[rstest]
    #[case::few(4, Some(2))]
    #[case::none_in_front(12, None)]
    fn given_tabs_when_there_are_few_or_none_is_in_front_then_all_are_shown(
        #[case] count: u64,
        #[case] selected: Option<u64>,
    ) {
        // Given
        let tab = |element: u64| Node {
            is_selected: Some(element) == selected,
            ..node(element, 1, Kind::Tab, "tab", &format!("Page {element}"))
        };
        let nodes: Vec<_> =
            std::iter::once(node(1, 0, Kind::TabBar, "tab bar", "Tabs")).chain((2..2 + count).map(tab)).collect();

        // When
        let tree = arrange(nodes);

        // Then
        assert_eq!(tree.lines.len() as u64, count + 1, "{}", tree.text());
    }

    #[rstest]
    #[case::of_a_page_with_two(true, 2, "0 container\n\t1 text a\n\t2 text b")]
    #[case::of_a_page_with_one(true, 1, "0 text a")]
    #[case::of_a_window(false, 2, "0 text a\n1 text b")]
    fn given_group_without_a_name_when_arranged_then_only_one_that_holds_parts_of_a_page_together_is_shown(
        #[case] is_in_page: bool,
        #[case] count: usize,
        #[case] expected: &str,
    ) {
        // Given
        let texts = [node(2, 1, Kind::StaticText, "text", "a"), node(3, 1, Kind::StaticText, "text", "b")];
        let group = Node { is_in_page, ..node(1, 0, Kind::Group, "group", "") };

        // When
        let text = arrange(std::iter::once(group).chain(texts.into_iter().take(count)).collect()).text();

        // Then
        assert_eq!(text, expected);
    }

    #[test]
    fn given_one_long_list_among_others_when_arranged_then_the_tree_is_cut() {
        // Given
        let list = Node { unread: 40, ..node(2, 1, Kind::ScrollArea, "scroll area", "") };

        // When
        let tree = arrange(vec![node(1, 0, Kind::Other, "window", "Notes"), list]);

        // Then
        assert!(tree.is_truncated);
    }

    #[test]
    fn given_children_that_were_not_read_when_arranged_then_it_says_so() {
        // Given
        let nodes = vec![Node { unread: 40, ..node(1, 0, Kind::Group, "group", "") }];
        // When
        let tree = arrange(nodes);
        // Then
        assert_eq!(
            (tree.text().as_str(), tree.is_truncated),
            ("0 container\n\t... 40 more not shown (snapshot limit)", true)
        );
    }

    #[test]
    fn given_element_is_gone_when_arranged_again_then_the_others_keep_their_numbers_and_none_is_used_twice() {
        // Given
        let mut numbers = Numbers::default();
        let _ = Tree::arrange(window(), &mut numbers, false);
        let mut nodes = window();
        nodes.retain(|node| node.element != 105);
        nodes.push(node(107, 1, Kind::Button, "button", "Undo"));
        // When
        let tree = Tree::arrange(nodes, &mut numbers, false);
        // Then
        let indexes: Vec<_> = tree.lines.iter().map(|line| (line.node.element, line.index)).collect();
        assert_eq!(indexes, [(100, 0), (102, 1), (104, 2), (106, 4), (107, 5)]);
    }

    #[test]
    fn given_part_of_a_window_when_read_then_the_rest_keeps_its_numbers() {
        // Given
        let mut numbers = Numbers::default();
        let _ = Tree::arrange(window(), &mut numbers, false);
        let part = vec![node(104, 0, Kind::TextField, "text field", ""), node(110, 1, Kind::Button, "button", "Clear")];
        // When
        let part = Tree::arrange(part, &mut numbers, true);
        let whole = Tree::arrange(window(), &mut numbers, false);
        // Then
        assert_eq!((part.text().as_str(), whole.index_of(106)), ("2 text field\n\t5 button Clear", Some(4)));
    }

    #[test]
    fn given_one_value_changed_when_compared_then_only_that_is_told() {
        // Given
        let mut numbers = Numbers::default();
        let mut nodes = window();
        nodes.push(node(107, 1, Kind::StaticText, "text", &"Every change is kept in a file. ".repeat(12)));
        let before = Tree::arrange(nodes.clone(), &mut numbers, false);
        nodes[5].title = Some("Saved".to_owned());
        nodes.remove(4);
        // When
        let changes = Tree::arrange(nodes, &mut numbers, false).changes_since(&before);
        // Then
        assert_eq!(
            changes,
            Some((
                "Changes since the previous snapshot (~ changed, - removed). Unchanged elements are omitted and keep \
                 their indexes.\n~ \t3 text Saved\n- 2"
                    .to_owned(),
                Changes { changed: 1, removed: 1 }
            ))
        );
    }

    #[rstest]
    #[case::same(window(), Some("No change in the accessibility tree since the previous snapshot."))]
    #[case::added([window(), vec![node(120, 1, Kind::Button, "button", "New")]].concat(), None)]
    #[case::other_order([vec![window()[0].clone()], window()[5..].to_vec(), window()[1..5].to_vec()].concat(), None)]
    fn given_window_when_compared_then_additions_and_moves_need_the_whole_tree(
        #[case] nodes: Vec<Node>,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let mut numbers = Numbers::default();
        let before = Tree::arrange(window(), &mut numbers, false);
        // When
        let changes = Tree::arrange(nodes, &mut numbers, false).changes_since(&before);
        // Then
        assert_eq!(changes.map(|(text, _)| text).as_deref(), expected);
    }

    #[rstest]
    #[case::one(
        Some("NAME"),
        None,
        "1 of 5 elements match \"NAME\"; showing them with their ancestors.\n0 standard window Settings\n\t2 text field Name"
    )]
    #[case::limited(
        Some("text"),
        Some(1),
        "3 of 5 elements match \"text\"; showing the first 1 with their ancestors.\n0 standard window Settings\n\t2 text field Name"
    )]
    #[case::nothing(Some("Cancel"), None, "No elements match \"Cancel\".")]
    #[case::only_a_limit(
        None,
        Some(2),
        "Showing the first 2 of 5 elements.\n0 standard window Settings\n\t1 button Save"
    )]
    fn given_window_when_searched_then_matches_come_with_their_ancestors(
        #[case] query: Option<&str>,
        #[case] most: Option<usize>,
        #[case] expected: &str,
    ) {
        // Given
        let tree = arrange(window());
        // When
        let text = tree.filtered(query, most);
        // Then
        assert_eq!(text, expected);
    }

    #[rstest]
    #[case::other_value(Node { value: Some("x".to_owned()), ..node(1, 0, Kind::Button, "button", "Save") }, true)]
    #[case::other_name(node(1, 0, Kind::Button, "button", "Delete"), false)]
    fn given_element_when_it_is_looked_at_again_then_another_name_makes_it_another_one(
        #[case] now: Node,
        #[case] expected: bool,
    ) {
        // Given
        let read = node(1, 0, Kind::Button, "button", "Save");
        // When
        let is_still = read.is_still(&now);
        // Then
        assert_eq!(is_still, expected);
    }

    #[test]
    fn given_removed_elements_when_listed_then_neighbors_are_a_range() {
        // Given
        let removed = [3, 4, 5, 9, 11, 12];
        // When
        let text = ranges(&removed);
        // Then
        assert_eq!(text, "3-5, 9, 11-12");
    }
}
