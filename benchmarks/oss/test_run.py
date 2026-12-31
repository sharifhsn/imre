"""Run with python3 -m unittest discover -s benchmarks/oss."""

import hashlib
import signal
import subprocess
import sys
import tempfile
import unittest
from collections import Counter
from itertools import pairwise, permutations, product
from pathlib import Path
from unittest.mock import patch

from run import Cache, engine_order, format_speedup_spread, ns_per_call, run_timed
from weblate import hash_inputs, messages


class WeblateTests(unittest.TestCase):
    def test_source_context_and_translations(self):
        rows = list(
            messages(r"""
msgid ""
msgstr "Language: fr\n"

msgctxt "button"
msgid "Next\n"
"file"
msgid_plural "Next files"
msgstr[0] "Fichier suivant"
msgstr[1] "Fichiers suivants"

#~ msgid "Removed"
#~ msgstr "Supprimé"

msgid "New"
msgstr ""
""")
        )
        self.assertEqual(
            list(hash_inputs(rows, "target")),
            ["Fichier suivant\x1e\x1eFichiers suivants", ""],
        )
        self.assertEqual(
            list(hash_inputs(rows, "content")),
            ["Next\nfile\x1e\x1eNext files", "button", "New", ""],
        )

    def test_matched_controls(self):
        # The median paired difference is 10. Subtracting medians would give 45.
        self.assertEqual(ns_per_call([14, 100, 51], [4, 90, 6], 10), 1)

    def test_speedup_spread_pairs_engines_within_round(self):
        wall = {"cpython": [108, 15, 87, 22], "imre": [30, 8, 10, 14]}
        control = {"cpython": [8, 10, 66, 10], "imre": [5, 3, 3, 8]}
        # Corrected ratios in sample order are 4, 1, 3, 2.
        self.assertEqual(format_speedup_spread(wall, control), "1.75–3.25×")

    def test_speedup_spread_discloses_unusable_rounds(self):
        wall = {"cpython": [1, 3, 4, 8], "imre": [1, 1, 1, 2]}
        control = {"cpython": [2, 1, 2, 1], "imre": [2, 0, 0, 2]}
        self.assertEqual(
            format_speedup_spread(wall, control), "2.00–2.00× (2/4 usable)"
        )
        control["cpython"][2] = wall["cpython"][2]
        self.assertEqual(
            format_speedup_spread(wall, control), "unresolved (1/4 usable)"
        )


