//! `kw computer`: windows of other applications, for agents.

use std::io::{IsTerminal as _, Read as _};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Args, Subcommand, ValueEnum};
use kw_app::api::{Reply, Request};
use kw_app::computer::{Condition, wait};
use kw_core::computer::{
    Act, Answer, Ask, Button, Code, Delivery, Direction, Doubt, Grant, Look, Outcome, Permission, PictureFormat,
    PictureWish, Pictured, Place, Point, Property, Refusal, State, Target, Verification, Way, Window, WindowChoice,
    plain,
};
use kw_host::SystemClock;
use serde_json::json;

use crate::{App, Result, TIMED_OUT, print};

const GUIDE: &str = include_str!("computer-guide.md");

const MOST_TEXT: u64 = 16 * 1024 * 1024;

#[derive(Args)]
pub struct AppName {
    /// Bundle identifier, name, or pid:<number>.
    #[arg(long)]
    app: String,
}

#[derive(Args)]
pub struct WindowName {
    #[command(flatten)]
    app: AppName,
    /// From list-windows. Without one it is the main window that can be seen.
    #[arg(long, conflicts_with = "window_index")]
    window_id: Option<u64>,
    #[arg(long)]
    window_index: Option<usize>,
}

#[derive(Args)]
pub struct Observe {
    /// Bring the window to the front first. This takes over screen, keyboard and pointer: ask the user before.
    #[arg(long)]
    restore_window: bool,
    #[arg(long)]
    no_screenshot: bool,
    #[arg(long, value_enum, default_value = "png")]
    screenshot_format: Format,
    /// At most so many pixels for each point of the window.
    #[arg(long, value_parser = positive)]
    screenshot_scale: Option<f64>,
    /// In pixels.
    #[arg(long, value_parser = clap::value_parser!(u32).range(1..))]
    screenshot_max_edge: Option<u32>,
    /// Only elements with this in their line, and what is around them.
    #[arg(long)]
    query: Option<String>,
    #[arg(long)]
    max_elements: Option<usize>,
}

#[derive(Args)]
pub struct Acting {
    #[command(flatten)]
    window: WindowName,
    #[command(flatten)]
    observe: Observe,
    /// Show all elements afterwards, and not only what has changed.
    #[arg(long)]
    full_tree: bool,
}

#[derive(Args)]
pub struct At {
    /// From the last get-app-state of this window.
    #[arg(long, conflicts_with_all = ["x", "y"], required_unless_present_all = ["x", "y"])]
    element_index: Option<usize>,
    /// Points from the left edge of the window.
    #[arg(long, requires = "y")]
    x: Option<f64>,
    /// Points from the upper edge of the window.
    #[arg(long, requires = "x")]
    y: Option<f64>,
}

