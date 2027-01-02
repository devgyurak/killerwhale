//! A temporary home with one monorepo, and the program in it.

#![allow(dead_code, reason = "every test file uses a part of it")]
#![allow(clippy::unwrap_used, clippy::expect_used, reason = "helpers outside #[test] functions are test code too")]

use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use kw_app::api::Caller;
use kw_core::agent::AgentKind;
use kw_ipc::{Client, Endpoint};

pub struct World {
    dir: tempfile::TempDir,
    /// Waits for a line. When this test is killed, which runs no `drop`, it hears the end of it and ends the daemon. Those
    /// that were left behind looked for agents all the time, and slowed down the next run until it was killed, too.
    guard: std::process::Child,
}

const GUARD: &str = r#"read -r line || exec "$0" daemon stop --force"#;

/// Linux starts no file that somebody has open to write, and a program that another test starts right now would have this one
/// open until it runs. So another process writes it.
pub fn write_program(path: &Path, script: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let write = "printf %s \"$1\" > \"$0\" && exec /bin/chmod 755 \"$0\"";
    let written = Command::new("/bin/sh").args(["-c", write]).arg(path).arg(script).status();
    assert!(written.unwrap().success());
}

pub fn isolated(command: &mut Command, home: &Path) {
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home)
        .env("SHELL", "/bin/sh")
        .env("KILLERWHALE_HOME", home.join("kw"))
        // The computer of whoever runs the tests may fall asleep.
        .env("KILLERWHALE_AWAKE_WITH", "cat")
        // Nor may anything of them be in the keychain of that person.
        .env("KILLERWHALE_KEYCHAIN", "none")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null");
}

impl World {
    /// A home with one monorepo in it.
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut guard = Command::new("/bin/sh");
        isolated(&mut guard, dir.path());
        guard.args(["-c", GUARD, env!("CARGO_BIN_EXE_kw")]).current_dir(dir.path()).process_group(0);
        let guard = guard.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let world = Self { dir, guard };
        // The daemon asks agents that run for their limits, and whoever runs the tests may have some.
        for kind in AgentKind::ALL {
            world.tool(kind.program(), "#!/bin/sh\nexit 1\n");
        }
        // Nor may anything ask GitHub with their account.
        world.tool("gh", "#!/bin/sh\nexit 1\n");
        let app = world.path("app/packages/web");
        std::fs::create_dir_all(&app).unwrap();
        std::fs::write(app.join("main.ts"), "one\n").unwrap();
        let commands: [&[&str]; 3] = [
            &["init", "-q", "-b", "main"],
            &["add", "-A"],
            &["-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-qm", "init"],
        ];
        for args in commands {
            let mut git = Command::new("git");
            isolated(&mut git, &world.path(""));
            assert!(git.current_dir(world.path("app")).args(args).status().unwrap().success());
        }
        world
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(relative)
    }

    pub fn git(&self, dir: &str, args: &[&str]) {
        let mut git = Command::new("git");
        isolated(&mut git, &self.path(""));
        assert!(git.current_dir(self.path(dir)).args(args).status().unwrap().success());
    }

    pub fn command(&self, dir: &Path, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_kw"));
        isolated(&mut command, &self.path(""));
        command.current_dir(dir).args(args);
        command
    }

    pub fn run(&self, dir: &str, args: &[&str]) -> Output {
        self.command(&self.path(dir), args).output().unwrap()
    }

    /// Standard output of a command that must succeed.
    pub fn kw(&self, dir: &str, args: &[&str]) -> String {
        let out = self.run(dir, args);
        assert!(out.status.success(), "kw {args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap().trim().to_owned()
    }

    pub fn refusal(&self, dir: &str, args: &[&str]) -> String {
        let out = self.run(dir, args);
        assert!(!out.status.success(), "kw {args:?} succeeded");
        String::from_utf8(out.stderr).unwrap()
    }

    /// Id at the start of the printed line.
    pub fn id(&self, dir: &str, args: &[&str]) -> String {
        self.kw(dir, args).split_whitespace().next().unwrap().to_owned()
    }

    pub fn until_ended(&self, terminal: &str) {
        let until = Instant::now() + Duration::from_secs(60);
        let is_running = || {
            let state: serde_json::Value = serde_json::from_str(&self.kw("", &["--json", "status"])).unwrap();
            let mut sessions = state["sessions"].as_array().unwrap().iter();
            sessions.find(|session| session["id"] == terminal).unwrap()["state"].to_string().contains("running")
        };
        while is_running() {
            assert!(Instant::now() < until, "{terminal} never ended");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    pub fn until_shown(&self, terminal: &str, text: &str) {
        let until = Instant::now() + Duration::from_secs(60);
        loop {
            let shown = self.kw("", &["terminal", "read", terminal]);
            if shown.contains(text) {
                return;
            }
            assert!(Instant::now() < until, "{terminal} never showed {text}, but {shown:?}");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    pub fn client(&self) -> Client {
        Client::connect(&Endpoint::new(self.path("kw")), Caller { session: None, cwd: None }).unwrap()
    }

    /// Starts the daemon as somebody with this shell would.
    pub fn starts_with_shell(&self, shell: &str) {
        let mut first = self.command(&self.path(""), &["status"]);
        assert!(first.env("SHELL", shell).output().unwrap().status.success());
    }

    pub fn daemon_pid(&self) -> i32 {
        let text = self.kw("", &["daemon", "status"]);
        text.rsplit(' ').next().unwrap().parse().unwrap()
    }

    /// A program on the PATH of every login shell.
    pub fn tool(&self, name: &str, script: &str) {
        write_program(&self.path("tools").join(name), script);
        std::fs::write(self.path(".profile"), "PATH=\"$HOME/tools:$PATH\"\n").unwrap();
    }

    /// The same as a function, which is no process that somebody could see for a moment.
    pub fn function(&self, name: &str, body: &str) {
        let profile = self.path(".profile");
        let text = std::fs::read_to_string(&profile).unwrap();
        std::fs::write(profile, format!("{text}{name}() {{ {body}; }}\n")).unwrap();
    }

    pub fn until(&self, what: &str, is_so: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(60);
        while !is_so() {
            assert!(Instant::now() < until, "never: {what}");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// Whoever runs the tests may have agents of their own.
    pub fn until_listed(&self, text: &str) {
        let home = self.path("").display().to_string();
        let is_ours = |line: &str| line.contains(&home) && line.contains(text);
        self.until(text, || self.kw("", &["agent", "list"]).lines().any(is_ours));
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = self.command(&self.path(""), &["daemon", "stop", "--force"]).output();
        let _ = self.guard.stdin.take().map(|mut input| input.write_all(b"done\n"));
        let _ = self.guard.wait();
    }
}
