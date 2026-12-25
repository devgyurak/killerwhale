//! Numbers of the running processes. Asks the system itself: another program could fail or hang just when a terminal has
//! to end.

use rustix::process::Pid;

/// None when they cannot be listed.
#[cfg(target_os = "linux")]
pub(crate) fn all() -> Option<Vec<Pid>> {
    let entries = std::fs::read_dir("/proc").ok()?.flatten();
    Some(entries.filter_map(|entry| Pid::from_raw(entry.file_name().to_str()?.parse().ok()?)).collect())
}

#[cfg(not(target_os = "linux"))]
#[allow(unsafe_code, reason = "the system call that lists processes writes into a buffer of ours")]
pub(crate) fn all() -> Option<Vec<Pid>> {
    // Processes that start between two calls must fit as well.
    const SPARE: usize = 256;
    let mut pids: Vec<libc::pid_t> = Vec::new();
    loop {
        let size = i32::try_from(size_of_val(pids.as_slice())).unwrap_or(i32::MAX);
        let buffer = if pids.is_empty() { std::ptr::null_mut() } else { pids.as_mut_ptr().cast() };
        // SAFETY: `buffer` points to `size` writable bytes that live through the call, or is null with a size of 0, which
        // only asks for the number of processes. Every bit pattern is a valid `pid_t`.
        let count = unsafe { libc::proc_listallpids(buffer, size) };
        let count = usize::try_from(count).ok().filter(|count| *count > 0)?;
        if count < pids.len() {
            pids.truncate(count);
            return Some(pids.into_iter().filter_map(Pid::from_raw).collect());
        }
        pids.resize(count + SPARE, 0);
    }
}

/// The group and the session of a program. None when it is gone, or has none that has a number here: a part of the Linux
/// kernel, or a program that came from outside our container. `rustix` takes that for impossible, and panics.
#[cfg(target_os = "linux")]
pub(crate) fn group_and_session(pid: Pid) -> Option<(Pid, Pid)> {
    let stat = std::fs::read(format!("/proc/{}/stat", pid.as_raw_nonzero())).ok()?;
    // `pid (name) state parent group session …`. The name may contain any bytes, also parentheses.
    let end = stat.iter().rposition(|byte| *byte == b')')?;
    let rest = String::from_utf8_lossy(stat.get(end + 1..)?);
    let mut numbers = rest.split_whitespace().skip(2).map(|number| Pid::from_raw(number.parse().ok()?));
    Some((numbers.next()??, numbers.next()??))
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn group_and_session(pid: Pid) -> Option<(Pid, Pid)> {
    Some((rustix::process::getpgid(Some(pid)).ok()?, rustix::process::getsid(Some(pid)).ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The kernel of Linux has programs without a session. They are not there in a container, but on every real computer.
    #[test]
    fn given_every_program_when_asking_for_its_group_and_session_then_ours_is_told_and_nothing_breaks() {
        // Given
        let own = rustix::process::getpid();

        // When
        let told: Vec<_> = all().unwrap().into_iter().filter_map(|pid| Some((pid, group_and_session(pid)?))).collect();

        // Then
        let expected = (rustix::process::getpgrp(), rustix::process::getsid(None).unwrap());
        assert!(told.contains(&(own, expected)), "{told:?}");
    }

    #[test]
    fn given_running_programs_when_listing_then_this_one_and_the_first_one_are_there() {
        // Given
        let own = rustix::process::getpid();

        // When
        let all = all().unwrap();

        // Then
        assert!(all.contains(&own) && all.contains(&Pid::INIT), "{all:?}");
    }
}
