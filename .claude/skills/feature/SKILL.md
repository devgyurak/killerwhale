---
name: feature
description: The sequence to follow when adding a feature, fixing a bug, or refactoring in killerwhale. Spec check, layer placement, failing test, implementation, doc sync, verification, adversarial review. Start with this skill for any request that changes code in crates/.
---

# Feature work sequence

For docs-only or config-only changes, do only steps 1, 5, and 6.

## 1. Spec

- Read the docs that `python3 scripts/agentic/doc_sync.py related <file to change>` points to.
- If Orca has the feature, first produce a behavior spec with the `port-orca` skill.
- If it deals with agents, cwd, or workspaces, put the table in `docs/orca-parity.md#subfolder-recognition` into the completion criteria.
- For a bug, start by reproducing the cause.
- Write completion criteria as observable sentences. Example: "The PID of a running shell is the same after the daemon restarts."
- If it conflicts with `docs/architecture.md#decisions`, ask the user. Implement the recommended option for anything new to decide and record it with the reason in `docs/decisions.md`.

## 2. Placement

Choose the location by `docs/architecture.md#layers`. For a new crate, include the following in the same change.

- `[package.metadata.killerwhale] layer` and `[lints] workspace = true` in `Cargo.toml`
- A `docs/doc-map.toml` mapping to a page in `docs/design/`, and the `docs/architecture.md` crate table

For the first crate, also create the root `Cargo.toml` and `clippy.toml` from `docs/architecture.md#workspace-settings`.

## 3. Failing test

Write it with the `gwt-test` skill and confirm it fails for the expected reason. If test value is low, as with simple pass-through code, report why none was written.

## 4. Implementation

In the order core → app → adapter → bin. While fixing, run only `cargo nextest run -p <crate> <name>`.

## 5. Docs

Reflect the changed behavior in the mapped docs. If the gate blocks, use the `doc-sync` skill.

## 6. Verification

The checks the Stop gate runs are in `AGENTS.md#definition-of-done`. Run them yourself and confirm the results before finishing. If the change can actually be executed, run the binary in a temporary `HOME` and a temporary repository to confirm the completion criteria.

## 7. Adversarial review

For code changes, use the `adversarial-review` skill. Fix confirmed findings and go back to step 6.

## 8. Report

What changed, commands run and their results, review findings and how they were handled, what was not verified, what the user needs to decide.
