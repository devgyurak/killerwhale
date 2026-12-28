//! The supported agents: how to start, resume and recognize them.
//! Facts from Orca `src/shared/agent-launch/catalog/tui-agent-config.ts` and `startup/agent-resume-argv.ts`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Claude,
    Codex,
    /// The program of Cursor is Grok under another name, and what was stored as Cursor is Grok now.
    #[serde(alias = "cursor")]
    Grok,
    Pi,
    Gemini,
    Opencode,
    Copilot,
}

/// How the first prompt is passed.
enum Prompt {
    /// After `--`, so that a prompt starting with `-` is not read as an option.
    Argument,
    Option(&'static str),
}

enum Resume {
    Option(&'static str),
    Command(&'static str),
}

struct Facts {
    label: &'static str,
    program: &'static str,
    /// Another name of the same program.
    other_name: Option<&'static str>,
    /// Its platform binaries are called this and the system, as in `codex-aarch64-apple-darwin`.
    prefix: Option<&'static str>,
    /// Part of the path of its script, for agents that run in an interpreter.
    packages: &'static [&'static str],
    /// Folder of its versions, for programs that are named after their version.
    versions: Option<&'static str>,
    /// Subcommands that run without a user, such as servers.
    services: &'static [&'static str],
    /// Options that take the next argument, which is then no subcommand.
    with_value: &'static [&'static str],
    prompt: Prompt,
    resume: Resume,
    model: Option<&'static str>,
}

impl AgentKind {
    pub const ALL: [Self; 7] =
        [Self::Claude, Self::Codex, Self::Grok, Self::Pi, Self::Gemini, Self::Opencode, Self::Copilot];

    const fn facts(self) -> Facts {
        const BASE: Facts = Facts {
            label: "",
            program: "",
            other_name: None,
            prefix: None,
            packages: &[],
            versions: None,
            services: &["mcp"],
            with_value: &["--model", "-m"],
            prompt: Prompt::Argument,
            resume: Resume::Option("--resume"),
            model: Some("--model"),
        };
        match self {
            Self::Claude => Facts {
                label: "Claude Code",
                program: "claude",
                packages: &["/node_modules/@anthropic-ai/claude-code/"],
                versions: Some("/claude/versions/"),
                with_value: &[
                    "--add-dir",
                    "--agent",
                    "--agents",
                    "--allowed-tools",
                    "--allowedTools",
                    "--append-system-prompt",
                    "--append-system-prompt-file",
                    "--betas",
                    "--debug",
                    "-d",
                    "--debug-file",
                    "--disallowed-tools",
                    "--disallowedTools",
                    "--effort",
                    "--environment",
                    "--fallback-model",
                    "--file",
                    "--from-pr",
                    "--input-format",
                    "--json-schema",
                    "--max-budget-usd",
                    "--mcp-config",
                    "--model",
                    "--name",
                    "-n",
                    "--output-format",
                    "--permission-mode",
                    "--permission-prompt-tool",
                    "--permission-prompts",
                    "--plugin-dir",
                    "--plugin-url",
                    "--remote-control-session-name-prefix",
                    "--resume",
                    "-r",
                    "--session-id",
                    "--setting-sources",
                    "--settings",
                    "--system-prompt",
                    "--system-prompt-file",
                    "--system-prompt-snapshot",
                    "--tools",
                    "--worktree",
                    "-w",
                ],
                ..BASE
            },
            Self::Codex => Facts {
                label: "Codex",
                program: "codex",
                prefix: Some("codex-"),
                packages: &["/node_modules/@openai/codex/"],
                services: &["app-server", "mcp-server", "exec-server", "remote-control", "mcp"],
                with_value: &[
                    "--config",
                    "-c",
                    "--enable",
                    "--disable",
                    "--remote",
                    "--remote-auth-token-env",
                    "--image",
                    "-i",
                    "--model",
                    "-m",
                    "--local-provider",
                    "--profile",
                    "-p",
                    "--sandbox",
                    "-s",
                    "--cd",
                    "-C",
                    "--add-dir",
                    "--ask-for-approval",
                    "-a",
                ],
                resume: Resume::Command("resume"),
                ..BASE
            },
            Self::Grok => Facts {
                label: "Grok",
                program: "grok",
                other_name: Some("cursor-agent"),
                prefix: Some("grok-"),
                packages: &["/cursor-agent/versions/"],
                services: &["agent-host", "ah", "leader", "worker", "mcp"],
                with_value: &[
                    "--add-dir",
                    "--agent",
                    "--agents",
                    "--allow",
                    "--cwd",
                    "--debug-file",
                    "--deny",
                    "--disallowed-tools",
                    "--json-schema",
                    "--leader-socket",
                    "--model",
                    "-m",
                    "--max-turns",
                    "--output-format",
                    "--single",
                    "-p",
                    "--permission-mode",
                    "--prompt-file",
                    "--prompt-json",
                    "--resume",
                    "-r",
                    "--reasoning-effort",
                    "--rules",
                    "--session-id",
                    "-s",
                    "--sandbox",
                    "--system-prompt",
                    "--system-prompt-file",
                    "--system-prompt-override",
                    "--tools",
                    "--worktree",
                    "-w",
                    "--worktree-ref",
                ],
                ..BASE
            },
            Self::Pi => Facts {
                label: "Pi",
                program: "pi",
                packages: &[
                    "/node_modules/@earendil-works/pi-coding-agent/",
                    "/node_modules/@mariozechner/pi-coding-agent/",
                ],
                resume: Resume::Option("--session"),
                ..BASE
            },
            Self::Gemini => Facts {
                label: "Gemini",
                program: "gemini",
                packages: &["/node_modules/@google/gemini-cli/"],
                prompt: Prompt::Option("--prompt-interactive"),
                ..BASE
            },
            Self::Opencode => Facts {
                label: "OpenCode",
                program: "opencode",
                packages: &["/node_modules/opencode-ai/"],
                services: &["serve", "web", "service", "acp", "mcp"],
                with_value: &["--server", "--session", "-s", "--prompt", "--model", "-m", "--agent", "--log-level"],
                prompt: Prompt::Option("--prompt"),
                resume: Resume::Option("--session"),
                ..BASE
            },
            Self::Copilot => Facts {
                label: "Copilot",
                program: "copilot",
                packages: &["/node_modules/@github/copilot/"],
                prompt: Prompt::Option("-i"),
                ..BASE
            },
        }
    }

