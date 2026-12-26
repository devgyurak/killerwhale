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

/// What the system says about a program. None when it is gone, or has none that has a number here: a part of the Linux
/// kernel, or a program that came from outside our container.
fn number(told: libc::pid_t) -> Option<Pid> {
    if told > 0 { Pid::from_raw(told) } else { None }
}

/// The group and the session of a program. `rustix` takes it for impossible that there is none, and panics.
#[allow(unsafe_code, reason = "only the system calls themselves tell that there is none")]
pub(crate) fn group_and_session(pid: Pid) -> Option<(Pid, Pid)> {
    let pid = pid.as_raw_nonzero().get();
    // SAFETY: Both take a number and give one. No memory is involved, and a program that is gone is only an error.
    let (group, session) = unsafe { (libc::getpgid(pid), libc::getsid(pid)) };
    Some((number(group)?, number(session)?))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::part_of_the_kernel(0, None)]
    #[case::gone(-1, None)]
    #[case::program(7, Some(7))]
    fn given_answer_of_the_system_when_reading_it_then_only_a_number_of_a_program_counts(
        #[case] told: i32,
        #[case] expected: Option<i32>,
    ) {
        // Given
        let answer: libc::pid_t = told;

        // When
        let number = number(answer);

        // Then
        assert_eq!(number.map(|pid| pid.as_raw_nonzero().get()), expected);
    }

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
