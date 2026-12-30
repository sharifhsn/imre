"""Recompute summary tables from the per-process Linux result files."""

import argparse
import csv
from collections import defaultdict
from hashlib import sha256
import json
from pathlib import Path
from random import Random
from statistics import correlation, median
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from run import (
    ARMS,
    DENSITIES,
    ENGINES,
    REPEATED,
    REPEAT_PASSES,
    arms,
    repeated_rounds,
    stats,
)


def load(path):
    return json.loads(path.read_text())


def read(path):
    with path.open(newline="") as stream:
        rows = list(csv.DictReader(stream))
    for row in rows:
        for key, value in row.items():
            if key not in ("shape", "engine"):
                row[key] = int(value)
        if "wall_ns" in row:
            passes = row.get("passes", 1)
            row["cpu"] = (row["user_us"] + row["sys_us"]) / 1000 / passes
            row["wall"] = row["wall_ns"] / 1e6 / passes
            row["rss"] = row["rss_kib"] / 1024
            assert row["wall"] > 0 and row["cpu"] > 0 and row["rss"] > 0
    return rows


def key(row):
    return row["shape"], row["density"], row["engine"]


def grouped(rows):
    groups = defaultdict(list)
    for row in rows:
        groups[key(row)].append(row)
    return groups


def verify(root):
    manifest = load(root / "manifest.json")
    ref = load(root / "reference.json")
    verified = load(root / "verified.json")
    assert verified["arms"] == [list(arm) for arm in ARMS]
    for name in ("build", "reference"):
        assert (
            verified[name] == sha256((root / f"{name}.json").read_bytes()).hexdigest()
        )
    assert len(ref["verified"]) == 12
    assert ref["stdout"].split()[:2] == [str(manifest["pages"]), str(manifest["rows"])]
    lifecycle = read(root / "lifecycle.csv")
    assert tuple(r["density"] for r in lifecycle) == DENSITIES
    for row in lifecycle:
        expected = 33 * sum(
            (i * 37) % 100 < row["density"] for i in range(manifest["pages"])
        )
        assert row["observed"] == manifest["pages"] * 33
        assert expected == row["python_before_gc"] == row["expected_cyclic"]
        assert expected == row["periodic_drops"] + row["before_force"]
        assert row["after_force"] == row["python_after_gc"] == 0
    return verify_runs(root / "runs.csv", arms(), 1)


def verify_runs(path, design, passes):
    runs = read(path)
    width = len(design[0])
    assert len(runs) == width * (len(design) + 1)
    for i, row in enumerate(runs):
        block, pos = divmod(i, width)
        assert row.get("passes", 1) == passes
        assert (row["round"], row["position"]) == (block - 1, pos)
        assert key(row) == design[block - 1][pos]
    return grouped(row for row in runs if row["round"] >= 0)


def headings(text, names):
    print(f"\n## {text}\n")
    print("| " + " | ".join(names) + " |")
    print("|" + "|".join("---" for _ in names) + "|")


def emit(*items):
    print("| " + " | ".join(str(x) for x in items) + " |")


def timing(groups, row_count, order, title):
    n = len(groups[order[0]])
    headings(
        f"{title}, {n} observations per row",
        [
            "Graph",
            "Linked %",
            "Engine",
            "Wall ms med / p95",
            "CPU ms med / p95",
            "Peak RSS MiB med / p95",
            "Rows/s",
            "Wall vs Python",
        ],
    )
    assert set(groups) == set(order)
    for arm in order:
        rows = groups[arm]
        assert len(rows) == n
        pairs = []
        for field in ("wall", "cpu", "rss"):
            series = stats([row[field] for row in rows])
            pairs.append(f"{series['median']:.2f} / {series['p95']:.2f}")
        wall = median(r["wall"] for r in rows)
        ref = groups.get((*arm[:2], "py"))
        ratio = "—" if not ref else f"{wall/median(r['wall'] for r in ref):.3f}×"
        emit(*arm, *pairs, f"{row_count*1000/wall:,.0f}", ratio)


def scheduling(groups):
    # A descriptive check for noise. Neither metric selects or excludes runs.
    relative = []
    preemptions = []
    faults = []
    for rows in groups.values():
        typical = median(r["wall"] for r in rows)
        for r in rows:
            relative.append(r["wall"] / typical)
            preemptions.append(r["preemptions"])
            faults.append(r["major_faults"])
    corr = (
        f"{correlation(relative, preemptions, method='ranked'):.3f}"
        if len(set(relative)) > 1 and len(set(preemptions)) > 1
        else "undefined"
    )
    summary = stats(preemptions)
    deviation = median(abs(value - 1) for value in relative)
    print(
        f"\nAll {len(relative)} measured processes are included. "
        f"The median absolute wall-time deviation from each configuration's "
        f"median was {100*deviation:.1f}%. Involuntary context switches per process "
        f"had median {summary['median']:g} and p95 {summary['p95']}. "
        f"Their rank correlation with wall time divided by its configuration "
        f"median was {corr}. Total major faults were {sum(faults)}."
    )