    /// Name used in commands and stored data.
    pub fn id(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Grok => "grok",
            Self::Pi => "pi",
            Self::Gemini => "gemini",
            Self::Opencode => "opencode",
            Self::Copilot => "copilot",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        // It had a name of its own up to version 0.1.1, which is still in settings and in hooks.
        let id = if id == "cursor" { "grok" } else { id };
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    pub fn label(self) -> &'static str {
        self.facts().label
    }

    pub fn program(self) -> &'static str {
        self.facts().program
    }

    /// Does it report without anything in its settings when it was started from here?
    pub fn reports_by_itself(self) -> bool {
        matches!(self, Self::Claude | Self::Pi)
    }

    /// Does it take a prompt while it works, and get to it by itself? The others are not known to.
    pub fn keeps_prompts(self) -> bool {
        matches!(self, Self::Claude | Self::Codex | Self::Gemini | Self::Opencode | Self::Pi)
    }

    /// How long after the Enter of a prompt a second one may be needed. Codex and OpenCode lose an Enter that arrives
    /// before they have taken in the paste, Pi one that arrives while it is still starting.
    pub fn submits_again_after(self) -> Option<std::time::Duration> {
        let millis = match self {
            Self::Codex => 1200,
            Self::Opencode => 1000,
            Self::Pi => 2000,
            _ => return None,
        };
        Some(std::time::Duration::from_millis(millis))
    }

    /// Program and arguments that start it. None when a value would be read as an option.
    pub fn launch(self, options: &LaunchOptions) -> Option<Vec<String>> {
        let facts = self.facts();
        let plain = |value: &String| !value.is_empty() && !value.starts_with('-');
        let mut command = vec![facts.program.to_owned()];
        let resume = options.resume.as_ref();
        if let (Some(conversation), Resume::Command(name)) = (resume, &facts.resume) {
            command.extend([(*name).to_owned(), Some(conversation).filter(|c| plain(c))?.clone()]);
        }
        command.extend(options.extra.iter().cloned());
        if let (Some(conversation), Resume::Option(name)) = (resume, &facts.resume) {
            command.extend([(*name).to_owned(), Some(conversation).filter(|c| plain(c))?.clone()]);
        }
        if let (Some(model), Some(name)) = (&options.model, facts.model) {
            command.extend([name.to_owned(), Some(model).filter(|m| plain(m))?.clone()]);
        }
        if let Some(prompt) = options.prompt.as_ref().filter(|prompt| !prompt.trim().is_empty()) {
            match facts.prompt {
                Prompt::Argument => command.extend(["--".to_owned(), prompt.clone()]),
                // One argument, so that the value cannot be taken for the next option.
                Prompt::Option(name) if name.starts_with("--") => command.push(format!("{name}={prompt}")),
                Prompt::Option(name) => command.extend([name.to_owned(), prompt.clone()]),
            }
        }
        Some(command)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LaunchOptions {
    pub prompt: Option<String>,
    pub model: Option<String>,
    /// Conversation to continue.
    pub resume: Option<String>,
    /// Arguments killerwhale adds, such as the ones that make it report its status.
    pub extra: Vec<String>,
}

const INTERPRETERS: &[&str] = &["node", "bun", "deno", "nodejs"];
/// Options of interpreters that take the next argument.
const WITH_VALUE: &[&str] = &["-r", "--require", "--import", "--loader", "--experimental-loader", "-C", "--conditions"];
/// Agents may be started by a small script of that name.
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "fish"];

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Upper case matters: `Claude` is the desktop application.
fn by_program(path: &str) -> Option<AgentKind> {
    let name = base_name(path);
    let is_build = |rest: &str| ["darwin", "linux", "macos"].iter().any(|system| rest.contains(system));
    AgentKind::ALL.into_iter().find(|kind| {
        let facts = kind.facts();
        facts.program == name
            || facts.other_name == Some(name)
            || facts.prefix.and_then(|prefix| name.strip_prefix(prefix)).is_some_and(is_build)
            || facts.versions.is_some_and(|folder| path.contains(folder))
    })
}

