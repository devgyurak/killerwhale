//! Tries the macOS side on a window of its own, which lies outside the screen, does not come to the front, and is gone at
//! the end. The picture needs no permission. The elements are only tried where macOS allows accessibility for the
//! terminal this runs in.

#[cfg(target_os = "macos")]
fn main() {
    own::run();
}

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
#[allow(unsafe_code, clippy::unwrap_used, reason = "a program for developers")]
mod own {
    use kw_app::computer::{Desktop as _, Limits};
    use kw_core::computer::tree::Kind;
    use kw_core::computer::{PictureWish, Rect, Window};
    use kw_desktop::System;
    use objc2::rc::Retained;
    use objc2::{MainThreadOnly, define_class, msg_send};
    use objc2_app_kit::{
        NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSButton, NSScreen, NSTextField, NSWindow,
        NSWindowStyleMask,
    };
    use objc2_foundation::{MainThreadMarker, NSPoint, NSRect, NSSize, NSString, ns_string};

    define_class!(
        // SAFETY: NSWindow may be subclassed, and this class has no `Drop`.
        #[unsafe(super(NSWindow))]
        #[thread_kind = MainThreadOnly]
        struct Hidden;

        impl Hidden {
            /// macOS moves windows with a title into the screen otherwise.
            #[unsafe(method(constrainFrameRect:toScreen:))]
            fn constrain(&self, frame: NSRect, _screen: Option<&NSScreen>) -> NSRect {
                frame
            }
        }
    );

    fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    pub fn run() {
        let main = MainThreadMarker::new().unwrap();
        let app = NSApplication::sharedApplication(main);
        app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
        app.finishLaunching();
        let place = rect(-5000.0, -5000.0, 320.0, 200.0);
        // SAFETY: plain values, and the window is not released when it closes.
        let window = unsafe {
            let window = Hidden::alloc(main).set_ivars(());
            let (style, store) = (NSWindowStyleMask::Titled, NSBackingStoreType::Buffered);
            let window: Retained<Hidden> =
                msg_send![super(window), initWithContentRect: place, styleMask: style, backing: store, defer: false];
            window.setReleasedWhenClosed(false);
            window
        };
        window.setTitle(ns_string!("Own window"));
        let content = window.contentView().unwrap();
        let field = NSTextField::textFieldWithString(&NSString::from_str("old text"), main);
        field.setFrame(rect(20.0, 140.0, 200.0, 24.0));
        content.addSubview(&field);
        // SAFETY: a button without a target does nothing but change itself.
        let check = unsafe { NSButton::checkboxWithTitle_target_action(ns_string!("Remember me"), None, None, main) };
        check.setFrame(rect(20.0, 100.0, 200.0, 24.0));
        content.addSubview(&check);
        window.orderBack(None);

        app.updateWindows();

        let (desktop, pid) = (System::default(), std::process::id());
        let front = desktop.app_in_front();
        let file = std::env::args().nth(1).map(std::path::PathBuf::from);
        if let Some(file) = file {
            let frame =
                Rect { x: -5000.0, y: 0.0, width: window.frame().size.width, height: window.frame().size.height };
            let id = u64::try_from(window.windowNumber()).ok();
            let (index, title) = (0, String::new());
            let shown = Window { id, index, title, frame, is_main: true, is_minimized: false, is_off_screen: true };
            println!("picture: {:?}", desktop.picture(&shown, PictureWish::default(), &file));
        }
        match desktop.windows(pid) {
            Ok(windows) => try_elements(&desktop, pid, &windows[0]),
            Err(why) => println!("elements were not tried: {why}"),
        }
        window.close();
        println!("another application stayed in front: {}", desktop.app_in_front() == front && front != Some(pid));
        println!("permissions: {:?}", desktop.permissions());
    }

    fn try_elements(desktop: &System, pid: u32, window: &Window) {
        println!("window: {window:?}");
        let reading = desktop.read(pid, window, None, Limits { nodes: 100, depth: 10 }).unwrap();
        for node in &reading.nodes {
            println!("{}{} {:?} {:?} {:?}", "  ".repeat(node.depth), node.role, node.title, node.value, node.frame);
        }
        let find = |kind| reading.nodes.iter().find(|node| node.kind == kind).unwrap().element;
        let (text, check) = (find(Kind::TextField), find(Kind::CheckBox));
        desktop.set_value(text, "new text").unwrap();
        println!("text now: {:?}", desktop.field_text(text));
        println!("insert: {:?}", desktop.insert_text(text, "typed "));
        println!("text now: {:?}", desktop.field_text(text));
        desktop.press(check).unwrap();
        println!("box now: {:?}", desktop.element(check).unwrap().unwrap().value);
    }
}
