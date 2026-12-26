//! Lets macOS ask the user about this program, and not about the terminal the daemon was started in.

#![allow(unsafe_code, reason = "a process is started with an attribute that only the C library offers")]

use std::ffi::{CString, OsString};
use std::os::unix::ffi::{OsStrExt as _, OsStringExt as _};
use std::ptr::null_mut;

/// Tells the program that it has been started this way.
const MARK: &str = "--on-its-own";

/// Starts this program again in its place, responsible for itself. Returns the arguments when that is done, or when macOS
/// does not offer it: permissions then belong to whoever started us.
pub fn stand_alone() -> Vec<OsString> {
    let mut arguments: Vec<_> = std::env::args_os().skip(1).collect();
    if arguments.first().is_some_and(|first| first == MARK) {
        arguments.remove(0);
        return arguments;
    }
    start_again(&arguments);
    arguments
}

/// Returns only when it did not work.
fn start_again(arguments: &[OsString]) -> Option<()> {
    type Disclaim = unsafe extern "C" fn(*mut libc::posix_spawnattr_t, libc::c_int) -> libc::c_int;
    // SAFETY: looks for a name that ends with a zero among the loaded libraries.
    let function = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"responsibility_spawnattrs_setdisclaim".as_ptr()) };
    if function.is_null() {
        return None;
    }
    // SAFETY: the function has had this signature since macOS 10.14.
    let disclaim: Disclaim = unsafe { std::mem::transmute(function) };
    let text = |bytes: Vec<u8>| CString::new(bytes).ok();
    let program = text(std::env::current_exe().ok()?.as_os_str().as_bytes().to_vec())?;
    let mut words = vec![program.clone(), text(MARK.into())?];
    for argument in arguments {
        words.push(text(argument.clone().into_vec())?);
    }
    let variables =
        std::env::vars_os().filter_map(|(name, value)| text([name.as_bytes(), b"=", value.as_bytes()].concat()));
    let variables: Vec<_> = variables.collect();
    let pointers =
        |list: &[CString]| list.iter().map(|one| one.as_ptr().cast_mut()).chain([null_mut()]).collect::<Vec<_>>();
    let (words_there, variables_there) = (pointers(&words), pointers(&variables));
    let replace = libc::c_short::try_from(libc::POSIX_SPAWN_SETEXEC).ok()?;
    let mut attributes: libc::posix_spawnattr_t = null_mut();
    // SAFETY: the attributes are made before they are used, and all pointers lead to values that live until the end of
    // this function. With this flag the call replaces the process, and returns only after a failure.
    unsafe {
        if libc::posix_spawnattr_init(&raw mut attributes) != 0 {
            return None;
        }
        if libc::posix_spawnattr_setflags(&raw mut attributes, replace) == 0 && disclaim(&raw mut attributes, 1) == 0 {
            let mut pid = 0;
            libc::posix_spawn(
                &raw mut pid,
                program.as_ptr(),
                std::ptr::null(),
                &raw const attributes,
                words_there.as_ptr(),
                variables_there.as_ptr(),
            );
        }
        libc::posix_spawnattr_destroy(&raw mut attributes);
    }
    Some(())
}
