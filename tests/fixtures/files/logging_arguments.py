import logging
import sys
from dataclasses import dataclass


@dataclass
class Part:
    number: int

    def key(self) -> str:
        return f"number={self.number}"


@dataclass
class Row:
    part: Part
    marked: bool

    def key(self) -> str:
        if self.marked:
            return self.part.key() + "*"
        return self.part.key()

    def change(self) -> str:
        self.part.number += 1
        logging.getLogger("test").setLevel(logging.DEBUG)
        return self.key()


def log(row: Row) -> None:
    logger = logging.getLogger("test")
    logger.debug("%s", row.key())


def possibly_missing(row: Row | None) -> None:
    logging.getLogger("test").debug(row.key() if row else "absent")


logging.basicConfig(stream=sys.stdout, level=logging.WARNING, format="%(message)s")
child = logging.getLogger("test")
try:
    log(Row(Part(10**4300), True))
except ValueError:
    print("oversized", len(child._cache))
row = Row(Part(10), False)
log(row)
print("filtered", len(child._cache))
possibly_missing(None)
child.debug("%s %s", row.key(), row.change())
possibly_missing(None)
log(Row(Part(1 << 80), True))
log(row)
