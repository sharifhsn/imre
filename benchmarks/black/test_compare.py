"""Negative controls for the Black result audit. Never record synthetic timings."""

import copy
import itertools
import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

import compare
import verify


class TestBlackReport(unittest.TestCase):
    def setUp(self):
        self.data = json.loads(verify.REFERENCE.read_bytes())

    def test_reference(self):
        rows = verify.verify(self.data)
        self.assertEqual(
            (sum(row[1] for row in rows), sum(row[2] for row in rows)), (166, 78)
        )
        with self.assertRaises(ValueError):
            verify.verify(self.data, native=True)
        with self.assertRaises(ValueError):
            verify.verify(self.data, timed=True)

    def test_missing_project(self):
        self.data["cases"].pop("uv")
        with self.assertRaises(ValueError):
            verify.verify(self.data)

    def test_incomplete(self):
        self.data["complete"] = False
        with self.assertRaises(ValueError):
            verify.verify(self.data)

    def test_invalid_install(self):
        self.data["entry"] = "0" * 64
        with self.assertRaises(ValueError):
            verify.verify(self.data)

    def test_installed_tree(self):
        self.data["site"] = "0" * 64
        with self.assertRaises(ValueError):
            verify.verify(self.data)

    def test_executable_substitution(self):
        self.synthetic()
        self.data["programs"]["imre"] = self.data["programs"]["ruff"]
        with self.assertRaises(ValueError):
            verify.verify(self.data)

    def synthetic(self):
        data = self.data
        data["reference_only"] = False
        data["programs"].update(imre="a" * 64, ruff="b" * 64)
        data["build"] = dict.fromkeys(("compiler", "runtime", "clang"), "c" * 64)
        data["build"]["exit"] = 0
        data["ruff_version"] = "ruff synthetic"
        data["samples"] = 6
        for row in data["cases"].values():
            for engine in ("imre", "ruff"):
                row["outputs"][engine] = copy.deepcopy(row["outputs"]["cpython"])
                row["changed"][engine] = row["changed"]["cpython"].copy()
            row["ruff_differs_from_black"] = []
            row["measurements"] = [
                dict.fromkeys(order, 1)
                for order in itertools.permutations(data["programs"])
            ]
            row["wall_median_ns"] = dict.fromkeys(data["programs"], 1)
        verify.verify(data, native=True, timed=True)
        return data["cases"]["black"]

    def test_changed_bytes_or_mode(self):
        row = self.synthetic()
        file = next(iter(row["outputs"]["imre"].values()))
        file["mode"] = 0o600
        with self.assertRaises(ValueError):
            verify.verify(self.data)
        file["mode"] = 0o644
        file["sha256"] = "0" * 64
        with self.assertRaises(ValueError):
            verify.verify(self.data)

    def test_missing_round(self):
        self.synthetic()["measurements"].pop()
        with self.assertRaises(ValueError):
            verify.verify(self.data)

    def test_order(self):
        times = self.synthetic()["measurements"]
        times[0] = times[1]
        with self.assertRaises(ValueError):
            verify.verify(self.data)

    def test_medians(self):
        self.synthetic()["wall_median_ns"]["imre"] = 2
        with self.assertRaises(ValueError):
            verify.verify(self.data)

    def test_symlink(self):
        with TemporaryDirectory() as tmp:
            directory = Path(tmp)
            (directory / "invalid.py").symlink_to("missing.py")
            with self.assertRaises(ValueError):
                compare.files(directory)


if __name__ == "__main__":
    unittest.main()
