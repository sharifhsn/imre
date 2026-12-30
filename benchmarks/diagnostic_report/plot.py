"""Render a standalone, dependency-free SVG from the checked timing and RSS files."""

import argparse
from html import escape
from math import ceil
from pathlib import Path
import sys
import xml.etree.ElementTree as ET

sys.path.insert(0, str(Path(__file__).resolve().parent))
from analyze import grouped, read, verify, verify_runs
from run import REPEAT_PASSES, repeated_rounds, stats


def plot(root):
    fresh = verify(root)
    repeat = verify_runs(root / "repeated.csv", repeated_rounds(), REPEAT_PASSES)
    memory = grouped(read(root / "memory.csv"))
    width, height = 1060, 740
    ink, muted, grid = "#162b43", "#52667b", "#d9e1eb"
    blue, green, red, purple = "#1462be", "#017c69", "#b5411c", "#7443ab"
    body = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
        f'viewBox="0 0 {width} {height}" role="img" aria-labelledby="title desc">',
        '<title id="title">Diagnostic report timing and memory</title>',
        '<desc id="desc">Wall seconds per report across fresh and repeated '
        "processes, followed by memory after each completed pass. The tables "
        "contain the exact measurements.</desc>",
        '<rect width="100%" height="100%" fill="#ffffff"/>',
        '<g font-family="DejaVu Sans, sans-serif">',
    ]

    def text(x, y, value, size=14, color=ink, weight=400, align="start"):
        body.append(
            f'<text x="{x:.1f}" y="{y:.1f}" font-size="{size}" fill="{color}" '
            f'font-weight="{weight}" text-anchor="{align}">{escape(str(value))}</text>'
        )

    def line(x, y, xx, yy, color=grid, stroke=1):
        body.append(
            f'<path d="M{x:.1f} {y:.1f} L{xx:.1f} {yy:.1f}" '
            f'fill="none" stroke="{color}" stroke-width="{stroke}"/>'
        )

    def dot(x, y, color, r=3, alpha=1):
        body.append(
            f'<circle cx="{x:.1f}" cy="{y:.1f}" r="{r}" '
            f'fill="{color}" opacity="{alpha}"/>'
        )

    text(32, 35, "Wall time at 100% linkage", 24, ink, 700)
    text(32, 61, "Seconds per 102,400-row report", 16, ink, 700)
    text(
        32,
        84,
        "Dots show individual runs. Bars connect median to p95. Warmups excluded.",
        14,
        muted,
    )
    for n, (color, label) in enumerate(
        [(blue, "1 report per process"), (green, "5 reports per process")]
    ):
        x = 572 + n * 224
        line(x, 56, x + 22, 56, color, 4)
        text(x + 30, 61, label, 14, color, 700)
    labels = [
        (("control", 100, "old-O3"), "Prior O3 control"),
        (("control", 100, "new-O3"), "Current O3 control"),
        (("tracked", 100, "new-O3"), "Current O3 cycles"),
        (("tracked", 100, "py"), "CPython cycles"),
    ]
    xmax = max(
        r["wall"] / 1000
        for arm, _ in labels
        for groups in (fresh, repeat)
        for r in groups[arm]
    )
    step = 0.5 if xmax <= 4 else ceil(xmax / 8)
    ticks = ceil(xmax / step)
    left, right = 245, 858

    def xval(seconds):
        return left + (right - left) * seconds / (ticks * step)

    for j in range(ticks + 1):
        x = xval(j * step)
        line(x, 120, x, 380)
        text(x, 111, f"{j*step:g}", 13, muted, align="middle")
    text(1016, 111, "Median / p95", 13, muted, 700, "end")
    for i, (arm, label) in enumerate(labels):
        center = 150 + i * 65
        text(32, center + 5, label, 15, ink, 700)
        for groups, color, y in [
            (fresh, blue, center - 11),
            (repeat, green, center + 11),
        ]:
            points = [row["wall"] / 1000 for row in groups[arm]]
            s = stats(points)
            for index, point in enumerate(points):
                dot(xval(point), y + (index * 3 % 7 - 3) * 1.7, color, 3, 0.38)
            start, end = xval(s["median"]), xval(s["p95"])
            line(start, y, end, y, color, 3)
            dot(start, y, color, 5)
            line(end, y - 5, end, y + 5, color, 2)
            text(
                1016,
                y + 5,
                f"{s['median']:.3f} / {s['p95']:.3f}",
                14,
                color,
                700,
                "end",
            )
        line(32, center + 32, 1020, center + 32)

    text(32, 423, "Resident memory by link density", 20, ink, 700)
    text(
        32,
        449,
        "MiB after the report frame returned, before the next pass. Separate processes from the timings above.",
        14,
        muted,
    )
    labels = [
        (("tracked", 0, "new-O3"), "O3 at 0%"),
        (("tracked", 25, "new-O3"), "O3 at 25%"),
        (("tracked", 100, "new-O3"), "O3 at 100%"),
        (("tracked", 100, "py"), "CPython at 100%"),
    ]
    colors = [purple, green, blue, red]
    series = []
    for i, ((arm, label), color) in enumerate(zip(labels, colors, strict=True)):
        rows = memory[arm]
        assert [row["pass"] for row in rows] == list(range(1, len(rows) + 1))
        values = [row["VmRSS_kib"] / 1024 for row in rows]
        x = 52 + 245 * i
        line(x, 476, x + 21, 476, color, 3)
        text(x + 28, 481, label, 14, color, 700)
        series.append(values)
    passes = len(series[0])
    assert passes >= 2 and all(len(values) == passes for values in series)
    ystep = 5 * ceil(max(map(max, series)) / 30)
    top, bottom = 502, 685

    def yval(mib):
        return bottom - (bottom - top) * mib / (6 * ystep)

    for j in range(7):
        y = yval(j * ystep)
        text(61, y + 5, j * ystep, 13, muted, align="end")
        line(76, y, 1010, y)

    def xpos(i):
        return 76 + (1010 - 76) * i / (passes - 1)

    for i in range(passes):
        if passes <= 24 or i % ceil(passes / 16) == 0:
            text(xpos(i), 708, i + 1, 13, muted, align="middle")
    text(540, 729, "Completed passes", 13, muted, 700, "middle")
    for values, color in zip(series, colors, strict=True):
        for i, value in enumerate(values):
            if i:
                line(xpos(i - 1), yval(values[i - 1]), xpos(i), yval(value), color, 2)
            dot(xpos(i), yval(value), color)
    body.append("</g></svg>")
    result = "\n".join(body) + "\n"
    ET.fromstring(result)
    return result


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable assertions to verify the evidence")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    print(plot(parser.parse_args().results), end="")
