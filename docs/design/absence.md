# While you were away

In short:

- Whoever comes back sees a card that says what has happened meanwhile, then a line above the terminals, and, when they put it off, a count at the top of the sidebar. All three lead through the entries one after the other.
- The daemon notes what happens and what was looked at, so nothing is lost with the window or the daemon.
- Neither a prompt nor output is noted. The window names a task from what it already knows about an agent.

## Away and back

- Away is who has closed the window, locked the screen or left it to its saver, or has not touched the window for ten minutes. <!-- sync: crates/kw-core/src/absence.rs::AWAY -->
- Touching is a key, a click, or scrolling in the window. The time counts from the last one, and is kept to the minute, also over a crash. <!-- sync: crates/kw-gui/src/absence.rs::EXACT -->
- Back is who opens the window or brings it to the front. When it was in front all the time, it is who unlocks the screen or touches the window. <!-- sync: crates/kw-core/src/absence.rs::Presence -->
- The return starts with the card. Typing that continues ten seconds after the return turns it into the line, but the first key that brings the user back never folds it, and a click or scroll does not. <!-- sync: crates/kw-core/src/attendance.rs::CARD_TIME -->
- macOS tells every application when the screen is locked or shows its saver. It does so by names that Apple has not written down. <!-- sync: crates/kw-gui/src/screen.rs::Covers -->
- On Linux the desktop tells it on the session bus, or `systemd-logind` on that of the system, which also says whether it is locked already when the window starts. Where neither does, the ten minutes count. <!-- sync: crates/kw-gui/src/screen.rs::follow -->

## What is noted

- An agent waits for an answer, is done, or has failed. A run needs a decision. A check has passed or failed. There is a new conflict. The state of a pull request has changed. A finished turn that may still have background work is not told as done until that doubt is cleared, except once the agent has ended since then, and desktop notifications also withhold done while that doubt remains. <!-- sync: crates/kw-core/src/absence.rs::What -->
- An agent that is done or has failed is told also when it has ended since then. A turn that ends counts also when the next one begins at once, for agents that report by hooks, except a turn whose empty task list keeps a short grace wait open while a new turn begins. One in a folder of no worktree is only in the sidebar and in notifications, because what was looked at is kept by worktree.
- More output is no news, and neither is a worker that is done, because its coordinator hears of it.
- Of each agent, check, conflict, and pull request only the last news is kept. Who has got an answer meanwhile, and a conflict that is gone, are taken out. The card, the line, and the live list show only what the daemon has now, except that a put-off list keeps its saved entries. <!-- sync: crates/kw-core/src/absence.rs::Chronicle -->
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
- "Mark all as seen" empties the list, including entries that arrived during a walk and were shown in it. What the list does not have yet comes the next time. Only the user can do that, and no agent in one of our terminals. Whoever is in none counts as the user, as everywhere in `kw`. <!-- sync: crates/kw-app/src/engine/news.rs::see_news -->

## The card, the line, the list, and the sidebar