#[derive(Args)]
pub struct Text {
    #[arg(long, allow_hyphen_values = true, required_unless_present = "text_stdin")]
    text: Option<String>,
    /// Read it from standard input, where other programs cannot see it.
    #[arg(long, conflicts_with = "text")]
    text_stdin: bool,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Format {
    Png,
    Jpeg,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Heading {
    Up,
    Down,
    Left,
    Right,
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Allowed {
    Accessibility,
    Screenshots,
}

#[derive(Args)]
pub struct ComputerArgs {
    /// Use the element indexes of this terminal. Usually they are those of your own.
    #[arg(long, global = true, conflicts_with = "worktree")]
    session: Option<String>,
    /// Use the element indexes of this worktree.
    #[arg(long, global = true)]
    worktree: Option<String>,
    #[command(subcommand)]
    command: ComputerCommand,
}

#[derive(Subcommand)]
pub enum ComputerCommand {
    /// How to work with these commands, for agents.
    Guide,
    /// What this desktop lets agents do.
    Capabilities,
    /// What the user has allowed.
    Permissions {
        /// Let the system ask the user for what is missing.
        #[arg(long)]
        request: bool,
        #[arg(long, value_enum)]
        id: Option<Allowed>,
    },
    ListApps,
    /// Start an application, in the background.
    LaunchApp {
        app: String,
        /// Bring it to the front: ask the user before.
        #[arg(long)]
        activate: bool,
    },
    ListWindows {
        #[command(flatten)]
        app: AppName,
    },
    /// Read a window: its elements with their indexes, and a picture.
    GetAppState {
        #[command(flatten)]
        window: WindowName,
        #[command(flatten)]
        observe: Observe,
        /// Only this element and what is in it.
        #[arg(long)]
        element_index: Option<usize>,
    },
    /// Wait until something is there. Exits with 75 when the time is up.
    #[command(group = clap::ArgGroup::new("condition").required(true))]
    Wait {
        #[command(flatten)]
        window: WindowName,
        /// An element has this text.
        #[arg(long, group = "condition")]
        text: Option<String>,
        /// An element has this text and can be used.
        #[arg(long, group = "condition")]
        enabled: Option<String>,
        /// A window has this in its title.
        #[arg(long, group = "condition")]
        window_title: Option<String>,
        /// In milliseconds.
        #[arg(long, default_value = "10000", value_parser = clap::value_parser!(u64).range(1..=120_000))]
        timeout: u64,
    },
    Click {
        #[command(flatten)]
        at: At,
        #[arg(long, default_value = "1", value_parser = clap::value_parser!(u8).range(1..=3))]
        click_count: u8,
        #[arg(long, value_enum, default_value = "left")]
        mouse_button: MouseButton,
        /// Keys held meanwhile, like cmd+shift.
        #[arg(long)]
        modifiers: Option<String>,
        #[command(flatten)]
        acting: Acting,
    },
    /// Do one of the actions that an element lists.
    PerformSecondaryAction {
        #[arg(long)]
        element_index: usize,
        #[arg(long)]
        action: String,
        #[command(flatten)]
        acting: Acting,
    },
    SetValue {
        #[arg(long)]
        element_index: usize,
        #[arg(long, allow_hyphen_values = true, required_unless_present = "value_stdin")]
        value: Option<String>,
        /// Read it from standard input, where other programs cannot see it.
        #[arg(long, conflicts_with = "value")]
        value_stdin: bool,
        #[command(flatten)]
        acting: Acting,
    },
    /// Type into an element, or where the application has its focus.
    TypeText {
        #[command(flatten)]
        text: Text,
        #[arg(long)]
        element_index: Option<usize>,
        #[command(flatten)]
        acting: Acting,
    },
    /// Press one key, like Return.
    PressKey {
        #[arg(long)]
        key: String,
        /// Also one that ends an app or the session. Only when the user has asked for it.
        #[arg(long)]
        allow_system_shortcut: bool,
        #[command(flatten)]
        acting: Acting,
    },
    /// Press a combination, like CmdOrCtrl+S.
    Hotkey {
        #[arg(long)]
        key: String,
        /// Also one that ends an app or the session. Only when the user has asked for it.
        #[arg(long)]
        allow_system_shortcut: bool,
        #[command(flatten)]
        acting: Acting,
    },
    /// Insert a longer text. The clipboard is put back afterwards.
    PasteText {
        #[command(flatten)]
        text: Text,
        #[command(flatten)]
        acting: Acting,
    },
    Scroll {
        #[command(flatten)]
        at: At,
        #[arg(long, value_enum)]
        direction: Heading,
        #[arg(long, default_value = "1", value_parser = positive)]
        pages: f64,
        #[command(flatten)]
        acting: Acting,
    },
    Drag {
        #[arg(long, conflicts_with_all = ["from_x", "from_y"], required_unless_present_all = ["from_x", "from_y"])]
        from_element_index: Option<usize>,
        #[arg(long, requires = "from_y")]
        from_x: Option<f64>,
        #[arg(long, requires = "from_x")]
        from_y: Option<f64>,
        #[arg(long, conflicts_with_all = ["to_x", "to_y"], required_unless_present_all = ["to_x", "to_y"])]
        to_element_index: Option<usize>,
        #[arg(long, requires = "to_y")]
        to_x: Option<f64>,
        #[arg(long, requires = "to_x")]
        to_y: Option<f64>,
        #[command(flatten)]
        acting: Acting,
    },
}

fn positive(text: &str) -> Result<f64, String> {
    let number = text.parse().ok().filter(|number: &f64| number.is_finite() && *number > 0.0);
    number.ok_or_else(|| "must be a number above 0".to_owned())
}

fn place(element: Option<usize>, x: Option<f64>, y: Option<f64>) -> Result<Place> {
    match (element, x, y) {
        (Some(index), ..) => Ok(Place::Element(index)),
        (None, Some(x), Some(y)) => Ok(Place::Point(Point { x, y })),
        _ => Err("name an element or a point".into()),
    }
}

/// The text of an option, or everything from standard input. Nothing is cut off, because every space may be meant.
fn text_of(given: Option<String>, may_be_empty: bool) -> Result<String> {
    if let Some(text) = given {
        return Ok(text);
    }
    let input = std::io::stdin();
    if input.is_terminal() {
        return Err("standard input is a terminal; pipe the text into this command".into());
    }
    let mut bytes = Vec::new();
    input.lock().take(MOST_TEXT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MOST_TEXT {
        return Err("the text is longer than 16 MiB".into());
    }
    if bytes.is_empty() && !may_be_empty {
        return Err("standard input is empty".into());
    }
    String::from_utf8(bytes).map_err(|_| "standard input is not UTF-8 text".into())
}

impl WindowName {
    fn target(&self) -> Target {
        let by_id = self.window_id.map(WindowChoice::Id);
        Target { app: self.app.app.clone(), window: by_id.or(self.window_index.map(WindowChoice::Index)) }
    }
}

impl Observe {
    fn look(&self) -> Look {
        let format = match self.screenshot_format {
            Format::Png => PictureFormat::Png,
            Format::Jpeg => PictureFormat::Jpeg,
        };
        let wish = PictureWish { format, scale: self.screenshot_scale, longest_edge: self.screenshot_max_edge };
        Look {
            element: None,
            query: self.query.clone(),
            most: self.max_elements,
            picture: (!self.no_screenshot).then_some(wish),
            full_tree: false,
            restore: self.restore_window,
        }
    }
}

impl Acting {
    fn ask(&self, act: Act) -> Ask {
        let look = Look { full_tree: self.full_tree, ..self.observe.look() };
        Ask::Act { target: self.window.target(), act, look }
    }
}

impl ComputerCommand {
    /// Everything but waiting, which asks many times.
    fn ask(self) -> Result<Ask> {
        Ok(match self {
            Self::Capabilities => Ask::Capabilities,
            Self::Permissions { request, id } => {
                let only = id.map(|id| match id {
                    Allowed::Accessibility => Permission::Accessibility,
                    Allowed::Screenshots => Permission::Screenshots,
                });
                Ask::Permissions { request, only }
            }
            Self::ListApps => Ask::Apps,
            Self::LaunchApp { app, activate } => Ask::Launch { app, activate },
            Self::ListWindows { app } => Ask::Windows { app: app.app },
            Self::GetAppState { window, observe, element_index } => {
                Ask::State { target: window.target(), look: Look { element: element_index, ..observe.look() } }
            }
            Self::Guide | Self::Wait { .. } => return Err("this is not one question".into()),
            Self::Click { at, click_count, mouse_button, modifiers, acting } => {
                let button = match mouse_button {
                    MouseButton::Left => Button::Left,
                    MouseButton::Right => Button::Right,
                    MouseButton::Middle => Button::Middle,
                };
                let place = place(at.element_index, at.x, at.y)?;
                acting.ask(Act::Click { place, button, count: click_count, modifiers })
            }
            Self::PerformSecondaryAction { element_index: element, action, acting } => {
                acting.ask(Act::Perform { element, action })
            }
            Self::SetValue { element_index: element, value, value_stdin: _, acting } => {
                acting.ask(Act::SetValue { element, value: text_of(value, true)? })
            }
            Self::TypeText { text, element_index: element, acting } => {
                acting.ask(Act::Type { element, text: text_of(text.text, false)? })
            }
            Self::PressKey { key, allow_system_shortcut: allow_system, acting } => {
                acting.ask(Act::Press { key, allow_system })
            }
            Self::Hotkey { key: keys, allow_system_shortcut: allow_system, acting } => {
                acting.ask(Act::Hotkey { keys, allow_system })
            }
            Self::PasteText { text, acting } => acting.ask(Act::Paste { text: text_of(text.text, false)? }),
            Self::Scroll { at, direction, pages, acting } => {
                let direction = match direction {
                    Heading::Up => Direction::Up,
                    Heading::Down => Direction::Down,
                    Heading::Left => Direction::Left,
                    Heading::Right => Direction::Right,
                };
                acting.ask(Act::Scroll { place: place(at.element_index, at.x, at.y)?, direction, pages })
            }
            Self::Drag { from_element_index, from_x, from_y, to_element_index, to_x, to_y, acting } => {
                let from = place(from_element_index, from_x, from_y)?;
                acting.ask(Act::Drag { from, to: place(to_element_index, to_x, to_y)? })
            }
        })
    }
}

fn grant(grant: Grant) -> &'static str {
    match grant {
        Grant::Granted => "allowed",
        Grant::NotGranted => "not allowed",
        Grant::NotNeeded => "not needed on this system",
    }
}

fn window_line(window: &Window) -> String {
    let name = window.id.map_or_else(|| format!("index {}", window.index), |id| format!("id {id}"));
    let state = match (window.is_minimized, window.is_off_screen, window.is_main) {
        (true, ..) => "  (minimized)",
        (_, true, _) => "  (not on the screen)",
        (.., true) => "  (main)",
        _ => "",
    };
    format!("{name}  \"{}\"  {}x{}{state}", plain(&window.title), window.frame.width, window.frame.height)
}

fn outcome_line(outcome: &Outcome) -> String {
    let way = match outcome.way {
        Way::Accessibility => "accessibility",
        Way::Synthetic => "synthetic input",
        Way::Clipboard => "the clipboard",
    };
    let checked = match outcome.verification {
        Verification::Verified { property } => {
            let what = match property {
                Property::FocusedText => "the text in the focus",
                Property::ElementText => "the text of the element",
                Property::Selection => "the selection",
                Property::Value => "the value",
                Property::ScrollPosition => "the scroll position",
            };
            format!("verified by {what}")
        }
        Verification::Unverified { reason } => {
            let why = match reason {
                Doubt::SyntheticInput => "nobody confirms synthetic input",
                Doubt::ClipboardPaste => "nobody confirms a paste",
                Doubt::AccessibilityActionUnasserted => "the app does not confirm the action",
                Doubt::ReadbackUnsupported => "the element does not tell its value",
                Doubt::WindowChanged => "the window has closed or changed",
                Doubt::SuspectedNoop => "nothing seems to have happened",
                Doubt::TextMismatch => "the text is not what was typed",
                Doubt::ScrollDirectionMismatch => "it has moved the other way",
                Doubt::FocusNotTextField => "the focus was not in a text field",
            };
            format!("not verified: {why}")
        }
    };
    let moved = outcome.scrolled.map(|s| format!(" ({:.2} to {:.2})", s.before, s.after)).unwrap_or_default();
    let front = if outcome.delivery == Delivery::Foreground { "; the app is in front now" } else { "" };
    format!("{} through {way}, {checked}{moved}{front}", plain(&outcome.action))
}

fn picture_line(picture: &Pictured) -> String {
    match picture {
        Pictured::Captured(picture) => format!(
            "Screenshot: {} ({}x{}; point = pixel / {:.3})",
            picture.path.display(),
            picture.width,
            picture.height,
            picture.scale
        ),
        Pictured::Skipped => "No screenshot was asked for.".to_owned(),
        Pictured::Failed(why) => format!("The screenshot failed: {why}"),
    }
}

fn state_text(state: &State) -> String {
    let outcome = state.outcome.as_ref().map(|outcome| format!("{}\n\n", outcome_line(outcome))).unwrap_or_default();
    let cut = if state.is_truncated {
        "\nSome elements are missing. Read more with --element-index of what they are in."
    } else {
        ""
    };
    format!("{outcome}{}{cut}\n{}", state.tree, picture_line(&state.picture))
}

fn text(answer: &Answer) -> String {
    match answer {
        Answer::Capabilities(can) => {
            let list = [
                ("start applications", can.launch),
                ("screenshots", can.screenshots),
                ("input in the background", can.background_input),
                ("pointer", can.pointer),
                ("keyboard", can.keyboard),
                ("clipboard", can.clipboard),
            ];
            let mut lines: Vec<_> =
                list.iter().map(|(name, can)| format!("{name}: {}", if *can { "yes" } else { "no" })).collect();
            lines.insert(0, format!("{} ({})", can.platform, can.provider));
            lines.extend(can.notes.iter().cloned());
            lines.join("\n")
        }
        Answer::Permissions(all) => {
            let program = all.program.as_ref().map(|path| format!("\nprogram: {}", path.display())).unwrap_or_default();
            format!("accessibility: {}\nscreenshots: {}{program}", grant(all.accessibility), grant(all.screenshots))
        }
        Answer::Apps(apps) => {
            let line = |app: &kw_core::computer::App| {
                let front = if app.is_in_front { "  (in front)" } else { "" };
                format!("{}  {}  pid:{}{front}", plain(&app.name), plain(app.id.as_deref().unwrap_or("-")), app.pid)
            };
            apps.iter().map(line).collect::<Vec<_>>().join("\n")
        }
        Answer::Launched { app, is_new, delivery } => {
            let done = if *is_new { "started" } else { "was running already" };
            let place = if *delivery == Delivery::Foreground { "in front" } else { "in the background" };
            format!("{} {done}, {place} (pid:{})", plain(&app.name), app.pid)
        }
        Answer::Windows { app, windows } if windows.is_empty() => format!("{} has no window", plain(&app.name)),
        Answer::Windows { windows, .. } => windows.iter().map(window_line).collect::<Vec<_>>().join("\n"),
        Answer::State(state) => state_text(state),
    }
}

impl App {
    fn ask_desktop(&mut self, scope: Option<&String>, ask: Ask) -> Result<Answer, Refusal> {
        let failed = |why: String| Refusal::new(Code::AccessibilityError, why);
        match self.ask(&Request::Computer { scope: scope.cloned(), ask }) {
            Ok(Reply::Computer(answer)) => answer,
            Ok(other) => Err(failed(format!("unexpected answer: {other:?}"))),
            Err(why) => Err(failed(why.to_string())),
        }
    }

    pub fn computer(&mut self, args: ComputerArgs) -> Result<ExitCode> {
        if matches!(args.command, ComputerCommand::Guide) {
            print(GUIDE.trim_end());
            return Ok(ExitCode::SUCCESS);
        }
        // The names only keep element indexes apart, in the form the daemon uses for callers.
        let scope = match (&args.session, &args.worktree) {
            (Some(name), _) => Some(format!("session {}", self.session(name)?.id)),
            (None, Some(name)) => Some(format!("workspace {}", self.workspace(Some(name))?.id)),
            (None, None) => None,
        };
        let answer = match args.command {
            ComputerCommand::Wait { window, text, enabled, window_title, timeout } => {
                let condition = match (text, enabled, window_title) {
                    (Some(text), ..) => Condition::Text(text),
                    (None, Some(text), _) => Condition::Enabled(text),
                    (None, None, Some(title)) => Condition::WindowTitle(title),
                    (None, None, None) => return Err("say what to wait for".into()),
                };
                let longest = Duration::from_millis(timeout);
                wait(&SystemClock, &window.target(), &condition, longest, |ask| self.ask_desktop(scope.as_ref(), ask))
            }
            command => self.ask_desktop(scope.as_ref(), command.ask()?),
        };
        match answer {
            Ok(answer) => {
                self.show(&answer, || text(&answer))?;
                Ok(ExitCode::SUCCESS)
            }
            Err(why) => {
                self.tell_refusal(&why);
                Ok(if why.code == Code::WaitTimeout { ExitCode::from(TIMED_OUT) } else { ExitCode::FAILURE })
            }
        }
    }

    fn tell_refusal(&self, why: &Refusal) {
        let steps = why.next_steps();
        if self.json {
            let error = json!({
                "code": why.code,
                "message": why.message,
                "may_have_happened": why.may_have_happened,
                "next_steps": steps,
            });
            eprintln!("{error}");
            return;
        }
        let steps: String = steps.iter().map(|step| format!("\n- {step}")).collect();
        eprintln!("kw: {}{steps}", why.message.replace(|c: char| c.is_control() && c != '\n', "\u{fffd}"));
    }
}
