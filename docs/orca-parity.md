# Orca porting status

The baseline is commit `4ae7b321` of 2026-12-21, pinned in `docs/orca-upstream.toml`. Orca releases daily, so compare against this commit, not `main`.

Status: `candidate` (scope not settled) → `planned` → `in progress` → `done`. `excluded` if decided not to port. `done` means that it is built, tested, and reviewed. What differs or is left out is listed below.

## Features

| Feature | Orca location | Status | Crate |
| --- | --- | --- | --- |
| Worktree creation, listing, cleanup | `src/main/git/worktrees`, `src/shared/worktree` | done | `kw-core`, `kw-app`, `kw-git` |
| PTY sessions and a surviving daemon | `src/main/daemon`, `src/main/pty`, `native/orca-terminal-host` (Rust) | done | `kw-term`, `kw-ipc`, `kw` |
| Agent launch | `src/main/agent-launch` | done | `kw-core`, `kw-agents` |
| Agent status tracking (hooks, OSC 7501) | `src/main/agent-hooks`, `src/shared/program-status` | done | `kw-core`, `kw-app`, `kw-agents` |
| Summaries from harness titles on tabs and agent rows | `src/shared/agent-status/title/agent-title-decoration.ts`, `src/shared/agent-status/presentation/agent-row-conversation-name.ts` | done | `kw-core`, `kw-gui` |
| Plan limits | `src/main/rate-limits` | done | `kw-core`, `kw-agents` |
| Session save and restore | `src/shared/workspace-session`, `src/main/persistence` | done | `kw-app`, `kw-host` |
| Agent orchestration | `src/shared/orchestration`, `src/main/runtime/orchestration` | done | `kw-core`, `kw-app`, `kw` |
| Diffs and source control | `src/main/git`, `src/renderer/src/components/{source-control,right-sidebar,diff-comments}` | done | `kw-core`, `kw-app`, `kw-git`, `kw-gui` |
| File explorer, editor, preview of Markdown, quick open, search in files | `src/main/filesystem`, `src/renderer/src/components/{editor,right-sidebar,file-actions}` | done | `kw-core`, `kw-app`, `kw-host`, `kw-gui` |
| Computer use | `src/main/computer`, `native/computer-use-{macos,linux}` | done | `kw-core`, `kw-app`, `kw-desktop`, `kw` |
| CLI | `src/cli` | done | `kw` |
| Window: sidebar, tabs, splits, terminals, notifications | `src/renderer/src` | done | `kw-gui`, `kw-core` |
| Groups of projects, pictures of owners, icons of agents | `src/shared/sidebar-list`, `src/renderer/src/components/agent/icons` | done | `kw-core`, `kw-app`, `kw-gui` |
| Keeping the computer awake | `src/main/power` | done | `kw-app`, `kw-host` |
| Ghostty settings import | `src/main/ghostty` | done | `kw-gui`. Nothing is imported: they are read at each start |
| File watching | `src/main/ipc/filesystem/watchers`, `src/main/ipc/filesystem/watcher-process` (with their tests beside them, such as `watchers/filesystem-file-watch.test.ts` and `watcher-process/native-subscriptions/parcel-watcher-file-subscription.test.ts`) | done | `kw-host`, `kw-app`, `kw-ipc`, `kw-gui`. Shallow folder and per-file watches of visible paths, with link rebinding, a 30-second sweep, and polling where watching fails, see [open decisions](decisions.md) |

Bots, the mobile app, the built-in browser, the emulator, voice, and external issue tracker integrations are not in the table. The user decides if they are needed.

Orca's terminal view is xterm.js, and `src/main/ghostty` only imports settings. So there is no original to port for Ghostty integration; it must be designed new.

## Intentional differences

