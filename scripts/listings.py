#!/usr/bin/env python3
"""Writes what the AUR and our Homebrew tap have to know about a version: where its packages are, and their checksums.

listings.py aur|homebrew --version 0.2.0 --sums <SHA256SUMS of the release> --out <folder> makes PKGBUILD and .SRCINFO, or
Casks/killerwhale.rb. Neither builds anything. Both take the packages of the release on GitHub.
"""

import argparse
import re
import sys
from pathlib import Path

RELEASES = "https://github.com/devgyurak/killerwhale/releases/download"
HOMEPAGE = "https://killerwhale.devgyurak.com/"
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
    return f"killerwhale-{version}-linux-{computer}.tar.gz"


def pkgbuild(version: str, sums: dict[str, str]) -> str:
    sources = "".join(
        f'source_{computer}=("{RELEASES}/v$pkgver/killerwhale-$pkgver-linux-{computer}.tar.gz")\n'
        f"sha256sums_{computer}=('{sums[archive(version, computer)]}')\n"
        for computer in ARCH_COMPUTERS
    )
    needs = "\n".join(f"  {name}" for name in ARCH_NEEDS)
    return f"""# Maintainer: devgyurak <devgyurak@users.noreply.github.com>
# Written by the release of killerwhale: scripts/listings.py in its repository.
pkgname=killerwhale-bin
pkgver={version}
pkgrel=1
pkgdesc="{SUMMARY}"
arch=({" ".join(ARCH_COMPUTERS)})
url="{HOMEPAGE}"
license=(MIT)
depends=(
{needs}
)
provides=(killerwhale)
conflicts=(killerwhale)
# They are as they were built.
options=(!strip !debug)
{sources}
package() {{
  install -d "$pkgdir/usr"
  cp -r bin share "$pkgdir/usr/"
  install -Dm644 share/doc/killerwhale/LICENSE "$pkgdir/usr/share/licenses/$pkgname/LICENSE"
}}
"""


def srcinfo(version: str, sums: dict[str, str]) -> str:
    """As `makepkg --printsrcinfo` writes it, which only Arch has."""
    fields = [("pkgdesc", SUMMARY), ("pkgver", version), ("pkgrel", "1"), ("url", HOMEPAGE)]
    fields += [("arch", computer) for computer in ARCH_COMPUTERS] + [("license", "MIT")]
    fields += [("depends", name) for name in ARCH_NEEDS]
    fields += [("provides", "killerwhale"), ("conflicts", "killerwhale"), ("options", "!strip"), ("options", "!debug")]
    for computer in ARCH_COMPUTERS:
        name = archive(version, computer)
        fields += [(f"source_{computer}", f"{RELEASES}/v{version}/{name}"), (f"sha256sums_{computer}", sums[name])]
    lines = "".join(f"\t{name} = {value}\n" for name, value in fields)
    return f"pkgbase = killerwhale-bin\n{lines}\npkgname = killerwhale-bin\n"


# What we keep, except the worktrees, the locks and the socket.
DATA = (
    "avatars",
    "backup.git",
    "backups",
    "bench",
    "checkpoints",
    "computer",
    "daemon.log",
    "extensions",
    "moved-from-killerwhale",
    "moving",
    "release-limit",
    "screens",
    "settings.toml",
    "state.db*",
    "usual",
    "worktrees-to-follow",
)
# The second one is still in use when it could not be moved: a daemon has run ever since, or the disk cannot do it.
FOLDERS = ("~/.seiren", "~/.killerwhale")
# Homebrew keeps what this says at the installation, so it cannot depend on what is there.
ZAP = "\n".join(f'    "{folder}/{name}",' for folder in FOLDERS for name in DATA)


def cask(version: str, sums: dict[str, str], releases: str) -> str:
    arm, intel = (sums[f"killerwhale-{version}-macos-{computer}.dmg"] for computer in ("arm64", "x86_64"))
    return f"""# Written by the release of killerwhale: scripts/listings.py in its repository.
cask "killerwhale" do
  arch arm: "arm64", intel: "x86_64"

  version "{version}"
  sha256 arm:   "{arm}",
         intel: "{intel}"

  url "{releases}/v#{{version}}/killerwhale-#{{version}}-macos-#{{arch}}.dmg"
  name "killerwhale"
  desc "{SUMMARY}"
  homepage "{HOMEPAGE}"

  depends_on macos: :sequoia

  app "killerwhale.app"
  binary "#{{appdir}}/killerwhale.app/Contents/MacOS/sr"
  binary "#{{appdir}}/killerwhale.app/Contents/MacOS/kw"

  # Not all of the folder: the worktrees in it have work that may be nowhere else.
  zap trash: [
{ZAP}
  ]

  caveats <<~EOS
    Terminals and agents go on after an update, and after killerwhale is removed.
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
            files = {"Casks/killerwhale.rb": cask(options.version, sums, options.releases)}
    except KeyError as missing:
        parser.error(f"there is no checksum for {missing}")
    for place, text in files.items():
        path = options.out / place
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
