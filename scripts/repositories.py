#!/usr/bin/env python3
"""Makes the lists with which apt, dnf, and zypper find the packages of one version, and signs them.

The packages themselves stay with the release on GitHub, where site/public/_redirects leads to. So everything here is small,
and goes online with the site at once or not at all.

repositories.py --packages <folder with .deb and .rpm> --out <folder>, with the key in PACKAGES_KEY as
`gpg --armor --export-secret-keys` writes it. --throwaway-key makes one for a test. Needs gpg, dpkg-deb, rpmsign, and
createrepo_c.
"""

import argparse
import gzip
import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
from email.utils import formatdate
from pathlib import Path

SITE = "https://seiren.dev"
COMPUTERS = ("amd64", "arm64")
KEY = "PACKAGES_KEY"
# With the old name comes the package that leads to the new one: scripts/package.py.
NAME = re.compile(r"(?P<package>seiren|killerwhale)-(?P<version>[0-9][0-9A-Za-z.-]*)-linux-(x86_64|aarch64)\.(deb|rpm)")

KINDS = sorted(
    f"{package} {computer} {end}"
    for package in ("seiren", "killerwhale")
    for end in ("deb", "rpm")
    for computer in ("x86_64", "aarch64")
)


def told(*command: str | Path) -> str:
    done = subprocess.run([str(part) for part in command], check=True, stdout=subprocess.PIPE, text=True)
    return done.stdout


class Signer:
    """A key ring of its own, so that no other key can be taken."""

    def __init__(self, home: Path, key: str | None) -> None:
        self.gpg = ["gpg", "--homedir", str(home), "--batch", "--yes", "--quiet", "--pinentry-mode", "loopback"]
        self.gpg += ["--passphrase", ""]
        self.home = home
        if key is None:
            told(*self.gpg, "--quick-generate-key", "Seiren, only to try", "rsa4096", "sign", "2d")
        else:
            subprocess.run([*self.gpg, "--import"], input=key, check=True, text=True)
        # A key and its subkeys each have a line with their number. The first one is that of the key.
        listed = told(*self.gpg, "--with-colons", "--list-secret-keys").splitlines()
        if sum(line.startswith("sec:") for line in listed) != 1:
            sys.exit(f"{KEY} has to have exactly one key.")
        self.number = next(line for line in listed if line.startswith("fpr:")).split(":")[9]

    def public(self) -> str:
        return told(*self.gpg, "--armor", "--export", self.number)

    def sign(self, file: Path, made: Path, *how: str) -> None:
        told(*self.gpg, "--local-user", self.number, "--digest-algo", "SHA512", *how, "--output", made, file)

    def sign_package(self, file: Path) -> None:
        # Some systems build rpm with another name for the program.
        about = {"__gpg": shutil.which("gpg"), "_gpg_path": self.home, "_gpg_name": self.number}
        defined = [part for name, value in about.items() for part in ("--define", f"{name} {value}")]
        told("rpmsign", *defined, "--addsign", file)