If porting introduces a difference, record it here with the reason. Features Orca does not have go in [Added features](#added-features).

| Difference | Reason |
| --- | --- |
| [Subfolder recognition](#subfolder-recognition) | User decision. Orca has a bug here |
| Sidebar spacing | Worktree rows are 30 or 44 and agent rows 28; Orca estimates 28 + 6 for a group header plus 4 above it and 116 plus its own padding for a default row, has a virtualizer gap of 0; worktree rows have 6 pixels of bottom padding except a row followed by another of the same nested family (then 0), nested rows add 4 pixels above unless they are a first child (then 6, 4 or 0 by card style), and each nested family that ends at a row adds 7 pixels below it; reserves 4 pixels above every header after the first except right after a collapsed Pinned header, renders that padding except while actively sticky, and uses a half-unit gap in compact agent lists. The extra room keeps each project one group while the whole row stays clickable |
| An agent tab and row use the terminal-title summary after the agent's process started, applied once at least 100 ms have passed after that start unless it carries the agent's activity mark, only for the agent in front of the terminal when the title arrived, without its activity mark and with Pi and OMP brands, their idle-compaction marker, folder suffix, and OpenCode's native `OC \|` header stripped, and fall back to task or kind; a plain terminal tab keeps its title as written, then program or folder. Orca also strips activity marks without the extra `✓`, `⏳`, `⚠`, `▣`, and variation selector marks that we strip from agent titles, and does not ignore shell prompts or agent launch commands in the title, while we keep such words when the title starts with the agent's activity mark; plain terminal titles are kept as in Orca, while an ended agent's tab still loses the activity mark. Orca also makes a generated title from prompts and keeps it until another arrives | Issue #97 asks for the harness summary. A title made from a prompt is not what the harness says. the extra marks are stripped as decoration from agent titles, and shell-written titles must not name the agent; a shell-written title changes no status, shell-like titles after exec wait for the agent's own title while a known in-front agent's later title still changes its status, Codex state segments are dropped from names with folder-matching segments ignored unless a non-state segment matches a folder and another state word is present, only folder names up to the workspace root count, a bare folder title named like a state or permission word rests, Action Required winning over other states, otherwise the first state winning, and a spinner winning over it while a bare state word maps like a pipe state segment, Pi state markers including a spinner after the brand and OpenCode native titles also decide status with Pi maintenance giving no signal and OpenCode's optional wrapper and OC header stripped together, empty OpenCode sessions give no summary, dead foreground group leaders, a fallback to an already in-front agent, and agents below a transparent foreground relay whose inner terminal has their group in front reach their agents and their titles, including unmarked resting titles and version-suffixed interpreters, apply while other applications' terminals and interpreter script arguments that are not absolute relay paths are not attached, and an unstable unmarked title is held only for the after group when the before group is unknown or the agent's, while a marked title tries both, an unmarked title is claimed for an agent whose group was in front at its time, with a folder match or last marked title allowing a shell-like title and skipping the delay, and without a known workspace only the agent's own folder counts, and prompts still require the agent's own group for typing, titles require the agent's own group or a same-kind descendant's group under a wrapper, a title with a mark that only the agent's kind writes is accepted while a child group is in front, while a shared spinner alone does not mark ownership or skip the exec check and Claude rejects an unmarked title unless it was already used with one, a title belonging to no agent clears title-only working evidence so silence can expire it, an unmarked title sampled with a separate child group in front is dropped and only one from the agent's own group is held for its owner, marked titles arriving from a known agent in front apply even with an older timestamp, as do marked titles for an agent with an unknown process start, an unmarked title written after the process start, including early ones, is applied once the delay passes only if it is still the same non-shell title and matches a folder or last marked title, a shell-like title matching a folder is exempt, shell job specs such as %1 are rejected, and an unmarked title after a return is held and claimed while its group stays in front, and a child editor in the agent's own group may give an unmarked title to a Codex, Pi, or OpenCode agent as a known limit, that after exec an unmarked title already present is ignored until a later one, that a Grok resting title's trailing suffix is removed, and a child program that edits in the agent's own process group can still give an unmarked title to such an agent; and hold unmarked titles briefly after returning to the foreground using the title's timestamp, claiming them on a later scan while the group stays in front unless a newer title or leaving the foreground drops them, while first discovery is not a return, shortened folder prefixes, Gemini state and identity titles with context are no summary while Gemini work content keeps its summary, and folder names outside every workspace include the repository root. Orca puts a provider's session name before the live title except for OpenCode, while we show the live title first and keep only the user's name above it |
| After a permanent removal a merged branch is deleted without asking the remote, and a squashed or rebased branch stays; Orca fetches and compares changes | Deleting must work offline. A branch that stays loses nothing |
| Shortcuts are in `[keys]` of `settings.toml`, which counts as soon as it is saved; Orca has `keybindings.json` with a part for each system, which it reads at the start. No key pressed twice, no `Mod`, and no choice whether the terminal comes first | One file for everything the user chooses, and it belongs to one computer |
| Removing a worktree archives it by default; Orca deletes it | Uncommitted work survives a mistake. Deleting is still possible after confirming each kind of loss |
| Computer use on macOS needs the window in front for the pointer; Orca also sends clicks, scrolls, and drags to windows in the background | Orca uses private functions of SkyLight for it, which any update of macOS may break |
| Keys for an application in the background go to the window that has its focus, and are refused for any other one | The same: only the public call is used, and it cannot name a window |
| An action in a window that takes more than four seconds to read is never called without effect; Orca has no such limit | Before and after are too far apart to compare, and reading it twice more can take longer than an agent waits |
| Computer use on Linux is Rust in the same helper; Orca runs a Python script | No Python with bindings has to be installed |
| Under Wayland there are no screenshots, keys, or pointer for other applications; Orca tries the tools of some desktops | They differ by desktop, and some ask the user each time. Elements work everywhere |
| A picture on X11 is refused when another window covers it and there is no compositor; Orca shows the other window | The other window may show what nobody asked for |
| Clicking a text field on Linux needs the pointer; Orca runs its first action, which in GTK is the same as Return | It would send a form that is not finished. The action is listed as `activate` and can be asked for |
| `paste-text` is refused on Linux when the clipboard holds anything besides plain text, such as a formatted copy from a browser; Orca loses it | Rule 2 in `AGENTS.md` |
| An index without a window is refused when the window it would act on is not the one the agent has read last; Orca looks it up in the new window | The same number would be another element |
| The pointer is refused where another program's panel or dialog lies over the window, at both ends of a drag | A click must not reach a question of the system |
| The helper obeys whichever program of the user has started it; Orca checks who is at the other end | It speaks only with its parent, through pipes. Checking the other end needs a stable signing identity. See [open decisions](decisions.md) |
| `kw computer permissions` only tells what is allowed, and `--request` lets the system ask | A command that looks must not open windows |
| Worktrees that somebody else made are always shown; Orca hides them until the user asks for them | Agents make worktrees themselves, and what runs in one would be out of sight |
| A worktree whose folder is gone stays in the window while a terminal, unsaved text, or notes are left in it; Orca removes the row and ends its terminals | A disk may only be unmounted |
| Terminals of the app get a `LANG` when the desktop sets none; Orca leaves it empty | Programs would take Korean and other letters apart. Ghostty does it, too |
| "Refresh" in the menu of a project; Orca has none | The user asked for it. Changes are noticed without it, too |
| Commits of a detached worktree are put on a branch before it is deleted, and nothing is deleted when that fails; Orca does it afterwards and warns | Rule 2 in `AGENTS.md` |
| Unknown state (git failed, sessions cannot be counted) blocks removal | Rule 2 in `AGENTS.md` |
| Programs that work in a worktree block its removal wherever they were started, and a missing folder needs a confirmation of its own | The same rule: a shell does not report every `cd`, and a disk may only be unmounted |
| A terminal cannot end itself by removing its own worktree; Orca answers the command first and then ends the terminal | The command would never hear that the removal failed |
| A permanent removal of a worktree with submodules always needs a confirmation; Orca does without when they are clean and pushed | Their stashes, branches, and reflogs are in the git data of the worktree, which no check of files and pushes covers |
| Scrollback is kept by libghostty in the daemon, 10,000 lines instead of 1,000 | One terminal state serves restore, attach, and `kw` reads |
| Emoji in worktree names are dropped; Orca turns them into words | A name table of thousands of entries for a rare case |
| Without a remote or a `main` branch, Orca's fallbacks apply; with a remote but no known default branch both ask for a base | Same behavior, noted because the message differs |
| Agents are found by their process, hooks only add detail; Orca relies on hooks | An agent is recognized in every folder and terminal, also without hooks |
| A prompt the agent wrote itself, such as the notice of a finished task, leaves every open question open | Nobody has answered it |
| Hooks are given per run where the agent allows it, and added for all runs by the daemon at its start, as Orca does. What the user has taken out or changed stays so; Orca writes it again at its next start. When the login shell does not tell where the settings of the agent are, nothing is written, and neither is anything before the user was told; Orca tells nobody | The user has said what they want in their settings |
| Subagents of Grok, Gemini, Copilot, OpenCode, and extensions of Pi are shown one by one, with the one that started them | Orca lists them for Claude Code and Codex. The user wants to see them for each |
| A permission Copilot asks for stays open until every tool that had begun by then is done, or the turn is over; Orca ends it with the next event of any tool, and an error Copilot gets over counts as work there and as nothing here | A prompt is typed only when nothing is open, and Enter would allow something nobody has read |
| Hooks call `kw` over the daemon's socket instead of a local HTTP port | No open port and no token to protect |
| Agents start as an argument of the login shell (`-lic`); Orca types the command into a ready shell | The prompt never passes through shell syntax. A startup file that replaces the shell loses the agent, which `kw` reports |
| Pi gets its prompt after `--`; Orca passes it without | Pi 0.85.1 reads `--` as the end of the options, and a prompt may begin with a dash |
| A lost Enter is repeated once, after 1 to 2 seconds without a report, but not after a command such as `/model`; Orca reads the input line of the agent and tries for up to 20 seconds | Nothing depends on how an agent draws its input line. An agent that is still starting is refused instead |
| A prompt to an agent that has not told what it is doing, or whose title would not show a question, needs `--unsure`; Orca writes the trust of Codex and Claude itself and then types | We do not change trust, and Enter could give it |
| Escape or Ctrl-C ends the turn of any agent known by hooks or its title when nothing follows for three seconds; Orca has rules for each agent, such as Escape twice for OpenCode and never for Grok | One rule for all, and the next report corrects it. For a program that reports itself, both take a rest right after the key for an interruption |
| What a program had told about itself becomes unknown when it withdraws that; Orca removes the agent from its list | The agent still runs, and we find it by its process |
| While a question is open, no other call of the same agent ends it either, also one that only begins, and several questions are kept; Orca keeps the last one and ends it with the next call that begins. Calls are told apart by id, tool, and input | A prompt typed too early would answer it |
| Notes about lines have no level for a whole file and take no reply, and nothing is sent to an agent that asks something | A question would take the note for its answer |
| Limits come from the agents only | We never touch their tokens. Those of single models, such as Fable, come from Claude Code itself, where Orca asks the service with its token |
| The conversation of a Claude Code that has no hooks of ours is read from the note it keeps about itself | Orca knows only what its hooks report. Users start `claude` in a shell, too, and its restarted terminal would begin from nothing |
| The status bar has only the limits of agents that work in the selected project, and one number for each; Orca shows every provider and folds them together when there is no room | User decision. All of them in a row were too long. A click opens a panel upwards with every limit, as in Orca |
| Cursor is no agent of its own; Orca has both | User decision. Its program is Grok under another name, so everything about it was there twice |
| Nobody asks for limits for 30 seconds after the user did | Orca has no pause. The user wants one, so that no provider limits us |
| A report counts only from the terminal of the worker and names the worker; Orca asks for task, dispatch, and outcome | One id is in the brief as a complete command, so there is little to mix up |
| A worker whose start shows no effect keeps its task running and is marked unconfirmed; Orca blocks the task | The same authority, one state less |
| Workers cut off by a restart keep their task until somebody restarts or abandons them; Orca frees the task when the terminal is gone | The conversation can go on, and two agents would do the same work |
| The answer to a decision is sent to the coordinator as mail; in Orca nobody is told | The coordinator would have to keep asking |
| Mail counts as read when `kw` has printed it; in Orca the agent confirms it. `kw mail list` shows all of it again | Less for agents to get wrong |
| What a worker had not read is listed for the coordinator when it ends; Orca puts it back into the queue | The coordinator decides whether it still matters |
| `--wait` waits as long as it is told, without signs of life in between; Orca prints them | The command says when the time is up, with its own exit code |
| A worker that is missing after a restart of the daemon does not count as a loss of its task | The daemon ended it, not the task |
| Workers may not settle, stop, or answer for work that is not below their own; Orca leaves that to the brief | One confused worker would undo the work of others |
| No groups by kind of agent or worktree, message types, priorities, or receipts of repeated requests | Not needed by a coordinator so far; `all` reaches every worker of the run |
| Discarding refuses the whole selection when one file has changed since it was listed, or something else is in the place of a deleted file; Orca checks only for paths that lead outside | Rule 2 in `AGENTS.md`: an agent may still be writing |
| Files with conflicts are marked as solved by an action of their own, also through the daemon | Staging them by mistake ends the conflict for git |
| Clean filters and text conversions of git are not applied in comparisons, and pointers of Git LFS are shown as text | They run programs of the repository while somebody only looks |
| A push to a fork keeps the branch that is followed; Orca makes it follow the fork | The user has set up two places on purpose, one to pull from and one to push to |
| A push never goes to a branch with another name, unless the refspec of the remote says so; Orca does that for remotes other than `origin` and `upstream` when it is not their main branch | Which branch is the main one has to be asked over the network there |
| The list of worktrees shows changed lines, commits ahead and behind, uncommitted files, and conflicts; Orca shows only the pull request and its checks there | What several agents have done should be visible without opening each worktree |
| A pull request of a fork goes to the project it comes from, when that is a remote called `upstream`; Orca opens it in the fork itself | The site of GitHub does the same, and a request inside of the own fork is rarely meant. The dialog names both projects before anything is done |
| A host like `github-work`, without a dot, does not count as GitHub; Orca takes it for a server of a company | It is a name of the user's own for ssh, which `gh` does not know |
| "Push and create" is one request to the daemon, which pushes after its last check; Orca answers that a push is needed, pushes, and asks again | Nothing is pushed for a request that cannot be made |
| "Merge base" merges what the worktree was made from; Orca has only a rebase | A merge rewrites no commits |
| Pull requests of GitHub only, through `gh`; Orca also has GitLab, Bitbucket, Azure DevOps, and Gitea | GitHub first. The port takes others |
| The dialog for a new worktree starts with Enter; Orca wants Command or Control with it | One line is the usual prompt. Shift+Enter begins another |
| A permission and a question have their own words in the list; in Orca both look the same | A permission takes a second, a question needs thought |
| No stash, amend, force push, or rebase | Agents and the user have a terminal beside it, and none of them can lose commits by a click |
| Only visible folders, open files, and preview pictures are watched, shallowly and per file; Orca watches the whole repository with its sidecar and also has shallow and per-file watchers | No watcher process follows the whole repository, and a folder such as `target` stops when it closes. Missing or retargeted links are rebound in place and watched again, links that lead outside the workspace or into git data are left out on their own and polled while the rest stays watched, attribute-only macOS events whose size and times did not change are ignored as read-only mappings raise them, and a full queue on Linux asks for all watched paths again, while the 30-second sweep catches anything else |
| Files that are not UTF-8 can only be read; Orca saves them as UTF-8 after a question | Bytes that could not be read would be lost |
| Files up to 10 MiB open in the editor instead of 50 | The editor keeps text, colors, and history in memory |
| Quick open leaves out what git ignores, and offers everything else, `.vscode` and `.husky` included; Orca lists ignored files as far as there is room, and has a fixed list of folders it hides | Build output would hide the files somebody wants. An ignored file opens from the explorer |
| Creating, moving, and deleting in the explorer cannot be undone there, and one thing is selected at a time | Deleted files are in the trash. Undoing beside working agents needs checks of its own |
| Folders dropped into the explorer are copied under a name of their own first, and links in them are counted for the user | Nobody takes half a copy for a whole one, and nothing is missing without a word |
| Closed tabs come back from one list for the whole window, 30 at most | The last one closed is the one meant, whichever worktree it was in |
| Markdown has its views in one tab, with the source and the preview side by side as a third; Orca opens a preview as a tab of its own | One file is one tab, with one unsaved text |
| `schema.prisma` has no colors. Orca gives it those of GraphQL | The grammar of GraphQL cannot read a model of Prisma, so only a few words would have a color |
| The preview of Markdown can only be read. Orca also has a rich editor | The source beside it does the same without changing the form of the text |
| Pictures from the web are loaded in a preview only after a click, or with a setting | The address could carry away what an agent has read |
| Animated pictures stand still in a preview, and pictures in a drawing are left out | Every frame would be kept in memory, and the drawing could open any file |
| Very deep, long, or large Markdown has no preview, and the window says why | It would end or stop the window |
| Mermaid diagrams are drawn by a library in Rust, in a process of its own, and not by Mermaid in a browser | There is no browser here. Some details of a diagram look different, and tags in its words are left out |
| A preview has no formulas, `[[links]]` to documents, or export as PDF, and a single line break is a blank as in CommonMark | Not yet done |
| The name of a language in Markdown counts as `rust`, `Rust`, `RUST`, and as it is usually written, such as `GraphQL`; Orca takes any mix of capitals | The library looks for the exact name, so each spelling is made known by itself. Nobody writes `rUsT` |
| A script without an ending has the colors of the program in its first line also in the review and with a name such as `.xinitrc`, but only from when it is opened; Orca looks at it only in the editor, and again after each key | The review shows what is saved, so its colors do not flicker. Somebody who begins a new script opens it again |
| `<style lang="scss">` and `lang="less"` in Svelte and Astro have the colors of CSS, and so have files in SCSS; Orca has colors of their own for both | The library for colors has no grammar for them |
| A block of code of more than 32 KB has no colors in the preview of Markdown. Orca colors it, and only does not remember the result | The library colors a block while the window draws, so a long one would hold the window up |
| Scripts in Svelte and Astro are read as TypeScript, also with `lang="js"`; Orca reads those as JavaScript, and in Astro also a `<script>` without `lang` | JavaScript is part of TypeScript, so only text that is no JavaScript looks different |
| Icons of files show the language or tool, in color, and there are no themes of icons from plugins | A list of files is easier to read. We have no plugins |
| The indentation of a file is found out from its text, and follows its language when there is none; Orca always uses two columns | Agents and formatters of the project keep to it |
| Deleting a worktree, or taking its project off the list, asks about unsaved text also on the command line. A worktree that was removed by other means stays in the list until its unsaved text is given up | The daemon keeps that text, and would lose it with the worktree |
| A link that leads outside of the workspace can be opened but not written through; Orca writes it when the user opened it | Another worktree or the user's settings may be at its other end |
| `kw` starts the daemon itself; the `orca` command needs the running app | Agents and scripts work without a window |
| Groups of projects have one level and are made by hand; Orca has groups in groups, and imports a folder as one | One level answers "which kind of project is this"; more can follow when somebody misses it |
| The computer stays awake while agents work without being told to; in Orca this is off at first. There is no switch for the screen, an agent that has finished counts for another minute, and one that still tells by its title that it works counts for as long as it does, where Orca stops after two hours | The user asked for it. An agent that is told to go on right away finds the computer awake |
| The icon in the menu bar of macOS counts the agents that wait, work, failed, or are done, and its menu lists them; Orca's only has a dot when something happened while the window was hidden. Ours has no entry that also ends the daemon with all agents, and there is no such icon on Linux, where Orca can have one | The user wanted to see what runs without the window. `kw daemon stop` ends the daemon, after a look at what runs |
| Notifications also come while the window is closed; on macOS those of Orca end with it | The agents go on, and may wait for an answer |
| Notifications have the sound of the system, which is what Orca does at first. Its other sounds, one of the user's own, and their volume are not ported. On Linux we name a sound, where Orca leaves it to the desktop | The system can turn the sound off for each app. Many desktops on Linux play nothing unless a sound is named |
| Every agent that waits, failed, or is done is told, also when several are at once; Orca leaves out most of those that come from one workspace within five seconds | Each names another agent, and one that is left out would never be told |
| macOS asks with the first notification that matters whether it may show any, and what comes before the answer is kept; Orca asks at its first start with a notification of its own | Nobody is asked before there is a reason, and the first agent that waits is not missed |
| A click on a notification that starts the application leads to its agent, unless the daemon needs more than half a minute | The agents go on without the window, so one from before can still matter |
| Notifications on Linux stay until the desktop puts them away; Orca can take back those that are over | The library shows one and waits for the click in one step. This can follow |
| A new version is told with a link in the status bar, nothing is downloaded, and the user can ask GitHub at once from the command "Look for a new version now" or the settings; a start asks again after a few hours, where Orca checks at most once a day. Orca can include prereleases with Shift while checking, even on stable; here both automatic and manual checks use the installed channel. Orca downloads and installs it with a restart | Packages come from several places, an app that updates itself is not ported yet, a release should be found without waiting a full day, and channel selection is not ported yet |
| A daemon of an earlier version always goes on until the user restarts it; Orca replaces one without terminals by itself | One rule is easier to foresee, and nothing ends without a click |
| Whether notifications are allowed is looked up at the start and when the window comes to the front; Orca looks every few seconds while its card is open | Whoever comes back from the settings brings the window to the front |
| The first questions are about the agent and its hooks, the look, the project, and its tests; Orca also asks about GitHub and notifications, and can clone or create the first project | Nothing here needs the tool of GitHub, and notifications are all on, with a switch for each kind in the settings. Cloning and creating are not ported yet |
| One tour goes through the whole window, darkens the rest of it, and leaves out what is not there; Orca has several short ones that point at a tab, a split, or a new worktree while the window can be used, and end when their part goes away | The user asked for every button to be explained at the first project |
| Only owners on github.com have a picture | Orca also knows other hosts by their issue trackers, which are not ported |
| Enter alone does not confirm the end of a terminal or a paste that could run commands. Tab and Enter do, or a click | These questions can appear while the user is typing for the terminal |

### Subfolder recognition

Orca fails to recognize an agent started in a subfolder of a git repository (such as `packages/app` in a monorepo) (user report, 2026-12-22). killerwhale must not have this problem. Which Orca code causes it has not been confirmed yet. Start by reproducing it when porting this path.

| Situation | Result |
| --- | --- |
| An agent is started at the repository root, a direct child folder, or a deep folder | All show as agents of the same workspace |
| Started in a subfolder of a linked worktree | Belongs to that worktree, not the main repository |
| `kw agent start --worktree` names a folder below the worktree, also as `.` | Starts in that folder, and belongs to the worktree |
| git fails while an agent is found in a worktree inside of another one that is not listed yet | Belongs to no workspace until git answers, and never to the one around it |
| A script of the user starts the agent in another folder, or becomes the agent there with `exec` | The agent belongs to the folder it runs in itself, not to that of the script |
| An agent starts another one in another worktree | Stays with its own workspace. One that an interpreter runs looks like a script until it has reported through a hook, so before that it is taken for being where one of its own kind is that it has started |
| The agent `cd`s into a subfolder while running | Keeps being tracked as the same agent |
| The worktree is moved while the agent runs, also when another worktree takes its old place | Stays with its own workspace. The process tells where it is now, and where the system does not tell, the move does |
| Entered through a symbolic link or a path with different letter case | Same workspace if the real path is the same. On macOS also when the folder was deleted, made again with its name written differently, or it or a folder above it was renamed that way, as far as the volume ignores letter case |
| Another registered workspace (submodule, nested repository) is inside the workspace | Belongs to the innermost workspace |
| The folder of a deleted worktree, also a locked one, was made again as an ordinary folder of the repository around it | Belongs to the repository around it |
| A link to another worktree is in the place of a deleted one, also a locked one | Belongs to the worktree the link leads to |
| Names share only a prefix, like `/w/app` and `/w/app-old` | Different workspaces |
| A project is named on the command line by a folder, as in `kw project refresh .` or `--project packages/web` | Any folder of the project will do, also one of a linked worktree. One that does not exist names nothing, and only `kw project rm` wants the folder of the project itself |
| A subfolder is added as a project | Find and register the repository, and remember the chosen folder as the start location |
| Started in a linked worktree of a repository made with `--separate-git-dir`, where git cannot tell the main folder | Belongs to that worktree, if the repository is a project. If not, `project add` asks for the main folder |
| A linked worktree is added as a plain folder, before or after its repository | The repository owns it; there is no second project for the same folder |
| Belongs to no workspace | Not discarded; shown as "unregistered" |

Implementation constraints:

- Do not compare cwd and workspace paths with `==`. Keep exactly one function in core that compares normalized paths component by component and picks the innermost workspace, and have launch, hook reception, session restore, usage aggregation, and the CLI all use it.
- Keep the agent's actual cwd in a field separate from the workspace. Do not replace it with the repository root when launching.
- Do not stop at installing hooks in the project folder. Some agents do not read them when started in a subfolder (table below). Install them where they run regardless of the start folder, and keep a test that starts each supported agent in a subfolder.
- The function is `kw_core::project::owner`. `crates/kw-git/tests/subfolder.rs` covers the rows about folders with real repositories. `crates/kw-app/tests/agents.rs` covers agents: each supported one in a subfolder of a worktree without hooks, the root and folders below it, moving while they run, and outside every workspace. Which workspace a folder belongs to is the same function for agents and terminals, so links, letter case, nested workspaces, and folders of deleted worktrees are covered by the first file. `crates/kw/tests/cli.rs` finds a real process in a subfolder.
- A feature that uses this path can be changed to `done` only when there is a regression test for every row of the first table.

We checked in a temporary repository whether an agent started in `packages/app` reads project hooks placed at the repository root (2026-12-22).

| Agent | Started at root | Started in subfolder |
| --- | --- | --- |
| Claude Code (`.claude/settings.json`) | reads | **does not read** |
| Pi 0.85.1 (`.pi/extensions/`) | reads | **does not read** |
| Grok 2.0.21 (`.claude/settings.json`) | reads | reads (per `grok inspect`) |
| Codex (`.codex/hooks.json`) | not checked | not checked |

## Added features

| Feature | Reason | Status |
| --- | --- | --- |
| `libghostty` terminal | User decision | done |
| Archive and restore of worktrees | A mistake can be undone | done |
| Summary after an absence | The user, issue #47. Whoever comes back should not have to look through all worktrees | done |
| Ten reserved ports per worktree | Dev servers of parallel worktrees do not collide | done |
| VSCode-style code editor, with language servers and linters | User decision. Orca has only colors and its own search for definitions | done |
| Tree of agents, workers, and their subagents per project | User decision. `kw agent tree`, and the Agents tab of the window | done |
| Class diagram that shows a diff class by class | User decision, ported from the user's `draftsman`. `kw classes`, and "Classes" in the review of changes | done |
| Changes of all worktrees in one view, by file and by class | User decision. `kw changes --all`, `kw classes --all`, and "Worktrees" in the title bar | done |
| Worktrees that would conflict, with what is not committed, a line about it for the agents in them, both sides next to each other, and an agent that solves it | User decision. `kw conflicts`, and the sidebar | done |
| Checks of worktrees that the daemon runs, and that are out of date after the next change | User decision. `kw check`, and the tab "Merge order" | done |
| Files of a worktree before and after each turn of an agent, and going back to them | User decision. `kw rewind`, and "Go back to earlier files" in the window | done |
| Agents that go on by themselves when a usage limit is over | User decision. Off until the user says so; the window asks once. `kw limits --resume on\|off`, `settings.toml`, and the sidebar | done for Claude Code; Grok not tried live |
| Another agent or model goes on in the middle of a conversation | User decision. `kw agent replace`, and "Continue with another agent" | done; formats of transcripts not checked with all real agents |
| What a worktree and a task of a run have cost | User decision. `kw cost`, the sidebar, the tree of agents, and "Costs and scores of the agents" | done; not for Grok, prices of Codex and its names of models taken from Orca, tried only with written examples |
| How the work of each agent went in a project: first checks, and changes after a review | User decision. `kw score`, and the same dialog | done |
| New tests tried with the old code, where they have to fail | User decision. `kw check run --swap` | done |
| Window in the language of the system or of the settings | Orca has it, with eleven languages; here are English and Korean. The first language of the system counts, a missing text is English, and `kw` stays English, as there. [Languages](design/languages.md) | done |
| Encrypted backup of the settings in a git repository | User decision. "Back up or restore the settings…", and `kw settings`. [Backup of the settings](design/backup.md) | done; the keychain of Linux not tried live |
| Order to merge the worktrees of a project in | User decision. `kw merge-order`, and the tab "Merge order" | done |

## Moving the pinned commit

1. Check the difference between the two commits in the original directories of ported features.
2. Report to the user the changes to follow and not to follow.
3. Change the date and commit in both `docs/orca-upstream.toml` and this document.
