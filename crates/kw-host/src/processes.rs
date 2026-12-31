//! The running processes.

#![cfg_attr(
    target_os = "macos",
    allow(unsafe_code, reason = "macOS tells the folder, start, and arguments of a process only through C functions")
)]

#[cfg(target_os = "macos")]
use std::collections::{HashMap, HashSet};
use std::io::{Error, Result};
use std::path::PathBuf;
#[cfg(target_os = "macos")]
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use kw_app::ports::{Process, Processes, TerminalUse};

pub struct SystemProcesses;

#[cfg(target_os = "linux")]
fn parent(pid: u32) -> Option<u32> {
    stat(pid)?.1.get(1)?.parse().ok()
}

#[cfg(target_os = "macos")]
fn parent(pid: u32) -> Option<u32> {
    about(pid).ok().flatten().map(|info| info.pbsi_ppid)
}

/// Both are 0 for a part of the Linux kernel, and for a program that came from outside our container. `rustix` takes that for
/// impossible, and panics.
#[cfg(target_os = "linux")]
fn group_and_session(pid: u32) -> Option<(u32, u32)> {
    let (_, fields) = stat(pid)?;
    Some((fields.get(2)?.parse().ok()?, fields.get(3)?.parse().ok()?))
}

#[cfg(target_os = "macos")]
fn group_and_session(pid: u32) -> Option<(u32, u32)> {
    let pid = rustix::process::Pid::from_raw(i32::try_from(pid).ok()?)?;
    let number = |pid: rustix::process::Pid| u32::try_from(pid.as_raw_nonzero().get()).ok();
    let (group, session) = (rustix::process::getpgid(Some(pid)).ok()?, rustix::process::getsid(Some(pid)).ok()?);
    Some((number(group)?, number(session)?))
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
        Some(group_and_session(pid)?.1)
    }

    fn group_of(&self, pid: u32) -> Option<u32> {
        Some(group_and_session(pid)?.0)
    }

    fn parent_of(&self, pid: u32) -> Option<u32> {
        parent(pid)
    }

    fn started(&self, pid: u32) -> Option<u64> {
        started(pid)
    }

    fn began(&self, pid: u32) -> Option<SystemTime> {
        began(pid)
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

/// What macOS tells instead of the terminal of a program that has none.
#[cfg(target_os = "macos")]
const NO_DEVICE: u32 = u32::MAX;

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
    if let Some(info) = details(pid) {
        if info.e_tdev == NO_DEVICE {
            return None;
        }
        if let Some(path) = device_path(info.e_tdev) {
            return Some((info.pbi_pgid, info.e_tpgid, path));
        }
    }
    // A program that has ended cannot be in `ps` any more, and starting it for every question would only cost time.
    if matches!(about(pid), Ok(None)) {
        return None;
    }
    let mut ps = std::process::Command::new("/bin/ps");
    ps.args(["-o", "pgid=,tpgid=,tty=", "-p", &pid.to_string()]).env_clear();
    let output = output_of(&mut ps, std::time::Duration::from_secs(5)).ok()?;
    let output = String::from_utf8_lossy(&output);
    let mut words = output.split_whitespace();
    let (group, foreground) = (words.next()?.parse().ok()?, words.next()?.parse().ok()?);
    let name = words.next().filter(|name| !name.contains('?'))?;
    Some((group, foreground, std::path::Path::new("/dev").join(name)))
}

/// The `/dev` path of a character device, remembered after a look because it changes no more.
#[cfg(target_os = "macos")]
fn device_path(device: u32) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;

    static PATHS: LazyLock<Mutex<HashMap<u32, PathBuf>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
    if let Some(known) = PATHS.lock().unwrap_or_else(PoisonError::into_inner).get(&device) {
        return Some(known.clone());
    }
    let found = std::fs::read_dir("/dev").ok().and_then(|entries| {
        entries.filter_map(|entry| entry.ok()).find_map(|entry| {
            let path = entry.path();
            let metadata = path.metadata().ok()?;
            (metadata.rdev() == u64::from(device)).then_some(path)
        })
    })?;
    PATHS.lock().unwrap_or_else(PoisonError::into_inner).insert(device, found.clone());
    Some(found)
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
fn began(pid: u32) -> Option<SystemTime> {
    let since_start = started(pid)? as f64 / rustix::param::clock_ticks_per_second() as f64;
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).ok()?;
    let boottime = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
    let uptime = boottime.tv_sec as f64 + boottime.tv_nsec as f64 / 1_000_000_000.0;
    if since_start <= uptime
        && let Ok(age) = Duration::try_from_secs_f64(uptime - since_start)
        && let Some(elapsed) = now.checked_sub(age)
        && let Some(began) = SystemTime::UNIX_EPOCH.checked_add(elapsed)
    {
        return Some(began);
    }
    let computer = std::fs::read_to_string("/proc/stat").ok()?;
    let booted: u64 = computer.lines().find_map(|line| line.strip_prefix("btime "))?.trim().parse().ok()?;
    let after = Duration::try_from_secs_f64(since_start).ok()?;
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_secs(booted) + after)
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

