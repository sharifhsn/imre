"""Guard the reference, timing, and adaptation boundaries of native comparisons."""

import itertools
import json
import runpy
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import codon_applications as apps
import codon_memory as memory
import codon_records as records
import codon_runtime as runtime
import codon_structs as layouts
from applications import upstream
from codon_native import score
from kernels import applications as cli
from kernels import revisions


class RecordTests(unittest.TestCase):
    def test_grid_faster_variant_cannot_be_dropped(self):
        samples = {"imre": [2] * 6, "codon": [3] * 6, "codon_class": [1] * 6}
        case = {"samples_ns": samples, "orders": list(itertools.permutations(samples))}
        data = {
            "cases": {"scenic": case},
            "samples": 6,
            "programs": {"scenic": {"original": {}, "codon_class": {}}},
        }
        rows, issues = score.audit("records", data)
        self.assertIn("scenic/original", issues)
        self.assertEqual(rows[0]["variant"], "codon_class")
        self.assertEqual(rows[0]["speedup"], 0.5)
        del samples["codon_class"]
        with self.assertRaisesRegex(ValueError, "engines"):
            score.audit("records", data)

    def test_only_frozen_grid_declarations_can_change_layout(self):
        body = "class Point():\n    x: int\n    y: int\n"
        point = "from dataclasses import dataclass\n@dataclass(frozen=True)\n" + body
        self.assertEqual(
            records.native_declaration(point, by_value=True), "@tuple\n" + body
        )
        self.assertEqual(
            records.native_declaration(point, by_value=False), "@dataclass\n" + body
        )
        with self.assertRaisesRegex(ValueError, "only the frozen"):
            records.native_declaration(records.record_reuse.SOURCE, by_value=True)
        self.assertEqual(
            records.native_declaration(records.record_reuse.SOURCE, by_value=False),
            records.record_reuse.SOURCE.removeprefix(
                "from dataclasses import dataclass\n"
            ),
        )

    def test_length_driver_keeps_the_alias_visible(self):
        program = records.list_length_profile.program()
        for mode, expected in [
            ("private", "255\n"),
            ("distinct", "256 65280\n"),
            ("alias", "257 65282\n"),
        ]:
            self.assertEqual(
                subprocess.check_output(
                    [sys.executable, "-I", "-c", program, mode], text=True
                ),
                expected,
            )

    def test_upstream_grid_verifies_individual_scores_and_repetitions(self):
        scores = "1\n" * 24 + "2\n"

        def run(command, *args):
            file = command[2].name
            values = {
                "scenic.py": scores,
                "scenic_reference.py": scores,
                "scenic_timing.py": "39000\n",
            }
            return {"stdout": overrides.get(file, values.get(file, "0\n"))}

        with patch.object(records.benchmark, "run", side_effect=run):
            overrides = {}
            self.assertEqual(len(records.expected(Path())), 7)
            overrides["scenic.py"] = "2\n" + "1\n" * 24
            with self.assertRaisesRegex(ValueError, "traversal differs"):
                records.expected(Path())
            overrides = {"scenic_timing.py": "26\n"}
            with self.assertRaisesRegex(ValueError, "checksum"):
                records.expected(Path())

    def test_record_runs_validate_after_warmup(self):
        programs = {"codon": "cc", "imre": "ii"}
        orders = [["imre", "codon"], ["codon", "imre"]]
        ok = {"stdout": "4\n", "elapsed_ns": 5}
        with (
            patch.object(
                records.benchmark, "run", side_effect=[ok] * 5 + [{"stdout": "3\n"}]
            ),
            self.assertRaisesRegex(ValueError, "CPython"),
        ):
            records.measure(programs, "shared", "4\n", orders)
        with patch.object(records.benchmark, "run", return_value=ok):
            case = records.measure(programs, "shared", "4\n", orders)
        data = {"cases": {"rotate/shared": case}, "samples": 2}
        rows, issues = score.audit("records", data)
        self.assertFalse(issues)
        self.assertEqual(rows[0]["speedup"], 1)
        case["orders"] = [orders[0]] * 2
        with self.assertRaisesRegex(ValueError, "balanced"):
            score.audit("records", data)


