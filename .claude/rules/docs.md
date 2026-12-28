---
paths:
  - "docs/**"
  - "*.md"
  - ".claude/**/*.md"
---

# Documentation rules (procedure: doc-sync skill)

- Write in English and lead with the conclusion. Short sentences, no emoji.
- People read these pages, too. A page in `docs/design/` begins with its points in short. After that each subject has a heading, and each bullet one fact in one to three sentences. Split a bullet that grows, and never let one paragraph hold a whole subject.
- The English default also covers code comments, doc comments, rules, skills, commit messages, and log and error messages. Talk to the user in the language the user uses.
- `lint_language.py` rejects Hangul in docs, config, scripts, and Rust comments. Korean stays only where it is needed: unicode test data and user trigger phrases, on lines marked `lang-ok` (skill `description:` lines need no marker) and the translations in `crates/kw-core/locales/`. Rust string literals are not checked.
- Mark what does not exist yet as `(planned)`. Record what was implemented first as the recommended option and needs human confirmation in `docs/decisions.md`. Do not write plans as if they already exist.
- `README.md` and `CONTRIBUTING.md` have a Korean translation next to them, `*.ko.md`. These two are the only documents in Korean, and need no `lang-ok`. The English file is the source: when it changes, change the translation in the same pull request. Take the words of the Korean page in `site/src/pages/ko/`.
- Wrap values and names that exist in code in sync markers. Syntax: `docs/agentic-workflow.md#doc-sync`.
- `AGENTS.md` is always in every tool's context. Keep only what is needed every time there and move the rest to rules, skills, and docs.
