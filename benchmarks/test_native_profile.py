"""Validate gprofng conversion without relying on the sampling environment."""

import json
import tempfile
import unittest
from pathlib import Path

import native_profile as profile

CPU = """Functions Call Tree. Metric: Attributed Total CPU Time

Attr.      Name
Total
CPU sec.
0.100      +-<Total>
0.080        +-parent
0.030        |  +-child
0.020        |  |  +-child
0.010        |  +-second
0.020        +-sibling
0.020          +-child
"""


class ProfileTests(unittest.TestCase):
    def test_recursive_calls_and_last_siblings(self):
        nodes = profile.parse_tree(CPU, "cpu")
        self.assertEqual([r["parent"] for r in nodes], [-1, 0, 1, 2, 1, 0, 5])
        self.assertEqual([r["self"] for r in nodes], [0, 40, 10, 20, 10, 0, 20])
        self.assertEqual(
            profile.collapsed(nodes),
            {
                "parent": 40,
                "parent;child": 10,
                "parent;child;child": 20,
                "parent;second": 10,
                "sibling;child": 20,
            },
        )

    def test_coverage_is_a_diagnostic_only(self):
        sparse = profile.sampling_diagnostics(60, 1, 6)
        self.assertEqual(sparse["estimated_samples"], 60)
        self.assertEqual(sparse["cpu_fraction"], 0.01)
        self.assertEqual(len(sparse["warnings"]), 2)
        dense = profile.sampling_diagnostics(5000, 5, 5.1)
        self.assertEqual(dense["warnings"], [])
        self.assertEqual(profile.sampling_diagnostics(500, None, None), {})
        self.assertNotIn("cpu_fraction", profile.sampling_diagnostics(5, 1, 0))

    def test_symbol_map_preserves_call_sites_and_raw_names(self):
        nodes = profile.parse_tree(
            CPU.replace("child", "fn_7.frame").replace("second", "fn_77"), "cpu"
        )
        symbols = "symbol\tmodule\tqualname\tline\nfn_7\tutils\tBox.read\t11\n"
        self.assertEqual(profile.annotate(nodes, symbols), 3)
        self.assertEqual(nodes[2]["name"], "utils.Box.read:11 [fn_7.frame]")
        self.assertEqual(nodes[3]["symbol"], "fn_7.frame")
        self.assertEqual(nodes[4]["name"], "fn_77")
        self.assertEqual(sum(profile.collapsed(nodes).values()), 100)
        for bad in (
            "",
            symbols + symbols.splitlines()[-1],
            symbols.replace("fn_7", "fn_9"),
        ):
            with self.subTest(symbols=bad), self.assertRaises(ValueError):
                profile.annotate(nodes, bad)

    def test_replay_does_not_invent_timing_or_reuse_an_unrelated_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            tree = Path(tmp) / "tree.txt"
            self.assertFalse(profile.previous_collection(tree, "cpu", "hash"))
            meta = {
                "metric": "cpu",
                "tree_sha256": "hash",
                "period_ms": 5,
                "nodes": [1],
            }
            tree.with_name("profile.json").write_text(json.dumps(meta))
            self.assertFalse(profile.previous_collection(tree, "bytes", "hash"))
            self.assertFalse(profile.previous_collection(tree, "cpu", "mismatch"))
            self.assertEqual(
                profile.previous_collection(tree, "cpu", "hash"), {"period_ms": 5}
            )

    def test_integer_weights(self):
        for metric in ("bytes", "allocations"):
            title = profile.METRICS[metric][1]
            text = f"Functions Call Tree. Metric: Attributed {title}\n120   +-<Total>\n 20     +-child\n"
            nodes = profile.parse_tree(text, metric)
            self.assertEqual(
                profile.collapsed(nodes), {"[unattributed]": 100, "child": 20}
            )

    def test_reject_misleading_graphs(self):
        for invalid in (
            "",
            CPU + CPU,
            CPU.replace("0.100", "0.090"),
            CPU.replace("|  +-child", "|       +-child"),
            CPU.replace("0.100", "0.1005"),
            CPU.replace("0.080", "nan"),
            CPU.replace("<Total>", "other"),
            CPU.split("0.100")[0] + "0.000      +-<Total>",
        ):
            with self.subTest(text=invalid), self.assertRaises(ValueError):
                profile.parse_tree(invalid, "cpu")
        with self.assertRaises(ValueError):
            profile.parse_tree(CPU, "allocations")

    def test_output_escapes_source_symbols_and_preserves_data(self):
        symbol = "a;</script><script>alert(1)</script>"
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            profile.render(
                CPU.replace("sibling", symbol), "cpu", root, {"label": symbol}
            )
            html = (root / "index.html").read_text()
            self.assertEqual(html.count("</script>"), 1)
            self.assertNotIn(symbol, html)
            self.assertEqual(
                json.loads((root / "profile.json").read_text())["nodes"][5]["name"],
                symbol,
            )
            weights = (root / "profile.folded").read_text().splitlines()
            self.assertEqual(sum(int(row.rsplit(" ", 1)[1]) for row in weights), 100)


if __name__ == "__main__":
    unittest.main()
