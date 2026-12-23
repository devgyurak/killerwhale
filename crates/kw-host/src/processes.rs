//! The running processes.

#![cfg_attr(
    target_os = "macos",
    allow(unsafe_code, reason = "macOS tells the folder, start, and arguments of a process only through C functions")
)]

use std::io::{Error, Result};
use std::path::PathBuf;

use kw_app::ports::{Process, Processes, TerminalUse};
use rustix::process::Pid;

pub struct SystemProcesses;

fn pid_of(pid: u32) -> Option<Pid> {
    Pid::from_raw(i32::try_from(pid).ok()?)
}

impl Processes for SystemProcesses {
    fn list(&self) -> Result<Vec<Process>> {
        let all = list()?;
        // We are running, so an empty list is a failure.
        if all.is_empty() { Err(Error::other("no processes were listed")) } else { Ok(all) }
    }

    fn cwd(&self, pid: u32) -> Option<PathBuf> {
        cwd(pid)
    }

    fn session_of(&self, pid: u32) -> Option<u32> {
        let session = rustix::process::getsid(Some(pid_of(pid)?)).ok()?;
        u32::try_from(session.as_raw_nonzero().get()).ok()
    }

    fn group_of(&self, pid: u32) -> Option<u32> {
        let group = rustix::process::getpgid(Some(pid_of(pid)?)).ok()?;
        u32::try_from(group.as_raw_nonzero().get()).ok()
    }

    fn started(&self, pid: u32) -> Option<u64> {
        started(pid)
    }

    fn terminal_of(&self, pid: u32) -> Option<TerminalUse> {
        use std::os::unix::fs::OpenOptionsExt;

        let (group, foreground, path) = terminal(pid)?;
        // Only to look at its settings. Must not become our terminal, and must not wait for one that is not connected.
        let flags = rustix::fs::OFlags::NOCTTY | rustix::fs::OFlags::NONBLOCK;
        let flags = i32::try_from(flags.bits()).ok()?;
        let file = std::fs::File::options().read(true).custom_flags(flags).open(path).ok()?;
        let settings = rustix::termios::tcgetattr(&file).ok()?;
        let reads_keys = !settings.local_modes.contains(rustix::termios::LocalModes::ICANON);
        Some(TerminalUse { foreground, is_own: group == foreground, reads_keys })
    }
}

/// The arguments of a program, each ended by a zero byte. A program that writes its own title fills up with zeros.
fn split_arguments<'a>(texts: impl Iterator<Item = &'a [u8]>) -> Vec<String> {
    let mut arguments: Vec<_> = texts.map(|text| String::from_utf8_lossy(text).into_owned()).collect();
    while arguments.last().is_some_and(String::is_empty) {
        arguments.pop();
    }
    arguments
}

/// Process group, the one that has the terminal, and the terminal itself.
#[cfg(target_os = "linux")]
fn terminal(pid: u32) -> Option<(u32, u32, PathBuf)> {
    let (_, fields) = stat(pid)?;
    let number: u32 = fields.get(4)?.parse::<i32>().ok()?.cast_unsigned();
    let (major, minor) = ((number >> 8) & 0xfff, (number & 0xff) | ((number >> 12) & 0xfff00));
    let path = match major {
        4 => format!("/dev/tty{minor}"),
        136..=143 => format!("/dev/pts/{}", (major - 136) * 256 + minor),
        _ => return None,
    };
    Some((fields.get(2)?.parse().ok()?, fields.get(5)?.parse().ok()?, path.into()))
}

#[cfg(target_os = "macos")]
fn terminal(pid: u32) -> Option<(u32, u32, PathBuf)> {
    let mut ps = std::process::Command::new("/bin/ps");
    ps.args(["-o", "pgid=,tpgid=,tty=", "-p", &pid.to_string()]).env_clear();
    let output = output_of(&mut ps, std::time::Duration::from_secs(5)).ok()?;
    let output = String::from_utf8_lossy(&output);
    let mut words = output.split_whitespace();
    let (group, foreground) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
    let name = words.next().filter(|name| !name.contains('?'))?;
    Some((group, foreground, std::path::Path::new("/dev").join(name)))
}