class RevisionTests(unittest.TestCase):
    def test_same_wrong_answer_in_all_three_builds_fails(self):
        group = (("masked", "masked_commuted"), 5, 3)
        commands = {name: [name] for name in ("base", "system", "alternate")}

        def run(command, *args, **kwargs):
            result = 33 if command[0] == sys.executable else 34
            return {"stdout": f"{result}\n1\n", "elapsed_ns": 2}

        with (
            patch.object(revisions.kernels, "groups", return_value=[group]),
            patch.object(revisions.shared, "run", side_effect=run),
            patch("builtins.print"),
            self.assertRaisesRegex(ValueError, "disagrees with CPython"),
        ):
            revisions.compare(commands, 6, False)

    def test_rss_is_a_separate_validated_probe(self):
        group = (("churn",), 4, 32)
        commands = {name: [name] for name in ("base", "system", "alternate")}

        def run(command, *args, **kwargs):
            rss = "VmHWM: 45 kB\n" if command[-1] == "--rss" else ""
            return {"stdout": f"42\n1\n{rss}", "elapsed_ns": 3}

        with (
            patch.object(revisions.kernels, "groups", return_value=[group]),
            patch.object(revisions.shared, "run", side_effect=run) as calls,
            patch("builtins.print"),
        ):
            (case,) = revisions.compare(commands, 6, False)
        self.assertEqual(calls.call_count, 1 + 3 * (1 + 6 + 1))
        self.assertEqual(case["peak_rss_kib"], dict.fromkeys(commands, 45))
        for name in commands:
            self.assertEqual(case["samples_ns"][name], [3] * 6)
            self.assertEqual(case["execution"]["samples_ns"][name], [1] * 6)


