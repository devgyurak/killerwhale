//! Throwaway repositories driven by the real git, isolated from the user's configuration.

#![allow(dead_code, reason = "each test binary uses a different subset")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use kw_app::ports::{LiveSessions, Unsaved};
use kw_app::workspaces::{Ports, Workspaces};
use kw_core::id::WorkspaceId;
use kw_core::project::Workspace;
use kw_core::removal::{Known, Working};
use kw_git::SystemGit;
use kw_host::{RandomIds, SystemClock, SystemFiles};
use kw_store::SqliteStore;

const ISOLATED: &[(&str, &str)] = &[
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_SYSTEM", "/dev/null"),
    // Nothing is there, so nothing of the user is read.
    ("HOME", "/dev/null"),
    ("XDG_CONFIG_HOME", "/dev/null"),
    ("GIT_AUTHOR_NAME", "t"),
    ("GIT_AUTHOR_EMAIL", "t@example.invalid"),
    ("GIT_COMMITTER_NAME", "t"),
    ("GIT_COMMITTER_EMAIL", "t@example.invalid"),
];

/// Linux starts no file that somebody has open to write, and a program that another test starts right now would have this one
/// open until it runs. So another process writes it.
pub fn write_program(path: &Path, script: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let write = "printf %s \"$1\" > \"$0\" && exec /bin/chmod 755 \"$0\"";
    let written = Command::new("/bin/sh").args(["-c", write]).arg(path).arg(script).status();
    assert!(written.unwrap().success());
}

pub fn isolated() -> Vec<(String, OsString)> {
    ISOLATED.iter().map(|(k, v)| ((*k).to_owned(), OsString::from(v))).collect()
}

pub fn git_adapter() -> SystemGit {
    SystemGit::with_env(isolated())
}

/// Runs git and returns stdout. Panics on failure.
/// Knows nothing about the settings of who runs the tests.
pub fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    for (key, _) in std::env::vars().filter(|(k, _)| k.starts_with("GIT_")) {
        command.env_remove(key);
    }
    command.current_dir(dir).envs(ISOLATED.iter().copied()).args(args);
    command
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let output = git_command(dir, args).output().unwrap();
    assert!(output.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

pub fn write(path: &Path, content: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// Session count reported to the service, changeable from a test.
pub struct FakeSessions {
    count: Mutex<Known<u32>>,
    /// Runs when the service asks for the count, which it does right after inspecting the worktree.
    then: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Programs outside killerwhale that are found once the worktree was moved aside.
    late: std::sync::atomic::AtomicU32,
}

struct NothingUnsaved;

impl Unsaved for NothingUnsaved {
    fn count_in(&self, _: &WorkspaceId) -> u32 {
        0
    }
}

impl LiveSessions for FakeSessions {
    fn count_in(&self, workspace: &Workspace) -> Known<Working> {
        if let Some(then) = self.then.lock().unwrap().take() {
            then();
        }
        let is_moved = workspace.path.as_path().file_name().unwrap().to_string_lossy().starts_with('.');
        let outside = if is_moved { self.late.load(std::sync::atomic::Ordering::SeqCst) } else { 0 };
        match *self.count.lock().unwrap() {
            Known::Yes(terminals) => Known::Yes(Working { terminals, outside }),
            Known::Unknown => Known::Unknown,
        }
    }
}

pub struct World {
    dir: tempfile::TempDir,
    pub sessions: Arc<FakeSessions>,
}

impl World {
    pub fn new() -> Self {
        let sessions =
            Arc::new(FakeSessions { count: Mutex::new(Known::Yes(0)), then: Mutex::default(), late: 0.into() });
        Self { dir: tempfile::tempdir().unwrap(), sessions }
    }

    pub fn set_sessions(&self, count: Known<u32>) {
        *self.sessions.count.lock().unwrap() = count;
    }

    /// A program that starts in the worktree after the last look at it.
    pub fn start_late(&self) {
        self.sessions.late.store(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Something that happens between looking at a worktree and removing it.
    pub fn after_inspection(&self, then: impl FnOnce() + Send + 'static) {
        *self.sessions.then.lock().unwrap() = Some(Box::new(then));
    }

    pub fn path(&self, relative: &str) -> PathBuf {
        self.dir.path().canonicalize().unwrap().join(relative)
    }

    /// A monorepo with one commit and `packages/web/src`.
    pub fn monorepo(&self, name: &str) -> PathBuf {
        let root = self.path(name);
        write(&root.join("packages/web/src/main.ts"), "one\n");
        write(&root.join(".gitignore"), "node_modules/\ntarget/\n.env\n");
        git(&root, &["init", "-q", "-b", "main"]);
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-qm", "init"]);
        root
    }

    pub fn service(&self) -> Workspaces {
        self.service_with(git_adapter())
    }

    pub fn service_with_write_limit(&self, limit: std::time::Duration) -> Workspaces {
        self.service_with(git_adapter().with_write_limit(limit))
    }

    /// `then` is a shell command that runs once, right after git has listed the worktrees for the first time.
    pub fn service_after_listing(&self, then: &str) -> Workspaces {
        let path = std::env::var("PATH").unwrap();
        let (bin, once) = (self.path("bin"), self.path("once"));
        write(&once, "");
        let script = format!(
            "#!/bin/sh\nPATH='{path}'\ngit \"$@\"\ncode=$?\ncase \"$*\" in *'worktree list'*)\n\
             rm '{}' 2>/dev/null && {{ {then}; }} >/dev/null 2>&1 ;;\nesac\nexit $code\n",
            once.display()
        );
        self.service_with(self.git_from(&bin, &script))
    }

    /// Knows no `git worktree list -z`, as before 2.36, for example on Ubuntu 22.04.
    pub fn old_git(&self) -> SystemGit {
        let path = std::env::var("PATH").unwrap();
        let script = format!(
            "#!/bin/sh\nPATH='{path}'\ncase \"$*\" in *'worktree list'*-z*)\n\
             echo \"error: unknown switch \\`z'\" >&2; exit 129 ;;\nesac\nexec git \"$@\"\n"
        );
        self.git_from(&self.path("old"), &script)
    }

    /// The script takes the place of git.
    fn git_from(&self, bin: &Path, script: &str) -> SystemGit {
        write_program(&bin.join("git"), script);
        let mut env = isolated();
        env.push(("PATH".to_owned(), format!("{}:{}", bin.display(), std::env::var("PATH").unwrap()).into()));
        SystemGit::with_env(env)
    }

    fn service_with(&self, git: SystemGit) -> Workspaces {
        let ports = Ports {
            store: Arc::new(SqliteStore::open(&self.path("state.db")).unwrap()),
            git: Arc::new(git),
            files: Arc::new(SystemFiles),
            clock: Arc::new(SystemClock),
            ids: Arc::new(RandomIds),
            sessions: self.sessions.clone(),
            unsaved: Arc::new(NothingUnsaved),
        };
        Workspaces::open(ports, self.path("worktrees")).unwrap()
    }
}
