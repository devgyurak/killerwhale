# Packages

In short:

- `scripts/package.py` makes a disk image for macOS, and for Linux an archive and packages for apt, dnf, and zypper.
- `scripts/repositories.py` makes the signed lists with which these find new versions.
- A tag on `main` makes a release. The steps are in [releasing](../releasing.md).

`scripts/package.py` builds the release and puts what a user needs in one place. It installs nothing and never replaces a package that is there. The compilers of Rust and C are told to shorten the folders of whoever builds, because messages of programs name the file they come from. Programs that would still name the home folder are refused.

## macOS

`Seiren.app` with the window, `sr`, and `kw-computer`, which look for each other in their own folder. It is signed for the computer that built it, with the same limits as a release: the hardened runtime, and `assets/mac/entitlements.plist` for what programs in terminals may ask the user for.

- `kw` is a link to `sr`, here and in every package. It was the name before 0.2.0, and hooks that are installed and scripts of users still have it. It goes with 0.3.0. <!-- sync: scripts/package.py -->
- It says why programs in its terminals may want the microphone, other applications, and the like, because macOS refuses them otherwise.

## Linux

An archive to unpack over `~/.local` or `/usr/local`, with an entry for the menu of the desktop. It holds only files, that link, and `killerwhale` as a link to `seiren`, so that it replaces the window of an archive from before 0.2.0. All of it belongs to whoever unpacks it.

### Packages for apt, dnf, and zypper

- `--formats deb rpm` makes them from the same programs and files as the archive. They go into `/usr`, belong to root, and name what they need: glibc 2.35, Vulkan, `libxkbcommon-x11`, fontconfig, and git. A system that is too old refuses them. <!-- sync: scripts/package.py -->
- A version to try, such as `1.0.0-rc.1`, is `1.0.0~rc.1` there, which comes before `1.0.0`.
- An update and a removal end nothing: the daemon goes on with its terminals, and `~/.seiren` stays.
- Whoever has unpacked the archive before still starts that one, because `~/.local/bin` and `/usr/local/bin` are looked at first. The package says so while it is installed, for everybody who has a home on that computer, and touches nothing there. <!-- sync: assets/linux/installed.sh -->
- `surfraw`, which most systems have a package of, has a `sr` in `/usr/bin`, too. The two cannot be installed together, and every package says so. Then apt asks before it takes the other away, and an update of the whole system leaves both as they are. Fedora and openSUSE go on with the rest then, and without that they would update nothing at all. On macOS nothing can say so: Homebrew leaves `sr` to its `surfraw` and warns.
- From the packages called `killerwhale` an update leads here. There is an empty one of that name, which needs `seiren` and can be removed. `seiren` also says that it replaces the older ones, for whoever installs only that. The lists for apt keep `killerwhale` as their origin, because apt refuses one that has changed it. <!-- sync: scripts/package.py -->

The repository:

- The lists are on the site, below `/apt` and `/rpm`. The packages stay with the release on GitHub, where `site/public/_redirects` leads to. So the lists of a version go online at once, after its packages. <!-- sync: scripts/repositories.py -->
- The addresses with the old domain have to go on, because the lists of older installations name them. The release looks at both.
- It holds one version, the newest. Older ones are on GitHub.
- One key signs the lists and every `.rpm`. The key is in `seiren.sources` itself and counts only for this repository. dnf and zypper fetch it from the site and ask whether to trust it.
- `scripts/try_everywhere.sh` starts a container for each system. There an older version is installed next to one that was unpacked by hand, a terminal is started, the new version comes from the repository, and then it is removed. The terminal has to go on through all of it. Two systems that are too old have to refuse it. The same is done from 0.1.2, the last version under the old name, as its user would do it; there the terminal belongs to an older daemon. The window is not opened there. <!-- sync: scripts/try_packages.sh -->

## AUR and Homebrew

