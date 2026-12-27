//! Measures the window against a real daemon, in a temporary home and without a screen.
//!
//! `cargo build --release -p kw && cargo run --release -p kw-gui --example measure`

#![allow(clippy::unwrap_used, clippy::print_stdout, reason = "a tool for developers")]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{AnyWindowHandle, AppContext, Entity, HeadlessAppContext, Keystroke, Modifiers, px, size};
use gpui_component::Root;
use kw_app::api::{NewSession, Reply, Request};
use kw_core::id::SessionId;
use kw_core::languages::Tool;
use kw_gui::ghostty::Settings;
use kw_gui::languages::{Hear, NotStarted, Starter};
use kw_gui::link::{Backend, Daemon};
use kw_gui::shell::Shell;
use kw_gui::shortcuts;
use kw_gui::store::{Connection, Store};
use kw_ipc::Endpoint;
use kw_lsp::Client;

const TERMINALS: usize = 20;
/// More of them show whether memory keeps growing: `measure 40`.
const ROUNDS: usize = 5;

/// On macOS the event loop of an application frees what the system has made for one turn. Here it is up to us.
#[cfg(target_os = "macos")]
fn in_a_turn<T>(does: impl FnOnce() -> T) -> T {
    objc2::rc::autoreleasepool(|_| does())
}

#[cfg(not(target_os = "macos"))]
fn in_a_turn<T>(does: impl FnOnce() -> T) -> T {
    does()
}

/// No language servers: they would be measured as well.
struct NoTools;

impl Starter for NoTools {
    fn start(&self, _: &'static Tool, _: &Path, _: Hear) -> Result<Client, NotStarted> {
        Err(NotStarted::NotInstalled)
    }
}

struct Bench {
    cx: HeadlessAppContext,
    window: AnyWindowHandle,
    store: Entity<Store>,
    daemon: Arc<Daemon>,
    folder: PathBuf,
    /// The longest time the window could not answer a key.
    slowest: Duration,
    turns: Vec<Duration>,
}

/// Memory in MiB that nobody else has: on macOS also what was compressed, which the resident size leaves out.
fn memory(pid: u32) -> f64 {
    let pid = pid.to_string();
    let (program, args) =
        if cfg!(target_os = "macos") { ("footprint", ["-f", "bytes", &pid]) } else { ("ps", ["-orss=", "-p", &pid]) };
    let out = String::from_utf8(Command::new(program).args(args).output().unwrap().stdout).unwrap();
    let told = out.lines().find_map(|line| line.trim().strip_prefix("phys_footprint: ")?.split(' ').next());
    let number = |text: &str| text.trim().parse::<f64>().unwrap_or(0.0) / 1024.0;
    told.map_or_else(|| number(&out), |bytes| number(bytes) / 1024.0)
}

/// Seconds of the processor used so far.
fn work(pid: u32) -> f64 {
    let out = Command::new("ps").args(["-o", "time=", "-p", &pid.to_string()]).output().unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    text.trim().split(':').fold(0.0, |sum, part| sum * 60.0 + part.parse::<f64>().unwrap_or(0.0))
}

impl Bench {
    fn open(folder: &Path) -> Self {
        let program = std::env::current_exe().unwrap().parent().unwrap().parent().unwrap().join("kw");
        assert!(program.exists(), "build it first: cargo build --release -p kw");
        let daemon = Arc::new(Daemon { endpoint: Endpoint::new(folder.join("kw")), program });
        #[cfg(target_os = "macos")]
        let text = gpui_platform_apple::AppleTextSystem::new();
        #[cfg(not(target_os = "macos"))]
        let text = gpui_renderer_wgpu::CosmicTextSystem::new("DejaVu Sans");
        let renderer = gpui_platform::current_headless_renderer;
        let mut cx = HeadlessAppContext::with_platform(Arc::new(text), Arc::new(()), renderer);
        let (backend, mut store) = (daemon.clone(), None);
        let window = cx.open_window(size(px(1600.0), px(1000.0)), |window, cx| {
            gpui_component::init(cx);
            shortcuts::install(cx);
            let own = cx.new(|cx| Store::new(backend, cx));
            store = Some(own.clone());
            let shell = cx.new(|cx| Shell::new(own, Settings::default(), Arc::new(NoTools), window, cx));
            cx.new(|cx| Root::new(shell, window, cx))
        });
        let (window, store) = (window.unwrap().into(), store.unwrap());
        Self { cx, window, store, daemon, folder: folder.to_owned(), slowest: Duration::ZERO, turns: Vec::new() }
    }

    /// Lets the window work until something is so.
    fn until(&mut self, what: &str, mut is_so: impl FnMut(&mut Self) -> bool) -> Duration {
        let started = Instant::now();
        while !is_so(self) {
            let turn = Instant::now();
            in_a_turn(|| self.cx.run_until_parked());
            let took = turn.elapsed();
            self.slowest = self.slowest.max(took);
            // Turns without work say nothing.
            if took > Duration::from_micros(200) {
                self.turns.push(took);
            }
            assert!(started.elapsed() < Duration::from_secs(120), "never: {what}");
            std::thread::sleep(Duration::from_micros(500));
        }
        started.elapsed()
    }

    fn ask(&self, request: Request) -> Reply {
        self.daemon.request(request).unwrap()
    }

    fn terminal(&self, command: &str) -> SessionId {
        let command = ["sh", "-c", command].map(str::to_owned).to_vec();
        let new = NewSession {
            dir: Some(self.folder.join("app/packages/web")),
            workspace: None,
            command,
            name: None,
            size: None,
        };
        let Reply::Session(session) = self.ask(Request::CreateSession(new)) else { panic!("no terminal") };
        session.id
    }

