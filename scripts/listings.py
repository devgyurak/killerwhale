#!/usr/bin/env python3
"""Writes what the AUR and our Homebrew tap have to know about a version: where its packages are, and their checksums.

listings.py aur|homebrew --version 0.2.0 --sums <SHA256SUMS of the release> --out <folder> makes PKGBUILD and .SRCINFO, or
Casks/seiren.rb with cask_renames.json. Neither builds anything. Both take the packages of the release on GitHub.
"""

import argparse
import json
import re
import sys
import textwrap
from pathlib import Path

RELEASES = "https://github.com/devgyurak/seiren/releases/download"
HOMEPAGE = "https://seiren.dev/"
SUMMARY = "Work with coding agents in worktrees and terminals"
# Only of versions that are for everybody.
VERSION = re.compile(r"[0-9]+\.[0-9]+\.[0-9]+")
# The names of Arch. Any driver for Vulkan has the name `vulkan-driver`.
ARCH_NEEDS = (
    "fontconfig",
    "git",
    "glibc",
    "libgcc",
    "libxcb",
    "libxkbcommon",
    "libxkbcommon-x11",
    "vulkan-driver",
    "vulkan-icd-loader",
)
ARCH_COMPUTERS = ("x86_64", "aarch64")


def archive(version: str, computer: str) -> str:
    return f"seiren-{version}-linux-{computer}.tar.gz"


def pkgbuild(version: str, sums: dict[str, str]) -> str:
    sources = "".join(
        f'source_{computer}=("{RELEASES}/v$pkgver/seiren-$pkgver-linux-{computer}.tar.gz")\n'
        f"sha256sums_{computer}=('{sums[archive(version, computer)]}')\n"
        for computer in ARCH_COMPUTERS
    )
    needs = "\n".join(f"  {name}" for name in ARCH_NEEDS)
    return f"""# Maintainer: devgyurak <devgyurak@users.noreply.github.com>
# Written by the release of Seiren: scripts/listings.py in its repository.
pkgname=seiren-bin
pkgver={version}
pkgrel=1
pkgdesc="{SUMMARY}"
arch=({" ".join(ARCH_COMPUTERS)})
url="{HOMEPAGE}"
license=(MIT)
depends=(
{needs}
)
provides=(seiren)
# The last one has a /usr/bin/sr as well.
conflicts=(seiren killerwhale surfraw)
# They are as they were built.
options=(!strip !debug)
{sources}
package() {{
  install -d "$pkgdir/usr"
  cp -r bin share "$pkgdir/usr/"
  install -Dm644 share/doc/seiren/LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}}
"""


def srcinfo(version: str, sums: dict[str, str]) -> str:
    """As `makepkg --printsrcinfo` writes it, which only Arch has."""
    fields = [("pkgdesc", SUMMARY), ("pkgver", version), ("pkgrel", "1"), ("url", HOMEPAGE)]
    fields += [("arch", computer) for computer in ARCH_COMPUTERS] + [("license", "MIT")]
    fields += [("depends", name) for name in ARCH_NEEDS]
    fields += [("provides", "seiren"), ("conflicts", "seiren"), ("conflicts", "killerwhale"), ("conflicts", "surfraw"), ("options", "!strip"), ("options", "!debug")]
    for computer in ARCH_COMPUTERS:
        name = archive(version, computer)
        fields += [(f"source_{computer}", f"{RELEASES}/v{version}/{name}"), (f"sha256sums_{computer}", sums[name])]
    lines = "".join(f"\t{name} = {value}\n" for name, value in fields)
    return f"pkgbase = seiren-bin\n{lines}\npkgname = seiren-bin\n"


# What we keep, except the worktrees, the locks and the socket. The marks come last: they tell that the folder is ours.
MARKS = ("moving", "moved-from-killerwhale", "usual")
DATA = (
    "avatars",
    "backup.git",
    "backups",
    "bench",
    "checkpoints",
    "computer",
    "daemon.log",
    "extensions",
    "release-limit",
    "screens",
    "settings.toml",
    "state.db*",
    "worktrees-to-follow",
)
# Another program may have a folder with the new name, which kw_ipc::DataFolder finds out by the same marks. The old name is
# a link to it after the move, and otherwise still in use: a daemon has run ever since, or the disk cannot do it. A link
# is an entry of its own on the disk, so it is never the folder that we are in. Asked after going there, nobody can change
# that in between.
SCRIPT = f"""\
empty() {{
  for name in {" ".join((*DATA, *MARKS))}; do
    [ ! -e "$name" ] || /usr/bin/trash "$name" || exit 1
  done
}}
entry() {{ /usr/bin/stat -f %d:%i "$1"; }}
cd "$HOME/.killerwhale" 2>/dev/null && here=$(entry .) && [ "$here" = "$(entry "$HOME/.killerwhale")" ] && empty
cd "$HOME/.seiren" 2>/dev/null || exit 0
for mark in {" ".join(MARKS)}; do
  [ -f "$mark" ] && [ ! -L "$mark" ] && echo killerwhale | cmp -s - "$mark" || continue
  empty
  break
done
"""


def cask(version: str, sums: dict[str, str], releases: str) -> str:
    arm, intel = (sums[f"seiren-{version}-macos-{computer}.dmg"] for computer in ("arm64", "x86_64"))
    return f"""# Written by the release of Seiren: scripts/listings.py in its repository.
cask "seiren" do
  arch arm: "arm64", intel: "x86_64"

  version "{version}"
  sha256 arm:   "{arm}",
         intel: "{intel}"

  url "{releases}/v#{{version}}/seiren-#{{version}}-macos-#{{arch}}.dmg"
  name "Seiren"
  desc "{SUMMARY}"
  homepage "{HOMEPAGE}"

  depends_on macos: :sequoia

  app "Seiren.app"
  binary "#{{appdir}}/Seiren.app/Contents/MacOS/sr"
  binary "#{{appdir}}/Seiren.app/Contents/MacOS/kw"

  # Not all of the folder: the worktrees in it have work that may be nowhere else.
  zap script: {{
    executable: "/bin/sh",
    args:       ["-c", <<~SH],
{textwrap.indent(SCRIPT, " " * 6)}    SH
  }}

  caveats <<~EOS
    Terminals and agents go on after an update, and after Seiren is removed.
    To end them, run `sr daemon stop --force` before that.
    Your worktrees are in ~/.seiren/worktrees and stay there in any case.
  EOS
end
"""


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("place", choices=("aur", "homebrew"))
    parser.add_argument("--version", required=True)
    parser.add_argument("--sums", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--releases", default=RELEASES, help="another place of the disk images, to try the cask")
    options = parser.parse_args()
    if not VERSION.fullmatch(options.version):
        parser.error("only versions for everybody are listed, such as 1.2.3")
    lines = [line.split() for line in options.sums.read_text().splitlines()]
    sums = {name: number for number, name in lines if re.fullmatch(r"[0-9a-f]{64}", number)}
    try:
        if options.place == "aur":
            files = {"PKGBUILD": pkgbuild(options.version, sums), ".SRCINFO": srcinfo(options.version, sums)}
        else:
            files = {"Casks/seiren.rb": cask(options.version, sums, options.releases)}
            # Whoever has installed it before 0.2.0 gets the new one with the next `brew upgrade`.
            files["cask_renames.json"] = json.dumps({"killerwhale": "seiren"}, indent=2) + "\n"
    except KeyError as missing:
        parser.error(f"there is no checksum for {missing}")
    for place, text in files.items():
        path = options.out / place
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
