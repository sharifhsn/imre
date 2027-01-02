"""Check private Ruff dependency overlays with a tiny local fixture."""

import tempfile
import tomllib
import unittest
from pathlib import Path

from ruff_dev import overlay

REVISION = "a" * 40
SOURCE = f"git+https://example.invalid/ruff.git?rev={REVISION}#{REVISION}"
CRATES = ("ruff_python_ast", "ty_python_core")


def entry(name, source):
    return f'[[package]]\nname = "{name}"\nversion = "1.0.0"\nsource = "{source}"\n'


class Overlay(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.directory = Path(root.name)
        self.fork = self.directory / 'test "fork" λ'
        for name in CRATES:
            path = self.fork / "crates" / name
            path.mkdir(parents=True)
            (path / "Cargo.toml").write_text(f'[package]\nname = "{name}"\n')
        self.lock = "".join(entry(n, SOURCE) for n in CRATES)
        self.other = entry("other", "registry+https://example.invalid/elsewhere")

    def test_locked_translation(self):
        config = overlay(self.lock + self.other, self.fork, self.directory)
        options = tomllib.loads(config.read_text())
        lock = Path(options["resolver"]["lockfile-path"])
        self.assertEqual(lock, self.directory / "Cargo.lock")
        self.assertTrue(lock.read_text().endswith(self.other))
        packages = tomllib.loads(lock.read_text())["package"]
        for name, package in zip(CRATES, packages[:2], strict=True):
            self.assertEqual(package, {"name": name, "version": "1.0.0"})
        paths = options["patch"]["https://example.invalid/ruff.git"]
        self.assertEqual(
            paths, {n: {"path": str(self.fork / "crates" / n)} for n in CRATES}
        )

    def test_reject_split_pin(self):
        lock = self.lock.replace(REVISION, "b" * 40, 2)
        with self.assertRaisesRegex(ValueError, "one git source"):
            overlay(lock, self.fork, self.directory)

    def test_reject_moved_revision(self):
        with self.assertRaisesRegex(ValueError, "exact git revision"):
            overlay(self.lock.replace("#a", "#b"), self.fork, self.directory)

    def test_reject_mismatched_crate(self):
        (self.fork / "crates" / CRATES[0] / "Cargo.toml").write_text(
            '[package]\nname = "unrelated"\n'
        )
        with self.assertRaisesRegex(ValueError, "expected ruff_python_ast"):
            overlay(self.lock, self.fork, self.directory)


if __name__ == "__main__":
    unittest.main()
