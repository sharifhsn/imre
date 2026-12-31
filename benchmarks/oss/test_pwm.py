"""Offline checks on the Biopython benchmark's inputs and expected outputs."""

import math
import struct
import tempfile
import unittest
from hashlib import sha256
from pathlib import Path

from biopython import log_odds, reference
from run import Cache
from workloads import prepare


class MotifTests(unittest.TestCase):
    def test_matrix_orientation_and_pseudocount(self):
        first, second = log_odds("1 0\n0 0\n0 0\n0 1")
        self.assertAlmostEqual(first[0], math.log2(2.5))
        self.assertEqual(first[1:], [-1.0] * 3)
        self.assertEqual(first[::-1], second)

    def test_overlapping_windows_both_cases_and_unknown_bases(self):
        matrix = [[2, -1, -1, -1], [-2, -2, -2, 1]]
        scores, hits = reference(matrix, b"aAaTnCt")
        values = struct.unpack("<6f", scores)
        self.assertEqual(values[:3], (0, 0, 3))
        self.assertTrue(all(map(math.isnan, values[3:5])))
        self.assertEqual(values[5], 0)
        self.assertEqual(hits, b"0\n1\n2\n5\n")

    def test_neutral_motif_scores_every_window(self):
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            cache = Cache(work, offline=True)

            def pin(name, payload):
                digest = sha256(payload).hexdigest()
                (work / digest).write_bytes(payload)
                return {"source": f"test/fixtures/{'0' * 40}/{name}", "sha256": digest}

            def zeros(windows):
                return sha256(struct.pack("<f", 0) * windows).hexdigest()

            fasta = b">test\n" + b"ACGT" * 60 + b"\nT\n"
            spec = dict(
                name="biopython-pwm",
                source=f"test/fixtures/{'0' * 40}/_pwm.c",
                motif=pin("motif", b"1 1\n" * 4),
                plasmid=pin("plasmid", fasta),
                published_scores=zeros(16),
                plasmid_scores=zeros(240),
            )
            jobs = {j.name: j for j in prepare(spec, work, cache)}
            for case, windows in (("fragment", 31), ("plasmid", 240)):
                hits = "".join(f"{i}\n" for i in range(windows)).encode()
                for mode, stdout in (("scan", b""), ("filter", hits)):
                    job = jobs[f"biopython-pwm-{case}-{mode}"]
                    self.assertEqual(job.outputs["scores"], zeros(windows))
                    self.assertEqual(job.outputs["stdout"], sha256(stdout).hexdigest())
                    self.assertEqual(job.with_passes(1).calls, [[mode, case, "1"]])
                    self.assertEqual(job.repetitions.calls_per_pass, 1)
                    self.assertGreater(job.repetitions.passes, 1)
