//! Running applications, and the windows as the window server knows them.

#![allow(unsafe_code, reason = "the list of windows comes from a C library")]

use std::path::Path;
use std::time::{Duration, Instant};

use block2::RcBlock;
use kw_app::computer::Installed;
use kw_core::computer::{App, Code, Point, Rect, Refusal};
use objc2::rc::Retained;
use objc2_app_kit::{NSApplicationActivationPolicy, NSRunningApplication, NSWorkspace, NSWorkspaceOpenConfiguration};
use objc2_core_foundation::{
    CFArray, CFDictionary, CFNumber, CFRetained, CFRunLoop, CFString, CFType, kCFRunLoopDefaultMode,
};
use objc2_core_graphics::{kCGWindowAlpha, kCGWindowBounds, kCGWindowLayer, kCGWindowNumber, kCGWindowOwnerPID};
use objc2_foundation::{NSBundle, NSError, NSString, NSURL};

const LONGEST_LAUNCH: Duration = Duration::from_secs(30);
const FOLDERS: &[&str] =
    &["/Applications", "/Applications/Utilities", "/System/Applications", "/System/Applications/Utilities"];

/// Lets macOS tell this process what has changed, such as which applications run. Without it the lists stay old.
pub(super) fn catch_up() {
    // SAFETY: a constant of the library.
    let mode = unsafe { kCFRunLoopDefaultMode };
    // Everything that waits is handled, which is little.
    while CFRunLoop::run_in_mode(mode, 0.0, true).0 == 4 {}
}

fn describe(app: &NSRunningApplication) -> Option<App> {
    let pid = u32::try_from(app.processIdentifier()).ok()?;
    let name = app.localizedName().map(|name| name.to_string()).filter(|name| !name.is_empty())?;
    let is_accessory = app.activationPolicy() == NSApplicationActivationPolicy::Accessory;
    let id = app.bundleIdentifier().map(|id| id.to_string());
    Some(App { name, id, pid, is_accessory, is_in_front: app.isActive() })
}

/// Usual applications, and those without an icon in the Dock while they show a window.
pub(super) fn running() -> Vec<App> {
    catch_up();
    let shown = on_screen();
    let has_window = |pid: u32| shown.iter().any(|window| window.pid == pid && window.layer == 0);
    let is_wanted = |app: &NSRunningApplication| match app.activationPolicy() {
        NSApplicationActivationPolicy::Regular => true,
        NSApplicationActivationPolicy::Accessory => u32::try_from(app.processIdentifier()).is_ok_and(has_window),
        _ => false,
    };
    let running = NSWorkspace::sharedWorkspace().runningApplications();
    let mut apps: Vec<_> = running.iter().filter(|app| is_wanted(app)).filter_map(|app| describe(&app)).collect();
    apps.sort_by_key(|app| (!app.is_in_front, app.name.to_lowercase(), app.pid));
    apps
}

pub(super) fn in_front() -> Option<u32> {
    catch_up();
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    u32::try_from(app.processIdentifier()).ok()
}

pub(super) fn application(pid: u32) -> Option<Retained<NSRunningApplication>> {
    NSRunningApplication::runningApplicationWithProcessIdentifier(pid.cast_signed())
}

/// A path, a bundle identifier, or a name.
fn place_of(app: &str) -> Option<Retained<NSURL>> {
    let at = |path: &Path| path.to_str().map(|path| NSURL::fileURLWithPath(&NSString::from_str(path)));
    if app.starts_with('/') {
        return at(Path::new(app)).filter(|_| app.ends_with(".app") && Path::new(app).is_dir());
    }
    let known = NSWorkspace::sharedWorkspace().URLForApplicationWithBundleIdentifier(&NSString::from_str(app));
    if known.is_some() || app.contains('/') {
        return known;
    }
    let own = std::env::home_dir().map(|home| home.join("Applications"));
    let mut folders = own.into_iter().chain(FOLDERS.iter().map(Into::into));
    folders
        .find_map(|folder| Some(folder.join(format!("{app}.app"))).filter(|path| path.is_dir()))
        .and_then(|path| at(&path))
}

/// Its own identifier, whatever the folder is called.
pub(super) fn installed(app: &str) -> Option<Installed> {
    let place = place_of(app)?;
    let id = NSBundle::bundleWithURL(&place).and_then(|bundle| bundle.bundleIdentifier()).map(|id| id.to_string());
    let name = place.path().and_then(|path| Some(Path::new(&path.to_string()).file_stem()?.to_str()?.to_owned()));
    Some(Installed { name: name.unwrap_or_else(|| app.to_owned()), id })
}

