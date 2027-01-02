"""Offline checks for the semantic instruction attribution path."""

import tempfile
import unittest
from collections import Counter
from pathlib import Path
from unittest.mock import patch

from instruction_locations import FIELDS, Locations, frames, project, report


def fixture(first=13):
    rows = [
        (
            6,
            10,
            "im_fn_2",
            0,
            "v9",
            "lib",
            "g",
            25,
            4,
            103,
            110,
            "Get",
            "Load",
            "Word",
            "None",
        ),
        (
            first,
            14,
            "im_fn_0",
            1,
            "-",
            "__main__",
            "f",
            4,
            2,
            4,
            6,
            "Return",
            "Term",
            "-",
            "-",
        ),
    ]
    return "".join("\t".join(map(str, row)) + "\n" for row in [FIELDS, *rows]).encode()


class Attribution(unittest.TestCase):
    def setUp(self):
        self.a = Locations(fixture())
        self.name = "imre-" + self.a.digest + ".c"

    def test_line_intervals_exclude_adjacent_synthetic_code(self):
        self.assertEqual(
            [self.a.index(i) for i in (0, 5, 6, 9, 10, 12, 13, 14)],
            [None, None, 0, 0, None, None, 1, None],
        )
        with self.assertRaisesRegex(ValueError, "overlapping"):
            Locations(fixture(9))

    def test_charge_the_innermost_known_site_once(self):
        outer = ("main", self.name, 13)
        inner = ("callee", self.name, 6)
        stacks = [
            (1, [inner, outer]),
            (2, [("helper", self.name, 11), inner, outer]),
            (3, [("??", "??", 0)]),
            (4, [("abi", self.name, 12)]),
        ]
        costs, indirect, gaps, folded = project(
            self.a, Counter({1: 90, 2: 40, 3: 9, 4: 3}), stacks
        )
        self.assertEqual(costs, {0: 130})
        self.assertEqual(indirect, {0: 40})
        self.assertEqual(gaps.total(), 12)
        self.assertEqual(folded.total(), 142)
        self.assertTrue(
            any(
                key.startswith("__main__.f:4:2") and ";lib.g:25:4" in key
                for key in folded
            )
        )

    def test_refuse_unverified_inputs(self):
        stack = [("g", self.name, 9)]
        with self.assertRaisesRegex(ValueError, "does not match"):
            project(Locations(fixture(12)), Counter({5: 5}), [(5, stack)])
        with self.assertRaisesRegex(ValueError, "repeated PC"):
            project(self.a, Counter({5: 5}), [(5, stack), (5, stack)])
        with self.assertRaisesRegex(ValueError, "reconcile"):
            project(self.a, Counter({5: 5, 6: 1}), [(5, stack)])
        with self.assertRaisesRegex(ValueError, "source markers"):
            project(self.a, Counter({5: 5}), [(5, [("f", "other.c", 10)])])

    @patch("instruction_locations.subprocess.run")
    def test_addr2line_decoding(self, run):
        run.return_value.stdout = f"0x40\ninner\n/path/{self.name}:9 (discriminator 2)\nouter\n/path/{self.name}:13\n0x50\n??\n??:?\n"
        self.assertEqual(
            list(frames(Path("/app"), [64, 80])),
            [
                (64, [("inner", self.name, 9), ("outer", self.name, 13)]),
                (80, [("??", "??", 0)]),
            ],
        )
        run.return_value.stdout = "0x40\nshort\n"
        with self.assertRaises(ValueError):
            list(frames(Path("/app"), [64]))

    @patch("instruction_locations.frames")
    def test_object_and_recursion_accounting(self, decode):
        with tempfile.TemporaryDirectory() as tmp:
            out = Path(tmp)
            source_map = out / "sources.tsv"
            source_map.write_bytes(fixture())
            decode.return_value = [(123, [("g", self.name, 6)])]
            counts = Counter(
                {
                    ("/app", "g", 123): 10,
                    ("/app", "g'2", 123): 13,
                    ("/other", "g", 123): 90,
                }
            )
            result = report(Path("/app"), counts, source_map, out)
            self.assertEqual(result["mapped"], 23)
            self.assertEqual(result["outside_executable"], 90)
            self.assertEqual(
                (out / "locations.tsv").read_text().splitlines()[1].split("\t")[:3],
                ["23", "0", "6"],
            )
            self.assertTrue((out / "inline.folded").read_text().endswith(" 23\n"))


if __name__ == "__main__":
    unittest.main()
