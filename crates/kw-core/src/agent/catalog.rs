//! The supported agents: how to start, resume and recognize them.
//! Facts from Orca `src/shared/agent-launch/catalog/tui-agent-config.ts` and `startup/agent-resume-argv.ts`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Claude,
    Codex,
    Grok,
    Pi,
    Gemini,
    Opencode,
    Cursor,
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
    /// Other names of its process.
    processes: &'static [&'static str],
    /// Processes of its platform binaries start with this.
    prefix: Option<&'static str>,
    /// Folder of its package, for agents that run as a script.
    package: Option<&'static str>,
    prompt: Prompt,
    resume: Resume,
    model: Option<&'static str>,
}

impl AgentKind {
    pub const ALL: [Self; 8] =
        [Self::Claude, Self::Codex, Self::Grok, Self::Pi, Self::Gemini, Self::Opencode, Self::Cursor, Self::Copilot];

    const fn facts(self) -> Facts {
        const BASE: Facts = Facts {
            label: "",
            program: "",
            processes: &[],
            prefix: None,
            package: None,
            prompt: Prompt::Argument,
            resume: Resume::Option("--resume"),
            model: Some("--model"),
        };
        match self {
            Self::Claude => {
                Facts { label: "Claude Code", program: "claude", package: Some("@anthropic-ai/claude-code"), ..BASE }
            }
            Self::Codex => Facts {
                label: "Codex",
                program: "codex",
                prefix: Some("codex-"),
                package: Some("@openai/codex"),
                resume: Resume::Command("resume"),
                ..BASE
            },
            Self::Grok => Facts { label: "Grok", program: "grok", prefix: Some("grok-"), ..BASE },
            Self::Pi => Facts {
                label: "Pi",
                program: "pi",
                package: Some("pi-coding-agent"),
                resume: Resume::Option("--session"),
                ..BASE
            },
            Self::Gemini => Facts {
                label: "Gemini",
                program: "gemini",
                package: Some("@google/gemini-cli"),
                prompt: Prompt::Option("--prompt-interactive"),
                ..BASE
            },
            Self::Opencode => Facts {
                label: "OpenCode",
                program: "opencode",
                package: Some("opencode-ai"),
                prompt: Prompt::Option("--prompt"),
                resume: Resume::Option("--session"),
                ..BASE
            },
            Self::Cursor => Facts { label: "Cursor", program: "cursor-agent", ..BASE },
            Self::Copilot => Facts {
                label: "Copilot",
                program: "copilot",
                package: Some("@github/copilot"),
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
            Self::Cursor => "cursor",
            Self::Copilot => "copilot",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.id() == id)
    }

    pub fn label(self) -> &'static str {
        self.facts().label
    }

    pub fn program(self) -> &'static str {
        self.facts().program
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
/// Parts of an agent that run without a user.
const SERVICES: &[&str] = &["app-server", "mcp-server", "exec-server", "mcp", "daemon", "serve"];

fn base_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn by_process(name: &str) -> Option<AgentKind> {
    let name = name.trim_start_matches('-').to_lowercase();
    AgentKind::ALL.into_iter().find(|kind| {
        let facts = kind.facts();
        facts.program == name
            || facts.processes.contains(&name.as_str())
            || facts.prefix.is_some_and(|prefix| name.starts_with(prefix))
    })
}

fn by_script(path: &str) -> Option<AgentKind> {
    let name = base_name(path);
    let name = [".mjs", ".cjs", ".js", ".ts"].iter().find_map(|end| name.strip_suffix(end)).unwrap_or(name);
    let packaged = |kind: &AgentKind| kind.facts().package.is_some_and(|package| path.contains(package));
    // `cli.js` or `index.js` say nothing, so the package decides. A bare name counts only without an ending.
    AgentKind::ALL.into_iter().find(packaged).or_else(|| by_process(name).filter(|_| name == base_name(path)))
}

/// The agent behind a command line as `ps` prints it, arguments joined with spaces.
pub fn recognize(command: &str) -> Option<AgentKind> {
    let mut words = command.split_whitespace();
    let program = base_name(words.next()?);
    let kind = if INTERPRETERS.contains(&program) {
        by_script(words.find(|word| !word.starts_with('-'))?)?
    } else {
        by_process(program).or_else(|| by_script(command.split_whitespace().next()?))?
    };
    let service = words.find(|word| !word.starts_with('-')).is_some_and(|word| SERVICES.contains(&word));
    (!service).then_some(kind)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case("claude", Some(AgentKind::Claude))]
    #[case("/opt/homebrew/bin/claude --resume 1", Some(AgentKind::Claude))]
    #[case("node /usr/lib/node_modules/@anthropic-ai/claude-code/cli.js", Some(AgentKind::Claude))]
    #[case("node --max-old-space-size=8192 /opt/homebrew/bin/pi", Some(AgentKind::Pi))]
    #[case("/x/vendor/codex-aarch64-apple-darwin -m a", Some(AgentKind::Codex))]
    #[case("codex app-server", None)]
    #[case("grok-macos-aarch64", Some(AgentKind::Grok))]
    #[case("node /w/app/cli.js", None)]
    #[case("node /w/app/pi.js", None)]
    #[case("vim claude.md", None)]
    #[case("-zsh", None)]
    #[case("", None)]
    fn given_command_line_when_recognizing_then_only_agents_match(
        #[case] command: &str,
        #[case] expected: Option<AgentKind>,
    ) {
        // Given
        let input = command;

        // When
        let found = recognize(input);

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
