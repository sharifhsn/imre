"""Independently validate application rows, masks, labels, scores and totals."""

import argparse
from collections import Counter
import hashlib
import json
from pathlib import Path


def audit(root):
    ref = json.loads((root / "results/reference.json").read_text())
    source = (root / "input.tsv").read_bytes()
    report = (root / "report.txt").read_bytes()
    raw = source.decode().splitlines()
    lines = report.decode().splitlines()
    assert hashlib.sha256(report).hexdigest() == ref["report_sha256"]
    assert len(raw) % 32 == 0
    pages = len(raw) // 32
    teams = Counter()
    weight = retained = masked = ansi = unicode = 0
    output = iter(lines)
    for index, line in enumerate(raw):
        n, team, severity, marker, text = line.split("\t")
        assert int(n) == index
        group, offset = divmod(index, 32)
        label = f"batch-{group}"
        teams[team] += 1
        value = int(severity) * 7 + 3
        weight += value
        if group % 29 == offset and offset < 3:
            retained += index
        if not offset:
            title = next(output)
            assert title.startswith(f"## {label} — ")
        rendered = next(output)
        if not offset:
            while rendered.startswith("   "):
                # Pinned input has no standalone trailing hyphen. Rejoin a
                # hyphen break without inserting an extra space in the word.
                joiner = "" if title.endswith("-") else " "
                title += joiner + rendered[3:]
                rendered = next(output)
        message = " ".join(text.split())
        ansi += "\x1b[" in message
        unicode += not message.isascii()
        if marker:
            masked += 1
            # The generated triplet contains an unquoted value, its repr,
            # and one interior occurrence that must remain visible.
            assert f"[{marker}] {marker!r} x{marker}y" in message
            message = message.replace(f"[{marker}] {marker!r}", "['***'] '***'")
        if not offset:
            assert title == f"## {label} — {message}", group
        prefix = f"{label}/{n}".ljust(len(label) + 10)
        assert rendered == f"{prefix}{team} [{value}] {message}", index
    assert list(output) == [f"{name}: {count}" for name, count in teams.items()]
    assert list(map(int, ref["stdout"].split())) == [
        pages,
        len(raw),
        len(teams),
        weight,
        retained,
        0,
    ]
    return {
        "input_bytes": len(source),
        "report_bytes": len(report),
        "report_lines": len(lines),
        "rows_checked": len(raw),
        "masked_rows": masked,
        "ansi_rows": ansi,
        "non_ascii_rows": unicode,
        "teams": dict(teams),
        "total_score": weight,
        "retained_sum": retained,
    }


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable assertions for independent verification")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    print(json.dumps(audit(parser.parse_args().directory), indent=2))
