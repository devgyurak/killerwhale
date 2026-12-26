//! Reads the elements of a window.

use std::collections::HashSet;

use kw_app::computer::{Limits, Reading};
use kw_core::computer::Refusal;
use kw_core::computer::tree::{Kind, Node};

use super::bus::{Bus, Element, Origin, State, States};

/// The window shows less of a text anyway, and an editor may hold a whole book.
const LONGEST_VALUE: i32 = 2100;
/// Pressing, in the order we try them.
pub(super) const PRESSES: &[&str] = &["click", "press", "activate", "invoke", "select", "toggle", "open", "jump"];
/// A click does the same, or nobody needs them.
const USUAL: &[&str] = &["show menu", "grab focus", "clickancestor", "showcontextmenu", "scrolltomakevisible", ""];

pub(super) type Known = crate::known::Known<Element>;

/// GTK 4 has names of its own for many roles.
fn kind(role: &str, states: States) -> Kind {
    match role {
        "button" | "push button" => Kind::Button,
        "check box" | "checkbox" | "check menu item" | "menu item checkbox" | "toggle button" | "switch" => {
            Kind::CheckBox
        }
        "combo box" if states.has(State::Editable) => Kind::ComboBox,
        "combo box" => Kind::PopUpButton,
        "document web" => Kind::WebArea,
        "entry" | "password text" | "spin button" | "search box" => Kind::TextField,
        "text" | "text box" if states.has(State::MultiLine) => Kind::TextArea,
        "text box" => Kind::TextField,
        "text" if states.has(State::Editable) => Kind::TextField,
        "filler" | "panel" | "section" | "grouping" => Kind::Group,
        "heading" => Kind::Heading,
        "icon" | "image" | "img" => Kind::Image,
        "label" | "static" | "text" | "paragraph" => Kind::StaticText,
        "link" => Kind::Link,
        "list item" | "row" | "table row" | "tree item" => Kind::Row,
        "menu" => Kind::Menu,
        "menu item" => Kind::MenuItem,
        "page tab" | "tab" => Kind::Tab,
        "page tab list" | "tab list" => Kind::TabBar,
        "push button menu" => Kind::MenuButton,
        "radio" | "radio button" | "radio menu item" | "menu item radio" => Kind::RadioButton,
        "scroll bar" | "scrollbar" => Kind::ScrollBar,
        "scroll pane" => Kind::ScrollArea,
        "slider" => Kind::Slider,
        _ => Kind::Other,
    }
}

/// GTK 4 lists what its menu for texts has, on every label.
const OF_TEXTS: &[&str] = &["clipboard.", "selection.", "link.", "menu.popup", "misc."];

/// In a text field pressing means Return, which may send a form. So a click does not do it, and it has to be asked for.
fn told(actions: Vec<String>, is_text: bool) -> Vec<String> {
    let is_own = |action: &String| {
        (is_text || !PRESSES.contains(&action.as_str()))
            && !USUAL.contains(&action.as_str())
            && !OF_TEXTS.iter().any(|start| action.starts_with(start))
    };
    actions.into_iter().filter(is_own).collect()
}

