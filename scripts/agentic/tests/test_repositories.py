"""Tests of the lists for apt, dnf, and zypper. What needs their tools is tried by scripts/try_everywhere.sh."""

from __future__ import annotations

import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))

import repositories  # noqa: E402

FOUR = ("0.2.0-linux-x86_64.deb", "0.2.0-linux-aarch64.deb", "0.2.0-linux-x86_64.rpm", "0.2.0-linux-aarch64.rpm")


class RepositoriesTest(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        (self.folder / "built").mkdir()

    def make(self, names: tuple[str, ...], *more: str) -> subprocess.CompletedProcess:
        for name in names:
            (self.folder / "built" / f"seiren-{name}").touch()
        command = [sys.executable, ROOT / "scripts/repositories.py", "--packages", self.folder / "built"]
        environment = {name: value for name, value in os.environ.items() if name != "PACKAGES_KEY"}
        command += ["--out", self.folder / "out", *more]
        return subprocess.run(command, env=environment, capture_output=True, text=True, check=False)

    def test_given_no_key_when_making_the_lists_then_nothing_is_made_and_it_says_which_secret_is_missing(self) -> None:
        # When
        done = self.make(FOUR)

        # Then
        self.assertEqual(done.returncode, 2)
        self.assertIn("PACKAGES_KEY is missing. See docs/releasing.md.", done.stderr)
        self.assertFalse((self.folder / "out").exists())

    def test_given_a_package_that_is_missing_when_making_the_lists_then_nothing_is_made(self) -> None:
        # When
        done = self.make(FOUR[:3], "--throwaway-key")

        # Then
        self.assertEqual(done.returncode, 2)
        self.assertIn("There have to be a .deb and a .rpm of one version for both kinds of computers", done.stderr)
        self.assertFalse((self.folder / "out").exists())

    def test_given_no_package_with_the_old_name_when_making_the_lists_then_nothing_is_made(self) -> None:
        # When
        done = self.make(FOUR, "--throwaway-key")

        # Then
        self.assertEqual(done.returncode, 2)
        self.assertIn("each also under the old name", done.stderr)
        self.assertFalse((self.folder / "out").exists())

    def test_given_two_packages_for_a_computer_when_making_the_list_for_apt_then_older_installations_can_read_both(self) -> None:
        # Given
        computers = {"x86_64": "amd64", "aarch64": "arm64"}
        packages = [self.folder / f"{name}-{computer}.deb" for computer in computers for name in ("killerwhale", "seiren")]
        for package in packages:
            package.write_text(package.name)

        def about(*command: object) -> str:
            name, computer = Path(str(command[-1])).stem.rsplit("-", 1)
            return f"Package: {name}\nArchitecture: {computers[computer]}\n"

        # When
        with patch.object(repositories, "told", side_effect=about):
            repositories.for_apt(packages, "pool/0.2.0", self.folder / "apt", Mock(public=lambda: "key"))

        # Then
        suite = self.folder / "apt/dists/stable"
        entries = (suite / "main/binary-amd64/Packages").read_text().strip().split("\n\n")
        self.assertEqual([entry.splitlines()[0] for entry in entries], ["Package: killerwhale", "Package: seiren"])
        # apt refuses to update from a list that changes these.
        self.assertIn("Origin: killerwhale\nLabel: killerwhale\n", (suite / "Release").read_text())

    def test_given_packages_of_two_versions_when_making_the_lists_then_nothing_is_made(self) -> None:
        # When
        done = self.make((*FOUR[:3], "0.1.0-linux-aarch64.rpm"), "--throwaway-key")

        # Then
        self.assertEqual(done.returncode, 2)
        self.assertFalse((self.folder / "out").exists())

    def test_given_address_of_a_package_when_the_site_is_asked_then_it_leads_to_the_release(self) -> None:
        # Given
        lines = (ROOT / "site/public/_redirects").read_text().splitlines()
        rules = [line.split() for line in lines if not line.startswith("#")]
        asked = "/apt/pool/0.2.0/seiren-0.2.0-linux-x86_64.deb"

        # When
        [(source, target, code)] = [rule for rule in rules if rule[0].startswith("/apt/")]
        found = re.fullmatch(re.sub(r":(\w+)", r"(?P<\1>[^/]+)", source), asked)
        led = re.sub(r":(version|file)", lambda name: found[name[1]], target)

        # Then
        release = "https://github.com/devgyurak/seiren/releases/download"
        self.assertEqual((led, code), (f"{release}/v0.2.0/seiren-0.2.0-linux-x86_64.deb", "302"))


if __name__ == "__main__":
    unittest.main()
