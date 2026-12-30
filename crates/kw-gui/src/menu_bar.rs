//! The icon at the right of the menu bar of macOS. GPUI has none.

#![allow(unsafe_code, reason = "AppKit")]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::App;
use kw_core::graph::NodeState;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSCellImagePosition, NSColor, NSFont, NSFontAttributeName, NSForegroundColorAttributeName, NSImage, NSMenu,
    NSMenuItem, NSStatusBar, NSStatusItem, NSVariableStatusItemLength,
};
use objc2_foundation::{NSAttributedString, NSData, NSDictionary, NSObject, NSSize, NSString};

use crate::glance::{Errand, Glance};
use crate::household::{Sign, run_errand};

/// Twice as many points as it is shown with, for sharp screens. macOS gives it the color of the menu bar.
const LOGO: &[u8] = include_bytes!("../../../assets/logo/png/menu-bar-36.png");
const SIDE: f64 = 18.0;

struct Choices {
    /// By the tag of an item. Those of the menu before are still there, because a click can come after it was drawn anew.
    errands: RefCell<BTreeMap<isize, Errand>>,
    chosen: async_channel::Sender<Errand>,
}

define_class!(
    // SAFETY: `NSObject` has no requirements for subclasses, and `Chooser` does not implement `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = Choices]
    struct Chooser;

    impl Chooser {
        #[unsafe(method(choose:))]
        fn choose(&self, item: &NSMenuItem) {
            let Some(errand) = self.ivars().errands.borrow().get(&item.tag()).cloned() else { return };
            // AppKit is in the middle of closing the menu. What the user wants is done after that. It has room for several
            // clicks, and more than that nobody makes before the first is answered.
            let _ = self.ivars().chosen.try_send(errand);
        }
    }
);

impl Chooser {
    fn new(chosen: async_channel::Sender<Errand>, thread: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(thread).set_ivars(Choices { errands: RefCell::default(), chosen });
        // SAFETY: `init` of `NSObject` takes nothing and returns the object.
        unsafe { msg_send![super(this), init] }
    }
}

struct Icon {
    item: Retained<NSStatusItem>,
    menu: Retained<NSMenu>,
    chooser: Retained<Chooser>,
    /// The first tag of the menu as it is now.
    first: Cell<isize>,
    thread: MainThreadMarker,
}

impl Drop for Icon {
    fn drop(&mut self) {
        NSStatusBar::systemStatusBar().removeStatusItem(&self.item);
    }
}

impl Icon {
    fn new(chosen: async_channel::Sender<Errand>, thread: MainThreadMarker) -> Self {
        let item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let menu = NSMenu::new(thread);
        menu.setAutoenablesItems(false);
        item.setMenu(Some(&menu));
        if let Some(button) = item.button(thread)
            && let Some(logo) = NSImage::initWithData(NSImage::alloc(), &NSData::with_bytes(LOGO))
        {
            logo.setSize(NSSize::new(SIDE, SIDE));
            logo.setTemplate(true);
            button.setImage(Some(&logo));
            button.setImagePosition(NSCellImagePosition::ImageLeft);
        }
        Self { item, menu, chooser: Chooser::new(chosen, thread), first: Cell::new(1), thread }
    }

    fn show(&self, glance: &Glance) {
        if let Some(button) = self.item.button(self.thread) {
            // The same marks as in the window.
            let (text, color) = match glance.sign {
                None => (String::new(), NSColor::labelColor()),
                Some((state, count)) => match state {
                    NodeState::NeedsYou => (format!(" \u{25a0} {count}"), NSColor::systemOrangeColor()),
                    NodeState::Working | NodeState::Background => (format!(" \u{25c9} {count}"), NSColor::labelColor()),
                    NodeState::Failed => (format!(" \u{2715} {count}"), NSColor::systemRedColor()),
                    _ => (format!(" \u{25cf} {count}"), NSColor::labelColor()),
                },
            };
            let font = NSFont::menuBarFontOfSize(0.0);
            // SAFETY: constants of AppKit that are there as long as the process.
            let names = unsafe { [NSForegroundColorAttributeName, NSFontAttributeName] };
            let values: [&AnyObject; 2] = [&color, &font];
            let attributes = NSDictionary::from_slices(&names, &values);
            // SAFETY: both attributes have the kind of value that AppKit wants for them.
            let text = unsafe { NSAttributedString::new_with_attributes(&NSString::from_str(&text), &attributes) };
            button.setAttributedTitle(&text);
            button.setToolTip(Some(&NSString::from_str(&glance.summary())));
        }
        self.menu.removeAllItems();
        let mut errands = self.chooser.ivars().errands.borrow_mut();
        let first = self.first.replace(errands.last_key_value().map_or(1, |(tag, _)| tag + 1));
        errands.retain(|tag, _| *tag >= first);
        let mut choice = |text: &str, errand: Errand| {
            let tag = errands.last_key_value().map_or(1, |(tag, _)| tag + 1);
            self.add(text, Some(tag));
            errands.insert(tag, errand);
        };
        let titles = glance.trouble.iter().cloned().chain(glance.parts.is_empty().then(|| glance.summary()));
        for title in titles.take(1) {
            self.add(&title, None);
        }
        for part in &glance.parts {
            self.add(&part.title, None);
            for (text, errand) in &part.rows {
                choice(text, errand.clone());
            }
        }
        self.menu.addItem(&NSMenuItem::separatorItem(self.thread));
        for (text, errand) in [(t!("Open killerwhale"), Errand::Show), (t!("Quit killerwhale"), Errand::Quit)] {
            choice(text, errand);
        }
    }

    /// Without a place among the errands it is only there to be read.
    fn add(&self, text: &str, errand: Option<isize>) {
        let (text, no_key) = (NSString::from_str(text), NSString::new());
        let action = errand.is_some().then(|| sel!(choose:));
        // SAFETY: `choose:` is a method of `Chooser`, which is the target below, and takes the item.
        let item =
            unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(self.thread.alloc(), &text, action, &no_key) };
        item.setEnabled(errand.is_some());
        if let Some(tag) = errand {
            item.setTag(tag);
            // SAFETY: the item does not keep its target alive. `Icon` does, and has the menu for itself.
            unsafe { item.setTarget(Some(&self.chooser)) };
        }
        self.menu.addItem(&item);
    }
}

/// From now on the icon follows what it is told.
pub(crate) fn install(cx: &mut App) {
    let Some(thread) = MainThreadMarker::new() else { return };
    let (chosen, choices) = async_channel::bounded(8);
    cx.spawn(async move |cx| {
        while let Ok(errand) = choices.recv().await {
            cx.update(|cx| run_errand(errand, cx));
        }
    })
    .detach();
    let icon = RefCell::new(None::<Icon>);
    cx.set_global(Sign(Rc::new(move |glance, _| {
        let mut icon = icon.borrow_mut();
        match glance {
            None => *icon = None,
            Some(glance) => icon.get_or_insert_with(|| Icon::new(chosen.clone(), thread)).show(glance),
        }
    })));
}
