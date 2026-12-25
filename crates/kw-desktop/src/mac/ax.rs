//! Elements of other applications, through the accessibility interface of macOS.

#![allow(unsafe_code, reason = "the accessibility interface is a C library")]

use std::ffi::c_void;
use std::ptr::NonNull;

use kw_core::computer::{Code, Point, Rect, Refusal};
use objc2_application_services::{
    AXCopyMultipleAttributeOptions, AXError, AXUIElement, AXValue as AxValue, AXValueType as AxValueType,
};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFNumber, CFRange, CFRetained, CFString, CFType, CFURL, CGPoint, CGSize, Type,
};

/// Seconds an application may take for one answer, whichever element is asked.
const LONGEST_ANSWER: f32 = 3.0;

/// A value of an element, as far as we use it.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Value {
    Text(String),
    Number(f64),
    Switch(bool),
    Elements(Vec<Element>),
    Point(CGPoint),
    Size(CGSize),
    Range(usize, usize),
    Url(String),
}

/// Equal when both are the same element of the same application.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Element(CFRetained<AXUIElement>);

fn refuse(error: AXError, what: &str) -> Refusal {
    match error {
        AXError::APIDisabled => super::permissions::missing_accessibility(),
        AXError::InvalidUIElement => {
            Refusal::new(Code::ElementNotFound, "the element no longer exists; run get-app-state again")
        }
        AXError::CannotComplete => {
            Refusal::new(Code::ActionTimeout, format!("the application did not answer to {what} in time"))
        }
        AXError::ActionUnsupported => {
            Refusal::new(Code::ActionNotSupported, format!("the element does not support {what}"))
        }
        AXError::AttributeUnsupported => {
            Refusal::new(Code::ValueNotSettable, format!("the element does not support {what}"))
        }
        AXError(code) => Refusal::new(Code::AccessibilityError, format!("macOS refused {what} with error {code}")),
    }
}

/// For what changes something.
fn check(error: AXError, what: &str) -> Result<(), Refusal> {
    match error {
        AXError::Success => Ok(()),
        // It may still do it.
        AXError::CannotComplete => Err(refuse(error, what).after_input()),
        error => Err(refuse(error, what)),
    }
}

/// Takes over what a function with `Copy` in its name has written. None when it wrote nothing.
///
/// # Safety
///
/// `value` must be null or an object with a reference that belongs to the caller.
pub(super) unsafe fn owned<T: Type>(value: *const T) -> Option<CFRetained<T>> {
    // SAFETY: guaranteed by the caller.
    NonNull::new(value.cast_mut()).map(|value| unsafe { CFRetained::from_raw(value) })
}

/// Elements in a list that an application has answered. Others are left out.
fn elements(list: &CFArray) -> Vec<Element> {
    // SAFETY: lists of the accessibility interface hold Core Foundation objects, and each one is asked for its type.
    let list = unsafe { list.cast_unchecked::<CFType>() };
    list.iter().filter_map(|item| item.downcast::<AXUIElement>().ok().map(Element)).collect()
}

fn structure(value: &AxValue) -> Option<Value> {
    fn read<T: Default>(value: &AxValue, kind: AxValueType) -> Option<T> {
        let mut out = T::default();
        // SAFETY: `kind` says what `out` is, which every caller below keeps to. Nothing is written for another kind.
        unsafe { value.value(kind, NonNull::from(&mut out).cast::<c_void>()) }.then_some(out)
    }
    // SAFETY: only reads the type of a valid value.
    match unsafe { value.r#type() } {
        AxValueType::CGPoint => read(value, AxValueType::CGPoint).map(Value::Point),
        AxValueType::CGSize => read(value, AxValueType::CGSize).map(Value::Size),
        AxValueType::CFRange => {
            let mut out = CFRange { location: 0, length: 0 };
            // SAFETY: as above, for a range.
            let is_read = unsafe { value.value(AxValueType::CFRange, NonNull::from(&mut out).cast::<c_void>()) };
            let (start, length) = (usize::try_from(out.location).ok()?, usize::try_from(out.length).ok()?);
            is_read.then_some(Value::Range(start, start.checked_add(length)?))
        }
        // An error in the place of a value.
        _ => None,
    }
}

