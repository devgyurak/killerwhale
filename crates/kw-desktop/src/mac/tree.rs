//! Reads the elements of a window.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use kw_app::computer::{Limits, Reading};
use kw_core::computer::tree::{Kind, Node};
use kw_core::computer::{Code, Refusal, plain};

use super::ax::{Element, Value, frame};

/// The window shows less of a text anyway, and an editor may hold a whole book.
const LONGEST_VALUE: usize = 2100;
/// What a slow application has not told by then counts as unread.
const LONGEST_READING: Duration = Duration::from_secs(15);

const ATTRIBUTES: &[&str] = &[
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXValue",
    "AXPlaceholderValue",
    "AXURL",
    "AXSelected",
    "AXExpanded",
    "AXEnabled",
    "AXPosition",
    "AXSize",
    "AXChildren",
    "AXVisibleRows",
    "AXVisibleChildren",
];

/// Pressing, in the order we try them.
pub(super) const PRESSES: &[&str] = &["AXPress", "AXConfirm", "AXOpen"];
/// Every element has these, or a click does the same.
const USUAL: &[&str] =
    &["AXPress", "AXConfirm", "AXShowDefaultUI", "AXShowAlternateUI", "AXShowMenu", "AXScrollToVisible", "AXRaise"];

pub(super) type Known = crate::known::Known<Element>;

fn kind(role: &str, subrole: &str) -> Kind {
    match (role, subrole) {
        (_, "AXTabButton") => Kind::Tab,
        ("AXButton", _) => Kind::Button,
        ("AXCheckBox", _) => Kind::CheckBox,
        ("AXComboBox", _) => Kind::ComboBox,
        ("AXDisclosureTriangle", _) => Kind::Disclosure,
        ("AXGroup" | "AXUnknown", _) => Kind::Group,
        ("AXHeading", _) => Kind::Heading,
        ("AXImage", _) => Kind::Image,
        ("AXLink", _) => Kind::Link,
        ("AXMenu", _) => Kind::Menu,
        ("AXMenuBarItem", _) => Kind::MenuBarItem,
        ("AXMenuButton", _) => Kind::MenuButton,
        ("AXMenuItem", _) => Kind::MenuItem,
        ("AXPopUpButton", _) => Kind::PopUpButton,
        ("AXRadioButton", _) => Kind::RadioButton,
        ("AXRow", _) => Kind::Row,
        ("AXScrollArea", _) => Kind::ScrollArea,
        ("AXScrollBar", _) => Kind::ScrollBar,
        ("AXSlider", _) => Kind::Slider,
        ("AXStaticText", _) => Kind::StaticText,
        ("AXTabGroup", _) => Kind::TabBar,
        ("AXTextArea", _) => Kind::TextArea,
        ("AXTextField", _) => Kind::TextField,
        ("AXWebArea", _) => Kind::WebArea,
        _ => Kind::Other,
    }
}

/// `AXSplitGroup` is a split group.
fn words(name: &str) -> String {
    let mut out = String::new();
    let mut was_small = false;
    for char in name.strip_prefix("AX").unwrap_or(name).chars() {
        if char.is_uppercase() && was_small {
            out.push(' ');
        }
        was_small = char.is_lowercase();
        out.extend(char.to_lowercase());
    }
    out
}

/// In English whatever the language of the user is, so that agents and their notes stay the same.
fn role_name(role: &str, subrole: &str) -> String {
    match (role, subrole) {
        ("AXStaticText", _) => "text".to_owned(),
        ("AXTextArea", _) => "text entry area".to_owned(),
        ("AXTextField", "AXSearchField") => "search text field".to_owned(),
        ("AXTextField", "AXSecureTextField") => "secure text field".to_owned(),
        ("AXWebArea", _) => "html content".to_owned(),
        ("AXWindow", "AXStandardWindow" | "AXDialog" | "AXSystemDialog" | "AXFloatingWindow") => words(subrole),
        (_, "AXTabButton") => "tab".to_owned(),
        ("AXButton", "AXCloseButton" | "AXMinimizeButton" | "AXZoomButton" | "AXFullScreenButton") => words(subrole),
        _ => words(role),
    }
}

/// The name of an action for agents. An application's own ones come as `Name:Copy`, `Target:…`, and `Selector:…`.
fn action_name(action: &str) -> String {
    if let Some(own) = action.strip_prefix("Name:") {
        return plain(own.lines().next().unwrap_or_default().trim());
    }
    plain(&words(&action.replace("ByPage", "")))
}

/// Those worth telling, by their name for agents and the one of macOS.
pub(super) fn own_actions(element: &Element) -> Vec<(String, String)> {
    let all = element.actions();
    told(all).map(|action| (action_name(&action), action)).collect()
}

fn told(all: Vec<String>) -> impl Iterator<Item = String> {
    all.into_iter().filter(|action| !USUAL.contains(&action.as_str()))
}

/// Can hold a value that agents may write.
fn may_be_set(kind: Kind) -> bool {
    kind.takes_text() || kind.is_toggle() || matches!(kind, Kind::Slider | Kind::PopUpButton)
}

