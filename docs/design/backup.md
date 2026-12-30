# Backup of the settings

In short:

- The settings go encrypted to a branch in a git repository that the user chooses, and come back from there on any computer.
- Only the password opens them. killerwhale cannot recover it.
- Nothing is sent before the user has set it up, and what is there is never overwritten.

## What the user does

- "Back up or restore the settings…" in the list of commands, the part "Backup" of the settings, and `sr settings status`, `backup`, and `restore` do the same. `sr` reads the password from the terminal and takes none as an argument. <!-- sync: crates/kw-gui/src/backups.rs::BackupsForm -->
- The dialog offers the `origin` of each project, recommends a private repository, and says who else can read the one that was typed. Only for GitHub, and with the user's `gh`, can it know that. <!-- sync: crates/kw-core/src/backup.rs::Readers -->
- It also says that a branch in a shared repository is seen by everybody there, and may start their CI.
- Restoring begins with a list: date, computer, and what would change here. Nothing changes before one of them is chosen.
- An editor that saves at the same moment is not overwritten: the files are swapped in one step, and swapped back when it was not the one that was looked at. On a disk that cannot swap, such as one in the network, the old file is moved aside and looked at first, so for a moment there is none. It is put back when that fails, and by the next daemon when this one dies meanwhile. When the new one was in place already, the old one goes aside as `.settings.toml.killerwhale-old-1`. When only half of the new one was there, the old one comes back, also when somebody has emptied or deleted the file before that daemon starts. <!-- sync: crates/kw-store/src/text.rs::recover --> <!-- sync: crates/kw-store/src/text.rs::put -->
- What was in `settings.toml` before is kept, the last ten times, so restoring can be undone. <!-- sync: crates/kw-app/src/backup.rs::MOST_COPIES=10 -->
- In the terminal of an agent `sr` refuses to back up, list, restore, or stop it: whoever restores settings can turn anything on. That keeps an agent from doing it by mistake, not a program that wants to get around it. They can see the address and how it stands, as with the other settings. <!-- sync: crates/kw-app/src/engine/backup.rs::answer_backup -->

## Backups by themselves

- They are off until the user turns them on.
- A change is backed up ten seconds after the last one. <!-- sync: crates/kw-app/src/backup.rs::SETTLES=10_000 -->
- When it fails, it is tried again after a minute, then after twice as long each time, up to an hour. <!-- sync: crates/kw-app/src/backup.rs::RETRY=60_000 -->
- The settings say why it failed. A line above the terminals says it, too, unless only the network is missing.
- The key is in the keychain of the system, never the password, and neither is ever in a file of ours. Without a keychain only "Back up now" works. <!-- sync: crates/kw-vault/src/keychain.rs::SystemKeychain -->
- The entry has the name of the data folder. That of the place a folder was moved from counts as well until another key is kept, and forgetting takes out both. A folder that was not moved never looks at the key of another one, and neither does one whose old place somebody uses again. <!-- sync: crates/kw-vault/src/keychain.rs::SystemKeychain -->
- While backups move to another repository or get another password, the keychain has the old key and the new one. One is left once that is done, so a computer that dies meanwhile goes on with the backups that it had. Both stay when a backup fails, because it may have arrived, and until the user gives a password the next time: backups by themselves read the keychain and never write to it.
- A daemon that ends waits for a backup as it does for a worktree, up to eight seconds. Then its git is asked to end, which takes its locks away, and ended by force after two seconds. The backup comes after the next start. <!-- sync: crates/kw-app/src/backup.rs::LAST_WORDS -->
- The system is never made to ask for its own password while nobody has asked for a backup. A locked keychain is an error that is shown.

## In the repository

- The branch is `killerwhale/settings`. It shares no history with the code. <!-- sync: crates/kw-core/src/backup.rs::BRANCH=killerwhale/settings -->
- It has two files: `settings.sealed`, and a `README.md` that says what this is. Each backup is a commit.
- The commit names neither the user nor the computer, and its message is always the same. It ends with `[skip ci]`. <!-- sync: crates/kw-git/src/backup.rs::MESSAGE -->
- Repositories with SHA-1 and with SHA-256 both work. <!-- sync: crates/kw-git/src/backup.rs::Names -->
- Commits are made in a repository in the data folder, which is made anew when it is damaged or when git fails for a reason that is not known, so no project of the user changes. Only a folder with a mark of killerwhale is used or emptied for that. Another one in its place, or a link, is named and left alone, and of ours only what git has made is taken away. <!-- sync: crates/kw-git/src/backup.rs::OURS=made-by-killerwhale --> Hooks and signing that the user has set for their own work do not run.
- Nothing is ever pushed by force. When another computer was faster, its backup is fetched and ours comes after it, three times at the most. Then its password has to be the same, unless ours is meant to replace it. <!-- sync: crates/kw-app/src/backup.rs::TRIES=3 -->
- The newest 100 backups are listed, without those larger than 4 MB, and up to 64 MB together. That is what is read. git downloads the whole branch first, also what somebody else has put there. <!-- sync: crates/kw-git/src/backup.rs::MOST=--max-count=100 --> Older ones stay in the branch.
- When the newest thing in the branch is not from killerwhale, or has other files beside ours, nothing is added. What is below it can still be restored. What somebody has written into the `README.md` stays.
- A password or a name in an `https://` address is left out, because other programs could see it. In the other kinds it is refused, except that `ssh://` keeps the name. git gets it from where the user keeps it. <!-- sync: crates/kw-core/src/backup.rs::address -->

## Encryption

- AES-256-GCM with a new random nonce for each backup. The first line of the file says how it was made, and is authenticated with the rest. <!-- sync: crates/kw-vault/src/lib.rs::Header -->
- The key comes from the password with Argon2id, 64 MiB and three passes, a random salt, and a fixed text of killerwhale. <!-- sync: crates/kw-vault/src/lib.rs::PASSES=3 -->
- Whoever can write to the repository can also write these numbers, so there are limits to each, and to the time for all backups together. <!-- sync: crates/kw-vault/src/lib.rs::MOST_PASSES=16 --> <!-- sync: crates/kw-app/src/backup.rs::MOST_WORK -->
- A new password has 1,024 bytes at most. <!-- sync: crates/kw-core/src/backup.rs::LONGEST_PASSWORD=1024 -->
- A password that is easy to guess is refused, because everybody who can read the repository can try as often as they like. <!-- sync: crates/kw-vault/src/lib.rs::STRONG=3 -->
- Date, computer, and system are encrypted, too, and the length is rounded up. <!-- sync: crates/kw-core/src/backup.rs::BLOCK=4096 -->
- A wrong password and a changed file look the same. The window says that it can be either.
- Restoring an old version of the branch cannot be noticed by the encryption. The list shows the date of each backup.

## Another password

- It counts from the next backup on. Older ones in the branch can still be opened with the old one, and the dialog says so.
- The list says how many backups were not opened.
- Letters with accents and Hangul count the same however a system writes them.

## Between systems

- The file is taken to the letter, so remarks and entries that a version does not know are kept.
- Shortcuts can be taken by the other system. When some would change, the list says so.