pub(super) fn launch(app: &str, activate: bool) -> Result<App, Refusal> {
    let place =
        place_of(app).ok_or_else(|| Refusal::new(Code::AppNotFound, format!("no application `{app}` is installed")))?;
    let how = NSWorkspaceOpenConfiguration::configuration();
    how.setActivates(activate);
    how.setAddsToRecentItems(false);
    let (tell, told) = std::sync::mpsc::channel();
    let done = RcBlock::new(move |app: *mut NSRunningApplication, error: *mut NSError| {
        // SAFETY: both are valid for the time of the call, or null.
        let (app, error) = unsafe { (app.as_ref(), error.as_ref()) };
        let pid = app.map(NSRunningApplication::processIdentifier);
        // Nobody listens any more when it took too long.
        let _ = tell.send(pid.ok_or_else(|| error.map(|error| error.localizedDescription().to_string())));
    });
    NSWorkspace::sharedWorkspace().openApplicationAtURL_configuration_completionHandler(&place, &how, Some(&done));
    let until = Instant::now() + LONGEST_LAUNCH;
    let failed = |why: &str| Refusal::new(Code::AppLaunchFailed, format!("macOS did not start `{app}`: {why}"));
    let pid = loop {
        catch_up();
        match told.recv_timeout(Duration::from_millis(50)) {
            Ok(Ok(pid)) => break u32::try_from(pid).map_err(|_| failed("it has ended"))?,
            Ok(Err(why)) => return Err(failed(&why.unwrap_or_default())),
            Err(_) if Instant::now() >= until => return Err(failed("it took too long")),
            Err(_) => {}
        }
    };
    loop {
        catch_up();
        let new = application(pid).filter(|app| !app.isTerminated()).ok_or_else(|| failed("it has ended"))?;
        if new.isFinishedLaunching() || Instant::now() >= until {
            return describe(&new).ok_or_else(|| failed("it has no name"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A window that can be seen now.
pub(super) struct Shown {
    pub(super) id: u64,
    pub(super) pid: u32,
    /// Usual windows are at 0, and those above lie over them.
    pub(super) layer: i64,
    pub(super) frame: Rect,
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> *const CFArray;
}

/// The front one first, with menus and other things that lie over the usual windows.
pub(super) fn on_screen() -> Vec<Shown> {
    /// `kCGWindowListOptionOnScreenOnly` and `kCGWindowListExcludeDesktopElements`.
    const SHOWN: u32 = 1 | 16;
    // SAFETY: the function takes any option and gives us its reference, or null without a screen.
    let list = unsafe { super::ax::owned(CGWindowListCopyWindowInfo(SHOWN, 0)) };
    let Some(list) = list else { return Vec::new() };
    // SAFETY: the documentation promises a list of dictionaries with strings as keys.
    let list = unsafe { CFRetained::cast_unchecked::<CFArray<CFDictionary<CFString, CFType>>>(list) };
    let read = |window: CFRetained<CFDictionary<CFString, CFType>>| {
        // SAFETY: constants of the library.
        let [id, pid, layer, alpha, bounds] =
            unsafe { [kCGWindowNumber, kCGWindowOwnerPID, kCGWindowLayer, kCGWindowAlpha, kCGWindowBounds] };
        let number = |key: &CFString| window.get(key)?.downcast_ref::<CFNumber>()?.as_i64();
        let is_clear = window.get(alpha)?.downcast_ref::<CFNumber>()?.as_f64()? <= 0.01;
        let bounds = window.get(bounds)?.downcast::<CFDictionary>().ok()?;
        // SAFETY: the documentation promises a rectangle as a dictionary with strings as keys.
        let bounds = unsafe { CFRetained::cast_unchecked::<CFDictionary<CFString, CFType>>(bounds) };
        let side =
            |key: &'static str| bounds.get(&CFString::from_static_str(key))?.downcast_ref::<CFNumber>()?.as_f64();
        let frame = Rect::read(side("X")?, side("Y")?, side("Width")?, side("Height")?)?;
        let layer = number(layer)?;
        let (id, pid) = (u64::try_from(number(id)?).ok()?, u32::try_from(number(pid)?).ok()?);
        (layer >= 0 && !is_clear).then_some(Shown { id, pid, layer, frame })
    };
    list.iter().filter_map(read).collect()
}

/// The first one that can be seen there.
pub(super) fn window_at(point: Point) -> Option<Shown> {
    on_screen().into_iter().find(|window| window.frame.contains(point))
}
