"""Count GC bases in four-line FASTQ records."""

import sys
from collections.abc import Iterator
from typing import TextIO


def sequences(rows: TextIO) -> Iterator[str]:
    for i, line in enumerate(rows):
        if i % 4 == 1:
            yield line


def count_gc(path: str) -> int:
    with open(path, encoding="utf-8") as rows:
        return sum(sum(base in "GC" for base in seq) for seq in sequences(rows))


if __name__ == "__main__":
    print(count_gc(sys.argv[1]))
