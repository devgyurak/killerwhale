//! Elements of other applications, through the accessibility bus (AT-SPI).

use std::time::Duration;

use kw_core::computer::{Code, Rect, Refusal, plain};
use serde::Serialize;
use serde::de::DeserializeOwned;
use zbus::blocking::Connection;
use zbus::blocking::connection::Builder;
use zbus::zvariant::{DynamicType, OwnedObjectPath, OwnedValue, Type, Value};

/// An application may take this long for one answer.
const LONGEST_ANSWER: Duration = Duration::from_millis(800);
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const ROOT: &str = "/org/a11y/atspi/accessible/root";
/// Stands for no element.
const NOTHING: &str = "/org/a11y/atspi/null";

/// Bits of the state of an element, by their numbers in AT-SPI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Active = 1,
    Checked = 4,
    Defunct = 6,
    Editable = 7,
    Enabled = 8,
    Expanded = 10,
    Focused = 12,
    Horizontal = 14,
    MultiLine = 17,
    Pressed = 20,
    Selected = 23,
    Sensitive = 24,
    Showing = 25,
    Vertical = 29,
    Visible = 30,
    ReadOnly = 43,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct States(u64);

impl States {
    pub(super) fn has(self, state: State) -> bool {
        self.0 & (1 << state as u64) != 0
    }

    fn from_words(words: &[u32]) -> Self {
        let word = |at: usize| u64::from(words.get(at).copied().unwrap_or_default());
        Self(word(0) | word(1) << 32)
    }
}

/// An element, by the connection of its application and its name there.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Element {
    pub(super) bus: String,
    pub(super) path: String,
}

impl Element {
    fn new((bus, path): (String, OwnedObjectPath)) -> Option<Self> {
        let path = path.as_str().to_owned();
        (path != NOTHING && !bus.is_empty()).then_some(Self { bus, path })
    }
}

/// From where the places of elements are counted.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Origin {
    Screen,
    /// From the corner of their window, which is here.
    Window {
        x: f64,
        y: f64,
    },
    /// From the corner of their window, and nobody tells where that is.
    Unknown,
}

pub(super) struct Bus(Connection);

fn refuse(error: &zbus::Error, what: &str) -> Refusal {
    match error {
        zbus::Error::MethodError(name, ..) => match name.as_str() {
            "org.freedesktop.DBus.Error.UnknownObject"
            | "org.freedesktop.DBus.Error.ServiceUnknown"
            | "org.freedesktop.DBus.Error.NameHasNoOwner"
            | "org.freedesktop.DBus.Error.NoReply"
            | "org.freedesktop.DBus.Error.Disconnected" => {
                Refusal::new(Code::ElementNotFound, "the element no longer exists; run get-app-state again")
            }
            _ => Refusal::new(Code::ActionNotSupported, format!("the element does not support {what}")),
        },
        zbus::Error::InputOutput(error) if error.kind() == std::io::ErrorKind::TimedOut => {
            Refusal::new(Code::ActionTimeout, format!("the application did not answer to {what} in time")).after_input()
        }
        error => Refusal::new(Code::AccessibilityError, format!("{what} failed: {error}")),
    }
}