/// Name and other fields of `/proc/<pid>/stat`: `pid (name) state parent group session terminal …`. The name may contain
/// any bytes, also parentheses.
#[cfg(target_os = "linux")]
fn stat(pid: u32) -> Option<(String, Vec<String>)> {
    let stat = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let (begin, end) = (stat.iter().position(|b| *b == b'(')?, stat.iter().rposition(|b| *b == b')')?);
    let fields = String::from_utf8_lossy(stat.get(end + 1..)?).split_whitespace().map(str::to_owned).collect();
    Some((String::from_utf8_lossy(stat.get(begin + 1..end)?).into_owned(), fields))
}

#[cfg(target_os = "linux")]
fn started(pid: u32) -> Option<u64> {
    // Field 22 of the file, counted from the number of the process.
    stat(pid)?.1.get(19)?.parse().ok()
}

#[cfg(target_os = "linux")]
fn list() -> Result<Vec<Process>> {
    let read = |pid: u32| {
        let (name, fields) = stat(pid)?;
        if matches!(fields.first()?.as_str(), "Z" | "X") {
            return None;
        }
        let arguments = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let mut arguments = split_arguments(arguments.split(|b| *b == 0));
        if arguments.is_empty() {
            arguments.push(format!("[{name}]"));
        }
        Some(Process { pid, parent: fields.get(1)?.parse().ok()?, interactive: fields.get(4)? != "0", arguments })
    };
    let entries = std::fs::read_dir("/proc")?.flatten();
    Ok(entries.filter_map(|entry| read(entry.file_name().to_str()?.parse().ok()?)).collect())
}

#[cfg(target_os = "linux")]
fn cwd(pid: u32) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;

    let link = PathBuf::from(format!("/proc/{pid}/cwd"));
    let folder = std::fs::read_link(&link).ok()?;
    // Linux adds this to the name of a deleted folder. One that is there may have such a name, too.
    let identity = |path: &std::path::Path| std::fs::metadata(path).ok().map(|meta| (meta.dev(), meta.ino()));
    let is_there = || identity(&link).is_some_and(|own| identity(&folder) == Some(own));
    (!folder.to_string_lossy().ends_with(" (deleted)") || is_there()).then_some(folder)
}

#[cfg(target_os = "macos")]
fn list() -> Result<Vec<Process>> {
    let mut ps = std::process::Command::new("/bin/ps");
    // No header, full width.
    ps.args(["-Awwo", "pid=,ppid=,stat=,tty=,command="]).env_clear();
    let output = output_of(&mut ps, std::time::Duration::from_secs(5))?;
    let mut all: Vec<_> = String::from_utf8_lossy(&output).lines().filter_map(parse).collect();
    let mut buffer = vec![0; ARGUMENTS_MAX];
    for process in &mut all {
        // Of another user, or gone by now. What `ps` printed must do.
        if let Some(arguments) = arguments(process.pid, &mut buffer) {
            process.arguments = arguments;
        }
    }
    Ok(all)
}

/// `ARG_MAX` of macOS, the most a program can be started with.
#[cfg(target_os = "macos")]
const ARGUMENTS_MAX: usize = 1 << 20;

/// `ps` joins the arguments with spaces, so a folder with a space in its name cannot be told from two arguments.
#[cfg(target_os = "macos")]
fn arguments(pid: u32, buffer: &mut [u8]) -> Option<Vec<String>> {
    let mut name = [libc::CTL_KERN, libc::KERN_PROCARGS2, libc::c_int::try_from(pid).ok()?];
    let mut size = buffer.len();
    // SAFETY: `name` has three entries. The kernel writes at most `size` bytes to `buffer`, which has that size, and stores
    // how many it wrote in `size`. Nothing is set, so the last two arguments are empty.
    let failed = unsafe {
        libc::sysctl(name.as_mut_ptr(), 3, buffer.as_mut_ptr().cast(), &raw mut size, std::ptr::null_mut(), 0)
    };
    if failed != 0 {
        return None;
    }
    // The number of arguments, the path of the program, zeros, the arguments, and then the environment.
    let (count, rest) = buffer.get(..size)?.split_first_chunk::<4>()?;
    let rest = rest.get(rest.iter().position(|b| *b == 0)?..)?;
    let rest = rest.get(rest.iter().position(|b| *b != 0)?..)?;
    let count = usize::try_from(i32::from_ne_bytes(*count)).ok()?;
    let arguments = split_arguments(rest.split(|b| *b == 0).take(count));
    (!arguments.is_empty()).then_some(arguments)
}

