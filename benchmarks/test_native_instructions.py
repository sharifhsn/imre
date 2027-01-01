"""Exercise both Callgrind position encodings without depending on Valgrind."""

import tempfile
import unittest
from collections import Counter
from pathlib import Path
from unittest.mock import patch

import native_instructions as profile

TRACE = """positions: instr line
events: Ir
summary: 30
ob=(1) /app
fn=(1) fn_0
0x1234 0 5
jcnd=2/5 +4 0
* 0
+2 0 5
cfn=(2) fn_1
calls=5 0xab00 0
* 0 15
+2 0 5
fn=(2)
0xab00 0 15
"""


class Instructions(unittest.TestCase):
    def report(self, data, counts=None):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "trace"
            path.write_text(data)
            return profile.callgrind(path, counts)

    def test_caller_and_callee_counts_do_not_overlap(self):
        addresses = Counter()
        report = self.report(TRACE, addresses)
        self.assertEqual(report["total_instructions"], sum(addresses.values()))
        self.assertEqual(addresses["/app", "fn_0", 0x1236], 5)
        self.assertEqual(addresses["/app", "fn_0", 0x1238], 5)
        self.assertEqual(addresses["/app", "fn_1", 0xAB00], 15)
        self.assertEqual(
            report["edges"],
            [
                {
                    "caller": "fn_0",
                    "callee": "fn_1",
                    "inclusive_instructions": 15,
                    "calls": 5,
                }
            ],
        )

    def test_line_only_trace(self):
        line = """positions: line
events: Ir
summary: 7
ob=(1) /app
fn=(1) fn_0
1 3
+1 4
"""
        self.assertEqual(self.report(line)["total_instructions"], 7)
        with self.assertRaisesRegex(ValueError, "dump-instr"):
            self.report(line, Counter())

    def test_rejects_partial_trace_and_wrong_events(self):
        for bad in (TRACE.replace("30", "31"), TRACE.replace("Ir", "Dr")):
            with self.assertRaises(ValueError):
                self.report(bad)

    @patch("native_instructions.subprocess.check_output")
    def test_object_and_symbols_must_match(self, objdump):
        addresses = Counter()
        self.report(TRACE, addresses)
        addresses["/other", "fn_0", 0x1234] = 999
        objdump.return_value = "1234: test r1, r2\n1236: cmp r1, r2\n1238: ret\n"
        rows = profile.assembly(Path("/app"), addresses, ["fn_0"])
        self.assertEqual(sum(row[2] for row in rows), 15)
        objdump.return_value = "1234: ret\n"
        with self.assertRaisesRegex(ValueError, "unmatched"):
            profile.assembly(Path("/app"), addresses, ["fn_0"])


    @patch("native_instructions.subprocess.check_output")
    def test_physical_addresses_across_coroutine_and_recursive_labels(self, objdump):
        addresses = Counter({
            ("/app", "frame", 0x10): 5,
            ("/app", "frame'2", 0x10): 7,
            ("/app", "resume", 0x12): 9,
            ("/app", "frame", 0x91): 2,
            ("/lib", "frame", 0x10): 200,
        })
        objdump.return_value = "10: mov r2, r1\n12: ret\n"
        physical = {}
        rows = profile.assembly(Path("/app"), addresses, ["frame"], physical=physical)
        self.assertEqual([r[2] for r in rows], [12, 9])
        self.assertEqual(physical["frame"]["instructions"], 21)
        self.assertEqual(physical["frame"]["same_label_outside_symbol"], 2)
        self.assertEqual(physical["frame"]["callgrind_labels"]["resume"], 9)
        with self.assertRaisesRegex(ValueError, "matching execution"):
            profile.assembly(Path("/else"), addresses, ["frame"], physical={})


if __name__ == "__main__":
    unittest.main()
