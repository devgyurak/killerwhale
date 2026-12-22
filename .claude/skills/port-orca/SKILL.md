---
name: port-orca
description: Procedure for porting a feature of Orca (stablyai/orca, TypeScript) to killerwhale's Rust. Extract the behavior spec from the original at the pinned commit, set the scope, and confirm equivalence with the original tests. Use for "Orca 의 X 를 옮겨줘" (port Orca's X), "Orca 는 이걸 어떻게 해?" (how does Orca do this?), updating porting status, and moving the pinned commit.
---

# Porting an Orca feature

Do not translate files. Confirm the behavior and redesign it in Rust.

## 1. Scope

Find the feature's status and original location in `docs/orca-parity.md`. If it is not in the table or is `excluded`, check with the user before porting. Port only one user-observable behavior at a time.

## 2. Fetch the original

```bash
scripts/agentic/orca_ref.sh ls src/main/agent-launch    # list only
scripts/agentic/orca_ref.sh get src/main/agent-launch src/shared/worktree
rg --no-ignore '<what to find>' .upstream/orca/src/main/agent-launch
```

The commit is pinned in `docs/orca-upstream.toml`. Do not rely on the latest `main` on GitHub or on memory.

## 3. Behavior spec

If the original spans more than three or four files, hand it to the `orca-scout` subagent. Give the feature name, the fetched directories, and what you want to know. Pi uses `/orca-scout <scope>` in a new session. If it is small, read it yourself.

Open the original code to confirm the key items of the spec, especially data loss, process termination, and file and socket formats.

## 4. Decisions

| In the original | Handling |
| --- | --- |
| Behavior the user observes, external formats | Make them the same |
| Pitfalls left in comments or tests | Write tests that prevent the same failure |
| Deciding cwd → workspace | Do not port. Build it per `docs/orca-parity.md#subfolder-recognition` |
| Electron IPC, React state, Node workaround code | Do not port |
| Old version compatibility and migration | Do not port. Exception only if we decided to read Orca data |
| Already Rust (`native/`) | First consider using it as is |

The same feature behaves the same as in Orca. The exception is subfolder recognition. If you made something different, record it with the reason in `docs/orca-parity.md#intentional-differences`; if you added a feature Orca does not have, in `#added-features`. Do not build integrations that share Orca's settings, data, or sockets.

## 5. Implementation

Continue from step 2 of the `feature` skill. Porting the inputs and expected values of the original tests is the cheapest way to confirm equivalence.

## 6. License

Orca is MIT (Copyright (c) 2026 Lovecast Inc.). If you port a substantial part of code, tests, or fixtures, write the original path and commit at the top of the file, and put Orca's copyright notice and the full MIT text in the root `THIRD_PARTY_NOTICES.md`. The original is `.upstream/orca/LICENSE`.

## 7. Status update

Fix the status, crate, and remaining differences in `docs/orca-parity.md`. Change to `done` only after the whole spec has been verified.