fn value(of: &CFType) -> Option<Value> {
    if let Some(text) = of.downcast_ref::<CFString>() {
        Some(Value::Text(text.to_string()))
    } else if let Some(number) = of.downcast_ref::<CFNumber>() {
        number.as_f64().filter(|number| number.is_finite()).map(Value::Number)
    } else if let Some(switch) = of.downcast_ref::<CFBoolean>() {
        Some(Value::Switch(switch.as_bool()))
    } else if let Some(list) = of.downcast_ref::<CFArray>() {
        Some(Value::Elements(elements(list)))
    } else if let Some(element) = of.downcast_ref::<AXUIElement>() {
        Some(Value::Elements(vec![Element(element.retain())]))
    } else if let Some(url) = of.downcast_ref::<CFURL>() {
        Some(Value::Url(url.string().to_string()))
    } else {
        of.downcast_ref::<AxValue>().and_then(structure)
    }
}

impl Element {
    pub(super) fn application(pid: u32) -> Self {
        // SAFETY: any number is allowed. Without such a process, later calls answer with an error.
        let element = unsafe { AXUIElement::new_application(pid.cast_signed()) };
        Self::limit();
        Self(element)
    }

    /// The time set for the whole system counts for every element of this process.
    fn limit() -> CFRetained<AXUIElement> {
        // SAFETY: makes an element without any condition.
        let system = unsafe { AXUIElement::new_system_wide() };
        // SAFETY: a valid element. A failure keeps the usual time.
        let _ = unsafe { system.set_messaging_timeout(LONGEST_ANSWER) };
        system
    }

    /// What a click there would reach.
    #[allow(clippy::cast_possible_truncation, reason = "screens are not that large")]
    pub(super) fn at(point: Point) -> Option<Self> {
        let mut out: *const AXUIElement = std::ptr::null();
        // SAFETY: `out` is a valid place for a pointer.
        let error =
            unsafe { Self::limit().copy_element_at_position(point.x as f32, point.y as f32, NonNull::from(&mut out)) };
        // SAFETY: the function gives us its reference, or leaves null there.
        let out = unsafe { owned(out) };
        out.filter(|_| error == AXError::Success).map(Self)
    }

    /// The window it is in, or the element itself when it is one.
    pub(super) fn window(&self) -> Self {
        self.element("AXWindow").unwrap_or_else(|| self.clone())
    }

    pub(super) fn pid(&self) -> Option<u32> {
        let mut pid = 0;
        // SAFETY: `pid` is a valid place for the number.
        let error = unsafe { self.0.pid(NonNull::from(&mut pid)) };
        (error == AXError::Success).then(|| pid.try_into().ok()).flatten()
    }

    pub(super) fn get(&self, attribute: &'static str) -> Result<Option<Value>, Refusal> {
        let mut out: *const CFType = std::ptr::null();
        // SAFETY: `out` is a valid place for a pointer.
        let error =
            unsafe { self.0.copy_attribute_value(&CFString::from_static_str(attribute), NonNull::from(&mut out)) };
        // SAFETY: the function gives us its reference, or leaves null there.
        let out = unsafe { owned(out) };
        match error {
            AXError::Success => Ok(out.and_then(|out| value(&out))),
            AXError::AttributeUnsupported | AXError::NoValue | AXError::NotImplemented | AXError::Failure => Ok(None),
            error => Err(refuse(error, attribute)),
        }
    }

