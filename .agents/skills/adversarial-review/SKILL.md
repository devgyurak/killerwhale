---
name: adversarial-review
description: Adversarial review done before finishing a code change. Runs a fresh-context reviewer and a cross review by a different model independently, then verifies and fixes the findings. Use to wrap up work that changed crates/ or hook or gate scripts, on "리뷰해줘" (review this), and before a PR.
---

# Adversarial review

Give reviewers only the scope. Do not include implementation intent, conclusions, or remarks like "this part is fine".

## 1. Run both reviews together

| Authoring tool | Fresh-context review | Different-model review |
| --- | --- | --- |
| Claude Code | `adversarial-reviewer` subagent | `scripts/agentic/cross_review.sh codex` |
| Codex | `adversarial_reviewer` agent | `scripts/agentic/cross_review.sh claude` |
| Grok | `adversarial-reviewer` subagent | `scripts/agentic/cross_review.sh claude` |
| Pi | `scripts/agentic/cross_review.sh pi` | `claude` or `codex` from a vendor other than the authoring model's |

To review a whole branch, append the base: `cross_review.sh codex origin/release/v<version>`. The cross review takes a few minutes, so run it in the background. Results are kept in `.git/agentic/reviews/`. If the CLI is missing or hits a limit, report that only one side ran.

For small changes (one file, fixes with an obvious behavior difference) one of the two is enough. If there is data deletion, process termination, concurrency, `unsafe`, or modification of user settings, run both.

## 2. Verify the findings

| Result | Action |
| --- | --- |
| Reproduced or confirmed in code | Fix it. Write a failing test first if possible |
| Has grounds but not reproduced | Try to reproduce; if you cannot, report that |
| Disproved | Leave the reason in one line |
| Policy or scope issue | Do not fix; ask the user |

## 3. Wrap up

After fixing, rerun verification. Merging into `release/v<version>` requires the last verdicts of both Fable (`adversarial-reviewer`) and the other model to be `SHIP`. If either is not, have the fixed parts reviewed again. Do not tell reviewers your conclusions or narrow the scope to get a verdict. Report each reviewer's verdict, the findings fixed, the findings disproved with reasons, and what remains.