/// The element itself, and what is in it.
fn read_one(element: &Element, number: u64, depth: usize) -> Result<(Node, Vec<Element>), Refusal> {
    let mut values = element.get_all(ATTRIBUTES)?.into_iter();
    let mut next = || values.next().flatten();
    let mut text = || next().and_then(Value::into_text).filter(|text| !text.is_empty());
    let (role, subrole) = (text().unwrap_or_default(), text().unwrap_or_default());
    let (title, label, value, placeholder, url) = (text(), text(), text(), text(), text());
    let mut is_on = || next() == Some(Value::Switch(true));
    let (is_selected, is_expanded) = (is_on(), is_on());
    let is_disabled = next() == Some(Value::Switch(false));
    let frame = frame(next(), next());
    let mut elements = || match next() {
        Some(Value::Elements(elements)) => elements,
        _ => Vec::new(),
    };
    let (children, rows, shown) = (elements(), elements(), elements());
    // A list of a hundred thousand rows shows a few of them.
    let is_long = matches!(role.as_str(), "AXTable" | "AXOutline" | "AXList" | "AXBrowser");
    let children = [rows, shown].into_iter().find(|some| is_long && !some.is_empty()).unwrap_or(children);

    let kind = kind(&role, &subrole);
    let actions = element.actions();
    // Writing into the name of a file in the Finder renames it.
    let is_settable = may_be_set(kind) && element.is_settable("AXValue") && element.text("AXFilename").is_none();
    let node = Node {
        element: number,
        depth,
        kind,
        role: role_name(&role, &subrole),
        title,
        label,
        value,
        placeholder,
        url,
        is_selected,
        is_expanded,
        is_disabled,
        is_settable,
        is_protected: subrole == "AXSecureTextField",
        can_press: actions.iter().any(|action| PRESSES.contains(&action.as_str())),
        is_in_page: false,
        actions: told(actions).map(|action| action_name(&action)).collect(),
        frame,
        unread: 0,
    };
    Ok((node, children))
}

/// None when it is gone.
pub(super) fn read_again(known: &Known, number: u64) -> Result<Option<Node>, Refusal> {
    let Some(element) = known.get(number) else { return Ok(None) };
    match read_one(element, number, 0) {
        // Some applications answer nothing at all for what is gone.
        Ok((node, _)) => Ok((!node.role.is_empty()).then_some(node)),
        Err(why) if why.code == Code::ElementNotFound => Ok(None),
        Err(why) => Err(why),
    }
}

pub(super) fn read(known: &mut Known, root: &Element, limits: Limits) -> Result<Reading, Refusal> {
    let mut nodes: Vec<Node> = Vec::new();
    let mut seen: HashSet<Element> = HashSet::new();
    let mut open: Vec<(Element, usize, Option<usize>)> = vec![(root.clone(), 0, None)];
    let start = Instant::now();
    while let Some((element, depth, parent)) = open.pop() {
        // Some applications list an element among its own children.
        if seen.contains(&element) {
            continue;
        }
        if nodes.len() >= limits.nodes || depth >= limits.depth || start.elapsed() > LONGEST_READING {
            if let Some(parent) = parent {
                nodes[parent].unread += 1;
            }
            continue;
        }
        let number = known.number(&element);
        let (mut node, children) = match read_one(&element, number, depth) {
            Ok(read) => read,
            Err(why) => {
                let Some(parent) = parent else { return Err(why) };
                // The others may still answer, as long as there is time for all of them. One that has gone meanwhile is
                // not missing.
                if why.code == Code::ActionTimeout {
                    nodes[parent].unread += 1;
                }
                continue;
            }
        };
        node.is_in_page = parent.is_some_and(|parent| nodes[parent].is_in_page || nodes[parent].kind == Kind::WebArea);
        if let Some(value) = &mut node.value
            && let Some((end, _)) = value.char_indices().nth(LONGEST_VALUE)
        {
            value.truncate(end);
        }
        let at = nodes.len();
        nodes.push(node);
        seen.insert(element);
        open.extend(children.into_iter().rev().map(|child| (child, depth + 1, Some(at))));
    }
    Ok(Reading { nodes, focused: None })
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::two_words("AXSplitGroup", "split group")]
    #[case::one("AXButton", "button")]
    #[case::capitals("AXURL", "url")]
    #[case::not_from_macos("custom", "custom")]
    fn given_role_of_macos_when_named_then_it_is_in_words(#[case] role: &str, #[case] expected: &str) {
        // Given
        let subrole = "";
        // When
        let name = role_name(role, subrole);
        // Then
        assert_eq!(name, expected);
    }

    #[rstest]
    #[case::page("AXScrollDownByPage", "scroll down")]
    #[case::own("Name:Copy Link\nTarget:0x0\nSelector:(null)", "Copy Link")]
    fn given_action_when_named_then_agents_can_type_it(#[case] action: &str, #[case] expected: &str) {
        // Given
        let action = action.to_owned();
        // When
        let name = action_name(&action);
        // Then
        assert_eq!(name, expected);
    }
}