/// `ps` tells the same, but needs a tenth of a second of the processor where many programs run, and this is asked every two
/// seconds.
#[cfg(target_os = "macos")]
fn list() -> Result<Vec<Process>> {
    let mut buffer = vec![0; ARGUMENTS_MAX];
    let (mut all, mut secret) = (Vec::new(), Vec::new());
    let own = rustix::process::geteuid().as_raw();
    for pid in pids()? {
        let Some(info) = about(pid)? else { continue };
        let interactive = info.pbsi_flags & CONTROLT != 0 && !has_lost_terminal(pid);
        let arguments = arguments(pid, &mut buffer).unwrap_or_else(|| {
            let program = program_of(pid, &info);
            if info.pbsi_uid == own {
                return vec![changing(&program)];
            }
            if interactive {
                let of = Foreign { pid, parent: info.pbsi_ppid, group: info.pbsi_pgid, program: program.clone() };
                secret.push((all.len(), of));
            }
            vec![program]
        });
        all.push(Process { pid, parent: info.pbsi_ppid, interactive, arguments });
    }
    let mut known = FOREIGN.lock().unwrap_or_else(PoisonError::into_inner);
    known.follow(secret.iter().map(|(_, foreign)| foreign), printed);
    for (index, foreign) in &secret {
        // Without an answer the path of the program must do.
        if let (Some(process), Some(arguments)) = (all.get_mut(*index), known.0.get(foreign)) {
            process.arguments.clone_from(arguments);
        }
    }
    Ok(all)
}

/// "Has a controlling terminal", from `sys/proc_info.h`. It stays when that terminal is closed.
#[cfg(target_os = "macos")]
const CONTROLT: u32 = 0x80;

/// A program of another user in a terminal, such as `sudo`. Only `ps`, which has more rights than we do, knows its
/// arguments. When it becomes another program, its path is another one.
#[cfg(target_os = "macos")]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct Foreign {
    pid: u32,
    parent: u32,
    group: u32,
    program: String,
}

/// What `ps` has said about them. It is asked again only after many looks, because a program can become another one that
/// has the same path.
#[cfg(target_os = "macos")]
#[derive(Default)]
struct Known(HashMap<Foreign, Vec<String>>, u32);

/// About a minute for somebody who looks every two seconds.
#[cfg(target_os = "macos")]
const TRUSTED_LOOKS: u32 = 30;

#[cfg(target_os = "macos")]
static FOREIGN: LazyLock<Mutex<Known>> = LazyLock::new(Mutex::default);

#[cfg(target_os = "macos")]
impl Known {
    /// Forgets those that are gone, and asks about new ones.
    fn follow<'a>(
        &mut self,
        now: impl Iterator<Item = &'a Foreign>,
        ask: impl FnOnce(&[u32]) -> Vec<(u32, Vec<String>)>,
    ) {
        self.1 += 1;
        let is_old = self.1 > TRUSTED_LOOKS;
        if is_old {
            self.1 = 1;
        }
        let now: HashSet<_> = now.collect();
        self.0.retain(|foreign, _| now.contains(foreign));
        // What was known stays until there is another answer.
        let new: HashMap<_, _> =
            now.iter().filter(|one| is_old || !self.0.contains_key(**one)).map(|one| (one.pid, *one)).collect();
        if new.is_empty() {
            return;
        }
        let pids: Vec<_> = new.keys().copied().collect();
        let told = ask(&pids).into_iter().filter_map(|(pid, arguments)| Some(((*new.get(&pid)?).clone(), arguments)));
        self.0.extend(told);
    }
}