/// None for programs of other users.
#[cfg(target_os = "macos")]
fn started(pid: u32) -> Option<u64> {
    let size = libc::c_int::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    // SAFETY: The kernel writes at most `size` bytes to `info`, which has that size. The struct holds only numbers, for
    // which zeros are valid, so it is initialized also after a shorter write.
    let (written, info) = unsafe {
        let written = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size);
        (written, info.assume_init())
    };
    (written == size).then_some(info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
}

/// What a program prints that ends in time and succeeds.
#[cfg(target_os = "macos")]
fn output_of(command: &mut std::process::Command, timeout: std::time::Duration) -> Result<Vec<u8>> {
    use std::io::Read;
    use std::process::Stdio;

    let mut child = command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
    let stdout = child.stdout.take();
    let (sender, output) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut read = Vec::new();
        let result = stdout.map_or(Ok(0), |mut pipe| pipe.read_to_end(&mut read));
        // After a timeout nobody waits for it.
        let _ = sender.send(result.map(|_| read));
    });
    let read = output.recv_timeout(timeout);
    if read.is_err() {
        // It may have ended just now. The wait reaps it either way.
        let _ = child.kill();
    }
    let status = child.wait()?;
    let read = read.map_err(|_| Error::from(std::io::ErrorKind::TimedOut))??;
    if status.success() { Ok(read) } else { Err(Error::other(format!("ended with {status}"))) }
}

#[cfg(target_os = "macos")]
fn parse(line: &str) -> Option<Process> {
    fn word<'a>(rest: &mut &'a str) -> Option<&'a str> {
        let (word, after) = rest.trim_start().split_once(' ')?;
        *rest = after;
        Some(word)
    }
    let mut rest = line;
    let (pid, parent) = (word(&mut rest)?.parse().ok()?, word(&mut rest)?.parse().ok()?);
    let (state, terminal) = (word(&mut rest)?, word(&mut rest)?);
    let arguments = rest.split_whitespace().map(str::to_owned).collect();
    let process = Process { pid, parent, interactive: terminal != "??", arguments };
    (!state.starts_with('Z')).then_some(process)
}

#[cfg(target_os = "macos")]
fn cwd(pid: u32) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;

    let size = libc::c_int::try_from(size_of::<libc::proc_vnodepathinfo>()).ok()?;
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::proc_vnodepathinfo>::zeroed();
    // SAFETY: The kernel writes at most `size` bytes to `info`, which has that size. The struct holds only numbers, for
    // which zeros are valid, so it is initialized also after a shorter write.
    let (written, info) = unsafe {
        let written = libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, info.as_mut_ptr().cast(), size);
        (written, info.assume_init())
    };
    let bytes = info.pvi_cdir.vip_path.as_flattened().iter().map(|c| c.cast_unsigned());
    let path: Vec<u8> = bytes.take_while(|c| *c != 0).collect();
    (written == size && !path.is_empty()).then(|| std::ffi::OsString::from_vec(path).into())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn given_program_that_hangs_when_reading_its_output_then_it_is_ended_and_reported() {
        // Given
        let mut hanging = std::process::Command::new("/bin/sleep");
        let started = std::time::Instant::now();

        // When
        let result = output_of(hanging.arg("60"), std::time::Duration::from_millis(50));

        // Then
        assert_eq!(result.map_err(|e| e.kind()), Err(std::io::ErrorKind::TimedOut));
        assert!(started.elapsed() < std::time::Duration::from_secs(30));
    }

    #[test]
    fn given_lines_of_ps_when_parsing_then_columns_and_words_of_the_command_are_told_apart() {
        // Given
        let lines = [
            "    1     0 Ss   ??       /sbin/launchd",
            " 4242   311 S+   ttys003  node /opt/homebrew/bin/pi --model  a b",
            " 4243   311 Z    ttys003  (claude)",
        ];

        // When
        let parsed = lines.map(parse);

        // Then
        let init = Process { pid: 1, parent: 0, interactive: false, arguments: vec!["/sbin/launchd".into()] };
        let arguments = ["node", "/opt/homebrew/bin/pi", "--model", "a", "b"].map(str::to_owned).to_vec();
        assert_eq!(parsed, [Some(init), Some(Process { pid: 4242, parent: 311, interactive: true, arguments }), None]);
    }
}
