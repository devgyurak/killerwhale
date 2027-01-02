# Source control

In short:

- Every look asks the user's git again and writes nothing, so agents can use git at the same time.
- Nothing rewrites commits or pushes by force.
- Discarding checks every file before it touches the first one.

`Look` requests show the changes of one worktree and change nothing; `Edit` requests work with them. <!-- sync: crates/kw-app/src/working_trees.rs::WorkingTrees -->

## Reading

- Every look asks git again, nothing is cached in the daemon.
- Reading never writes the index, so it does not get in the way of an agent that uses git at the same time.
- A version that could not be read is an error and never shown as an empty file.

## What is compared

- Staged with the last commit, the working tree with what is staged, or both with a commit.
- `Since` compares with the commit where the branch left its base, and includes what is not committed.
- Submodules appear as the commit they are at, links as where they lead.
- Clean filters and text conversions of git are not applied to the file on disk.

## Limits

- 1000 files per area, files up to 10 MiB, and comparisons up to 6,000,000 bytes and 120,000 lines per side. A path-specific request reads the uncapped metadata of one or several paths in one scan, including both uncommitted entries, rename sources, line counts, and disk stamps, and filters before counting new lines or stamping the disk; asking for a rename's old path also includes the newer uncommitted entry at its destination, while a comparison with a commit has one entry for both, and path-filtered class requests resolve the default branch the same way as unfiltered class changes; path-specific lists are sorted in the same natural path order as full lists. `kw changes --all` gives the shared layout the capped worktrees so its unknown overlaps match those of the window.
- What is left out is counted or named. <!-- sync: crates/kw-core/src/source_control.rs::MOST_FILES --> <!-- sync: crates/kw-core/src/diff.rs::compare -->

## One change at a time

- Changes to the same worktree wait for each other.
- Fetch and push do not, because they touch neither files nor index.
- A worktree is not removed while one runs, and a daemon that ends waits for them.
- While another program holds the index we try again for three seconds.

## Discarding

- Checked for all files before the first one is touched: each must be as the user saw it, also what is in it, no link may lead out of the worktree, nothing else may be in the place of a deleted file, and repositories inside are never deleted.
- What is staged stays. <!-- sync: crates/kw-git/src/source_control.rs::SystemGit::check_discard -->

## Conflicts

git takes a staged file for a solved one, so staging refuses files with conflicts, and marking them as solved is a request of its own.

## Commit, pull, push

- With the user's hooks and settings, and without a terminal: git cannot ask for a password there.
- Pull merges when the user has not chosen another way, because a merge changes no commit.
- A push goes where the settings of git send it, such as a fork.
- A branch that follows the main branch of the remote gets one of its own there, and nothing is written into a branch with another name.
- The first push makes the branch follow the remote one. <!-- sync: crates/kw-git/src/source_control.rs::SystemGit::push_target -->
- Nothing here rewrites commits or pushes by force.

## The base

- The base is what the worktree was made from, or the main branch of the project.
- Merging it is a request of its own: it is fetched first when it is on a remote, a conflict stays in the files for the user or an agent, and the answer says how to end it.
- A name such as `origin/main` is resolved to the full name of the ref first, so that a local branch of the same name is never taken for it. <!-- sync: crates/kw-git/src/source_control.rs::SystemGit::full_name -->

## In a few numbers

A digest has what the list of worktrees shows: lines since the branch left its base, committed or not, commits ahead of and behind the upstream, files that are not committed, and conflicts. <!-- sync: crates/kw-core/src/source_control.rs::Digest -->
Which view of a change comes first is decided from it: uncommitted changes, else the branch when its comparison with a base has commits, else nothing to review; commits ahead of the upstream alone do not give a comparison base, and an operation in progress without changes opens no review. A branch whose base is missing or unrelated has an unknown base, which is told apart from a repository with no commits yet and from a failed base lookup that keeps the rest of the digest, including uncommitted and conflict counts and an uncommitted review; a digest from an older daemon without that state counts as unknown when it has no distance. <!-- sync: crates/kw-core/src/source_control.rs::review_scope --> <!-- sync: crates/kw-core/src/source_control.rs::Digest::has_unknown_base -->

## Pull requests

- Pull requests are read and made with the user's own `gh`, found on the `PATH` of their login shell. <!-- sync: crates/kw-git/src/github.rs::GitHub --> It has their account, so killerwhale never sees a token.
- Only projects on GitHub are asked about, only branches that were pushed, and a request of somebody else's fork with a branch of the same name does not count. <!-- sync: crates/kw-core/src/pull_request.rs::choose -->
- After GitHub has said that it was asked too often, nothing is asked for five minutes. <!-- sync: crates/kw-git/src/github.rs::REST -->
- What cannot be read is an error and never shown as "there is none".
- A request is made only when the user has confirmed its text, and never tried twice.

## Pushing for a pull request

- Pushing for a pull request is part of the same question to the daemon, because a push cannot be taken back.
- Everything that can stand in the way is looked at first: changes that are not committed, commits that are only on the remote, a branch that would be merged into itself, a remote that is not on GitHub, a base the project does not have as far as is known here, no commit of its own, one that is open already, and `gh` that is missing or not signed in. <!-- sync: crates/kw-app/src/working_trees.rs::WorkingTrees::create_pull -->
- The base may be written with the name of its remote, as in `origin/main`. <!-- sync: crates/kw-core/src/pull_request.rs::base_names -->
- The request names the branch and the commit the user has seen, and is refused when an agent has changed one of them since, also while GitHub was asked. Until it is made, a removal of the worktree and a second request are refused, and changes from the window wait. <!-- sync: crates/kw-core/src/pull_request.rs::Agreed -->
- Whether something has to be pushed is told by the branch at the place a push goes to, and not by the one that is followed, which can be another. <!-- sync: crates/kw-app/src/ports.rs::PushPlace -->
- The dialog names the project and the branch before anything is done. <!-- sync: crates/kw-core/src/pull_request.rs::PullPlan -->

A plain folder has no source control here, also when it lies in a repository.
