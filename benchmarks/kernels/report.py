"""Print a Markdown timing summary. Pass main reports newest first."""

import argparse
import json
from pathlib import Path


def comparison_key(record, case):
    # Imre binaries may change. Workload, timing protocol and controls must match.
    hashes = record["sha256"]
    inputs = (
        (case["sources"], case["input_sha256"])
        if "sources" in case
        else (hashes["python_source"], hashes["rust_source"], case.get("input_sha256"))
    )
    return json.dumps(
        [
            record["cpu"]["model"],
            record["platform"],
            record["smoke"],
            record["sample_orders"],
            hashes["harness"],
            hashes["timer"],
            *(record["tools"][name] for name in ("cpython", "clang", "rustc")),
            case["kernel"],
            case["size"],
            case["rounds"],
            case["checksum"],
            inputs,
        ],
        sort_keys=True,
    )


def baselines(paths):
    matches = {}
    for path in paths:
        try:
            report = json.loads(path.read_bytes())
            revision = report["git"]["revision"]
            for case in report["cases"]:
                key = comparison_key(report, case)
                for label, data in (
                    ("wall", case),
                    ("execution", case.get("execution")),
                ):
                    if data and (ns := data["median_ns"]["imre"]) > 0:
                        matches.setdefault((label, key), (revision[:12], ns))
        except (OSError, KeyError, TypeError, ValueError):
            continue  # Absent or older format.
    return matches


def missed(case, speedup, rust_time, label):
    if case["kernel"] == "markdown_all" and label == "execution":
        minimum, maximum = 2, 2
    elif "sources" in case:
        minimum, maximum = 1, 1.5
    elif case["kernel"].startswith(("masked", "indexed", "iterated", "count_", "global_counter")):
        minimum, maximum = 10, 2
    elif case.get("equivalent") == "prefix_direct":
        minimum, maximum = 5, 2
    elif case.get("equivalent") == "populate" and case["size"] >= 1_000_000:
        minimum, maximum = 2, float("inf")
    elif case["kernel"] in ("window", "churn", "mixed_mutation"):
        minimum, maximum = 3, 1.3
    else:
        minimum, maximum = 1, float("inf")
    names = []
    if speedup < minimum:
        names.append("**slower than CPython**" if speedup < 1 else "CPython")
    if rust_time > maximum:
        names.append("Rust")
    return ", ".join(names)


def table(current, previous, label):
    print(
        "| Workload (size, rounds) | Imre median ms [min, max] | CPython / Imre ↑ | Imre / Rust ↓ | Goals missed | Imre change vs main | Main commit |"
    )
    print("|---|---:|---:|---:|---|---:|---|")
    for case in current["cases"]:
        data = case if label == "wall" else case.get("execution")
        if data is None:
            continue
        ns = data["median_ns"]
        samples = data["samples_ns"]["imre"]
        speedup = ns["cpython"] / ns["imre"]
        rust_time = ns["imre"] / ns["rust"]
        ref = previous.get((label, comparison_key(current, case)))
        change = f"{ns['imre'] / ref[1] - 1:+.1%} | `{ref[0]}`" if ref else "— | —"
        print(
            f"| `{case['kernel']}` ({case['size']}, {case['rounds']}) "
            f"| {ns['imre'] / 1e6:.2f} [{min(samples) / 1e6:.2f}, {max(samples) / 1e6:.2f}] "
            f"| {speedup:.2f}× | {rust_time:.3g}× | {missed(case, speedup, rust_time, label)} | {change} |"
        )


def variation(cases):
    groups = {}
    for case in cases:
        if "equivalent" in case:
            key = (case["equivalent"], case["size"], case["rounds"])
            times = groups.setdefault(key, {})
            times[case["kernel"]] = case["execution"]["median_ns"]["imre"]
    if not groups:
        return
    print("\n### Equivalent spellings\n")
    print(
        "The slowest Imre execution median should be less than 15% above the fastest.\n"
    )
    print("| Group (size, rounds) | Fastest | Slowest | Difference | Goal missed |")
    print("|---|---|---|---:|---|")
    for (group, size, rounds), times in groups.items():
        fastest = min(times, key=times.get)
        slowest = max(times, key=times.get)
        spread = times[slowest] / times[fastest] - 1
        flag = "Variation" if 100 * times[slowest] >= 115 * times[fastest] else ""
        print(
            f"| `{group}` ({size}, {rounds}) | `{fastest}` | `{slowest}` "
            f"| {spread:.1%} | {flag} |"
        )


def memory(cases):
    rows = [c for c in cases if "peak_rss_kib" in c]
    if not rows:
        return
    print("\n### Peak resident memory\n")
    print("One separate, untimed process per workload and implementation.\n")
    print("| Workload (size, rounds) | Imre MiB | CPython MiB | Rust MiB |")
    print("|---|---:|---:|---:|")
    for case in rows:
        peak = case["peak_rss_kib"]
        print(
            f"| `{case['kernel']}` ({case['size']}, {case['rounds']}) "
            f"| {peak['imre'] / 1024:.2f} | {peak['cpython'] / 1024:.2f} | {peak['rust'] / 1024:.2f} |"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("current", type=Path)
    parser.add_argument("main", nargs="*", type=Path)
    args = parser.parse_args()
    current = json.loads(args.current.read_bytes())
    previous = baselines(args.main)

    print("## Native performance\n")
    print(
        f"{current['cpu']['model']} · {len(current['sample_orders'])} fresh processes per row and implementation.\n"
    )
    if current["smoke"]:
        print(
            f"Checksums matched on {len(current['cases'])} smoke cases. "
            "Timing goals are inapplicable."
        )
        return
    print(
        "Every workload should be at least as fast as CPython. "
        "Positive changes mean Imre took longer than on main. A dash means no comparable main run. "
        "Differences may reflect host noise.\n"
    )
    if revision := current.get("markdown_revision"):
        print(f"### Escaping and joining Markdown tokens from `{revision[:9]}`\n")
        print("The full replay targets ≥2× CPython speed and ≤2× Rust time.\n")
    else:
        print("### Kernel execution including input construction\n")
        print(
            "Arithmetic and single-string scans target ≥10× CPython speed. "
            "Long prefix comparisons target ≥5×. "
            "Both target ≤2× Rust time. Applications target ≤1.5× Rust time. "
            "Million-entry dictionary fills target ≥2× CPython speed. "
            "Churn, window and mixed mutation target ≥3× CPython speed and ≤1.3× Rust time. "
            "Sparse edits primarily measure construction.\n"
        )
    table(current, previous, "execution")
    variation(current["cases"])
    print("\n### Whole process including startup, input and output\n")
    table(current, previous, "wall")
    memory(current["cases"])


if __name__ == "__main__":
    main()
