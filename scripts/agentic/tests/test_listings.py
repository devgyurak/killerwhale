"""Tests of what the AUR and Homebrew get. Their own tools try it in scripts/try_arch.sh and scripts/try_homebrew.sh."""

from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
SUMS = {
    "seiren-0.2.0-linux-x86_64.tar.gz": "a" * 64,
    "seiren-0.2.0-linux-aarch64.tar.gz": "b" * 64,
    "seiren-0.2.0-macos-arm64.dmg": "c" * 64,
    "seiren-0.2.0-macos-x86_64.dmg": "d" * 64,
}
RELEASE = "https://github.com/devgyurak/seiren/releases/download/v0.2.0"


class ListingsTest(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.out = self.folder / "out"

    def make(self, place: str, version: str = "0.2.0", sums: dict[str, str] | None = None) -> subprocess.CompletedProcess:
        lines = "".join(f"{number}  {name}\n" for name, number in (SUMS if sums is None else sums).items())
        (self.folder / "sums").write_text(lines)
        command = [sys.executable, ROOT / "scripts/listings.py", place, "--version", version]
        command += ["--sums", self.folder / "sums", "--out", self.out]
        return subprocess.run(command, capture_output=True, text=True, check=False)

    def publish(self, message: str) -> subprocess.CompletedProcess:
        command = [ROOT / "scripts/publish_listing.sh", self.out, self.folder / "listing.git", "main", message]
        environment = {**self.without_settings(), "KEY": "not a key"}
        return subprocess.run(command, env=environment, capture_output=True, text=True, check=False)

    def git(self, *command: str) -> str:
        listing = self.folder / "listing.git"
        command = ("git", "-C", listing, *command)
        return subprocess.run(command, env=self.without_settings(), capture_output=True, text=True, check=True).stdout

    def without_settings(self) -> dict[str, str]:
        kept = {name: value for name, value in os.environ.items() if not name.startswith("GIT_")}
        return {**kept, "HOME": str(self.folder), "GIT_CONFIG_GLOBAL": os.devnull, "GIT_CONFIG_SYSTEM": os.devnull}

    def test_given_a_release_when_listing_it_for_the_aur_then_each_computer_gets_its_archive_and_checksum(self) -> None:
        # When
        done = self.make("aur")

        # Then
        self.assertEqual(done.stderr, "")
        about = (self.out / ".SRCINFO").read_text()
        place = f"{RELEASE}/seiren-0.2.0-linux"
        self.assertIn(f"\tsource_x86_64 = {place}-x86_64.tar.gz\n\tsha256sums_x86_64 = {'a' * 64}\n", about)
        self.assertIn(f"\tsource_aarch64 = {place}-aarch64.tar.gz\n\tsha256sums_aarch64 = {'b' * 64}\n", about)
        build = (self.out / "PKGBUILD").read_text()
        self.assertIn(f"sha256sums_x86_64=('{'a' * 64}')\n", build)
        # It has a /usr/bin/sr as well.
        self.assertIn("conflicts=(seiren killerwhale surfraw)\n", build)
        self.assertIn("\tconflicts = surfraw\n", about)

    def test_given_a_release_when_listing_it_for_homebrew_then_each_mac_gets_its_checksum(self) -> None:
        # When
        done = self.make("homebrew")

        # Then
        self.assertEqual(done.stderr, "")
        cask = (self.out / "Casks/seiren.rb").read_text()
        self.assertIn(f'sha256 arm:   "{"c" * 64}",\n         intel: "{"d" * 64}"\n', cask)

    def zapped(self, home: str, files: dict[str, str], trash: str = "rm -r", link: str | None = None) -> list[str]:
        """What is left in ~/.seiren after the script of the cask, which removes here in place of the Trash of the user."""
        folder = self.folder / home / ".seiren"
        folder.mkdir(parents=True)
        if link:
            (self.folder / "words").write_text("killerwhale\n")
            (folder / link).symlink_to(self.folder / "words")
        for name, text in files.items():
            (folder / name).parent.mkdir(parents=True, exist_ok=True)
            (folder / name).write_text(text)
        self.zap(home, trash)
        return self.files(folder)

    def files(self, folder: Path) -> list[str]:
        return sorted(str(file.relative_to(folder)) for file in folder.rglob("*") if file.is_file())

    def zap(self, home: str, trash: str, stat: str | None = None) -> None:
        cask = (self.out / "Casks/seiren.rb").read_text()
        script = textwrap.dedent(cask.split("<<~SH],\n")[1].split("    SH\n")[0]).replace("/usr/bin/trash", trash)
        # Linux has another one.
        stat = stat or ("/usr/bin/stat -f" if sys.platform == "darwin" else "stat -c")
        script = script.replace("/usr/bin/stat -f", stat)
        environment = {**os.environ, "HOME": str(self.folder / home)}
        subprocess.run(["/bin/sh", "-c", script], env=environment, check=trash == "rm -r")

    def test_given_folder_of_another_program_when_removing_everything_then_only_ours_is_emptied(self) -> None:
        # Given
        self.make("homebrew")
        files = {"state.db": "", "state.db-wal": "", "backups/one": "", "daemon.lock": "", "worktrees/app/fix/main.ts": ""}

        # When
        ours = self.zapped("ours", {**files, "usual": "killerwhale\n"})
        theirs = self.zapped("theirs", {**files, "usual": "something else\n"})
        unmarked = self.zapped("unmarked", files)
        longer = self.zapped("longer", {**files, "usual": "killerwhale\n\n"})
        linked = self.zapped("linked", files, link="usual")

        # Then
        self.assertEqual(ours, ["daemon.lock", "worktrees/app/fix/main.ts"])
        self.assertEqual(theirs, sorted([*files, "usual"]))
        self.assertEqual(unmarked, sorted(files))
        self.assertEqual((longer, linked), (sorted([*files, "usual"]),) * 2)

    def test_given_the_old_name_when_removing_everything_then_a_link_of_that_name_is_not_followed(self) -> None:
        # Given
        self.make("homebrew")
        # The shell leaves out a line end when it compares names.
        targets = (".seiren", "other", ".killerwhale\n", ".killerwhale ")
        homes = [self.folder / f"linked-{number}" for number in range(len(targets))]
        linked = [home / target for home, target in zip(homes, targets, strict=True)]
        real = self.folder / "real/.killerwhale"
        for folder in (*linked, real):
            (folder / "worktrees").mkdir(parents=True)
            (folder / "worktrees/work").write_text("")
            (folder / "state.db").write_text("")
        for home, target in zip(homes, targets, strict=True):
            (home / ".killerwhale").symlink_to(target)

        # When
        for home in (*homes, real.parent):
            self.zap(home.name, "rm -r")

        # Then
        self.assertEqual([self.files(folder) for folder in linked], [["state.db", "worktrees/work"]] * len(targets))
        self.assertEqual(self.files(real), ["worktrees/work"])

    def test_given_disk_that_tells_nothing_when_removing_everything_then_the_old_folder_stays(self) -> None:
        # Given
        self.make("homebrew")
        folder = self.folder / "home/.killerwhale"
        folder.mkdir(parents=True)
        (folder / "state.db").write_text("")

        # When
        self.zap("home", "rm -r", stat="false")

        # Then
        self.assertEqual(self.files(folder), ["state.db"])

    def test_given_file_that_cannot_be_removed_when_removing_everything_then_the_folder_is_still_known_as_ours(self) -> None:
        # Given
        self.make("homebrew")

        # When
        left = self.zapped("home", {"state.db": "", "usual": "killerwhale\n"}, trash="false")

        # Then
        self.assertEqual(left, ["state.db", "usual"])

    def test_given_a_tap_with_the_old_name_when_publishing_then_the_cask_has_only_the_new_one(self) -> None:
        # Given
        listing, before = self.folder / "listing.git", self.folder / "before"
        command = ["git", "init", "-q", "--bare", "--initial-branch=main", listing]
        subprocess.run(command, env=self.without_settings(), check=True)
        self.make("homebrew")
        new, self.out = self.out, before
        (before / "Casks").mkdir(parents=True)
        (before / "Casks/killerwhale.rb").write_text('cask "killerwhale"')
        old = self.publish("killerwhale 0.1.2")
        self.out = new

        # When
        done = self.publish("seiren 0.2.0")

        # Then
        self.assertEqual((old.returncode, done.returncode), (0, 0), done.stderr)
        self.assertEqual(self.git("ls-tree", "-r", "--name-only", "main"), "Casks/seiren.rb\ncask_renames.json\n")
        self.assertEqual(json.loads(self.git("show", "main:cask_renames.json")), {"killerwhale": "seiren"})

    def test_given_a_version_to_try_when_listing_it_then_nothing_is_made(self) -> None:
        # When
        done = self.make("aur", version="0.2.0-rc.1")

        # Then
        self.assertEqual(done.returncode, 2)
        self.assertFalse(self.out.exists())

    def test_given_a_package_without_a_checksum_when_listing_then_nothing_is_made(self) -> None:
        # When
        done = self.make("homebrew", sums={"seiren-0.2.0-macos-arm64.dmg": "c" * 64})

        # Then
        self.assertEqual(done.returncode, 2)
        self.assertIn("there is no checksum for 'seiren-0.2.0-macos-x86_64.dmg'", done.stderr)
        self.assertFalse(self.out.exists())

    def test_given_a_listing_that_was_published_when_publishing_again_then_only_what_is_new_is_added(self) -> None:
        # Given
        listing = self.folder / "listing.git"
        command = ["git", "init", "-q", "--bare", "--initial-branch=another", listing]
        subprocess.run(command, env=self.without_settings(), check=True)
        self.make("homebrew")
        first = self.publish("seiren 0.2.0")

        # When
        same = self.publish("seiren 0.2.0")
        self.make("homebrew", "0.2.1", {name.replace("0.2.0", "0.2.1"): number for name, number in SUMS.items()})
        second = self.publish("seiren 0.2.1")

        # Then
        self.assertEqual((first.returncode, same.returncode, second.returncode), (0, 0, 0), first.stderr + second.stderr)
        self.assertEqual(same.stdout, "There is nothing new in it.\n")
        self.assertEqual(self.git("log", "--format=%s", "main"), "seiren 0.2.1\nseiren 0.2.0\n")
        self.assertEqual(self.git("ls-tree", "-r", "--name-only", "main"), "Casks/seiren.rb\ncask_renames.json\n")


if __name__ == "__main__":
    unittest.main()
