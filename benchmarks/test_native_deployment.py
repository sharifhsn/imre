"""Deployment accounting tests that do not need an ELF toolchain."""

import os
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from native_deployment import inventory


class InventoryTests(unittest.TestCase):
    def test_shared_transitive_cycle_and_aliases(self):
        with TemporaryDirectory() as scratch:
            directory = Path(scratch)
            for name in ("a", "b", "library", "nested"):
                (directory / name).write_bytes(name.encode())
            os.link(directory / "library", directory / "alias")
            needs = {
                "a": ["alias", "system", "../outside"],
                "b": ["library", "system"],
                "alias": ["nested"],
                "nested": ["library"],
            }
            result = inventory(
                [directory / "a", directory / "b"],
                [directory],
                lambda path: {"needed": needs[path.name]},
            )
            self.assertEqual(result["program_bytes"], 2)
            self.assertEqual(result["library_bytes"], 13)
            self.assertEqual(result["total_bytes"], 15)
            self.assertEqual(result["external"], ["../outside", "system"])
            self.assertEqual(result["images"][2]["names"], ["alias", "library"])

    @unittest.skipIf(os.name == "nt", "requires Unix symlinks")
    def test_reject_outside_symlink(self):
        with TemporaryDirectory() as scratch:
            base = Path(scratch)
            program = base / "program"
            program.write_bytes(b"bin")
            libs = base / "lib"
            libs.mkdir()
            (libs / "bad").symlink_to(program)
            with self.assertRaisesRegex(ValueError, "symlink leaves"):
                inventory([program], [libs], lambda _: {"needed": ["bad"]})


if __name__ == "__main__":
    unittest.main()
