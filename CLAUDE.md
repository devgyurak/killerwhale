@AGENTS.md

## Claude Code only

- The canonical source for rules, skills, and subagents is `.claude/`. When you edit them, the PostToolUse hook regenerates the Codex and Pi copies (`.agents/`, `.codex/agents/`, `.pi/`).
- For adversarial review, run the `adversarial-reviewer` subagent and `scripts/agentic/cross_review.sh codex` together without showing either one the other's results.
- Subagents do not see this conversation. Put the target paths, related docs, and the desired result in the prompt.
