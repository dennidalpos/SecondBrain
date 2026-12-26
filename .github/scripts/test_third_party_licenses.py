"""Tests of third_party_licenses.py: no archive goes out without the required notices.

Usage: python test_third_party_licenses.py
cargo and rustc are not called: their answers are made up here.
"""

import contextlib
import importlib.util
import io
import json
import pathlib
import sys
import tempfile
import unittest
from unittest import mock

sys.dont_write_bytecode = True
SCRIPT = pathlib.Path(__file__).with_name("third_party_licenses.py")
SPEC = importlib.util.spec_from_file_location("third_party_licenses", SCRIPT)
licenses = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(licenses)

GNU = "x86_64-unknown-linux-gnu"
MUSL = "x86_64-unknown-linux-musl"


class Notices(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = pathlib.Path(folder.name)
        self.out = self.root / "THIRD-PARTY-LICENSES.txt"
        self.page = self.root / "sysroot/share/doc/rust/COPYRIGHT-library.html"
        self.page.parent.mkdir(parents=True)
        self.page.write_text("<pre>standard library license</pre>", encoding="utf-8")
        self.musl = self.root / "musl-COPYRIGHT"
        self.musl.write_text("musl license\n", encoding="utf-8")

    def check_output(self, command, **_):
        if command[0] == "rustc":
            return f"{self.root / 'sysroot'}\n"
        self.assertEqual(command[0], "cargo")
        package = {
            "id": "sb",
            "name": "sb",
            "version": "1.0.0",
            "manifest_path": str(self.root / "Cargo.toml"),
        }
        resolve = {"root": "sb", "nodes": [{"id": "sb", "deps": []}]}
        return json.dumps({"packages": [package], "resolve": resolve}).encode()

    def run_script(self, target):
        # The script looks for musl-COPYRIGHT beside itself.
        with (
            mock.patch.object(licenses, "__file__", str(self.root / SCRIPT.name)),
            mock.patch.object(licenses.subprocess, "check_output", self.check_output),
            mock.patch.object(sys, "argv", [SCRIPT.name, target, str(self.out)]),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            return licenses.main()

    def assert_stops(self, target, error, message):
        with self.assertRaisesRegex(error, message):
            self.run_script(target)
        self.assertFalse(self.out.exists())

    def test_the_notices_are_written(self):
        for target, musl in ((GNU, False), (MUSL, True)):
            with self.subTest(target=target):
                self.assertEqual(self.run_script(target), 0)
                text = self.out.read_text(encoding="utf-8")
                self.assertIn("standard library license", text)
                self.assertEqual("musl license" in text, musl)

    def test_a_missing_standard_library_notice_stops_the_script(self):
        self.page.unlink()
        for target in (GNU, MUSL):
            with self.subTest(target=target):
                self.assert_stops(target, FileNotFoundError, "COPYRIGHT-library")

    def test_an_empty_standard_library_notice_stops_the_script(self):
        for page in ("", "<p>No license text here.</p>"):
            with self.subTest(page=page):
                self.page.write_text(page, encoding="utf-8")
                self.assert_stops(GNU, SystemExit, "no license text found")

    def test_a_missing_musl_notice_stops_a_musl_target_only(self):
        self.musl.unlink()
        self.assert_stops(MUSL, FileNotFoundError, "musl-COPYRIGHT")
        self.assertEqual(self.run_script(GNU), 0)

    def test_an_empty_musl_notice_stops_a_musl_target_only(self):
        for notice in ("", " \n\n"):
            with self.subTest(notice=notice):
                self.musl.write_text(notice, encoding="utf-8")
                self.assert_stops(MUSL, SystemExit, "no license text found in .*musl-COPYRIGHT")
                self.assertEqual(self.run_script(GNU), 0)
                self.out.unlink()


if __name__ == "__main__":
    unittest.main()
