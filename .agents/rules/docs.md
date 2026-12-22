---
paths:
  - "docs/**"
  - "*.md"
  - ".claude/**/*.md"
---

# Documentation rules (procedure: doc-sync skill)

- Write in English and lead with the conclusion. Short sentences, no emoji.
- The English default also covers code comments, doc comments, rules, skills, commit messages, and log and error messages. Talk to the user in the language the user uses.
- `lint_language.py` rejects Hangul in docs, config, scripts, and Rust comments. Korean stays only where it is needed: unicode test data and user trigger phrases, on lines marked `lang-ok` (skill `description:` lines need no marker). Rust string literals are not checked.
- Mark what does not exist yet as `(planned)`. Record what was implemented first as the recommended option and needs human confirmation in `docs/architecture.md#open-decisions`. Do not write plans as if they already exist.
- Wrap values and names that exist in code in sync markers. Syntax: `docs/agentic-workflow.md#doc-sync`.
- `AGENTS.md` is always in every tool's context. Keep only what is needed every time there and move the rest to rules, skills, and docs.