/// The element itself, and whether it has the focus.
fn read_one(bus: &Bus, element: &Element, number: u64, depth: usize, origin: Origin) -> Result<(Node, bool), Refusal> {
    let states = bus.states(element)?;
    if states.has(State::Defunct) {
        use kw_core::computer::Code;
        return Err(Refusal::new(Code::ElementNotFound, "the element no longer exists; run get-app-state again"));
    }
    let role = bus.role(element)?;
    let interfaces = bus.interfaces(element)?;
    let has = |name: &str| interfaces.iter().any(|interface| interface == name);
    let kind = kind(&role, states);
    let is_protected = role == "password text";
    let is_editable = has("EditableText") && states.has(State::Editable);
    let is_number =
        has("Value") && matches!(role.as_str(), "slider" | "spin button" | "scroll bar" | "scrollbar" | "progress bar");
    let title = bus.name(element);
    let value = if kind.is_toggle() {
        let is_on = states.has(State::Checked) || states.has(State::Pressed);
        Some(u8::from(is_on).to_string())
    } else if is_protected {
        None
    } else if has("Text") && (is_editable || title.is_none() || kind.takes_text()) {
        bus.text(element, LONGEST_VALUE).filter(|text| !text.is_empty())
    } else if is_number {
        bus.number(element, "CurrentValue").map(|number| number.to_string())
    } else {
        None
    };
    let actions = if has("Action") { bus.actions(element) } else { Vec::new() };
    let is_enabled = states.has(State::Sensitive) || states.has(State::Enabled);
    let node = Node {
        element: number,
        depth,
        kind,
        role,
        title,
        label: bus.description(element),
        value,
        placeholder: None,
        url: None,
        is_selected: states.has(State::Selected),
        is_expanded: states.has(State::Expanded),
        // Texts and groups are often neither, and nothing is wrong with them.
        is_disabled: !is_enabled && (!actions.is_empty() || is_editable || is_number),
        is_settable: is_editable || is_number && !states.has(State::ReadOnly) && kind != Kind::Other,
        is_protected,
        can_press: !kind.takes_text() && actions.iter().any(|action| PRESSES.contains(&action.as_str())),
        is_in_page: false,
        actions: told(actions, kind.takes_text()),
        frame: if has("Component") { bus.frame(element, origin) } else { None },
        unread: 0,
    };
    Ok((node, states.has(State::Focused)))
}

/// None when it is gone.
pub(super) fn read_again(bus: &Bus, element: &Element, number: u64, origin: Origin) -> Result<Option<Node>, Refusal> {
    use kw_core::computer::Code;
    match read_one(bus, element, number, 0, origin) {
        Ok((node, _)) => Ok(Some(node)),
        Err(why) if why.code == Code::ElementNotFound => Ok(None),
        Err(why) => Err(why),
    }
}

/// What cannot be seen is left out: pages of a notebook behind the open one, and rows far below.
pub(super) fn read(
    bus: &Bus,
    known: &mut Known,
    root: &Element,
    limits: Limits,
    origin: Origin,
) -> Result<Reading, Refusal> {
    // GTK 4 tells only of its windows that they show.
    let shows = if origin == Origin::Screen { State::Showing } else { State::Visible };
    let mut reading = Reading::default();
    let mut seen: HashSet<Element> = HashSet::new();
    let mut open: Vec<(Element, usize, Option<usize>)> = vec![(root.clone(), 0, None)];
    while let Some((element, depth, parent)) = open.pop() {
        if seen.contains(&element) {
            continue;
        }
        if reading.nodes.len() >= limits.nodes || depth >= limits.depth {
            if let Some(parent) = parent {
                reading.nodes[parent].unread += 1;
            }
            continue;
        }
        if parent.is_some() && !bus.states(&element).is_ok_and(|states| states.has(shows)) {
            continue;
        }
        let number = known.number(&element);
        let (mut node, is_focused) = match read_one(bus, &element, number, depth, origin) {
            Ok(read) => read,
            // One that has gone meanwhile is no reason to tell nothing about the others.
            Err(_) if parent.is_some() => continue,
            Err(why) => return Err(why),
        };
        let above = parent.map(|parent| &reading.nodes[parent]);
        node.is_in_page = above.is_some_and(|above| above.is_in_page || above.kind == Kind::WebArea);
        if is_focused {
            // The deepest one: some toolkits say it of everything around it, too.
            reading.focused = Some(number);
        }
        let at = reading.nodes.len();
        reading.nodes.push(node);
        // Fails for one that has gone meanwhile.
        let children = bus.children(&element).unwrap_or_default();
        seen.insert(element);
        open.extend(children.into_iter().rev().map(|child| (child, depth + 1, Some(at))));
    }
    Ok(reading)
}
