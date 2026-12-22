//! Numbers of the running processes.

use rustix::process::Pid;

/// Empty when they cannot be listed. The caller then goes by what it knows.
#[cfg(target_os = "linux")]
pub(crate) fn all() -> Vec<Pid> {
    let entries = std::fs::read_dir("/proc").into_iter().flatten().flatten();
    entries.filter_map(|entry| Pid::from_raw(entry.file_name().to_str()?.parse().ok()?)).collect()
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn all() -> Vec<Pid> {
    let mut ps = std::process::Command::new("/bin/ps");
    ps.args(["-A", "-o", "pid="]).env_clear().stdin(std::process::Stdio::null());
    let output = ps.output().map(|out| out.stdout).unwrap_or_default();
    String::from_utf8_lossy(&output).lines().filter_map(|line| Pid::from_raw(line.trim().parse().ok()?)).collect()
}
