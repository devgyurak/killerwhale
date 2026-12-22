@AGENTS.md

## Claude Code 전용

- 규칙 · 스킬 · 서브에이전트의 정본은 `.claude/` 다. 고치면 PostToolUse 훅이 Codex · Pi 사본(`.agents/`, `.codex/agents/`, `.pi/`)을 다시 만든다.
- 적대적 리뷰는 `adversarial-reviewer` 서브에이전트와 `scripts/agentic/cross_review.sh codex` 를 서로의 결과를 보여 주지 않고 함께 돌린다.
- 서브에이전트는 이 대화를 보지 못한다. 대상 경로, 관련 문서, 원하는 결과를 프롬프트에 적는다.