def sha256(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def for_apt(packages: list[Path], place: str, out: Path, signer: Signer) -> None:
    lists: dict[str, str] = dict.fromkeys(COMPUTERS, "")
    for package in packages:
        data = package.read_bytes()
        about = told("dpkg-deb", "--field", package).strip()
        [computer] = re.findall(r"^Architecture: (\S+)$", about, re.MULTILINE)
        more = {"Filename": f"{place}/{package.name}", "Size": len(data), "SHA256": sha256(data)}
        lists[computer] += about + "".join(f"\n{name}: {value}" for name, value in more.items()) + "\n\n"
    if not all(lists.values()):
        sys.exit("A .deb for one kind of computer is missing.")
    suite = out / "dists/stable"
    sums = []
    for computer, text in lists.items():
        folder = suite / "main" / f"binary-{computer}"
        folder.mkdir(parents=True)
        for name, data in {"Packages": text.encode(), "Packages.gz": gzip.compress(text.encode(), mtime=0)}.items():
            (folder / name).write_bytes(data)
            sums.append(f" {sha256(data)} {len(data)} main/binary-{computer}/{name}")
    fields = {
        # Nobody sees these. apt refuses every update when a list it knows changes them, so they stay as before 0.2.0.
        "Origin": "killerwhale",
        "Label": "killerwhale",
        "Suite": "stable",
        "Codename": "stable",
        "Date": formatdate(usegmt=True),
        "Architectures": " ".join(COMPUTERS),
        "Components": "main",
        "SHA256": "\n" + "\n".join(sums),
    }
    release = suite / "Release"
    release.write_text("".join(f"{name}: {value}\n" for name, value in fields.items()).replace(": \n", ":\n"))
    signer.sign(release, suite / "InRelease", "--clear-sign")
    signer.sign(release, suite / "Release.gpg", "--armor", "--detach-sign")
    # The key stands in the file itself, where it counts for this repository only.
    key = "\n".join(f" {line or '.'}" for line in signer.public().strip().splitlines())
    source = f"Types: deb\nURIs: {SITE}/apt\nSuites: stable\nComponents: main\nSigned-By:\n{key}\n"
    (out / "seiren.sources").write_text(source)


def for_dnf(packages: list[Path], place: str, out: Path, signer: Signer) -> None:
    """Also for zypper. The packages have to be where the lists say while these are made."""
    if {package.name.rsplit("-", 1)[1] for package in packages} != {"x86_64.rpm", "aarch64.rpm"}:
        sys.exit("A .rpm for one kind of computer is missing.")
    pool = out / place
    pool.mkdir(parents=True)
    for package in packages:
        shutil.copyfile(package, pool / package.name)
    told("createrepo_c", "--quiet", "--general-compress-type", "gz", out)
    shutil.rmtree(out / place.split("/")[0])
    about = out / "repodata/repomd.xml"
    signer.sign(about, about.with_name("repomd.xml.asc"), "--armor", "--detach-sign")
    about.with_name("repomd.xml.key").write_text(signer.public())
    fields = {
        "name": "Seiren",
        "baseurl": f"{SITE}/rpm",
        "enabled": 1,
        # Without it zypper never looks for a new version by itself.
        "autorefresh": 1,
        "gpgcheck": 1,
        "repo_gpgcheck": 1,
        "gpgkey": f"{SITE}/rpm/repodata/repomd.xml.key",
    }
    lines = "".join(f"{name}={value}\n" for name, value in fields.items())
    (out / "seiren.repo").write_text(f"[seiren]\n{lines}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--packages", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--throwaway-key", action="store_true", help="for a test: nobody trusts these lists")
    options = parser.parse_args()
    key = None if options.throwaway_key else os.environ.pop(KEY, "").strip()
    if key == "":
        parser.error(f"{KEY} is missing. See docs/releasing.md.")
    packages = sorted(file for file in options.packages.rglob("*") if file.suffix in (".deb", ".rpm"))
    found = [NAME.fullmatch(file.name) for file in packages]
    versions = {one["version"] if one else None for one in found}
    kinds = sorted(f"{one['package']} {one[3]} {one[4]}" for one in found if one)
    if len(versions) != 1 or None in versions or kinds != KINDS:
        parser.error(
            "There have to be a .deb and a .rpm of one version for both kinds of computers, each also under the old name, "
            "and no others."
        )
    options.out.mkdir(parents=True)
    signed, lists = options.out / "packages", options.out / "lists"
    signed.mkdir()
    place = f"pool/{versions.pop()}"
    with tempfile.TemporaryDirectory() as home:
        signer = Signer(Path(home), key)
        for package in packages:
            shutil.copyfile(package, signed / package.name)
            if package.suffix == ".rpm":
                signer.sign_package(signed / package.name)
        by_kind = {kind: sorted(signed.glob(f"*{kind}")) for kind in (".deb", ".rpm")}
        for_apt(by_kind[".deb"], place, lists / "apt", signer)
        for_dnf(by_kind[".rpm"], place, lists / "rpm", signer)
    return 0


if __name__ == "__main__":
    sys.exit(main())