class CacheTests(unittest.TestCase):
    source = f"example/repo/{'a' * 40}/script.py"
    data = b"print(42)\n"
    digest = hashlib.sha256(data).hexdigest()

    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.cache = Cache(Path(directory.name), offline=False)

    @patch("run.subprocess.run")
    def test_transient_retries_still_require_the_pinned_digest(self, run):
        def download(command, *, check):
            self.assertTrue(check)
            self.assertIn("--retry-max-time", command)
            self.assertGreater(int(command[command.index("--retry") + 1]), 3)
            command[command.index("-o") + 1].write_bytes(self.data)

        run.side_effect = download
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            self.cache.raw(self.source, "0" * 64)
        self.assertEqual(list(self.cache.path.iterdir()), [])

        path = self.cache.raw(self.source, self.digest)
        self.assertEqual(path.read_bytes(), self.data)
        self.cache.offline = True
        self.assertEqual(self.cache.raw(self.source, self.digest), path)
        path.write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "Corrupt cache entry"):
            self.cache.raw(self.source, self.digest)
        self.assertEqual(run.call_count, 2)

    @patch("run.subprocess.run")
    def test_maven_http_failure_retries_the_same_pin_on_the_mirror(self, run):
        jar = "org/example/demo/1.0/demo-1.0.jar"
        primary = "https://repo.maven.apache.org/maven2/" + jar
        mirror = "https://maven-central.storage-download.googleapis.com/maven2/" + jar

        def download(command, *, check):
            self.assertTrue(check)
            path = command[command.index("-o") + 1]
            if command[-1] == primary:
                path.write_bytes(b"partial")
                raise subprocess.CalledProcessError(22, command)
            self.assertEqual(command[-1], mirror)
            self.assertFalse(path.exists())
            path.write_bytes(self.data)

        run.side_effect = download
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            self.cache.fetch(primary, "0" * 64)
        self.assertEqual(list(self.cache.path.iterdir()), [])
        path = self.cache.fetch(primary, self.digest)
        self.assertEqual(path.read_bytes(), self.data)
        self.assertEqual(self.cache.fetch(primary, self.digest), path)
        self.assertEqual(run.call_count, 4)

    @patch("run.subprocess.run")
    def test_maven_checksum_or_certificate_failure_stops_immediately(self, run):
        url = "https://repo.maven.apache.org/maven2/demo.jar"

        def corrupt(command, *, check):
            command[command.index("-o") + 1].write_bytes(b"corrupt")

        run.side_effect = corrupt
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            self.cache.fetch(url, self.digest)
        run.assert_called_once()
        run.reset_mock()
        run.side_effect = subprocess.CalledProcessError(60, ["curl"])
        with self.assertRaises(subprocess.CalledProcessError):
            self.cache.fetch(url, self.digest)
        run.assert_called_once()
        self.assertEqual(list(self.cache.path.iterdir()), [])

    @patch("run.subprocess.run")
    def test_failed_transfer_is_unavailable_offline(self, run):
        def interrupted(command, *, check):
            command[command.index("-o") + 1].write_bytes(self.data[:3])
            raise subprocess.CalledProcessError(22, command)

        run.side_effect = interrupted
        with self.assertRaises(subprocess.CalledProcessError):
            self.cache.raw(self.source, self.digest)
        self.assertEqual(list(self.cache.path.iterdir()), [])
        self.cache.offline = True
        with self.assertRaises(FileNotFoundError):
            self.cache.raw(self.source, self.digest)
        self.assertEqual(run.call_count, 2)

    @patch("run.subprocess.run")
    def test_raw_mirror_retains_commit_and_checksums(self, run):
        primary = "https://raw.githubusercontent.com/" + self.source
        mirror = f"https://cdn.jsdelivr.net/gh/example/repo@{'a' * 40}/script.py"

        def download(command, *, check):
            path = command[command.index("-o") + 1]
            if command[-1] == primary:
                path.write_bytes(b"partial")
                raise subprocess.CalledProcessError(22, command)
            self.assertEqual(command[-1], mirror)
            self.assertFalse(path.exists())
            path.write_bytes(self.data)

        run.side_effect = download
        with self.assertRaisesRegex(ValueError, "checksum mismatch"):
            self.cache.raw(self.source, "0" * 64)
        self.assertEqual(list(self.cache.path.iterdir()), [])
        self.assertEqual(self.cache.raw(self.source, self.digest).read_bytes(), self.data)
        self.assertEqual(run.call_count, 3)


class EngineOrderTests(unittest.TestCase):
    def test_predecessors_including_warmup_and_cycle_boundaries(self):
        engines = ("cpython", "imre", "rust")
        last = engine_order(engines, -1)[-1]
        for start in (0, 6):
            orders = [engine_order(engines, i) for i in range(start, start + 6)]
            self.assertCountEqual(orders, permutations(engines))
            runs = [last] + [name for order in orders for name in order]
            self.assertEqual(
                Counter(pairwise(runs)), dict.fromkeys(product(engines, repeat=2), 2)
            )
            last = runs[-1]

    def test_other_engine_counts_keep_their_schedule(self):
        for engines, expected in [
            ("AB", "AB BA AB BA AB BA AB"),
            ("ABCD", "ABCD DCBA ABCD ADCB BCDA BADC CDAB"),
        ]:
            orders = ["".join(engine_order(engines, i)) for i in range(-1, 6)]
            self.assertEqual(orders, expected.split())


def child(code, timeout=10):
    return run_timed(
        [sys.executable, "-I", "-c", code], timeout=timeout, stderr=subprocess.PIPE
    )


class TimedRunTests(unittest.TestCase):
    def test_wait_after_pipe_closes(self):
        with patch("time.sleep", side_effect=AssertionError("polling child exit")):
            proc = child("import os,time; os.close(2); time.sleep(0.05); os._exit(7)")
        self.assertEqual(proc.returncode, 7)

    def test_large_stderr(self):
        proc = child("import sys; sys.stderr.buffer.write(b'x' * 1_000_000)")
        self.assertEqual(proc.returncode, 0)
        self.assertEqual(proc.stderr, b"x" * 1_000_000)

    def test_timeout_before_and_after_pipe_closes(self):
        previous = signal.getsignal(signal.SIGALRM)
        for close in ("", "os.close(2); "):
            with self.assertRaises(subprocess.TimeoutExpired):
                child("import os,time; " + close + "time.sleep(10)", timeout=0.1)
            self.assertEqual(signal.getsignal(signal.SIGALRM), previous)
            self.assertEqual(signal.getitimer(signal.ITIMER_REAL), (0, 0))
