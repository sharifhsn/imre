"""Find AC in a DNA sequence using Biopython's position weight matrix scorer."""

from array import array

from _pwm import calculate

# Each row scores A, C, G and T, in that order. Two points means an exact match.
rows = array("d", [1.0, -1.0, -1.0, -1.0, -1.0, 1.0, -1.0, -1.0])
matrix = memoryview(rows).cast("B").cast("d", shape=[2, 4])
sequence = b"TACGACCA"
scores = array("f", [0.0] * (len(sequence) - len(matrix) + 1))

calculate(sequence, matrix, scores)
print([i for i in range(len(scores)) if scores[i] == 2.0])
