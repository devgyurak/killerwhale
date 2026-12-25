# Computer use

In short:

- Agents read and operate the windows of other applications with `kw computer`, once the user allows it.
- A program of its own does it, so that the permission does not cover everything else.
- The user comes first: an agent stops when the user takes the mouse.

Agents read and operate the windows of other applications with `kw computer`. `kw computer guide` is the text for them.

## A program of its own

- The daemon starts `kw-computer`, which lies beside `kw`, and speaks with it in lines of JSON.
- Applications can hang and system libraries can crash, and neither may end terminals.
- A call that takes longer than a minute ends the helper with everything it has started, and an idle one ends by itself. So an application that answers slowly is looked at once or twice after an action, and not until something changes. <!-- sync: crates/kw-app/src/computer/act.rs::LONGEST_POLLING -->
- Typing is refused beforehand when it would take longer than that. <!-- sync: crates/kw-desktop/src/linux/x11.rs::LONGEST_TYPING=Duration::from_secs(30) -->
- On macOS the helper is responsible for itself, so the user allows `kw-computer` and nothing else. It obeys whoever starts it: every program of the user can start it and use what the user has allowed, as with every other helper of this kind.
- Of the files in its folder it deletes only its own old pictures, and it refuses to work through a link in the place of that folder.

## Permissions

- `kw computer permissions` and the dialog "Permissions for computer use" of the window tell what is allowed.
- The system asks the user only with `--request` or after a click in that dialog. <!-- sync: crates/kw-gui/src/permissions.rs::Allowed -->

## Rules are in the core

- `kw-core` decides how a tree is printed, which shortcuts and applications are refused, and what an agent is told to do next.
- `kw-app` has the flow: look, check, act, look again, and say honestly whether the effect was seen. <!-- sync: crates/kw-app/src/ports.rs::ComputerUse -->
- The helper only reads and acts.

## Indexes

- Indexes belong to one terminal or workspace and to the last state it has read of a window.
- An old index is refused and never guessed, also when the agent has not said which window it means and the last one it has read is another one.

## The user comes first

- Nothing is brought to the front without `--restore-window`.
- Keys and pointer are refused when the window that should get them is not in front, except keys for the window that has the focus of its application on macOS.
- The pointer is refused where anything else lies over the window, at both ends of a drag, and text goes into the element with the focus only when that is in the window that was meant.
- On Linux they are also refused while the user holds a modifier key, which would change what they mean.

## Secrets

- Password managers are refused, also when they are to be started by a path or another name, password fields are never read, and neither texts nor pictures are logged.
- Screenshots are files in `computer/` of the data folder, readable only by the user. Those older than a day are deleted when the helper starts the next time.

## macOS

- macOS uses the accessibility interface, ScreenCaptureKit, and `CGEvent`.
- Two functions without a header are looked up when needed: the one that tells the number of a window, and the one that makes the helper responsible for itself.

## Linux

- Linux uses the accessibility bus (AT-SPI), which works in the background and under Wayland.
- Keys, pointer, and pictures go through the X server and are refused under Wayland.
- Reading sets `IsEnabled` on the bus of the session, because some toolkits build their elements only then; it stays set until the session ends.
- Pasting needs `xclip`, which stays to hand out the text when the helper has ended, and is refused unless the clipboard is empty or has nothing but text, which can be put back.
- Nothing is typed while another program has taken the keyboard, such as a menu or a question for a password.
- The X server tells it when it is asked for the keyboard with a time that has not come yet; taking it even for a moment would end the editing of a field in some programs. <!-- sync: crates/kw-desktop/src/linux/x11.rs::NOT_YET -->
- `scripts/live_desktop.sh` tests it with real windows on a screen of its own.