def paired(groups):
    # Within-round treatment differences. These are descriptive resampling
    # intervals, not independent-machine confidence estimates.
    headings(
        "Paired effects in the same round",
        [
            "Difference",
            "Level",
            "Linked %",
            "Wall ms",
            "Wall 2.5–97.5%",
            "CPU ms",
            "Peak RSS MiB",
        ],
    )

    def compare(label, level, density, terms):
        if any(arm not in groups for _, arm in terms):
            return
        n = len(groups[terms[0][1]])
        delta = {}
        for field in ("wall", "cpu", "rss"):
            delta[field] = [
                sum(sign * groups[arm][i][field] for sign, arm in terms)
                for i in range(n)
            ]
        rng = Random(20261228)
        boot = sorted(median(rng.choices(delta["wall"], k=n)) for _ in range(4000))
        emit(
            label,
            level,
            density,
            f"{median(delta['wall']):+.2f}",
            f"{boot[99]:+.2f} to {boot[-100]:+.2f}",
            f"{median(delta['cpu']):+.2f}",
            f"{median(delta['rss']):+.2f}",
        )

    for level in ("O0", "O3"):
        current = f"new-{level}"
        for density in DENSITIES:
            ctrl = ("control", density, current)
            traced = ("tracked", density, current)
            compare(
                "Current − prior control",
                level,
                density,
                [(1, ctrl), (-1, ("control", density, f"old-{level}"))],
            )
            compare(
                "Tracked − CPython",
                level,
                density,
                [(1, traced), (-1, ("tracked", density, "py"))],
            )
            compare("Tracked − control", level, density, [(1, traced), (-1, ctrl)])
            if density:
                compare(
                    "Extra linked cost",
                    level,
                    density,
                    [
                        (1, traced),
                        (-1, ("tracked", 0, current)),
                        (-1, ctrl),
                        (1, ("control", 0, current)),
                    ],
                )


def compilation(root):
    trials = load(root / "build.json")["trials"]
    results = defaultdict(list)
    for r in read(root / "builds.csv"):
        results[r["shape"], r["engine"]].append(r)
    headings(
        "No-cache Python-to-binary builds",
        [
            "Graph",
            "Engine",
            "Trials",
            "Median wall ms",
            "CPU ms",
            "Peak RSS MiB",
            "Binary bytes",
            "Text bytes",
        ],
    )
    for graph, engines in ENGINES.items():
        for engine in engines:
            if engine == "py":
                continue
            rows = results[graph, engine]
            assert [r["trial"] for r in rows] == list(range(trials))
            emit(
                graph,
                engine,
                len(rows),
                *(
                    f"{median(r[field] for r in rows):.2f}"
                    for field in ("wall", "cpu", "rss")
                ),
                rows[-1]["bytes"],
                rows[-1]["text"],
            )


def sustained(root):
    groups = grouped(read(root / "memory.csv"))
    headings(
        "Sustained post-pass memory",
        [
            "Graph",
            "Linked %",
            "Engine",
            "Passes",
            "First RSS MiB",
            "Last RSS MiB",
            "Late − early RSS MiB",
            "Late − early anonymous MiB",
            "Highest VmHWM MiB",
        ],
    )
    for arm in ARMS:
        if arm[-1].endswith("O0"):
            continue
        rows = groups[arm]
        assert [r["pass"] for r in rows] == list(range(1, len(rows) + 1))
        assert len(rows) >= 8

        def growth(name):
            return (
                median(r[name] for r in rows[-4:]) - median(r[name] for r in rows[:4])
            ) / 1024

        emit(
            *arm,
            len(rows),
            f"{rows[0]['VmRSS_kib']/1024:.2f}",
            f"{rows[-1]['VmRSS_kib']/1024:.2f}",
            f"{growth('VmRSS_kib'):+.2f}",
            f"{growth('RssAnon_kib'):+.2f}",
            f"{max(r['VmHWM_kib'] for r in rows)/1024:.2f}",
        )