- The card lies over the upper right of the terminal for a short time, says how long the user was away, lists the most urgent entries and how many more there are, and has "Go through them" and "Later". It is no dialog: it takes no keyboard, what is typed goes to the terminal, it changes no terminal size, and only clicks on the card act on it. It moves in once and stands still when the system asks for less motion. <!-- sync: crates/kw-gui/src/absence.rs::news_card -->
- The line is above the terminals, such as "Away for 42 minutes · 1 waits for you · 1 check failed · 3 done", with "Go through them" and "Later". It is orange when something that is still shown waits for the user, covers nothing, and never takes the keyboard. <!-- sync: crates/kw-core/src/absence.rs::summary -->
- "Later" clears what the window knows about the return, so GitHub is asked in its usual rests rather than as after a return, and takes the card and the line away. What the return told, including a pull request whose state is not known yet, stays at the top of the sidebar as "To look at: N", where N counts only told or walk-outstanding entries not looked at yet. <!-- sync: crates/kw-core/src/attendance.rs::put_off -->
- Put-off entries stay in the list from the snapshot even when the daemon replaces or drops the event, and new entries are not added; a worktree that is gone is not counted or listed. A moved completion is shown in the worktree it is in now, and opening the old worktree or removing it does not hide it. Typing in the worktree on the screen does not take them, and an answer from GitHub does not either; N drops when a worktree is opened or an entry is looked at, and the saved list drops them so closing and opening the window does not bring them back.
- A check whose current evidence is not its own, including after a later run was interrupted, and a decision or agent request answered elsewhere are over. Opening an entry from that list starts the walk line and ends the put-off count.
- Without news there is no card and no line. "What happened while you were away" in the list of commands shows the list again.
- When the sidebar is hidden, the count stands on the sidebar button in the title bar.
- What was told on return when it is put off, and where going through the entries stands, are saved with the look of the window, so closing and opening it keeps "Later" and N, and continues a walk where it was. <!-- sync: crates/kw-core/src/ui.rs::Ui -->
- A new absence after the window is open, such as a locked screen or ten minutes without input, starts a new card and keeps put-off entries and outstanding walk steps in it until they are looked at. If a new return brings news while a put-off list was saved, the card shows the new news and saved put-off entries, even before the window reports that it is in front; a saved card or a saved line without a walk keeps them across another restart. Older stored looks still open.
- The list has three groups: needs an answer, needs a look, and done. Each entry shows the name of its task and a button that says what it does: answer, show the output, show the order of merges, or review the changes. <!-- sync: crates/kw-gui/src/absence.rs::news_sheet -->
- A finished agent, whether done or failed, leads to the review of its uncommitted changes, else to the review of its branch when it has commits, else to its terminal. A plain-folder project goes straight to the terminal; without a worktree it uses its registered terminal if it still has one, and is over otherwise. <!-- sync: crates/kw-gui/src/absence.rs::finish_agent -->
- Git is asked fresh for the worktree the agent is in now, never a historical one once it has none, without blocking the window. A failed question is told and leaves the entry unopened; an answer is ignored after the user moved on, lost presence, returned after idle, or the agent's worktree changed or cleared.
- The entry counts as opened and becomes looked at only when a review or its registered terminal opens, once; a clean completion without a registered terminal is over rather than looked at. Only that exact entry becomes looked at, the rest of its worktree's news stays, and an entry whose agent is gone is over.
- Going through them keeps the list from when it started, so "2 of 5 · The check has failed · fix-login" stays right even when opening a worktree marks all of its news as looked at. Each entry is remembered as opened, also out of order, and the walk continues at the first one still outstanding. Nothing advances by itself. <!-- sync: crates/kw-core/src/attendance.rs::Going -->
- "Next", the shortcut, and the next entry's line open one at a time; an entry already over when opened says so and can be left behind, and a check followed by another check is over.
- A saved walk restores with its progress and takes in events from while the window was closed, and the list shows its outstanding entries together with what is unread now. A walk started with no return shown becomes the line and is saved like one, and its return is kept for pull requests. Handled steps of a saved walk are remembered as handled when it restores.
- Opening an entry from the list joins late entries to the walk first, so acknowledging its worktree cannot drop them, and records each opened entry once; an over entry opened from the list is told to be no longer there. Late entries join the saved walk as the daemon tells them, so a replacement shows the earlier step as over instead of erasing it, and only the late entries themselves are acknowledged.
- Clicking "Later" during a walk keeps its outstanding entries and what it showed from new news in the put-off list. List rows and walk steps identify a result by its exact event, so two checks with the same subject stay separate, while a completion that moves to another worktree stays the same step and resolves to the worktree it is in now. Its line and the list name that worktree, even after it was opened.
- At the end the line says that everything was looked at, and offers the order of merges when there is something to merge. If news arrives meanwhile, also after the return or while a finished walk stands, the walk takes it in and does not end before it was looked at; clicks and typing during a walk do not acknowledge it without opening it. An entry left behind as over is handled and does not come back into the put-off list when the line is closed.
- A click on a notification goes straight to its agent, as before.

## Pull requests

- Only the window asks GitHub, so nobody asks while it is closed. The first answer after the return belongs to the summary, and later ones to the next. <!-- sync: crates/kw-core/src/attendance.rs::Homecoming -->
- Worktrees with an open pull request are asked about once after each return, also when their project is folded or there is an answer from right before. They come before all others, and the pause after a failure ends with the return, or does not begin when the question was from before it. An answer to a question from before the return does not count for it, and neither does a refusal while GitHub takes no more questions. <!-- sync: crates/kw-gui/src/outcomes.rs::unheard -->
- When GitHub does not answer about a pull request, the line and the list say that it is not known, and why, until it does. An answer about another one changes nothing, and what was wrong with another one is told as such. An unknown pull request saved in a walk can be opened whenever its worktree still exists. <!-- sync: crates/kw-gui/src/outcomes.rs::trouble_with -->
- Of two answers the one to the later question counts, whichever comes last. <!-- sync: crates/kw-core/src/absence.rs::hear -->
- A pull request of a branch that is new to the worktree is not told, because nobody knows whether it was there before.
- What is known is kept for each branch. A worktree that goes to another branch and comes back has no news because of that. <!-- sync: crates/kw-core/src/absence.rs::Branches -->
- GitHub is asked about a branch that had a pull request also after the branch was deleted there. When it has no open one any more, and none that was merged or closed with the commits that are here, the line says that it is no longer open. <!-- sync: crates/kw-core/src/absence.rs::PullNews -->