class ScoreTests(unittest.TestCase):
    def test_two_word_count_inputs_are_separately_scored(self):
        case = {
            "status": "validated",
            "samples_wall_execution_ns": {
                "imre": [[10, 9], [8, 7]],
                "codon": [[14, 13], [12, 11]],
            },
            "orders": [["imre", "codon"], ["codon", "imre"]],
        }
        stock = {"cases": {"word_count": case}}
        taq = {**stock, "taq_as_words": True}
        for suite, valid, invalid in (
            ("apps", stock, taq),
            ("apps_taq_words", taq, stock),
        ):
            rows, issues = score.audit(suite, valid)
            self.assertFalse(issues)
            self.assertEqual({r["metric"] for r in rows}, {"wall", "execution"})
            with self.assertRaisesRegex(ValueError, "TAQ word"):
                score.audit(suite, invalid)

    def test_earlier_measurements_cannot_disappear_from_a_repeat_run(self):
        rows = [
            {"suite": "apps", "case": "float", "metric": "wall"},
            {"suite": "apps", "case": "float", "metric": "execution"},
        ]
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "baseline.csv"
            header = "suite,case,metric\n"
            path.write_text(header + "apps,float,wall\n")
            score.require_cases(rows, path)
            path.write_text(header + "apps,float,wall\napps,float,execution\n")
            with self.assertRaisesRegex(ValueError, "apps/float/execution"):
                score.require_cases(rows[:1], path)
            for invalid in ("", header, header + "apps,x,wall\napps,x,wall\n"):
                path.write_text(invalid)
                with self.assertRaises(ValueError):
                    score.require_cases(rows, path)

    def test_parallel_results_record_the_available_cpu_budget(self):
        case = {
            "status": "validated",
            "samples_wall_execution_ns": {
                "imre": [[5, 4], [6, 3]],
                "codon": [[8, 5], [7, 5]],
            },
            "orders": [["imre", "codon"], ["codon", "imre"]],
        }
        data = {"samples": 2, "cases": {"example": case}}
        one = {**data, "affinity": [2], "omp_threads": 1}
        team = {**data, "affinity": [0, 1, 2, 3], "omp_threads": 4}
        for suite, valid, invalid in (
            ("apps_one", one, team),
            ("apps_omp", team, one),
        ):
            with self.subTest(suite=suite):
                rows, issues = score.audit(suite, valid)
                self.assertFalse(issues)
                self.assertEqual({r["metric"] for r in rows}, {"wall", "execution"})
                with self.assertRaises(ValueError):
                    score.audit(suite, invalid)
                with self.assertRaises(ValueError):
                    score.audit(suite, {**valid, "omp_threads": 3})

    def test_runtime_and_layouts_require_the_complete_schedule(self):
        rounds = [{"imre": 1, "codon": 2}, {"codon": 1, "imre": 2}]
        orders = [list(row) for row in rounds]
        case = {
            "package": "pkg",
            "name": "name",
            "argv": [2],
            "samples_ns": rounds,
            "orders": orders,
            "samples": [
                {k: {"wall_ns": v, "execution_ns": v} for k, v in row.items()}
                for row in rounds
            ],
        }
        data = {"samples": 2, "cases": [case]}
        for suite in ("layouts", "components", "runtime", "wide", "files"):
            with self.subTest(suite=suite):
                score.audit(suite, data)
                with self.assertRaisesRegex(ValueError, "declared rounds"):
                    score.audit(suite, {**data, "samples": 4})
                with self.assertRaisesRegex(ValueError, "permutations"):
                    score.audit(
                        suite,
                        {**data, "cases": [{**case, "orders": [orders[0]] * 2}]},
                    )
        rounds[0]["port"] = 3
        with self.assertRaisesRegex(ValueError, "changes engines"):
            score.audit("runtime", data)

    def test_script_build_failures_identify_the_engine(self):
        for engine in ("imre", "codon"):
            script = {engine: {"returncode": 1}}
            issues = {}
            list(score.measurements("oss", {"scripts": {"script": script}}, issues))
            self.assertEqual(issues["script"], f"{engine.title()} build failed")
        with self.assertRaisesRegex(ValueError, "no workloads"):
            list(score.measurements("oss", {"scripts": {"script": {}}}, {}))

    def test_latency_includes_each_source_operation(self):
        metrics = ("cold_build", "cold_run", "cached_run", "edit_run")
        fast = dict.fromkeys(metrics, 150)
        slow = dict.fromkeys(metrics, 300)
        samples = [{"imre": fast, "codon": slow}, {"codon": slow, "imre": fast}]
        case = {"orders": [list(row) for row in samples], "samples": samples}
        data = {"samples": 2, "cases": {"job": case}}
        rows, issues = score.audit("latency", data)
        self.assertEqual([row["metric"] for row in rows], list(metrics))
        self.assertTrue(all(row["speedup"] == 2 for row in rows))
        self.assertFalse(issues)
        slow.pop("edit_run")
        with self.assertRaisesRegex(ValueError, "incomplete CLI measurements"):
            score.audit("latency", data)

    def test_typed_memory_includes_every_engine_and_permutation(self):
        samples = {"imre": [5] * 6, "codon": [10] * 6, "port": [20] * 6}
        case = {"orders": memory.reports.engine_orders(samples), "samples_ns": samples}
        data = {"cases": {"directory": case}, "samples": 6}
        rows, _ = score.audit("typed_memory", data)
        self.assertEqual(rows[0]["speedup"], 2.0)
        self.assertEqual(score.audit("process_memory", data)[0][0]["speedup"], 2.0)
        case["orders"] = [case["orders"][0]] * 6
        with self.assertRaisesRegex(ValueError, "balanced permutations"):
            score.audit("typed_memory", data)

    def test_prepared_projects_use_shared_model_and_capture_logic(self):
        generated = memory.process_sources()
        for name, source in memory.shared_sources().items():
            self.assertEqual(generated[name], source)
        self.assertNotIn("memory_report/compute.codon", generated)
        run = generated["memory_report/run.codon"]
        self.assertIn("from_json(json.loads(result.stdout))", run)
        self.assertIn("result.check_returncode()", run)
        self.assertIn("write_capture(workspace, capture, role,", run)
        self.assertIn("os.environ.copy()", run)
        self.assertIn('flags.get("--capture-dir")', generated[memory.RUNNER + ".py"])

    def test_memory_process_options_cannot_be_partially_supplied(self):
        with (
            patch.object(
                sys,
                "argv",
                [
                    "bench",
                    "compare",
                    "--imre",
                    "bin",
                    "--codon",
                    "ref",
                    "--output",
                    "unused",
                    "--producer",
                    "child",
                ],
            ),
            patch("sys.stderr"),
            self.assertRaises(SystemExit) as exc,
        ):
            memory.main()
        self.assertEqual(exc.exception.code, 2)

    def test_memory_adapter_preserves_the_publisher_and_inner_work(self):
        generated = memory.sources()
        self.assertEqual(
            generated["memory_report/publish.codon"],
            (memory.PACKAGE / "publish.py").read_text(),
        )
        self.assertIn(
            'write_report(Path(flags["--output"]), render_summary(projects))',
            generated["memory-port.py"],
        )
        compute = generated["memory_report/compute.codon"]
        self.assertEqual(compute.count("from_json(json.loads(text))"), 2)
        self.assertIn("for _ in range(rounds):", compute)
        self.assertIn("checksum += len(rendered)", compute)
        self.assertIn("print(rendered)", compute)

    def test_direct_cli_reports_ties_and_keeps_all_samples(self):
        # Running the file directly also catches a local adapter shadowing
        # a standard-library module on the script's own import path.
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "tools.json"
            csv_path = path.with_suffix(".csv")
            samples = {"imre": [7, 12, 9], "codon": [11, 8, 9]}
            path.write_text(json.dumps({"cases": {"demo": {"samples_ns": samples}}}))
            result = subprocess.run(
                [sys.executable, score.__file__, path, "--csv", csv_path],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(result.returncode, 1)
            self.assertEqual(result.stderr, "")
            self.assertIn("CHECK tools/demo wall 1.0000x", result.stdout)
            self.assertIn("tools,demo,wall,3,9,9,codon,1.0,", csv_path.read_text())

    def test_interrupted_or_incomplete_runs_are_ineligible(self):
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "oss.json"
            for record in (
                {"complete": False, "scripts": {"a": {}}},
                {"complete": True, "selected": ["a", "b"], "scripts": {"a": {}}},
                {"quick": True},
                {"build_only": True},
            ):
                path.write_text(json.dumps(record))
                with self.assertRaises(ValueError):
                    score.load(path)

    def test_live_cases_honor_the_declared_count_for_both_engines(self):
        tools = {"samples_ns": {"imre": [1, 2], "codon": [2, 3]}}
        data = {"samples": 2, "live_samples": 4, "cases": {"core": tools}}
        rows, _ = score.audit("tools", data)
        self.assertEqual(rows[0]["samples"], 2)
        data["cases"]["live-case"] = tools
        with self.assertRaisesRegex(ValueError, "declared sample count"):
            score.audit("tools", data)
        data["cases"]["live-case"] = {"samples_ns": {"imre": [2] * 4, "codon": [1] * 4}}
        rows, _ = score.audit("tools", data)
        self.assertEqual(rows[1]["speedup"], 0.5)

    def test_counts_and_permutations_match_the_timing_plan(self):
        engines = ["imre", "codon"]
        pair = [engines, engines[::-1]]
        case = {
            "status": "validated",
            "orders": pair * 3,
            "samples_wall_execution_ns": {
                "imre": [[10, 5]] * 6,
                "codon": [[20, 8]] * 6,
            },
        }
        data = {"samples": 6, "cases": {"example": case}}
        rows, _ = score.audit("apps", data)
        self.assertEqual([r["samples"] for r in rows], [6, 6])
        case["orders"] = [engines] * 6
        with self.assertRaisesRegex(ValueError, "balanced permutations"):
            score.audit("apps", data)
        case["orders"] = pair * 2
        with self.assertRaisesRegex(ValueError, "schedule"):
            score.audit("apps", data)
        for values in case["samples_wall_execution_ns"].values():
            del values[4:]
        with self.assertRaisesRegex(ValueError, "declared sample count"):
            score.audit("apps", data)

    def test_native_variants_set_independent_bars(self):
        runs = {
            "imre": [(18, 8), (22, 10)],
            "codon": [(22, 6), (24, 8)],
            "codon_serial": [(16, 14), (20, 12)],
        }
        case = {"status": "validated", "samples_wall_execution_ns": runs}
        data = {"cases": {"sample": case, "other": {"status": "validation-failed"}}}
        rows, issues = score.audit("apps", data)
        self.assertEqual(issues, {"other": "validation-failed"})
        wall, inner = rows
        self.assertEqual(wall["variant"], "codon_serial")
        self.assertEqual(wall["speedup"], 18 / 20)
        self.assertEqual(inner["variant"], "codon")
        self.assertEqual(inner["speedup"], 7 / 9)

    def test_single_round_sensitivity_reconsiders_both_variants(self):
        runs = {
            "imre": [10, 10, 10, 10],
            "codon": [11, 11, 11, 11],
            "codon_serial": [8, 9, 15, 16],
        }
        row = score.compare("apps", "sample", "wall", runs)
        self.assertEqual(row["speedup"], 1.1)
        self.assertEqual(row["rounds_faster"], 4)
        self.assertEqual(row["min_without_one_round"], 0.9)
        self.assertEqual(runs["imre"], [10] * 4)

    def test_drop_rounds_together_and_keep_ties(self):
        runs = {"imre": [2, 15, 100], "codon": [3, 15, 101]}
        row = score.compare("tools", "sample", "wall", runs)
        self.assertEqual(row["speedup"], 1)
        self.assertEqual(row["rounds_faster"], 2)
        self.assertAlmostEqual(row["min_without_one_round"], 116 / 115)

    def test_worker_prerequisite_counts_neither_as_a_time_nor_a_kernel_test(self):
        probe = {"imre": {"returncode": 1}, "version": "2.4.6", "kernels": ["a", "b"]}
        case = {
            "status": "validated",
            "samples_wall_execution_ns": {
                "imre": [(20, 10)] * 2,
                "codon": [(24, 14)] * 2,
            },
        }
        report = {"cases": {"app": case}, "npbench_import": probe}
        rows, issues = score.audit("apps", report)
        self.assertEqual(len(rows), 2)
        self.assertIn("2 kernels untested", issues["npbench"])
        for code in (0, -6):
            probe["imre"]["returncode"] = code
            with self.assertRaisesRegex(ValueError, "NumPy import"):
                score.audit("apps", report)

    def test_unmodified_applications_and_streams_are_distinct(self):
        probe = {"codon_returncode": 1, "codon_diagnostic": ["missing module"]}
        case = {
            "codon": {"damaged_exit": 1},
            "samples_ns": {"imre": [1, 1], "codon": [2, 2]},
        }
        data = {
            "application_probes": {"installer": probe},
            "streams": {"diagnostics": case},
        }
        rows, issues = score.audit("reductions", data)
        self.assertEqual(issues, {"installer": "missing module"})
        self.assertEqual([row["case"] for row in rows], ["diagnostics"])
        for code in (0, -6):
            probe["codon_returncode"] = code
            with self.assertRaisesRegex(ValueError, "installer needs review"):
                score.audit("reductions", data)

    def test_missing_unbalanced_and_unmeasurable_timings_are_errors(self):
        for codon in ([], [2], [0, 2], [2, float("nan")]):
            with self.assertRaises(ValueError):
                score.compare("test", "row", "wall", {"imre": [1, 2], "codon": codon})

    def test_excluded_rows_and_ties_are_visible(self):
        data = {
            "cases": [
                {
                    "kernel": "startup",
                    "size": 0,
                    "rounds": 0,
                    "samples_ns": {"imre": [3, 4], "codon": [4, 3]},
                }
            ],
            "excluded": [{"kernel": "invalid", "size": 4, "excluded": "mismatch"}],
        }
        rows, issues = score.audit("kernels", data)
        self.assertEqual(issues, {"invalid/4": "mismatch"})
        self.assertEqual(rows[0]["speedup"], 1)


class ApplicationTests(unittest.TestCase):
    def test_resource_samples_follow_the_validated_engine_order(self):
        engines = {"imre": "one", "codon": "two"}
        data = ((b"123", None), (7, 2))
        snapshots = [{"user_ns": n} for n in [0, 3, 3, 7, 7, 12, 12, 18]]
        with (
            patch.object(apps, "run", return_value=data) as run,
            patch.object(apps.resources, "snapshot", side_effect=snapshots) as snapshot,
        ):
            result = apps.time_case(
                engines, [], Path(), 2, self.assertEqual, data[0], resource_samples=True
            )
            self.assertEqual(run.call_count, 6)  # Includes an untimed validation pair.
            self.assertEqual(snapshot.call_count, 8)
            self.assertEqual(
                result["resource_samples"],
                {
                    "imre": [{"user_ns": 3}, {"user_ns": 6}],
                    "codon": [{"user_ns": 4}, {"user_ns": 5}],
                },
            )
            plain = apps.time_case(engines, [], Path(), 2, self.assertEqual, data[0])
        self.assertNotIn("resource_samples", plain)
        self.assertEqual(plain["median"], result["median"])

    def test_steal_is_an_optional_per_cpu_delta(self):
        stat = "cpu1 11 12 13 14 15 16 17 18 19\ncpu10 1 2 3 4 5 6 7 8\n"
        with patch.object(apps.resources.os, "sysconf", return_value=100, create=True):
            self.assertEqual(apps.resources.pinned_steal_ns(1, stat), 180_000_000)
            self.assertIsNone(apps.resources.pinned_steal_ns(2, stat))
            self.assertIsNone(apps.resources.pinned_steal_ns(1, "cpu1 1 2 3"))
        start = {"cpu": 1, "steal_ns": 90, "user_ns": 3, "minor_faults": 17}
        end = {"cpu": 1, "steal_ns": 96, "user_ns": 7, "minor_faults": 4}
        self.assertEqual(apps.resources.delta(start, end), {"steal_ns": 6, "user_ns": 4})
        end["cpu"] = 2
        self.assertEqual(apps.resources.delta(start, end), {"user_ns": 4})


    def test_stream_probes_stage_the_same_diagnostics_as_the_ruff_run(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            work = root / "diagnostics"
            work.mkdir()
            with patch.object(upstream, "stream", side_effect=lambda *args: args[2:]):
                staged = upstream.diagnostics(
                    SimpleNamespace(codon_streams="codon"), work
                )
                self.assertFalse((root / "ruff").exists())
                upstream.captures.unpack(upstream.RUFF_STUDY, root / "ruff")
                shared = upstream.diagnostics(SimpleNamespace(codon_streams=None), work)
                self.assertEqual(staged, shared)
                self.assertEqual(staged[1], 23_600)
                self.assertEqual(
                    sum(
                        json.loads(line)["severity"] == "major"
                        for line in staged[0].splitlines()
                    ),
                    staged[1],
                )

    def test_taq_uses_the_line_limit_even_when_rows_exceed_the_text_budget(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            source = root / "data"
            source.write_bytes(b"12345\n" * 21_000)
            text = apps.prepare_input(source, root, True, True)
            taq = apps.prepare_input(source, root, False, True)
            self.assertEqual(text.read_bytes(), b"12345\n" * (65_536 // 6))
            self.assertEqual(taq.read_bytes(), b"12345\n" * 20_000)

    def test_prepared_build_checks_source_engine_toolchain_and_file(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            cache = root / "builds"
            initial = root / "first" / "example"
            later = root / "second" / "example"
            for folder in (initial, later):
                folder.mkdir(parents=True)
                (folder / "python.py").write_text("print(1)")

            def reference(folder, engine="codon", compiler="abc"):
                return apps.build_reference(
                    "driver",
                    folder / "python.py",
                    folder,
                    engine,
                    cache,
                    {"compiler": compiler, "flags": apps.CODON_FLAGS},
                )

            def compile_binary(command, folder, engine):
                self.assertEqual(command[:3], ["driver", "build", "-release"])
                self.assertEqual(command[-1], folder / engine)
                (folder / engine).write_text(engine)
                return {"returncode": 0}

            with patch.object(apps, "build", side_effect=compile_binary) as build:
                self.assertFalse(reference(initial)["reused"])
                self.assertTrue(reference(later)["reused"])
                self.assertEqual((later / "codon").read_text(), "codon")
                self.assertFalse(reference(later, "codon_serial")["reused"])
                with self.assertRaisesRegex(ValueError, "stale"):
                    reference(later, compiler="def")
                (later / "python.py").write_text("print(2)")
                with self.assertRaisesRegex(ValueError, "stale"):
                    reference(later)
                (cache / "example/codon/codon").write_text("changed")
                with self.assertRaisesRegex(ValueError, "changed Codon executable"):
                    reference(initial)
                self.assertEqual(build.call_count, 2)

    def test_batch_errors_preserve_both_assertion_messages(self):
        source = (cli.EXAMPLES / "batch_planner/parse.py").read_text()
        adapted = cli.explicit_errors(source)
        with self.assertRaisesRegex(ValueError, "assertion sites"):
            cli.explicit_errors(adapted)
        for text in (source, adapted):
            with (
                tempfile.TemporaryDirectory() as tmp,
                patch.object(sys, "path", [str(cli.EXAMPLES), *sys.path]),
            ):
                path = Path(tmp) / "parse.py"
                path.write_text(text)
                read = runpy.run_path(str(path))["read_problem"]
            self.assertEqual(read(["0", "0"]), ([], []))
            with self.assertRaisesRegex(
                AssertionError, "^target row needs a name and duration$"
            ):
                read(["1", "bad"])
            with self.assertRaisesRegex(
                AssertionError, "^change row needs exactly one name$"
            ):
                read(["0", "1", "two words"])

    def test_reference_reuse_checks_source_input_arguments_and_payload(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            directory = root / "oracles"
            source = root / "script.py"
            source.write_text("print(123)\n")
            with patch.object(
                apps, "run", return_value=((b"123", None), (7, 2))
            ) as run:
                for _ in range(2):
                    value = apps.reference(source, ["1"], root, directory, None)
                    self.assertEqual(value, (b"123", None))
                run.assert_called_once()
                for args, digest in [(["2"], None), (["1"], "changed")]:
                    with self.assertRaisesRegex(ValueError, "stale"):
                        apps.reference(source, args, root, directory, digest)
                source.write_text("print(456)\n")
                with self.assertRaisesRegex(ValueError, "stale"):
                    apps.reference(source, ["1"], root, directory, None)
                source.write_text("print(123)\n")
                path = directory / (root.name + ".json")
                damaged = json.loads(path.read_text())
                damaged["payload"] = ""
                path.write_text(json.dumps(damaged))
                with self.assertRaisesRegex(ValueError, "damaged"):
                    apps.reference(source, ["1"], root, directory, None)

    def test_unequal_or_inconsistent_results_cannot_be_timed(self):
        engines = {"imre": "one", "codon": "two"}
        data = ((b"123", None), (7, 2))
        other = ((b"456", None), (7, 1))
        for outputs in [[data, other], [data, data, other]]:
            with (
                patch.object(apps, "run", side_effect=outputs),
                self.assertRaises(ValueError),
            ):
                apps.time_case(engines, [], Path(), 2, self.assertEqual, data[0])

    def test_three_native_binaries_cover_all_six_orders(self):
        engines = {"imre": "one", "codon": "two", "serial": "three"}
        data = ((b"123", None), (7, 2))
        with patch.object(apps, "run", return_value=data) as run:
            result = apps.time_case(engines, [], Path(), 6, self.assertEqual, data[0])
        self.assertEqual(run.call_count, 21)
        self.assertEqual(len(set(result["orders"])), 6)
        for name in engines:
            self.assertEqual(len(result["samples_wall_execution_ns"][name]), 6)
            self.assertTrue(result["byte_exact"][name])


class LayoutTests(unittest.TestCase):
    def test_adapter_preserves_all_fields_methods_and_loops(self):
        for source in (layouts.edits.SOURCE, layouts.points.SOURCE):
            original = source.read_text()
            adapted = layouts.source_for_codon(original)
            self.assertEqual(
                adapted.split("@tuple\n")[1], original.split("@struct\n")[1]
            )
            with self.assertRaises(ValueError):
                layouts.source_for_codon(adapted)

    def test_counts_every_phase_once(self):
        for name, values, total in [
            ("points", b"10\n100\n1\n2\n3\n", 6),
            ("edits", b"10\n100\n50\n1\n2\n2\n3\n4\n", 10),
        ]:
            with patch.object(layouts.subprocess, "run") as run:
                run.return_value.stdout, run.return_value.stderr = values, b""
                expected = (10, 100) if name == "points" else (10, 100, 50)
                result = layouts.sample([], [], expected, {})
                self.assertEqual(result["execution_ns"], total * 10**9)
                with self.assertRaises(ValueError):
                    layouts.sample([], [], (0, *expected[1:]), {})


class RuntimeTests(unittest.TestCase):
    def test_wide_inventory_keeps_the_boundary_oracle_and_normal_indices(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            standard = root / "standard"
            wide = root / "wide"
            standard.mkdir()
            wide.mkdir()
            [port] = list(runtime.components(wide, wide_only=True))
            self.assertEqual(port.name, "boundary-128")
            case = next(c for c in runtime.components(standard) if c.name == port.name)
            self.assertEqual(port.report, case.report)
            self.assertEqual(port.arguments, case.arguments)
            total = sum(10**79 + i for i in range(128))
            self.assertIn(f"TOTAL_REQUESTED {total}\n".encode(), port.report)
            for path in case.directory.iterdir():
                self.assertEqual(
                    (port.directory / path.name).read_bytes(), path.read_bytes()
                )
        folder = runtime.suite.EXAMPLES / "inventory_reconciliation"
        code = runtime.wide_quantities("model.py", (folder / "model.py").read_text())
        self.assertIn("quantity: Int[288]", code)
        self.assertIn("row: int", code)

    def test_file_adapters_keep_the_runtime_checks(self):
        for package, source_file, checks in [
            (
                "manifest_planner",
                "__main__.py",
                [
                    "assert not manifest._state._fp",
                    "assert not report._state._fp",
                    "except UnicodeDecodeError:",
                    "except OSError:",
                ],
            ),
            (
                "record_pipeline",
                "pipeline.py",
                [
                    "return FeePolicy(0).apply",
                    "policy = FeePolicy(fee)",
                    "return policy.apply",
                    "filter(lambda amount: amount != 0, map(",
                ],
            ),
        ]:
            code = (runtime.suite.EXAMPLES / package / source_file).read_text()
            adapted = runtime.adapt(package, source_file, code)
            for check in checks:
                self.assertIn(check, adapted)

    def test_file_validator_rejects_an_extra_file(self):
        import subprocess

        with tempfile.TemporaryDirectory() as folder:
            with patch("record_benchmark.workloads", wraps=self.small_records):
                case = next(runtime.file_workloads(Path(folder)))
            process = subprocess.CompletedProcess([], 0, stdout=case.stdout, stderr=b"")
            (case.directory / case.report_name).write_bytes(case.report)
            case.validate(process)
            (case.directory / "unexpected.txt").write_text("extra")
            with self.assertRaises(AssertionError):
                case.validate(process)

    @staticmethod
    def small_records(sizes, count):
        import record_benchmark as records

        row = records.validator.case("tiny", [(1, 20, 3)], "gross", 9, 0, 2)
        return [records.describe(row, 1)]

    def test_aligned_queries_validate_lengths_before_short_circuiting(self):
        root = runtime.suite.EXAMPLES / "telemetry_comparison"
        load = runtime.adapt(root.name, "load.py", (root / "load.py").read_text())
        self.assertLess(
            load.index("if len(reference) != len(observed)"),
            load.index("in zip(reference, observed)"),
        )
        for name in ("compare.py", "load.py"):
            code = runtime.adapt(root.name, name, (root / name).read_text())
            self.assertNotIn("strict=True", code)

    def test_driver_numbers_stay_inside_the_same_loops(self):
        for name in ("base45_codec", "luhn_checksum"):
            code = (runtime.suite.EXAMPLES / name / "driver.py").read_text()
            adapted = runtime.adapt(name, "driver.py", code)
            self.assertEqual(
                code[: code.index("def main()")], adapted[: adapted.index("def main()")]
            )
            self.assertIn("raise\n    else:", adapted)


if __name__ == "__main__":
    unittest.main()
