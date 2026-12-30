"""Score DNA with Biopython's C extension and select likely motif positions."""

import sys
from array import array
from pathlib import Path

from _pwm import calculate


def main() -> None:
    mode = sys.argv[1]
    sequence = Path(sys.argv[2]).read_bytes()
    passes = int(sys.argv[3])
    values = [float(x) for x in Path("matrix").read_text().split()]
    width = len(values) // 4
    matrix = memoryview(array("d", values)).cast("B").cast("d", [width, 4])
    initial = [0.0] * (len(sequence) - width + 1)
    scores = array("f", initial)

    if mode == "scan":
        for _ in range(passes):
            calculate(sequence, matrix, scores)
    elif mode == "filter":
        hits: list[int] = []
        total = 0
        for _ in range(passes):
            calculate(sequence, matrix, scores)
            hits = [i for i in range(len(scores)) if scores[i] >= 0.0]
            total += len(hits)
        if total != len(hits) * passes:
            raise ValueError("inconsistent hit counts")
        for i in hits:
            print(i)
    elif mode == "recovery":
        # Make the second converter reject the format after acquiring the matrix.
        try:
            calculate(sequence, matrix, array("d", initial))
        except RuntimeError as error:
            print(str(error))
        calculate(scores=scores, sequence=sequence, matrix=matrix)
    else:
        raise ValueError(mode)
    Path("scores").write_bytes(scores.tobytes())


main()