#[cfg(target_os = "macos")]
fn pids() -> Result<Vec<u32>> {
    let failed = || Error::other("the system lists no processes");
    // SAFETY: Without a buffer nothing is written, and the call only tells how many there are.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    // Some may start in between.
    let mut pids: Vec<libc::c_int> = vec![0; usize::try_from(count).map_err(|_| failed())? + 256];
    let size = libc::c_int::try_from(size_of_val(pids.as_slice())).map_err(Error::other)?;
    // SAFETY: The kernel writes at most `size` bytes to `pids`, which has that size.
    let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(count).map_err(|_| failed())?);
    // The kernel itself has the number 0.
    Ok(pids.into_iter().filter_map(|pid| u32::try_from(pid).ok()).filter(|pid| *pid > 0).collect())
}

/// Also for programs of other users. None when it has ended, also when nobody has asked how. Anything else must not look like that: agents would count as
/// gone, and folders as free.
#[cfg(target_os = "macos")]
fn about(pid: u32) -> Result<Option<libc::proc_bsdshortinfo>> {
    let size = libc::c_int::try_from(size_of::<libc::proc_bsdshortinfo>()).map_err(Error::other)?;
    let pid = libc::c_int::try_from(pid).map_err(Error::other)?;
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdshortinfo>::zeroed();
    // SAFETY: The kernel writes at most `size` bytes to `info`, which has that size. The struct holds only numbers, for
    // which zeros are valid, so it is initialized also after a shorter write.
    let (written, info) = unsafe {
        let written = libc::proc_pidinfo(pid, libc::PROC_PIDT_SHORTBSDINFO, 0, info.as_mut_ptr().cast(), size);
        (written, info.assume_init())
    };
    if written == size {
        return Ok(Some(info));
    }
    let why = Error::last_os_error();
    if why.raw_os_error() == Some(libc::ESRCH) { Ok(None) } else { Err(why) }
}

/// Only for programs of our own user. The others are believed.
#[cfg(target_os = "macos")]
fn has_lost_terminal(pid: u32) -> bool {
    details(pid).is_some_and(|info| info.e_tdev == NO_DEVICE)
}

/// What to call a program of our own user whose arguments cannot be read, because it begins or ends just now. As `ps` does.
#[cfg(target_os = "macos")]
fn changing(program: &str) -> String {
    format!("({})", program.rsplit('/').next().unwrap_or(program))
}

/// The path of the program, or its short name when the system does not tell it.
#[cfg(target_os = "macos")]
fn program_of(pid: u32, info: &libc::proc_bsdshortinfo) -> String {
    const MOST: u32 = libc::PROC_PIDPATHINFO_MAXSIZE.cast_unsigned();
    let mut path = vec![0_u8; MOST as usize];
    let written = libc::c_int::try_from(pid).map_or(0, |pid| {
        // SAFETY: The call writes at most `MOST` bytes to `path`, which has that size.
        unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), MOST) }
    });
    match usize::try_from(written).ok().filter(|length| *length > 0).and_then(|length| path.get(..length)) {
        Some(path) => String::from_utf8_lossy(path).into_owned(),
        None => {
            let name: Vec<u8> = info.pbsi_comm.iter().map(|c| c.cast_unsigned()).take_while(|c| *c != 0).collect();
            String::from_utf8_lossy(&name).into_owned()
        }
    }
}

/// What `ps` prints about these. Nothing when it fails: then it is asked again at the next look.
#[cfg(target_os = "macos")]
fn printed(pids: &[u32]) -> Vec<(u32, Vec<String>)> {
    let pids: Vec<_> = pids.iter().map(u32::to_string).collect();
    let mut ps = std::process::Command::new("/bin/ps");
    // No header, full width.
    ps.args(["-wwo", "pid=,command=", "-p", &pids.join(",")]).env_clear();
    let output = output_of(&mut ps, std::time::Duration::from_secs(5)).unwrap_or_default();
    String::from_utf8_lossy(&output).lines().filter_map(parse).collect()
}

/// `ARG_MAX` of macOS, the most a program can be started with.
#[cfg(target_os = "macos")]
const ARGUMENTS_MAX: usize = 1 << 20;

/// None for programs of other users, and for one that has ended.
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

