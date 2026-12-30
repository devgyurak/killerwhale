# While you were away

In short:

- Whoever comes back sees one line that says what has happened meanwhile, and one click away the list.
- The daemon notes what happens and what was looked at, so nothing is lost with the window or the daemon.
- Neither a prompt nor output is noted.

## Away and back

- Away is who has closed the window, locked the screen or left it to its saver, or has not touched the window for ten minutes. <!-- sync: crates/kw-core/src/absence.rs::AWAY -->
- Touching is a key, a click, or scrolling in the window. The time counts from the last one, and is kept to the minute, also over a crash. <!-- sync: crates/kw-gui/src/absence.rs::EXACT -->
- Back is who opens the window or brings it to the front. When it was in front all the time, it is who unlocks the screen or touches the window. <!-- sync: crates/kw-core/src/absence.rs::Presence -->
- macOS tells every application when the screen is locked or shows its saver. It does so by names that Apple has not written down. <!-- sync: crates/kw-gui/src/screen.rs::Covers -->
- On Linux the desktop tells it on the session bus, or `systemd-logind` on that of the system, which also says whether it is locked already when the window starts. Where neither does, the ten minutes count. <!-- sync: crates/kw-gui/src/screen.rs::follow -->

## What is noted

- An agent waits for an answer, is done, or has failed. A run needs a decision. A check has passed or failed. There is a new conflict. The state of a pull request has changed. A finished turn that may still have background work is not told as done until that doubt is cleared, except once the agent has ended since then, and desktop notifications also withhold done while that doubt remains. <!-- sync: crates/kw-core/src/absence.rs::What -->
- An agent that is done or has failed is told also when it has ended since then. A turn that ends counts also when the next one begins at once, for agents that report by hooks, except a turn whose empty task list keeps a short grace wait open while a new turn begins. One in a folder of no worktree is only in the sidebar and in notifications, because what was looked at is kept by worktree.
- More output is no news, and neither is a worker that is done, because its coordinator hears of it.
- Of each agent, check, conflict, and pull request only the last news is kept. Who has got an answer meanwhile, and a conflict that is gone, are taken out. The line and the list show only what the daemon has now. <!-- sync: crates/kw-core/src/absence.rs::Chronicle -->
- The daemon keeps names, times, and what kind of news it is.
- When the clock is set back, what was noted or seen later than that does not hide what happens from then on. When it is set back to before the daemon first noted anything, a result from before that can be told once. <!-- sync: crates/kw-core/src/absence.rs::counts_for -->
- When what it keeps cannot be read, it begins anew, and what happened before is told no more. The sidebar still shows the state of every agent. <!-- sync: crates/kw-app/src/chronicle.rs::open -->

## What was looked at

- It is decided for each worktree. One that the user opens is left out from then on, and the others are in the next summary as well. <!-- sync: crates/kw-core/src/attendance.rs::Attendance -->
- Something that happened before a worktree was opened, and that the daemon tells only after that, was looked at as well. So the daemon hears of each worktree that is opened. <!-- sync: crates/kw-core/src/attendance.rs::late -->
- What happens in the worktree on the screen counts as looked at with the next touch, and not before: a window that is in front does not show that somebody looks at it. So a result that somebody has watched, and then gone away without touching anything, is told once more. Only what is on the list by then counts, not what comes later from the absence.
- What happened there during the absence stays in the line until that worktree is opened again, because it was on the screen before anybody came back. The daemon hears of it only then, so it is also told when the window ends before. <!-- sync: crates/kw-core/src/attendance.rs::look -->
- An agent that is done counts as seen only while somebody is there, and not in front of a locked screen. <!-- sync: crates/kw-gui/src/shell.rs::notice -->
- An agent that the user goes to is left out as well when its terminal is in another worktree. What else is new in the worktree that it works in stays. <!-- sync: crates/kw-core/src/absence.rs::LookedAt -->
- A result that was looked at is no news in another worktree, such as when an agent goes there or its own one is removed. The last 1000 things are remembered. <!-- sync: crates/kw-core/src/absence.rs::MOST_KNOWN=1000 -->
- "Mark all as seen" empties the list. What the list does not have yet comes the next time. Only the user can do that, and no agent in one of our terminals. Whoever is in none counts as the user, as everywhere in `kw`. <!-- sync: crates/kw-app/src/engine/news.rs::see_news -->

## The line and the list

- The line is above the terminals, such as "Away for 42 minutes · 1 waits for you · 1 check failed · 3 done". It covers nothing and never takes the keyboard. <!-- sync: crates/kw-core/src/absence.rs::summary -->
- Without news there is no line. "Not now" takes it away until the next return, and "What happened while you were away" in the list of commands shows the list again.
- The list has what needs the user first, and then the newest. A click or Enter opens the place: the agent, the question, the output of the check, or the order of merges. <!-- sync: crates/kw-gui/src/absence.rs::go_to_news -->
- A click on a notification goes straight to its agent, as before.

## Pull requests

- Only the window asks GitHub, so nobody asks while it is closed. The first answer after the return belongs to the summary, and later ones to the next. <!-- sync: crates/kw-core/src/attendance.rs::Homecoming -->
- Worktrees with an open pull request are asked about once after each return, also when their project is folded or there is an answer from right before. They come before all others, and the pause after a failure ends with the return, or does not begin when the question was from before it. An answer to a question from before the return does not count for it, and neither does a refusal while GitHub takes no more questions. <!-- sync: crates/kw-gui/src/outcomes.rs::unheard -->
- When GitHub does not answer about a pull request, the line and the list say that it is not known, and why, until it does. An answer about another one changes nothing, and what was wrong with another one is told as such. <!-- sync: crates/kw-gui/src/outcomes.rs::trouble_with -->
- Of two answers the one to the later question counts, whichever comes last. <!-- sync: crates/kw-core/src/absence.rs::hear -->
- A pull request of a branch that is new to the worktree is not told, because nobody knows whether it was there before.
- What is known is kept for each branch. A worktree that goes to another branch and comes back has no news because of that. <!-- sync: crates/kw-core/src/absence.rs::Branches -->
- GitHub is asked about a branch that had a pull request also after the branch was deleted there. When it has no open one any more, and none that was merged or closed with the commits that are here, the line says that it is no longer open. <!-- sync: crates/kw-core/src/absence.rs::PullNews -->
