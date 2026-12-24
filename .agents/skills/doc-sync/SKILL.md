---
name: doc-sync
description: How to update docs/ to match code changes. Covers the doc-map.toml mapping, sync markers, ack, and the Docs-Ack commit trailer. Use when the gate reports "Related docs were not updated", "Files with no mapping", or "value mismatch", or when creating a new crate.
---

# Doc sync

```bash
python3 scripts/agentic/doc_sync.py check --working     # remaining problems
python3 scripts/agentic/doc_sync.py related <file> ...   # mapped docs
```

| Report | What to do |
| --- | --- |
| Related docs were not updated | Find the behaviors, values, names, and formats changed in the diff and fix only those sentences |
| Files with no mapping | Add a `[[rule]]` to `docs/doc-map.toml`. Create a doc if none describes it |
| Value mismatch, missing symbol | Determine whether the code or the doc reflects the intent and fix the wrong one |
| Broken link | Point it to the actual file |

Once values and names are wrapped in markers, the machine catches them from then on. Syntax: `docs/agentic-workflow.md#doc-sync`.

Ack only when what the doc describes is really unchanged. Editing the code again invalidates it.

```bash
python3 scripts/agentic/doc_sync.py ack docs/architecture.md --reason "extracted internal function, same behavior"
```

When committing, write the same content at the end of the message as `Docs-Ack: docs/architecture.md: extracted internal function, same behavior`.

If a code change conflicts with an existing decision in the docs, do not edit the doc to match; ask the user.
