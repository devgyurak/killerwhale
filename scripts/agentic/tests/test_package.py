"""Tests of the package script. Run: python3 -m unittest discover -s scripts/agentic/tests"""

from __future__ import annotations

import io
import json
import shlex
import subprocess
import sys
import tarfile
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(ROOT / "scripts"))

import package  # noqa: E402


class PackageTest(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def library(self, **more: object) -> dict:
        given = {"name": "seahash", "source": "registry+x", "license": "MIT", "authors": [], "repository": "https://x.test"}
        return {**given, "manifest_path": str(self.folder / "Cargo.toml"), **more}

    def test_given_programs_when_packing_for_linux_then_only_files_of_nobody_are_in_it(self) -> None:
        # Given
        for name in ("seiren", "sr", "kw-computer"):
            (self.folder / name).write_text(name)
        work = self.folder / "work"
        work.mkdir()

        # When
        with patch.object(package, "licenses", return_value="texts"), patch.object(package, "host", return_value="x"):
            made = package.archive(package.placed(self.folder, work), work)

        # Then
        with tarfile.open(made) as tar:
            members = {one.name: (one.isfile(), one.uid, one.gid, one.uname, one.gname, one.mode) for one in tar}
        program, other = (True, 0, 0, "", "", 0o755), (True, 0, 0, "", "", 0o644)
        expected = {
            "bin/seiren": program,
            "bin/kw": (False, 0, 0, "", "", 0o755),
            "bin/killerwhale": (False, 0, 0, "", "", 0o755),
            "bin/sr": program,
            "bin/kw-computer": program,
            "share/applications/seiren.desktop": other,
            "share/doc/seiren/LICENSE": other,
            "share/doc/seiren/NOTICE.md": other,
            "share/doc/seiren/THIRD-PARTY.txt": other,
            "share/icons/hicolor/scalable/apps/seiren.svg": other,
        }
        self.assertEqual(members, expected)

    def test_given_files_kept_from_others_when_making_the_app_then_everybody_can_open_it(self) -> None:
        # Given
        for name in ("seiren", "sr", "kw-computer"):
            (self.folder / name).write_text(name)
        work = self.folder / "work"
        work.mkdir()
        self.addCleanup(package.os.umask, package.os.umask(0o077))

        def signed(*command: object, **_: object) -> None:
            place = Path(str(command[-1])) / "Contents/_CodeSignature"
            if "--sign" in command and place.parent.is_dir():
                place.mkdir()
                (place / "CodeResources").write_text("signature")

        # When
        with (
            patch.object(package, "licenses", return_value="texts"),
            patch.object(package, "host", return_value="x"),
            patch.object(package, "run", side_effect=signed),
        ):
            made = package.app(self.folder, work, "-")

        # Then
        modes = {str(path.relative_to(work)): oct(path.stat().st_mode & 0o777) for path in (made, *made.rglob("*"))}
        contents = "Seiren.app/Contents"
        expected = {
            "Seiren.app": "0o755",
            contents: "0o755",
            f"{contents}/Info.plist": "0o644",
            f"{contents}/_CodeSignature": "0o755",
            f"{contents}/_CodeSignature/CodeResources": "0o644",
            f"{contents}/MacOS": "0o755",
            f"{contents}/MacOS/seiren": "0o755",
            f"{contents}/MacOS/kw": "0o755",
            f"{contents}/MacOS/sr": "0o755",
            f"{contents}/MacOS/kw-computer": "0o755",
            f"{contents}/Resources": "0o755",
            f"{contents}/Resources/LICENSE": "0o644",
            f"{contents}/Resources/NOTICE.md": "0o644",
            f"{contents}/Resources/THIRD-PARTY.txt": "0o644",
            f"{contents}/Resources/seiren.icns": "0o644",
        }
        self.assertEqual(modes, expected)

    def test_given_home_folder_with_a_space_when_building_then_no_compiler_is_to_keep_its_name(self) -> None:
        # Given
        environment = {"HOME": "/home/a b", "CARGO_HOME": "/home/a b/.cargo", "CFLAGS": "-g0", "CXXFLAGS": ""}

        # When
        with patch.dict(package.os.environ, environment), patch.object(package, "run") as run:
            package.build()

        # Then
        told = run.call_args.kwargs
        in_c = ["-ffile-prefix-map=/home/a b=home", "-ffile-prefix-map=/home/a b/.cargo=cargo"]
        self.assertIn("--remap-path-prefix=/home/a b=home", told["CARGO_ENCODED_RUSTFLAGS"].split("\x1f"))
        self.assertEqual(shlex.split(told["CFLAGS"])[:3], ["-g0", *in_c])
        self.assertEqual(shlex.split(told["CXXFLAGS"])[:2], in_c)
        self.assertEqual(told["CC_SHELL_ESCAPED_FLAGS"], "1")

    def test_given_versions_to_try_when_naming_them_for_linux_then_they_come_before_the_finished_one(self) -> None:
        # When
        named = [package.ordered(version) for version in ("1.0.0-rc.1", "1.0.0-rc-2", "1.0.0")]

        # Then
        self.assertEqual(named, ["1.0.0~rc.1", "1.0.0~rc.2", "1.0.0"])

    def test_given_a_version_when_making_packages_for_apt_then_the_old_name_brings_the_new_one(self) -> None:
        # Given
        for name in ("seiren", "sr", "kw-computer"):
            (self.folder / name).write_text(name)
        work = self.folder / "work"
        work.mkdir()

        # When
        with (
            patch.object(package, "licenses", return_value="texts"),
            patch.object(package, "host", return_value="x"),
            patch.object(package, "run"),
            patch.object(package.sys, "platform", "linux"),
            patch.object(package.platform, "machine", return_value="x86_64"),
        ):
            made = package.for_linux(self.folder, work, ["deb"], "0.2.0")

        # Then
        self.assertEqual([one.name for one in made], [f"{name}-0.2.0-linux-x86_64.deb" for name in ("seiren", "killerwhale")])
        new, old = ((work / folder / "DEBIAN/control").read_text() for folder in ("deb", "bridge"))
        self.assertIn("Package: seiren\n", new)
        self.assertIn("Breaks: killerwhale (<< 0.2.0)\nReplaces: killerwhale (<< 0.2.0)\nConflicts: surfraw\n", new)
        self.assertIn("Package: killerwhale\n", old)
        self.assertIn("Depends: seiren (>= 0.2.0)\nSection: oldlibs\n", old)

    def test_given_a_version_when_making_the_package_for_dnf_then_it_names_what_it_cannot_be_installed_with(self) -> None:
        # Given
        work = self.folder / "work"
        work.mkdir()

        # When
        with patch.object(package, "built_rpm") as built, patch.object(package, "as_installed"):
            package.rpm({}, work, "0.2.0")

        # Then
        spec = built.call_args.args[0]
        self.assertIn("Obsoletes: killerwhale < 0.2.0\n", spec)
        self.assertIn("\nConflicts: surfraw\n", spec)

    def test_given_packages_for_linux_when_making_them_then_each_gets_its_own_name(self) -> None:
        # Given
        (self.folder / "release").mkdir()
        for name in ("seiren", "sr", "kw-computer"):
            (self.folder / "release" / name).write_text(name)
        kinds = [f"{name}-0.2.0-linux-x86_64.{end}" for end in ("rpm", "deb") for name in ("seiren", "killerwhale")]

        def made(_built: Path, work: Path, _formats: list[str], _named: str) -> list[Path]:
            files = [work / kind for kind in kinds]
            for file in files:
                file.write_text(file.name)
            return files

        command = ["package.py", "--out", str(self.folder / "out"), "--no-build", "--formats", "rpm", "deb", "--named", "0.2.0"]

        # When
        with (
            patch.object(package, "for_linux", side_effect=made),
            patch.object(package, "metadata", return_value={"target_directory": str(self.folder)}),
            patch.object(package.sys, "platform", "linux"),
            patch.object(package.platform, "machine", return_value="x86_64"),
            patch.object(package.sys, "argv", command),
            redirect_stdout(io.StringIO()),
        ):
            done = package.main()

        # Then
        self.assertEqual(done, 0)
        self.assertEqual({file.name: file.read_text() for file in (self.folder / "out").iterdir()}, {kind: kind for kind in kinds})

    def test_given_library_without_a_text_when_asked_for_it_then_its_makers_are_named_without_addresses(self) -> None:
        # Given
        library = self.library(authors=["A Maker <maker@x.test>", "Another"])

        # When
        [text] = package.texts_of(library)

        # Then
        self.assertTrue(text.startswith("MIT License\n\nCopyright (c) A Maker, Another\n\nPermission is hereby granted, free"))
        self.assertTrue(text.endswith("SOFTWARE."))

    def test_given_library_with_a_text_when_asked_for_it_then_it_is_taken(self) -> None:
        # Given
        (self.folder / "LICENSE-MIT").write_text("its own\n")

        # When
        texts = package.texts_of(self.library())

        # Then
        self.assertEqual(texts, ["its own"])

    def test_given_library_with_only_the_name_of_apache_when_asked_for_its_text_then_it_is_that_license(self) -> None:
        # Given
        library = self.library(license="Apache-2.0")

        # When
        [text] = package.texts_of(library)

        # Then
        self.assertIn("Version 2.0, January 2004", text)

    def test_given_other_license_without_a_text_when_asked_for_it_then_nothing_is_packed(self) -> None:
        # Given
        other, more = self.library(license="MPL-2.0"), self.library(license="MIT AND Zlib")

        # When / Then
        with self.assertRaisesRegex(SystemExit, "seahash has no text of its license, MPL-2.0"):
            package.texts_of(other)
        with self.assertRaisesRegex(SystemExit, "seahash has no text of its license, MIT AND Zlib"):
            package.texts_of(more)

    def notarized(self, answer: str) -> None:
        key = {"NOTARY_KEY_FILE": "/k.p8", "NOTARY_KEY_ID": "k", "NOTARY_ISSUER": "i"}
        told = subprocess.CompletedProcess([], 0, stdout=answer)
        with patch.dict(package.os.environ, key), patch.object(package.subprocess, "run", return_value=told):
            package.notarize(Path("x.dmg"))

    def test_given_app_apple_finds_invalid_when_asking_for_approval_then_nothing_goes_on(self) -> None:
        # Given
        answer = json.dumps({"id": "7", "status": "Invalid", "message": "Processing complete"})

        # When / Then
        with self.assertRaisesRegex(SystemExit, "Apple has not approved x.dmg: Invalid Processing complete"):
            self.notarized(answer)

    def test_given_no_answer_when_asking_for_approval_then_nothing_goes_on(self) -> None:
        # Given
        answer = "Error: HTTP status code: 401"

        # When / Then
        with self.assertRaisesRegex(SystemExit, "Apple gave no answer about x.dmg: Error: HTTP status code: 401"):
            self.notarized(answer)

    def test_given_approved_app_when_asking_for_approval_then_it_goes_on(self) -> None:
        # Given
        answer = json.dumps({"id": "7", "status": "Accepted"})

        # When
        result = self.notarized(answer)

        # Then
        self.assertIsNone(result)

    def test_given_no_certificate_when_asking_for_approval_then_nothing_is_built(self) -> None:
        # Given
        arguments = ["package.py", "--notarize"]

        # When / Then
        with patch.object(sys, "argv", arguments), patch.object(package, "build") as build:
            with redirect_stderr(io.StringIO()) as told, self.assertRaises(SystemExit):
                package.main()
        self.assertIn("--identity is missing", told.getvalue())
        build.assert_not_called()


if __name__ == "__main__":
    unittest.main()