    /// Several at once, which is much faster. None in the place of what the element does not have.
    pub(super) fn get_all(&self, attributes: &[&'static str]) -> Result<Vec<Option<Value>>, Refusal> {
        let names: Vec<_> = attributes.iter().map(|name| CFString::from_static_str(name)).collect();
        let names = CFArray::from_retained_objects(&names);
        let mut out: *const CFArray = std::ptr::null();
        let options = AXCopyMultipleAttributeOptions::empty();
        // SAFETY: the list holds strings, and `out` is a valid place for a pointer.
        let error =
            unsafe { self.0.copy_multiple_attribute_values(names.as_opaque(), options, NonNull::from(&mut out)) };
        // SAFETY: the function gives us its reference, or leaves null there.
        let out = unsafe { owned(out) };
        if error != AXError::Success {
            return Err(refuse(error, "reading an element"));
        }
        let Some(out) = out else { return Ok(vec![None; attributes.len()]) };
        // SAFETY: the values are Core Foundation objects of any type, with markers for those that are missing.
        let mut values: Vec<_> = unsafe { out.cast_unchecked::<CFType>() }.iter().map(|one| value(&one)).collect();
        values.resize(attributes.len(), None);
        Ok(values)
    }

    pub(super) fn is_settable(&self, attribute: &'static str) -> bool {
        let mut is_settable = 0;
        // SAFETY: `is_settable` is a valid place for the answer.
        let error = unsafe {
            self.0.is_attribute_settable(&CFString::from_static_str(attribute), NonNull::from(&mut is_settable))
        };
        error == AXError::Success && is_settable != 0
    }

    fn set(&self, attribute: &'static str, value: &CFType) -> Result<(), Refusal> {
        // SAFETY: the value is a valid object. The application answers with an error to one of the wrong type.
        check(unsafe { self.0.set_attribute_value(&CFString::from_static_str(attribute), value) }, attribute)
    }

    pub(super) fn set_text(&self, attribute: &'static str, text: &str) -> Result<(), Refusal> {
        self.set(attribute, &CFString::from_str(text))
    }

    pub(super) fn set_switch(&self, attribute: &'static str, is_on: bool) -> Result<(), Refusal> {
        self.set(attribute, CFBoolean::new(is_on))
    }

    pub(super) fn set_number(&self, attribute: &'static str, number: f64) -> Result<(), Refusal> {
        self.set(attribute, &CFNumber::new_f64(number))
    }

    pub(super) fn set_elements(&self, attribute: &'static str, elements: &[&Self]) -> Result<(), Refusal> {
        let elements: Vec<_> = elements.iter().map(|element| &*element.0).collect();
        self.set(attribute, CFArray::from_objects(&elements).as_opaque())
    }

    /// As macOS names them, like `AXPress`.
    pub(super) fn actions(&self) -> Vec<String> {
        let mut out: *const CFArray = std::ptr::null();
        // SAFETY: `out` is a valid place for a pointer.
        let error = unsafe { self.0.copy_action_names(NonNull::from(&mut out)) };
        // SAFETY: the function gives us its reference, or leaves null there.
        let out = unsafe { owned(out) };
        let Some(list) = out.filter(|_| error == AXError::Success) else { return Vec::new() };
        // SAFETY: a list of Core Foundation objects, and each one is asked whether it is a string.
        let names = unsafe { list.cast_unchecked::<CFType>() };
        names.iter().filter_map(|name| name.downcast_ref::<CFString>().map(ToString::to_string)).collect()
    }

    pub(super) fn perform(&self, action: &str) -> Result<(), Refusal> {
        // SAFETY: a valid element and string.
        check(unsafe { self.0.perform_action(&CFString::from_str(action)) }, action)
    }

    pub(super) fn text(&self, attribute: &'static str) -> Option<String> {
        self.get(attribute).ok().flatten().and_then(Value::into_text)
    }

    pub(super) fn is_on(&self, attribute: &'static str) -> bool {
        self.get(attribute).ok().flatten() == Some(Value::Switch(true))
    }

    pub(super) fn element(&self, attribute: &'static str) -> Option<Self> {
        self.elements(attribute).ok()?.into_iter().next()
    }

    pub(super) fn elements(&self, attribute: &'static str) -> Result<Vec<Self>, Refusal> {
        Ok(match self.get(attribute)? {
            Some(Value::Elements(elements)) => elements,
            _ => Vec::new(),
        })
    }

    /// The number the window has everywhere else. None when macOS has no such function any more.
    pub(super) fn window_id(&self) -> Option<u64> {
        type GetWindow = unsafe extern "C" fn(*const AXUIElement, *mut u32) -> AXError;
        // SAFETY: looks for a name that ends with a zero among the loaded libraries.
        let function = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"_AXUIElementGetWindow".as_ptr()) };
        if function.is_null() {
            return None;
        }
        // SAFETY: this function has had this signature since macOS 10.5. It is not in the headers, but everybody uses it.
        let function: GetWindow = unsafe { std::mem::transmute(function) };
        let mut id = 0;
        // SAFETY: a valid element, and a valid place for the number.
        let error = unsafe { function(&raw const *self.0, &raw mut id) };
        (error == AXError::Success && id != 0).then_some(u64::from(id))
    }
}

impl Value {
    pub(super) fn into_text(self) -> Option<String> {
        match self {
            Self::Text(text) | Self::Url(text) => Some(text),
            Self::Number(number) => Some(number.to_string()),
            Self::Switch(is_on) => Some(u8::from(is_on).to_string()),
            _ => None,
        }
    }
}

pub(super) fn frame(position: Option<Value>, size: Option<Value>) -> Option<Rect> {
    let (Some(Value::Point(at)), Some(Value::Size(size))) = (position, size) else { return None };
    Rect::read(at.x, at.y, size.width, size.height)
}