    fn has_ended(&self, session: &SessionId) -> bool {
        self.store.read_with(&self.cx, |store, _| {
            store.state.sessions.iter().any(|known| known.id == *session && !known.is_running())
        })
    }

    fn count(&self) -> usize {
        self.store.read_with(&self.cx, |store, _| store.state.sessions.len())
    }

    fn show_tab(&mut self, nth: usize) {
        let is_mac = cfg!(target_os = "macos");
        let modifiers = Modifiers { control: is_mac, alt: !is_mac, ..Modifiers::default() };
        let keystroke = Keystroke { key: nth.to_string(), modifiers, ..Keystroke::default() };
        self.cx.update_window(self.window, |_, window, cx| window.dispatch_keystroke(keystroke, cx)).unwrap();
    }

    fn report(&mut self, what: &str) {
        self.turns.sort();
        let at = |part: usize| self.turns.get(self.turns.len() * part / 100).copied().unwrap_or_default();
        println!(
            "{what}: {} turns, half below {:?}, 99% below {:?}, longest {:?}",
            self.turns.len(),
            at(50),
            at(99),
            self.slowest
        );
        (self.turns, self.slowest) = (Vec::new(), Duration::ZERO);
    }
}

fn repository(folder: &Path) {
    let app = folder.join("app");
    std::fs::create_dir_all(app.join("packages/web")).unwrap();
    let git = |args: &[&str]| {
        let mut command = Command::new("git");
        command.current_dir(&app).args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"]).args(args);
        command.env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_SYSTEM", "/dev/null").env("HOME", folder);
        assert!(command.status().unwrap().success());
    };
    git(&["init", "-q"]);
    git(&["commit", "-q", "--allow-empty", "-m", "first"]);
}

fn main() {
    let folder = tempfile::tempdir().unwrap();
    let folder = folder.path().canonicalize().unwrap();
    repository(&folder);
    // Lines like those of a build, 64 MiB.
    let line =
        "\u{1b}[32m   Compiling\u{1b}[0m killerwhale v0.1.0 (/code/killerwhale/crates/kw-gui) with some more text\r\n";
    std::fs::write(folder.join("big.txt"), line.repeat(64 * 1024 * 1024 / line.len())).unwrap();

    let started = Instant::now();
    let mut bench = Bench::open(&folder);
    bench.until("the daemon", |b| b.store.read_with(&b.cx, |s, _| s.is_ready() && s.connection == Connection::Live));
    println!("daemon started and window ready: {:?}", started.elapsed());
    let Reply::Pong { pid: daemon, .. } = bench.ask(Request::Ping) else { panic!("no answer") };
    let own = std::process::id();
    bench.ask(Request::AddProject { path: folder.join("app"), as_folder: false, group: None });
    bench.until("the project", |b| b.store.read_with(&b.cx, |s, _| s.selected().is_some()));
    println!("empty: window {:.0} MiB, daemon {:.0} MiB", memory(own), memory(daemon));
    bench.report("opening");

    let (before, before_daemon) = (work(own), work(daemon));
    let flood = bench.terminal(&format!("sleep 1; cat {}", folder.join("big.txt").display()));
    let took = bench.until("the flood", |b| b.has_ended(&flood)) - Duration::from_secs(1);
    println!(
        "64 MiB of output in {took:?}: processor window {:.1} s, daemon {:.1} s; window {:.0} MiB, daemon {:.0} MiB",
        work(own) - before,
        work(daemon) - before_daemon,
        memory(own),
        memory(daemon)
    );
    bench.report("flood");
    bench.ask(Request::ForgetSession { session: flood });
    bench.until("no terminal", |b| b.count() == 0);

    let rounds = std::env::args().nth(1).map_or(ROUNDS, |number| number.parse().unwrap());
    for round in 1..=rounds {
        let lines = folder.join("big.txt");
        let command = format!("head -n 12000 {}; exec sleep 600", lines.display());
        let all: Vec<_> = (0..TERMINALS).map(|_| bench.terminal(&command)).collect();
        bench.until("all terminals", |b| b.count() == TERMINALS);
        for nth in 1..=9 {
            bench.show_tab(nth);
            let shown = Instant::now();
            bench.until("a moment", |_| shown.elapsed() > Duration::from_millis(150));
        }
        let (full, full_daemon) = (memory(own), memory(daemon));
        for session in all {
            bench.ask(Request::CloseSession { session, force: true });
        }
        bench.until("the end of all", |b| b.count() == 0);
        println!(
            "round {round}, {TERMINALS} terminals with full history: window {full:.0} MiB, daemon {full_daemon:.0} MiB; \
             closed: window {:.0} MiB, daemon {:.0} MiB",
            memory(own),
            memory(daemon)
        );
    }
    bench.report("rounds");

    let quiet = bench.terminal("exec sleep 600");
    bench.until("one terminal", |b| b.count() == 1);
    let (before, before_daemon, started) = (work(own), work(daemon), Instant::now());
    bench.until("ten seconds", |_| started.elapsed() > Duration::from_secs(10));
    println!(
        "10 s with nothing to do: daemon {:.2} s of the processor (window {:.2} s, most of it this loop)",
        work(daemon) - before_daemon,
        work(own) - before
    );
    bench.ask(Request::CloseSession { session: quiet, force: true });
    let _ = Command::new(&bench.daemon.program)
        .args(["daemon", "stop", "--force"])
        .env("KILLERWHALE_HOME", folder.join("kw"))
        .status();
}