def diagnostics(root):
    groups = grouped(read(root / "counters.csv"))
    headings(
        "Linker diagnostics on O3",
        [
            "Graph",
            "Linked %",
            "Engine",
            "Requests",
            "Requested MiB",
            "Collector calls",
            "Calls allocating",
            "Their CPU ms",
            "% of process CPU",
            "Collector requests",
            "Collector MiB",
        ],
    )
    assert len(groups) == 9
    for arm, rows in groups.items():
        assert [r["trial"] for r in rows] == list(range(len(rows)))

        def med(field):
            return median(r[field] for r in rows)

        fractions = [r["allocating_cpu_ns"] / 1e6 / r["cpu"] * 100 for r in rows]
        emit(
            *arm,
            f"{med('alloc_requests'):,}",
            f"{med('requested_bytes')/2**20:.1f}",
            med("collector_calls"),
            med("allocating_calls"),
            f"{med('allocating_cpu_ns')/1e6:.2f}",
            f"{median(fractions):.2f}%",
            med("collector_requests"),
            f"{med('collector_bytes')/2**20:.2f}",
        )
    headings(
        "Weak-key lifecycle",
        [
            "Linked %",
            "Cyclic records",
            "CPython after GC",
            "Native watched",
            "Peak keys",
            "Periodic drops",
            "Before force",
            "After force",
        ],
    )
    for r in read(root / "lifecycle.csv"):
        emit(
            *(
                r[k]
                for k in (
                    "density",
                    "expected_cyclic",
                    "python_after_gc",
                    "observed",
                    "peak_keys",
                    "periodic_drops",
                    "before_force",
                    "after_force",
                )
            )
        )


def profiles(root):
    results = load(root / "profiles.json")
    build = load(root / "build.json")
    assert len(results["profiles"]) == 4
    headings(
        "Optimized sampling",
        [
            "Binary and density",
            "Passes",
            "Profile process tree CPU s",
            "Sampled CPU s",
            "Clock",
        ],
    )
    data = {}
    for row in results["profiles"]:
        label = row["label"]
        shape, density, engine = label.split("-", 2)
        assert row["executable_sha256"] == build["binaries"][f"{shape}-{engine}"]
        lines = (root / f"profile-{label}.txt").read_text().splitlines()
        assert len(lines) == row["saved_lines"]
        rows = []
        for line in lines:
            fields = line.split(maxsplit=4)
            if len(fields) != 5:
                continue
            try:
                excl, pct, incl, ipct = map(float, fields[:4])
            except ValueError:
                continue
            rows.append((excl, pct, incl, ipct, fields[4]))
        assert rows[0][-1] == "<Total>" and rows[0][0] > 0
        emit(
            label,
            row["passes"],
            f"{row['children_user_s']+row['children_sys_s']:.2f}",
            f"{rows[0][0]:.3f}",
            row["clock"],
        )
        data[label] = rows[1:]
    print(
        "\nProfile CPU includes the collector tool and its child. The sampled total is the profiler estimate from clock ticks. Inclusive percentages overlap."
    )
    for label, entries in data.items():
        headings(
            f"Top exclusive samples for {label}",
            ["Rank", "Exclusive %", "Inclusive %", "Symbol"],
        )
        for index, (_, pct, _, ipct, symbol) in enumerate(entries[:10], 1):
            name = symbol.replace("|", r"\|").replace("\x60", "'")
            emit(index, f"{pct:.2f}", f"{ipct:.2f}", f"\x60{name}\x60")


