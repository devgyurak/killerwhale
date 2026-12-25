"""Tests of the package script. Run: python3 -m unittest discover -s scripts/agentic/tests"""

from __future__ import annotations

import sys
import tarfile
import tempfile
import unittest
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
        for name in ("killerwhale", "kw", "kw-computer"):
            (self.folder / name).write_text(name)
        work = self.folder / "work"
        work.mkdir()

        # When
        with patch.object(package, "licenses", return_value="texts"), patch.object(package, "host", return_value="x"):
            made = package.archive(self.folder, work)

        # Then
        with tarfile.open(made) as tar:
            members = {one.name: (one.isfile(), one.uid, one.gid, one.uname, one.gname, one.mode) for one in tar}
        program, other = (True, 0, 0, "", "", 0o755), (True, 0, 0, "", "", 0o644)
        expected = {
            "bin/killerwhale": program,
            "bin/kw": program,
            "bin/kw-computer": program,
            "share/applications/killerwhale.desktop": other,
            "share/doc/killerwhale/LICENSE": other,
            "share/doc/killerwhale/NOTICE.md": other,
            "share/doc/killerwhale/THIRD-PARTY.txt": other,
            "share/icons/hicolor/scalable/apps/killerwhale.svg": other,
        }
        self.assertEqual(members, expected)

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


if __name__ == "__main__":
    unittest.main()