- Nothing is in the AUR yet, because we have no account there. Until there is an `AUR_KEY`, a release makes and tries the package for Arch but leaves out the AUR, and `README.md` sends users of Arch to the archive.
- `scripts/listings.py` writes `seiren-bin` for the AUR and a cask for our own tap, `devgyurak/homebrew-tap`. Both take the packages of the release on GitHub and check them against their checksums. Neither builds anything. <!-- sync: scripts/listings.py -->
- The package for Arch asks only for what our programs need. Of the libraries of GCC that is `libgcc`, which is in every Arch, and not all of `gcc-libs`, which `base` no longer brings. <!-- sync: scripts/listings.py -->
- The cask also puts `sr` and `kw` on the path. The hooks of agents name the one inside of the app, whose place stays the same with every version.
- Removing leaves `~/.seiren` alone. With `--zap` everything we keep in it goes, and in `~/.killerwhale` where it could not be moved, to the Trash. A link in place of `~/.killerwhale` is not followed, and a `~/.seiren` without one of our [notes](daemon.md#the-old-folder) may be that of another program, and stays as it is. What stays are the worktrees, which may have work that is nowhere else, and the locks and the socket, without which nobody would find a daemon that still runs. The hooks in the settings of agents stay, and do nothing without `sr`; `sr hooks off` before that takes them out. The key of the settings backup stays in the keychain under "killerwhale settings backup".
- `cask_renames.json` tells Homebrew that `killerwhale` is `seiren` now, so `brew upgrade` replaces the app. The old cask is taken out of the tap. The `kw` that a daemon of before 0.2.0 and its hooks name was inside of `killerwhale.app`, so its agents go on but report nothing more until the daemon starts again. The window asks for that, and the new daemon corrects the hooks. <!-- sync: scripts/publish_listing.sh -->
- After a release its workflow brings the files to where they belong, each with a key that can write nowhere else. The keys of the two servers are in `assets/listings/known_hosts`, and nothing is forced. Versions to try are not listed. <!-- sync: scripts/publish_listing.sh -->
- Before a release is published, the package for Arch is made and installed in a container, and Homebrew installs, updates, and removes the cask on a Mac of each kind while a terminal goes on. Homebrew also updates from 0.1.2 there. `.github/workflows/listings.yml` does the same with the last release when a pull request changes how, unless that is one of before 0.2.0. <!-- sync: scripts/try_homebrew.sh -->

## In both

- Both contain our license, `NOTICE.md`, and `THIRD-PARTY.txt` with the licenses of all libraries that are built in.
- `assets/licenses` has those of what the terminal library brings along, and of the icons of files.
- The icon is the one in `assets/logo/app`: the `.icns` file for macOS and `app-icon.svg` for Linux.
- `assets/logo/README.md` tells what the other files of the logo are for.

## Releases

- A tag `v<version>` on `main` starts `.github/workflows/release.yml`. It runs everything `ci.yml` does, builds for macOS and Linux on arm64 and x86_64, and publishes the packages with their checksums on GitHub.
- Nothing is published when one of them fails.
- The app for macOS is signed with a Developer ID certificate, approved by Apple, and comes in a disk image that is signed and approved, too.
- The approval is attached to both, so that they open without a network.
- `scripts/release_macos.sh` puts the certificate into a keychain of its own.
- The secrets for that, and the key of the repository for Linux, are given only to jobs that build nothing, each on a computer of its own, because building runs code of others.
- The packages for Linux are tried on x86_64 and arm64 before anything is published.
- What one job takes from another is named by the number of the artifact, which only the job that made it can tell. Under a name, any job of the run could have put something else. Each system has a folder of its own, and what is taken from it has to have the name of that system, so that a job which builds for Linux cannot replace the app for macOS.
- The job that may write to the repository runs nothing but `gh`, and publishes only when the tag is still at the commit that was built.
- After the release its site goes online, unless it is a version to try. Before that the job looks whether every file that the buttons of the page lead to is in this release, so a package with another name stops it. It counts as online when the domain names the commit of the release. When that fails, the release stays, and the job can be run again for 30 days, or until there is a newer release.
- Packages are built and started on the oldest systems they are for: macOS 15 and Ubuntu 22.04.
- A Linux program needs at least the glibc it was built with.