impl Bus {
    pub(super) fn connect() -> Result<Self, Refusal> {
        let missing = |why: zbus::Error| {
            let message = format!("this session has no accessibility bus: {why}");
            Refusal::new(Code::UnsupportedCapability, message)
        };
        let session = Builder::session().and_then(|new| new.method_timeout(Duration::from_secs(15)).build());
        let session = session.map_err(missing)?;
        // Some toolkits build their elements only when they know that somebody reads them, as for a screen reader. It is
        // over with the session. Without it there is less to see, but no reason to give up.
        let is_read = ("org.a11y.Status", "IsEnabled", Value::from(true));
        let _ = session.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some(PROPERTIES), "Set", &is_read);
        let answer =
            session.call_method(Some("org.a11y.Bus"), "/org/a11y/bus", Some("org.a11y.Bus"), "GetAddress", &());
        let address: String = answer.and_then(|answer| answer.body().deserialize()).map_err(missing)?;
        let bus = Builder::address(address.as_str()).and_then(|new| new.method_timeout(LONGEST_ANSWER).build());
        bus.map(Self).map_err(missing)
    }

    fn call<B, T>(&self, of: &Element, interface: &str, method: &'static str, body: &B) -> Result<T, Refusal>
    where
        B: Serialize + DynamicType,
        T: DeserializeOwned + Type,
    {
        let interface = format!("org.a11y.atspi.{interface}");
        let answer =
            self.0.call_method(Some(of.bus.as_str()), of.path.as_str(), Some(interface.as_str()), method, body);
        answer.and_then(|answer| answer.body().deserialize()).map_err(|error| refuse(&error, method))
    }

    fn property(&self, of: &Element, interface: &str, name: &'static str) -> Result<OwnedValue, Refusal> {
        let interface = format!("org.a11y.atspi.{interface}");
        let body = (interface.as_str(), name);
        let answer = self.0.call_method(Some(of.bus.as_str()), of.path.as_str(), Some(PROPERTIES), "Get", &body);
        answer.and_then(|answer| answer.body().deserialize()).map_err(|error| refuse(&error, name))
    }

    /// Everybody on the bus that has elements.
    pub(super) fn applications(&self) -> Result<Vec<Element>, Refusal> {
        self.children(&Element { bus: REGISTRY.to_owned(), path: ROOT.to_owned() })
    }

    pub(super) fn pid(&self, of: &Element) -> Option<u32> {
        let (bus, path) = ("org.freedesktop.DBus", "/org/freedesktop/DBus");
        let answer = self.0.call_method(Some(bus), path, Some(bus), "GetConnectionUnixProcessID", &of.bus.as_str());
        answer.and_then(|answer| answer.body().deserialize()).ok()
    }

    pub(super) fn children(&self, of: &Element) -> Result<Vec<Element>, Refusal> {
        let children: Vec<(String, OwnedObjectPath)> = self.call(of, "Accessible", "GetChildren", &())?;
        Ok(children.into_iter().filter_map(Element::new).collect())
    }

    pub(super) fn parent(&self, of: &Element) -> Option<Element> {
        let parent = self.property(of, "Accessible", "Parent").ok()?;
        Element::new(<(String, OwnedObjectPath)>::try_from(parent).ok()?)
    }

    pub(super) fn place_in_parent(&self, of: &Element) -> Result<i32, Refusal> {
        self.call(of, "Accessible", "GetIndexInParent", &())
    }

    pub(super) fn name(&self, of: &Element) -> Option<String> {
        self.text_property(of, "Name")
    }

    pub(super) fn description(&self, of: &Element) -> Option<String> {
        self.text_property(of, "Description")
    }

    fn text_property(&self, of: &Element, name: &'static str) -> Option<String> {
        let text = String::try_from(self.property(of, "Accessible", name).ok()?).ok()?;
        (!text.is_empty()).then_some(text)
    }

    /// In English.
    pub(super) fn role(&self, of: &Element) -> Result<String, Refusal> {
        self.call(of, "Accessible", "GetRoleName", &())
    }

    pub(super) fn states(&self, of: &Element) -> Result<States, Refusal> {
        let words: Vec<u32> = self.call(of, "Accessible", "GetState", &())?;
        Ok(States::from_words(&words))
    }

    /// Without the common beginning, like `EditableText`.
    pub(super) fn interfaces(&self, of: &Element) -> Result<Vec<String>, Refusal> {
        let names: Vec<String> = self.call(of, "Accessible", "GetInterfaces", &())?;
        Ok(names.into_iter().filter_map(|name| name.rsplit('.').next().map(str::to_owned)).collect())
    }

    pub(super) fn frame(&self, of: &Element, origin: Origin) -> Option<Rect> {
        let (whose, left, top) = match origin {
            Origin::Screen => (0_u32, 0.0, 0.0),
            Origin::Window { x, y } => (1, x, y),
            Origin::Unknown => return None,
        };
        let (x, y, width, height): (i32, i32, i32, i32) = self.call(of, "Component", "GetExtents", &whose).ok()?;
        let is_shown = width > 0 && height > 0;
        let (x, y) = (f64::from(x) + left, f64::from(y) + top);
        is_shown.then(|| Rect { x, y, width: width.into(), height: height.into() })
    }

    /// GTK 4 does not know where on the screen its windows are, and says that everything begins at 0.
    pub(super) fn knows_the_screen(&self, of: &Element) -> bool {
        let app = Element { bus: of.bus.clone(), path: ROOT.to_owned() };
        let tell = |name| String::try_from(self.property(&app, "Application", name).ok()?).ok();
        let is_gtk = tell("ToolkitName").is_some_and(|name| name.eq_ignore_ascii_case("gtk"));
        let major = || tell("Version")?.split('.').next()?.parse::<u32>().ok();
        !(is_gtk && major().is_none_or(|major| major >= 4))
    }

    pub(super) fn grab_focus(&self, of: &Element) -> Result<bool, Refusal> {
        self.call(of, "Component", "GrabFocus", &())
    }

    pub(super) fn scroll_into_view(&self, of: &Element) -> Result<bool, Refusal> {
        /// Wherever it can be seen.
        const ANYWHERE: u32 = 6;
        self.call(of, "Component", "ScrollTo", &ANYWHERE)
    }

    /// Names of the actions, in the order of their numbers.
    pub(super) fn actions(&self, of: &Element) -> Vec<String> {
        let actions: Result<Vec<(String, String, String)>, _> = self.call(of, "Action", "GetActions", &());
        // An element without actions is as good as one that does not tell them.
        actions.unwrap_or_default().into_iter().map(|(name, ..)| plain(&name.to_lowercase())).collect()
    }

    pub(super) fn act(&self, of: &Element, number: usize) -> Result<bool, Refusal> {
        let number = i32::try_from(number).map_err(|_| Refusal::new(Code::ActionNotSupported, "no such action"))?;
        self.call(of, "Action", "DoAction", &number)
    }

    pub(super) fn select_child(&self, of: &Element, place: i32) -> Result<bool, Refusal> {
        self.call(of, "Selection", "SelectChild", &place)
    }

    /// At most so many characters.
    pub(super) fn text(&self, of: &Element, most: i32) -> Option<String> {
        let all = i32::try_from(self.property(of, "Text", "CharacterCount").ok()?).ok()?;
        self.call(of, "Text", "GetText", &(0, all.min(most))).ok()
    }

    pub(super) fn caret(&self, of: &Element) -> Option<i32> {
        i32::try_from(self.property(of, "Text", "CaretOffset").ok()?).ok()
    }

    /// What is selected, if anything is.
    pub(super) fn selection(&self, of: &Element) -> Option<(i32, i32)> {
        let count: i32 = self.call(of, "Text", "GetNSelections", &()).ok()?;
        let (start, end): (i32, i32) = self.call(of, "Text", "GetSelection", &0).ok().filter(|_| count > 0)?;
        (start != end).then_some((start.min(end), start.max(end)))
    }

    pub(super) fn set_text(&self, of: &Element, text: &str) -> Result<bool, Refusal> {
        self.call(of, "EditableText", "SetTextContents", &text)
    }

    pub(super) fn delete_text(&self, of: &Element, start: i32, end: i32) -> Result<bool, Refusal> {
        self.call(of, "EditableText", "DeleteText", &(start, end))
    }

    pub(super) fn insert_text(&self, of: &Element, at: i32, text: &str) -> Result<bool, Refusal> {
        // Some toolkits count bytes here and some characters. Those that count characters stop at the end.
        let length =
            i32::try_from(text.len()).map_err(|_| Refusal::new(Code::InvalidArgument, "the text is too long"))?;
        self.call(of, "EditableText", "InsertText", &(at, text, length))
    }

    pub(super) fn move_caret(&self, of: &Element, to: i32) -> Result<bool, Refusal> {
        self.call(of, "Text", "SetCaretOffset", &to)
    }

    pub(super) fn number(&self, of: &Element, name: &'static str) -> Option<f64> {
        f64::try_from(self.property(of, "Value", name).ok()?).ok().filter(|number| number.is_finite())
    }

    pub(super) fn set_number(&self, of: &Element, number: f64) -> Result<(), Refusal> {
        let body = ("org.a11y.atspi.Value", "CurrentValue", Value::from(number));
        let answer = self.0.call_method(Some(of.bus.as_str()), of.path.as_str(), Some(PROPERTIES), "Set", &body);
        answer.map(drop).map_err(|error| refuse(&error, "a new value"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_two_words_of_states_when_reading_then_each_bit_is_the_state_of_its_number() {
        // Given
        let words = [1 << 12 | 1 << 24, 1 << 11];
        // When
        let states = States::from_words(&words);
        // Then
        let all = [State::Focused, State::Sensitive, State::ReadOnly, State::Active].map(|state| states.has(state));
        assert_eq!(all, [true, true, true, false]);
    }
}
