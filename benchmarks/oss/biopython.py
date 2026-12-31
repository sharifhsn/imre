"""Prepare a DNA scoring matrix and an oracle independent of the C scorer."""

import math
import struct
import sys
from pathlib import Path

import extensions

STUB = Path(__file__).with_name("pwm") / "_pwm.pyi"
SCORER = STUB.with_name("scorer.c")


def build_pwm(compiler, work):
    if sys.byteorder != "little":
        raise SystemExit("The pinned float32 digests assume a little-endian host")
    # The Rust linker keeps the private scorer and discards the sections
    # that reference the Python API. Imre links the same object in full.
    return extensions.install(
        compiler,
        work,
        SCORER,
        STUB,
        flags=("-ffunction-sections", "-fdata-sections", "-I", work),
    )


def log_odds(pfm):
    """Use the SRF test's 0.25 pseudocount and uniform background."""
    a, c, g, t = (map(int, line.split()) for line in pfm.splitlines())
    matrix = []
    for position in zip(a, c, g, t, strict=True):
        total = sum(position) + 4 * 0.25
        matrix.append([math.log((n + 0.25) / total / 0.25, 2) for n in position])
    return matrix


def reference(matrix, sequence):
    """Return float32 scores and the zero-based positions scoring at least zero."""
    scores = bytearray()
    hits = []
    columns = [dict(zip(b"ACGT", row, strict=True)) for row in matrix]
    bases = sequence.upper()
    for start in range(len(bases) - len(columns) + 1):
        score = 0.0
        for i, column in enumerate(columns):
            score += column.get(bases[start + i], math.nan)
        packed = struct.pack("<f", score)
        scores.extend(packed)
        if struct.unpack("<f", packed)[0] >= 0:
            hits.append(f"{start}\n")
    return bytes(scores), "".join(hits).encode()