def valgrind_tables(root):
    from valgrind import ANNOTATE, MEMCHECK, TARGETS, memstats, top_rows

    info = load(root / "valgrind.json")
    assert info["build"] == sha256((root / "build.json").read_bytes()).hexdigest()
    assert info["annotate"] == ANNOTATE and info["memcheck"] == MEMCHECK

    def report(mode, row):
        return "-".join(map(str, (mode, *key(row), row["passes"])))

    calls = read(root / "callgrind.csv")
    assert [key(r) for r in calls] == TARGETS
    headings(
        "O3 under Callgrind, one report per process",
        [
            "Graph",
            "Linked %",
            "Engine",
            "Total Ir",
            "Collector self / inclusive %",
            "Graph edge self / inclusive %",
            "Regex replace self / inclusive %",
            "Text write self / inclusive %",
        ],
    )
    for row in calls:
        assert row["passes"] == 1 and row["exit"] == 0
        text = (root / (report("callgrind", row) + ".txt")).read_text()
        total = row["instructions"]
        assert total > 0
        for which, section in zip(
            ("exclusive", "inclusive"), text.split("\nInclusive Ir\n"), strict=True
        ):
            other, counts, _ = top_rows(section)
            assert total == other
            for name in ("collect", "edge", "regex", "write"):
                assert (name in counts) == (
                    name in ("regex", "write") or row["shape"] == "tracked"
                )
                assert row[name + "_" + which] == counts.get(name, 0)

        def pair(name):
            a = row[name + "_exclusive"]
            b = row[name + "_inclusive"]
            assert 0 <= a <= b <= total
            return f"{100*a/total:.2f} / {100*b/total:.2f}"

        emit(
            *key(row),
            f"{total:,}",
            *(pair(n) for n in ("collect", "edge", "regex", "write")),
        )
    print(
        "\nIr counts guest instructions. Inclusive counts overlap. "
        "The control binaries omit the collector and its graph traversal. "
        "Percentages do not measure CPU time."
    )

    checks = read(root / "memcheck.csv")
    assert [(key(r), r["passes"]) for r in checks] == [
        *((arm, 1) for arm in TARGETS),
        (("tracked", 100, "new-O3"), 3),
    ]
    headings(
        "O3 under Memcheck",
        [
            "Graph",
            "Linked %",
            "Engine",
            "Passes",
            "Allocations",
            "Frees",
            "Requested MiB",
            "Definite B",
            "Indirect B",
            "Possible B",
            "Reachable B",
            "Suppressed B",
            "Errors",
            "Exit",
        ],
    )
    findings = []
    fields = (
        "definitely_lost",
        "indirectly_lost",
        "possibly_lost",
        "still_reachable",
        "suppressed",
    )
    for row in checks:
        label = report("memcheck", row)
        text = (root / (label + ".txt")).read_text()
        assert memstats(text) == [
            row["allocations"],
            row["frees"],
            row["requested_bytes"],
            *(
                row[name + "_" + field]
                for name in fields
                for field in ("bytes", "blocks")
            ),
            row["errors"],
            row["contexts"],
        ]
        assert row["exit"] == (40 if row["errors"] else 0)
        if row["exit"]:
            findings.append(label)
        emit(
            *key(row),
            row["passes"],
            f"{row['allocations']:,}",
            f"{row['frees']:,}",
            f"{row['requested_bytes']/2**20:.2f}",
            *(f"{row[name + '_bytes']:,}" for name in fields),
            row["errors"],
            row["exit"],
        )
    assert info["nonzero_diagnostics"] == findings
    print(
        "\nEach diagnostic process passed the stdout and final report checks. "
        "Exit 40 marks Memcheck findings, including possible losses. "
        "The individual reports include the allocation stacks."
    )

    if (root / "startup.json").is_file():
        empty = load(root / "startup.json")
        assert empty["source_sha256"] == sha256(b"pass\n").hexdigest()
        for name in ("build", "memcheck", "valgrind_sha256"):
            assert empty[name] == info[name]
        assert [row["label"] for row in empty["runs"]] == [
            "startup-old-O3",
            "startup-new-O3",
        ]
        headings(
            "Empty-program startup under Memcheck",
            [
                "Engine",
                "Definite B",
                "Indirect B",
                "Possible B",
                "Reachable B",
                "Suppressed B",
                "Errors",
                "Exit",
            ],
        )
        for row in empty["runs"]:
            text = (root / (row["label"] + ".txt")).read_text()
            values = memstats(text)
            assert row["memstats"] == values
            assert row["exit"] == (40 if values[-2] else 0)
            emit(row["label"], *values[3:-2:2], values[-2], row["exit"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    parser.add_argument("--timings-only", action="store_true")
    parser.add_argument(
        "--primary-only",
        action="store_true",
        help="analyze the single-report benchmark and diagnostics before the repeated series",
    )
    args = parser.parse_args()
    root = args.results
    groups = verify(root)
    rows = load(root / "manifest.json")["rows"]
    print("# Diagnostic report measurements")
    print(
        "\nThe ratio divides median wall time by matching CPython wall time. Lower is faster."
    )
    timing(groups, rows, ARMS, "Fresh process, one report")
    print(
        "\nExtra linked cost subtracts the tracked minus control gap at 0% from the same gap at the listed density. The interval resamples whole rounds."
    )
    scheduling(groups)
    paired(groups)
    if not args.primary_only and (
        (root / "repeated.csv").is_file() or not args.timings_only
    ):
        repeated = verify_runs(root / "repeated.csv", repeated_rounds(), REPEAT_PASSES)
        print(
            "\nThe repeated series divides wall and CPU time by the report count. RSS remains the process peak. A dash indicates no matching Python arm in this series."
        )
        timing(repeated, rows, REPEATED, f"Fresh process, {REPEAT_PASSES} reports")
        scheduling(repeated)
        paired(repeated)
    compilation(root)
    if not args.timings_only:
        print(
            "\nLate and early use the medians of the last four and first four completed passes."
        )
        sustained(root)
        diagnostics(root)
        profiles(root)
        if not args.primary_only and (root / "valgrind.json").is_file():
            valgrind_tables(root)


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable assertions to verify the evidence")
    main()
