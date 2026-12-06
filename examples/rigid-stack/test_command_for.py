"""Locate engine binaries the way the stack launches them, without starting any engine."""
import os
from pathlib import Path
import tempfile
import unittest
from unittest import mock

from stack import command_for

EXE = ".exe" if os.name == "nt" else ""


class CommandForTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.repos = Path(tmp.name)

    def place(self, engine, binary):
        path = self.repos / engine / "target" / "release" / (binary + EXE)
        path.parent.mkdir(parents=True)
        path.write_bytes(b"")
        return str(path)

    def test_finds_release_binary_in_sibling_checkout(self):
        # On Windows the file is jolteon-mcp.exe; the lookup used to miss it.
        expected = self.place("jolteon", "jolteon-mcp")
        with mock.patch.dict(os.environ, {"STACK_REPOS": str(self.repos)}, clear=False), \
                mock.patch("shutil.which", return_value=None):
            self.assertEqual(command_for("jolteon"), [expected])

    def test_bonedry_is_started_in_mcp_mode(self):
        expected = self.place("bonedry", "bonedry")
        with mock.patch.dict(os.environ, {"STACK_REPOS": str(self.repos)}, clear=False), \
                mock.patch("shutil.which", return_value=None):
            self.assertEqual(command_for("bonedry"), [expected, "mcp"])

    def test_override_names_a_binary_outside_the_checkout_layout(self):
        # A build in a differently named checkout, such as forma-directed.
        other = self.place("forma-directed", "forma-mcp")
        self.place("forma", "forma-mcp")
        env = {"STACK_REPOS": str(self.repos), "STACK_FORMA_BIN": other}
        with mock.patch.dict(os.environ, env, clear=False):
            self.assertEqual(command_for("forma"), [other])

    def test_missing_binary_names_where_to_build_it(self):
        with mock.patch.dict(os.environ, {"STACK_REPOS": str(self.repos)}, clear=False), \
                mock.patch("shutil.which", return_value=None):
            with self.assertRaisesRegex(ValueError, "build hullyeah-mcp"):
                command_for("hullyeah")


if __name__ == "__main__":
    unittest.main()
