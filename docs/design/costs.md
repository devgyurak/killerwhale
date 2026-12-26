# Costs and scores

In short:

- What each agent, worktree, and task has used, from what the agents write down themselves.
- Prices are those of the API, also for people with a subscription.
- Only numbers and ids are stored, never words.

`kw cost` says what the agents of a project have used, for each worktree and each task of a run, and `kw score` how their work went.

- The window has both in "Costs and scores of the agents", the sum of a worktree in the sidebar, and that of a task in the tree of agents.
- Everything stays when a worktree is removed, and goes with the project.
- The latest 2000 agents are kept. <!-- sync: crates/kw-core/src/ledger.rs::MOST=2000 -->

## Where it comes from

- What agents write down about their conversations, subagents included. It is read two seconds after a turn, every ten minutes in a long one, and at the end, if something was written since then. One that is not there yet is looked for again during two minutes. <!-- sync: crates/kw-app/src/ledger.rs::Ledger -->
- Only what was used while the agent ran counts, and each answer once, so a resumed or copied conversation is not paid twice. <!-- sync: crates/kw-core/src/ledger.rs::share_of -->
- When several agents use the same conversation, each time of it belongs to the one that was read first, whoever is older.
- A copy that Codex makes has new times, but the same turns, which tell what is old; when the agent it was copied from is not known here, its past counts for the copy.
- When the copy is read first, it also keeps what was used in the turn that ran then.
- When a file gets shorter, the sum stays until there is more in it than before.
- An agent that changes its conversation several times within two seconds can lose answers in the sum.
- Only numbers and ids are stored, never words.
- The id of a conversation of Pi is the path of its file. <!-- sync: crates/kw-core/src/ledger.rs::Talk -->
- The files are looked for where the environment of the daemon or the profile of the user says, also by the id of a Claude Code that reports nothing, not where a single command was told to put them.

## Prices

- Those of the API, in tables with their date. <!-- sync: crates/kw-core/src/prices.rs::cost_of --> Who has a subscription pays something else, so the sums are for comparing.
- A model without a known price is shown in tokens and never as free.
- Not counted: searches in the web, surcharges for a region, and what Grok and Cursor use, which they do not write down.
- Of Gemini only the tokens are known.

## Tasks

A worker's task gets what its terminal used from the start of the worker to the end of the answer in which it reports, also when another agent takes over in between. The same goes for the answers of its subagents.

## First check

The first check that ends after an agent has changed something counts for it: for the agent that changed the worktree last, and only if the files are as that agent left them. <!-- sync: crates/kw-core/src/ledger.rs::first_try --> One that was cut off says nothing.

## Changed after a review

- The share of lines an agent changed after it got remarks, compared with those before. <!-- sync: crates/kw-core/src/ledger.rs::Course -->
- Remarks are those sent from the review of changes, or with `kw agent send --review`.
- The lines come from the checkpoints before and after each turn, so there are none with `kw rewind --keep off`. <!-- sync: crates/kw-app/src/rewinds.rs::save -->
- When several agents work in a worktree at the same time, all that changes meanwhile counts for each of them.

## Small numbers

With fewer than ten checks the answer says that a share means little. <!-- sync: crates/kw-core/src/ledger.rs::FEW=10 -->