fn by_script(path: &str) -> Option<AgentKind> {
    let packaged = |kind: &AgentKind| kind.facts().packages.iter().any(|package| path.contains(package));
    // `cli.js` or `index.js` say nothing, so the package decides.
    AgentKind::ALL.into_iter().find(packaged).or_else(|| by_program(path))
}

/// Place of the script in the arguments of an interpreter or shell. None when it runs something else.
fn script_at(program: &str, arguments: &[String]) -> Option<usize> {
    let is_shell = SHELLS.contains(&program);
    let mut at = 1;
    while let Some(argument) = arguments.get(at).filter(|argument| argument.starts_with('-')) {
        // `sh -c` runs a line of text.
        if is_shell && !argument.starts_with("--") && argument.contains('c') {
            return None;
        }
        at += if WITH_VALUE.contains(&argument.as_str()) { 2 } else { 1 };
    }
    (at < arguments.len()).then_some(at)
}

/// The agent a program is, from its arguments as it got them. The first one is the program itself.
pub fn recognize(arguments: &[String]) -> Option<AgentKind> {
    let first = arguments.first()?;
    // A program that writes its own title leaves one text, `pi - app`. Only a path may contain spaces.
    if arguments.len() == 1 && first.contains(' ') && !first.starts_with('/') {
        return recognize(&first.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
    }
    let program = base_name(first);
    let (kind, at) = if INTERPRETERS.contains(&program) || SHELLS.contains(&program) {
        let at = script_at(program, arguments)?;
        (by_script(&arguments[at])?, at)
    } else {
        (by_program(first)?, 0)
    };
    // What follows `--` is a prompt, also when it is called `serve`.
    let mut words = arguments[at + 1..].iter().map(String::as_str).take_while(|word| *word != "--");
    let facts = kind.facts();
    let mut subcommand = words.next();
    while let Some(option) = subcommand.filter(|word| word.starts_with('-')) {
        if facts.with_value.contains(&option) {
            words.next();
        }
        subcommand = words.next();
    }
    let is_service = subcommand.is_some_and(|word| facts.services.contains(&word));
    (!is_service).then_some(kind)
}

/// Is it started by an interpreter? Agents installed that way, and scripts of the user around them, start the real one.
pub fn is_script(arguments: &[String]) -> bool {
    arguments
        .first()
        .map(|first| base_name(first))
        .is_some_and(|name| INTERPRETERS.contains(&name) || SHELLS.contains(&name))
}

/// Is this a run that prints one answer and ends? It has no place for another prompt. From Orca,
/// `print-mode-headless-command.ts`.
pub fn runs_once(kind: AgentKind, arguments: &[String]) -> bool {
    let words: Vec<_> = arguments.iter().skip(1).map(String::as_str).take_while(|word| *word != "--").collect();
    let is_print_mode = |(at, word): (usize, &&str)| {
        let (name, value) = word.split_once('=').map_or((*word, words.get(at + 1).copied()), |(n, v)| (n, Some(v)));
        matches!(name, "-p" | "--print")
            || name == "--output-format"
                && value.is_some_and(|format| ["json", "stream-json"].contains(&&*format.to_lowercase()))
    };
    kind == AgentKind::Claude && words.iter().enumerate().any(is_print_mode)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[test]
    fn given_agent_that_was_stored_as_cursor_when_reading_then_it_is_grok() {
        // Given
        let stored = "cursor";

        // When
        let read = serde_json::from_value::<AgentKind>(serde_json::json!(stored)).unwrap();

        // Then
        assert_eq!((read, AgentKind::from_id(stored)), (AgentKind::Grok, Some(AgentKind::Grok)));
        assert_eq!(serde_json::to_value(read).unwrap(), "grok");
    }

    #[rstest]
    #[case(AgentKind::Claude, &["claude", "-p", "review"], true)]
    #[case(AgentKind::Claude, &["node", "/x/cli.js", "--print=review"], true)]
    #[case(AgentKind::Claude, &["claude", "--output-format", "JSON"], true)]
    #[case(AgentKind::Claude, &["claude", "--output-format=stream-json"], true)]
    #[case(AgentKind::Claude, &["claude", "--output-format", "text"], false)]
    #[case::prompt(AgentKind::Claude, &["claude", "--", "-p"], false)]
    #[case::profile(AgentKind::Codex, &["codex", "-p", "work"], false)]
    fn given_arguments_when_asking_whether_it_runs_once_then_only_print_mode_does(
        #[case] kind: AgentKind,
        #[case] arguments: &[&str],
        #[case] expected: bool,
    ) {
        // Given
        let arguments: Vec<_> = arguments.iter().map(ToString::to_string).collect();

        // When
        let once = runs_once(kind, &arguments);

        // Then
        assert_eq!(once, expected);
    }

    #[rstest]
    #[case(&["claude"], Some(AgentKind::Claude))]
    #[case(&["/opt/homebrew/bin/claude", "--resume", "1"], Some(AgentKind::Claude))]
    #[case(&["/home/me/.local/share/claude/versions/2.1.354"], Some(AgentKind::Claude))]
    #[case(&["node", "/usr/lib/node_modules/@anthropic-ai/claude-code/cli.js"], Some(AgentKind::Claude))]
    #[case(&["node", "--max-old-space-size=8192", "/opt/homebrew/bin/pi"], Some(AgentKind::Pi))]
    #[case(&["node", "-r", "/w/hook.js", "/opt/homebrew/bin/pi"], Some(AgentKind::Pi))]
    #[case(&["/x/cursor-agent/versions/1/node", "/x/cursor-agent/versions/1/index.js"], Some(AgentKind::Grok))]
    #[case::other_name(&["/home/me/.local/bin/cursor-agent", "--resume", "1"], Some(AgentKind::Grok))]
    #[case::service_under_the_other_name(&["cursor-agent", "worker"], None)]
    #[case(&["/x/vendor/codex-aarch64-apple-darwin", "-m", "a"], Some(AgentKind::Codex))]
    #[case(&["grok-macos-aarch64"], Some(AgentKind::Grok))]
    #[case::script_that_starts_it(&["/bin/sh", "/home/me/bin/claude", "mine"], Some(AgentKind::Claude))]
    #[case::folder_with_a_space(&["/Users/x/My Tools/bin/claude"], Some(AgentKind::Claude))]
    #[case::script_in_a_folder_with_a_space(
        &["node", "/Users/x/Application Support/node_modules/@google/gemini-cli/dist/index.js"],
        Some(AgentKind::Gemini)
    )]
    #[case::own_title(&["pi - ~/w/app"], Some(AgentKind::Pi))]
    #[case::prompt_called_like_a_service(&["codex", "--", "serve"], Some(AgentKind::Codex))]
    #[case::prompt_that_begins_like_a_service(&["codex", "serve the docs"], Some(AgentKind::Codex))]
    #[case::service_of_another_agent(&["claude", "serve"], Some(AgentKind::Claude))]
    #[case::folder_called_like_a_service(&["codex", "-C", "mcp"], Some(AgentKind::Codex))]
    #[case::value_in_the_same_word(&["codex", "--cd=mcp", "app-server"], None)]
    #[case::service_after_a_value(&["codex", "-c", "a=1", "mcp"], None)]
    #[case::conversation_called_like_a_service(&["claude", "--resume", "mcp"], Some(AgentKind::Claude))]
    #[case(&["codex", "app-server"], None)]
    #[case(&["codex", "--verbose", "mcp"], None)]
    #[case::desktop_application(&["/Applications/Claude.app/Contents/MacOS/Claude"], None)]
    #[case(&["node", "/x/node_modules/@github/copilot-language-server/dist/main.js", "--stdio"], None)]
    #[case(&["node", "/w/src/pi-coding-agent/scripts/build.js"], None)]
    #[case(&["grok-exporter"], None)]
    #[case(&["node", "/w/app/cli.js"], None)]
    #[case(&["node", "/w/app/pi.js"], None)]
    #[case(&["/bin/zsh", "-lic", "\"$@\"", "/bin/zsh", "claude"], None)]
    #[case(&["vim", "claude"], None)]
    #[case(&["-zsh"], None)]
    #[case(&[""], None)]
    #[case(&[], None)]
    fn given_arguments_of_a_program_when_recognizing_then_only_agents_match(
        #[case] arguments: &[&str],
        #[case] expected: Option<AgentKind>,
    ) {
        // Given
        let arguments: Vec<_> = arguments.iter().map(|argument| (*argument).to_owned()).collect();

        // When
        let found = recognize(&arguments);

        // Then
        assert_eq!(found, expected);
    }

    #[rstest]
    #[case(AgentKind::Claude, &["claude", "--resume", "c1", "--model", "m", "--", "- [ ] fix"])]
    #[case(AgentKind::Codex, &["codex", "resume", "c1", "--model", "m", "--", "- [ ] fix"])]
    #[case(AgentKind::Gemini, &["gemini", "--resume", "c1", "--model", "m", "--prompt-interactive=- [ ] fix"])]
    #[case(AgentKind::Copilot, &["copilot", "--resume", "c1", "--model", "m", "-i", "- [ ] fix"])]
    fn given_prompt_that_looks_like_an_option_when_launching_then_it_stays_a_prompt(
        #[case] kind: AgentKind,
        #[case] expected: &[&str],
    ) {
        // Given
        let options = LaunchOptions {
            prompt: Some("- [ ] fix".into()),
            model: Some("m".into()),
            resume: Some("c1".into()),
            extra: vec![],
        };

        // When
        let command = kind.launch(&options);

        // Then
        assert_eq!(command.unwrap(), expected);
    }

    #[test]
    fn given_conversation_or_model_that_is_an_option_when_launching_then_it_is_refused() {
        // Given
        let resume = LaunchOptions { resume: Some("--dangerous".into()), ..LaunchOptions::default() };
        let model = LaunchOptions { model: Some("-x".into()), ..LaunchOptions::default() };

        // When
        let commands = [AgentKind::Claude.launch(&resume), AgentKind::Codex.launch(&model)];

        // Then
        assert_eq!(commands, [None, None]);
    }
}
