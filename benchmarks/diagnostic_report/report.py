"""Render a UTF-8 diagnostics report. See prepare.py for the acyclic control."""

from __future__ import annotations

import io
import re
import sys
from collections.abc import Callable, Iterator, MutableMapping
from typing import TextIO
from weakref import WeakKeyDictionary

from click.formatting import iter_rows, wrap_text
from click.termui import _mask_hidden_input


class Descriptor:
    __slots__ = ("name",)
    name: str

    def __init__(self, name: str):
        self.name = name


class Finding:
    __slots__ = ("number", "team", "message", "weight", "parent")
    number: int
    team: str
    message: str
    weight: int
    parent: Batch | None

    def __init__(self, number: int, team: str, message: str, weight: int):
        self.number = number
        self.team = team
        self.message = message
        self.weight = weight
        self.parent = None


class Batch:
    __slots__ = ("name", "descriptor", "children", "index")
    name: str
    descriptor: Descriptor
    children: list[Finding]
    index: dict[int, Finding]

    def __init__(self, name: str):
        self.name = name
        self.descriptor = Descriptor(name)
        self.children = []
        self.index = {}


def scale(factor: int) -> Callable[[int], int]:
    def apply(value: int) -> int:
        return value * factor

    return apply


def adjust(base: Callable[[int], int], offset: int) -> Callable[[int], int]:
    def apply(value: int) -> int:
        return base(value) + offset

    return apply


def decode(line: str) -> tuple[int, str, str, int]:
    parts = line.rstrip("\n").split("\t")
    number = int(parts[0])
    team = parts[1]
    message = re.sub(r" +", " ", parts[4]).strip()
    if parts[3]:
        message = _mask_hidden_input(message, parts[3])
    return number, team, message, int(parts[2])


def assemble(
    lines: list[str], serial: int, linked: bool, score: Callable[[int], int]
) -> Batch:
    batch = Batch("batch-" + str(serial))
    for line in lines:
        number, team, message, weight = decode(line)
        item = Finding(number, team, message, score(weight))
        batch.children.append(item)
        batch.index[number] = item
        if linked:
            item.parent = batch
    return batch


def labels(batch: Batch) -> Iterator[tuple[str, str]]:
    for child in batch.children:
        parent = child.parent
        name = batch.name
        if parent is not None:
            name = parent.name
        yield f"{name}/{child.number}", f"{child.team} [{child.weight}] {child.message}"


def check_owner(child: Finding, name: str, linked: bool) -> int:
    owner = child.parent
    if owner is None:
        assert not linked
        return child.number
    assert linked
    assert owner.name == name
    return child.number


def render(density: int) -> None:
    score = adjust(scale(7), 3)
    counts: dict[str, int] = {}
    seen: set[int] = set()
    widths: MutableMapping[TextIO, int] = WeakKeyDictionary()
    page = io.StringIO()
    pending: list[str] = []
    saved: list[Finding] = []
    sequences: list[list[Finding]] = []
    indexes: list[dict[int, Finding]] = []
    names: list[str] = []
    pages = 0
    total = 0
    retained = 0
    with open("input.tsv", encoding="utf-8") as source:
        with open("report.txt", "w", encoding="utf-8") as output:
            for line in source:
                pending.append(line)
                if len(pending) != 32:
                    continue
                linked = (pages * 37) % 100 < density
                batch = assemble(pending, pages, linked, score)
                pending = []
                if pages % 29 == 0:
                    names.append(batch.name)
                    saved.append(batch.children[0])
                if pages % 29 == 1:
                    sequences.append(batch.children)
                if pages % 29 == 2:
                    indexes.append(batch.index)
                for item in batch.children:
                    assert batch.index[item.number] is item
                    counts[item.team] = counts.get(item.team, 0) + 1
                    seen.add(item.number)
                    total += item.weight
                title = batch.name + " — " + batch.children[0].message
                output.write(wrap_text(title, 60, "## ", "   ") + "\n")
                for row in iter_rows(list(labels(batch)), 3):
                    width = widths.get(page)
                    if width is None:
                        width = len(batch.name) + 10
                        widths[page] = width
                    label = row[0]
                    padding = " " * (width - len(label))
                    result = label + padding + row[1] + row[2] + "\n"
                    page.write(result)
                output.write(page.getvalue())
                page = io.StringIO()
                assert len(widths) == 0
                pages += 1
            assert not pending
            assert len(seen) == pages * 32
            for team in counts:
                output.write(f"{team}: {counts[team]}\n")
    for i in range(len(saved)):
        n = i * 29
        retained += check_owner(saved[i], names[i], (n * 37) % 100 < density)
    for i in range(len(sequences)):
        n = i * 29 + 1
        seq = sequences[i]
        assert len(seq) == 32
        retained += check_owner(seq[1], "batch-" + str(n), (n * 37) % 100 < density)
    for i in range(len(indexes)):
        n = i * 29 + 2
        table = indexes[i]
        assert len(table) == 32
        retained += check_owner(
            table[n * 32 + 2], "batch-" + str(n), (n * 37) % 100 < density
        )
    print(pages, len(seen), len(counts), total, retained, len(widths))


def main() -> None:
    density = int(sys.argv[1])
    passes = int(sys.argv[2])
    for _ in range(passes):
        render(density)
        # Only the separate memory run waits here, after frame teardown.
        if len(sys.argv) == 4:
            if input() != "next":
                raise ValueError("invalid memory probe response")


main()