#[cfg(target_os = "macos")]
fn started(pid: u32) -> Option<u64> {
    details(pid).map(|info| info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
}

#[cfg(target_os = "macos")]
fn began(pid: u32) -> Option<SystemTime> {
    SystemTime::UNIX_EPOCH.checked_add(Duration::from_micros(started(pid)?))
}

/// None for programs of other users.
#[cfg(target_os = "macos")]
fn details(pid: u32) -> Option<libc::proc_bsdinfo> {
    let size = libc::c_int::try_from(size_of::<libc::proc_bsdinfo>()).ok()?;
    let pid = libc::c_int::try_from(pid).ok()?;
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
    // SAFETY: The kernel writes at most `size` bytes to `info`, which has that size. The struct holds only numbers, for
    // which zeros are valid, so it is initialized also after a shorter write.
    let (written, info) = unsafe {
        let written = libc::proc_pidinfo(pid, libc::PROC_PIDTBSDINFO, 0, info.as_mut_ptr().cast(), size);
        (written, info.assume_init())
    };
    (written == size).then_some(info)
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

/// Number and arguments. `ps` joins the arguments with spaces, so one with a space in it cannot be told from two.
#[cfg(target_os = "macos")]
fn parse(line: &str) -> Option<(u32, Vec<String>)> {
    let mut words = line.split_whitespace();
    let pid = words.next()?.parse().ok()?;
    let arguments: Vec<_> = words.map(str::to_owned).collect();
    (!arguments.is_empty()).then_some((pid, arguments))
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
#[allow(clippy::unwrap_used, reason = "helpers of tests")]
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
    fn given_lines_of_ps_when_parsing_then_number_and_words_of_the_command_are_told_apart() {
        // Given
        let lines = ["  311 sudo -E  claude --model a", "4243", "  PID COMMAND"];

        // When
        let parsed = lines.map(parse);

        // Then
        assert_eq!(
            parsed,
            [Some((311, ["sudo", "-E", "claude", "--model", "a"].map(str::to_owned).to_vec())), None, None]
        );
    }

    #[test]
    fn given_program_that_has_ended_but_is_still_there_when_naming_it_then_it_looks_as_in_ps() {
        // Given
        let programs = ["/Applications/Xcode.app/Contents/Developer/usr/bin/xcodebuild", "git"];

        // When
        let names = programs.map(changing);

        // Then
        assert_eq!(names, ["(xcodebuild)", "(git)"]);
    }

    fn foreign(pid: u32, program: &str) -> Foreign {
        Foreign { pid, parent: 1, group: pid, program: program.to_owned() }
    }

    /// Looks at these programs, and returns which ones `ps` was asked about.
    fn asked(known: &mut Known, now: &[Foreign]) -> Vec<u32> {
        let mut asked = Vec::new();
        known.follow(now.iter(), |pids| {
            asked.extend(pids);
            asked.sort_unstable();
            pids.iter().map(|pid| (*pid, vec![format!("arguments of {pid}")])).collect()
        });
        asked
    }

    #[test]
    fn given_programs_of_another_user_when_looking_again_then_only_new_ones_are_asked_about() {
        // Given
        let mut known = Known::default();
        let (login, sudo) = (foreign(7, "/usr/bin/login"), foreign(8, "/usr/bin/sudo"));

        // When
        let first = asked(&mut known, &[login.clone(), sudo.clone()]);
        let same = asked(&mut known, &[login.clone(), sudo]);
        // It has become another program, and the other one has ended.
        let changed = asked(&mut known, &[foreign(8, "/bin/zsh")]);
        let back = asked(&mut known, &[login]);

        // Then
        assert_eq!([first, same, changed, back], [vec![7, 8], vec![], vec![8], vec![7]]);
        assert_eq!(known.0.into_values().collect::<Vec<_>>(), [["arguments of 7"]]);
    }

    #[test]
    fn given_running_programs_when_listing_them_then_ps_knows_the_same_ones() {
        // Given
        let ours = || list().unwrap().into_iter().map(|one| (one.pid, (one.parent, one.interactive))).collect();

        // When
        let looks: [HashMap<_, _>; 4] = [ours(), of_ps(), ours(), of_ps()];

        // Then
        // Only those that ran all the time, because many others come and go.
        assert_eq!(missing([&looks[0], &looks[2]], &looks[1]), Vec::<u32>::new());
        assert_eq!(missing([&looks[1], &looks[3]], &looks[2]), Vec::<u32>::new());
        // This one, whoever has started it, and the first of all.
        assert!(looks[0].contains_key(&std::process::id()) && looks[0].contains_key(&1), "{}", looks[0].len());
    }

    #[test]
    fn given_program_that_ended_when_nobody_has_asked_how_then_it_is_not_listed() {
        // Given
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let pid = rustix::process::Pid::from_child(&child);
        let ended = rustix::process::WaitIdOptions::EXITED | rustix::process::WaitIdOptions::NOWAIT;
        rustix::process::waitid(rustix::process::WaitId::Pid(pid), ended).unwrap();

        // When
        let is_listed = list().unwrap().iter().any(|one| one.pid == child.id());
        child.wait().unwrap();

        // Then
        assert!(!is_listed);
    }

    #[test]
    fn given_program_in_a_terminal_when_the_terminal_is_gone_then_it_is_not_interactive_any_more() {
        // Given
        let mut terminal = std::process::Command::new("/usr/bin/script")
            .args(["-q", "/dev/null", "/bin/sh", "-c", "trap '' HUP; sleep 60 & read -r line"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let shell = eventually(|| child_of(terminal.id()));
        let program = eventually(|| child_of(shell.pid));

        // When
        terminal.kill().unwrap();
        terminal.wait().unwrap();
        let left = eventually(|| list().unwrap().into_iter().find(|one| one.pid == program.pid && one.parent == 1));
        let end = rustix::process::Pid::from_raw(i32::try_from(program.pid).unwrap()).unwrap();
        rustix::process::kill_process(end, rustix::process::Signal::KILL).unwrap();

        // Then
        assert_eq!([shell.interactive, program.interactive, left.interactive], [true, true, false]);
    }

    #[test]
    fn given_program_of_another_user_when_looking_for_long_then_it_is_asked_about_again() {
        // Given
        let mut known = Known::default();
        let login = [foreign(7, "/usr/bin/login")];

        // When
        let looks = [(); 32].map(|()| asked(&mut known, &login).len());
        // `ps` gives no answer this time.
        let silent = [(); 30].map(|()| known.follow(login.iter(), |_| Vec::new())).len();

        // Then
        assert_eq!((looks[0], looks[30], looks.iter().sum::<usize>(), silent), (1, 1, 2, 30));
        assert_eq!(known.0.into_values().collect::<Vec<_>>(), [["arguments of 7"]]);
    }

    fn child_of(parent: u32) -> Option<Process> {
        list().unwrap().into_iter().find(|one| one.parent == parent)
    }

    fn eventually<T>(look: impl Fn() -> Option<T>) -> T {
        let began = std::time::Instant::now();
        loop {
            if let Some(found) = look() {
                return found;
            }
            assert!(began.elapsed() < std::time::Duration::from_secs(20), "it did not happen in time");
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Parent and terminal of every program. `ps` also lists those that have ended.
    fn of_ps() -> HashMap<u32, (u32, bool)> {
        let mut ps = std::process::Command::new("/bin/ps");
        let ps = ps.args(["-Ao", "pid=,ppid=,tty=,stat="]);
        let output = output_of(ps, std::time::Duration::from_secs(60)).unwrap();
        let read = |line: &str| {
            let words: Vec<_> = line.split_whitespace().collect();
            let has_ended = words[3].starts_with('Z');
            (!has_ended).then(|| (words[0].parse().unwrap(), (words[1].parse().unwrap(), words[2] != "??")))
        };
        String::from_utf8_lossy(&output).lines().filter_map(read).collect()
    }

    /// Programs that are the same in both of `around` and not in `between`. Whether one of another user has lost its
    /// terminal cannot be seen.
    fn missing(around: [&HashMap<u32, (u32, bool)>; 2], between: &HashMap<u32, (u32, bool)>) -> Vec<u32> {
        let is_same = |pid: &u32, one: Option<&(u32, bool)>, other: &(u32, bool)| {
            one.is_some_and(|one| one.0 == other.0 && (one.1 == other.1 || details(*pid).is_none()))
        };
        let [first, last] = around;
        let steady = first.iter().filter(|(pid, one)| last.get(pid) == Some(one));
        steady.filter(|(pid, one)| !is_same(pid, between.get(pid), one)).map(|(pid, _)| *pid).collect()
    }
}
