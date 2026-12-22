//! Numbers of the running processes. Asks the system itself: another program could fail or hang just when a terminal has
//! to end.

use rustix::process::Pid;

/// Empty when they cannot be listed. The caller then goes by what it knows.
#[cfg(target_os = "linux")]
pub(crate) fn all() -> Vec<Pid> {
    let entries = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    entries.filter_map(|entry| Pid::from_raw(entry.file_name().to_str()?.parse().ok()?)).collect()
}

#[cfg(not(target_os = "linux"))]
#[allow(unsafe_code, reason = "the system call that lists processes writes into a buffer of ours")]
pub(crate) fn all() -> Vec<Pid> {
    // Processes that start between two calls must fit as well.
    const SPARE: usize = 256;
    let mut pids: Vec<libc::pid_t> = Vec::new();
    loop {
        let size = i32::try_from(size_of_val(pids.as_slice())).unwrap_or(i32::MAX);
        let buffer = if pids.is_empty() { std::ptr::null_mut() } else { pids.as_mut_ptr().cast() };
        // SAFETY: `buffer` points to `size` writable bytes that live through the call, or is null with a size of 0, which
        // only asks for the number of processes. Every bit pattern is a valid `pid_t`.
        let count = unsafe { libc::proc_listallpids(buffer, size) };
        let Ok(count) = usize::try_from(count) else { return Vec::new() };
        if count == 0 {
            return Vec::new();
        }
        if count < pids.len() {
            pids.truncate(count);
            return pids.into_iter().filter_map(Pid::from_raw).collect();
        }
        pids.resize(count + SPARE, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_running_programs_when_listing_then_this_one_and_the_first_one_are_there() {
        // Given
        let own = rustix::process::getpid();

        // When
        let all = all();

        // Then
        assert!(all.contains(&own) && all.contains(&Pid::INIT), "{all:?}");
    }
}
