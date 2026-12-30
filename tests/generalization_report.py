"""Produce a paired coverage table from the saved generalization runs."""

import argparse
from collections import Counter, defaultdict
import json
from pathlib import Path


def rows(file, *, baseline=False):
    header, *raw = (json.loads(line) for line in file.read_text().splitlines())
    by_name = {row["name"]: row for row in raw}
    if not by_name or len(by_name) != len(raw):
        raise ValueError(f"empty or duplicate cases in {file.name}")
    modes = set(header["modes"])
    required_modes = {"O0", "O3", "asan"}
    if not baseline:
        required_modes.add("allO3")
    if modes != required_modes or len(modes) != len(header["modes"]):
        raise ValueError("missing, extra or duplicate native modes")
    divergent = set()
    for name, r in by_name.items():
        if r["reference"]["status"] or r["reference"]["stderr"]:
            raise ValueError(f"invalid Python reference for {name}")
        live = r["reachable"] == "ok"
        strict = r["full"] == "ok"
        if strict and not live:
            raise ValueError(f"full check alone accepted {name}")
        for mode in header["modes"]:
            required = strict if mode == "allO3" else live
            value = r.get(mode)
            if not required and mode not in r:
                continue
            if required and value == "match":
                continue
            # A baseline execution with different output still needs all
            # four fields. A failed build is never an output divergence.
            if (
                baseline
                and required
                and isinstance(value, dict)
                and value.keys() == r["reference"].keys()
                and value["stdout"] != r["reference"]["stdout"]
                and all(
                    value[field] == r["reference"][field]
                    for field in ("status", "files", "stderr")
                )
            ):
                divergent.add(name)
                continue
            raise ValueError(f"{name} {mode} unexpected or missing outcome")
        if name in divergent and any(r[mode] == "match" for mode in modes):
            raise ValueError(f"review partial divergence for {name}")
    return header, by_name, divergent


def report(before, after):
    h1, old, divergent = rows(before, baseline=True)
    h2, new, _ = rows(after)
    for key in ("python", "runtime", "wheels"):
        if h1[key] != h2[key]:
            raise ValueError(f"mismatched {key}")
    if "allO3" not in h2["modes"] or old.keys() != new.keys():
        raise ValueError("need matching cases and post-change allO3 results")
    counts = defaultdict(Counter)
    gains = []
    gaps = []
    reach = []
    corrected = []
    stopped = []
    for name, cur in sorted(new.items()):
        prev = old[name]
        for key in ("source_sha256", "family", "reference", "modules", "inputs"):
            if prev[key] != cur[key]:
                raise ValueError(f"{name} changed {key}")
        full = cur["full"] == "ok"
        live = cur["reachable"] == "ok"
        prior = prev["reachable"] == "ok"
        if name in divergent:
            (corrected if live else stopped).append(name)
        elif (prior and not live) or (prev["full"] == "ok" and not full):
            raise ValueError(f"lost previous coverage of {name}")
        tag = cur["contract"]
        if (
            tag not in {"reject", "gap", "match", "reachable"}
            or full != (tag == "match")
            or live != (tag in {"match", "reachable"})
        ):
            raise ValueError(f"review {name} and its expected behavior")
        if not live:
            guard = None
            if cur["family"] == "reader":
                guard = "__self__.name"
            elif name.startswith("ctor_"):
                guard = (
                    "ndiff requires immediate materialization"
                    if name == "ctor_diff_twice"
                    else "consume this generator expression directly"
                )
            if guard and any(guard not in cur[k] for k in ("full", "reachable")):
                raise ValueError(f"{name} did not reach the expected diagnostic")
        for k in ("Total", cur["family"]):
            counts[k].update(
                {
                    "cases": 1,
                    "previous": prior and name not in divergent,
                    "wrong": name in divergent,
                    "full": full,
                    "live": live,
                    "limited": live and not full,
                    "gained": live and not prior,
                    "gap": tag == "gap",
                    "reject": tag == "reject",
                }
            )
        if live and not prior:
            gains.append(name)
        if live and not full:
            reach.append(name)
        if tag == "gap":
            gaps.append(name)
    print("# Paired generalization results\n")
    print(
        "Each post-change execution matched CPython exit status, stdout, stderr and file hashes. Before and after used O0, O3 and O0 with AddressSanitizer. The post-change run also executed O3 with all definitions for every full check that succeeded. Counts below are programs. Gained counts programs that previously did not compile.\n"
    )
    print(
        "| Family | Cases | Matched before | Wrong before | Matched after | Full after | Reachable only | Gained | Counterexamples refused | Known gaps |"
    )
    print("|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for key in [*sorted(k for k in counts if k != "Total"), "Total"]:
        c = counts[key]
        print(
            "| "
            + key.replace("_", " ")
            + " | "
            + " | ".join(
                str(c[k])
                for k in (
                    "cases",
                    "previous",
                    "wrong",
                    "live",
                    "full",
                    "limited",
                    "gained",
                    "reject",
                    "gap",
                )
            )
            + " |"
        )
    c = counts["Total"]
    print(
        "\nThe previous run had",
        sum(r["full"] == "ok" for r in old.values()),
        "full-check successes and",
        len(divergent),
        "programs with differing output in at least one native mode.",
    )
    print(
        "The post-change run includes",
        3 * c["live"] + c["full"],
        "matching native executions.\n",
    )
    print(
        "Counterexamples are valid Python with behavior outside the guarded lowering. A refusal may come from an earlier check. Known gaps cover intended uses that still fail to compile. Both categories have zero post-change native runs.\n"
    )
    for title, items in (
        ("Corrected wrong output", corrected),
        ("Wrong output now refused", stopped),
        ("New native matches", gains),
        ("Reachable only", reach),
        ("Known gaps", gaps),
    ):
        print(f"## {title}\n")
        print((", ".join(f"`{s}`" for s in items) or "None") + ".")
        if title != "Known gaps":
            print()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    args = parser.parse_args()
    report(args.before, args.after)
