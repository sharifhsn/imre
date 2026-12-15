"""Run with python3 -m unittest discover -s benchmarks/oss."""

import signal
import subprocess
import sys
import unittest
from collections import Counter
from itertools import pairwise, permutations, product
from unittest.mock import patch

from run import engine_order, run_timed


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
