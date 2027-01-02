"""Project exclusive Callgrind instruction counts onto Imre's verified source map.

addr2line returns the innermost location first. Preserve the complete inline
chain for display, but charge a PC to at most one semantic operation.
"""

from __future__ import annotations

import csv
import hashlib
import re
import subprocess
from bisect import bisect_right
from collections import Counter
from pathlib import Path

FIELDS = [
    "first",
    "limit",
    "symbol",
    "block",
    "value",
    "module",
    "qualname",
    "line",
    "column",
    "start",
    "end",
    "op",
    "action",
    "layout",
    "allocation",
]
MARKER = re.compile(r"imre-([0-9a-f]{64})\.c$")


class Locations:
    def __init__(self, data):
        self.digest = hashlib.sha256(data).hexdigest()
        lines = data.decode().split("\n")
        if lines.pop(0).split("\t") != FIELDS:
            raise ValueError("Invalid Imre source map header")
        self.starts = []
        self.rows = []
        previous = 1
        for raw in lines:
            if not raw:
                continue
            row = dict(zip(FIELDS, raw.split("\t"), strict=True))
            for key in ("first", "limit", "line", "column", "block", "start", "end"):
                row[key] = int(row[key])
            if not (
                previous <= row["first"] < row["limit"]
                and min(row["line"], row["column"]) > 0
                and 0 <= row["start"] <= row["end"]
                and row["block"] >= 0
            ):
                raise ValueError("Invalid or overlapping source intervals")
            self.starts.append(row["first"])
            self.rows.append(row)
            previous = row["limit"]

    def index(self, line):
        i = bisect_right(self.starts, line) - 1
        return i if i >= 0 and line < self.rows[i]["limit"] else None


def frames(binary, pcs):
    """Resolve object-relative addresses from one build, including inlining."""
    result = subprocess.run(
        ["addr2line", "-a", "-i", "-f", "-e", binary],
        text=True,
        input="".join(f"{pc:#x}\n" for pc in pcs),
        capture_output=True,
        check=True,
    )
    lines = iter(result.stdout.splitlines())
    address = None
    stack = []
    for line in lines:
        if re.fullmatch(r"0x[0-9a-fA-F]+", line):
            if address is not None:
                yield address, stack
            address = int(line, 16)
            stack = []
            continue
        pos = next(lines, "").partition(" (discriminator ")[0]
        file, sep, num = pos.rpartition(":")
        if address is None or not sep or (not num.isdecimal() and num != "?"):
            raise ValueError("Unexpected addr2line output")
        stack.append((line, Path(file).name, int(num) if num != "?" else 0))
    if address is not None:
        yield address, stack


def project(locations, weights, resolved):
    """Return disjoint source counts and folded inline paths for the executable."""
    costs = Counter()
    indirect = Counter()
    unmapped = Counter()
    folded = Counter()
    seen = set()
    matched = False
    for pc, stack in resolved:
        if pc not in weights or pc in seen or not stack:
            raise ValueError(f"Unexpected or repeated PC {pc:#x}")
        seen.add(pc)
        count = weights[pc]
        labels = []
        owner = None
        for depth, (func, file, line) in enumerate(stack):
            match = MARKER.fullmatch(file)
            if match and match[1] != locations.digest:
                raise ValueError("Location map does not match executable")
            if match:
                matched = True
            index = locations.index(line) if match and line else None
            if index is None:
                labels.append(func)
                continue
            row = locations.rows[index]
            if owner is None:
                owner = index
                costs[index] += count
                if depth:
                    indirect[index] += count
            labels.append(
                f"{row['module']}.{row['qualname']}:{row['line']}:{row['column']} [{row['symbol']}]"
            )
        if owner is None:
            func, file, line = stack[0]
            if not line:
                name = "missing debug line"
            elif MARKER.fullmatch(file):
                name = f"{func} generated line {line}"
            else:
                name = "outside generated unit"
            unmapped[name] += count
        else:
            row = locations.rows[owner]
            labels.insert(0, row["action"].partition("(")[0].partition(" {")[0])
        folded[
            ";".join(
                label.replace(";", "∶").replace("\n", " ") for label in reversed(labels)
            )
        ] += count
    if not matched:
        raise ValueError("No Imre source markers. Use --line-tables with IMRE_STAGES.")
    if (
        len(seen) != len(weights)
        or costs.total() + unmapped.total() != weights.total()
        or folded.total() != weights.total()
    ):
        raise ValueError("Profile attribution did not reconcile")
    return costs, indirect, unmapped, folded


def report(binary, addresses, source_map, out):
    """Count only the specified executable. Keep library totals separate."""
    obj_names = {obj for obj, _, _ in addresses if obj}
    matching = {o for o in obj_names if Path(o).resolve() == binary}
    weights = Counter()
    for (obj, _, pc), count in addresses.items():
        if obj in matching:
            weights[pc] += count
    if not weights:
        raise ValueError("Trace contains no instruction addresses for this binary")
    locations = Locations(source_map.read_bytes())
    costs, indirect, unknown, folded = project(
        locations, weights, frames(binary, sorted(weights))
    )
    with (out / "locations.tsv").open("x", newline="") as f:
        writer = csv.writer(f, delimiter="\t", lineterminator="\n")
        writer.writerow(["instructions", "via_inline_caller", *FIELDS])
        for key, count in costs.most_common():
            writer.writerow([count, indirect[key], *locations.rows[key].values()])
    with (out / "inline.folded").open("x") as f:
        for label, count in sorted(folded.items()):
            f.write(f"{label} {count}\n")
    return {
        "source_map_sha256": locations.digest,
        "executable": weights.total(),
        "outside_executable": addresses.total() - weights.total(),
        "mapped": costs.total(),
        "via_inline_caller": indirect.total(),
        "unmapped": dict(unknown.most_common()),
    }
