"""Audit native comparisons from raw samples, including all slower rows."""

import argparse
import csv
import gzip
import json
import math
from collections import Counter
from itertools import permutations
from pathlib import Path
from statistics import median


def load(path):
    read = gzip.open if path.suffix == ".gz" else open
    with read(path, "rt") as stream:
        report = json.load(stream)
    if report.get("quick") or report.get("smoke") or report.get("build_only"):
        raise ValueError(f"{path} contains a development run")
    if report.get("complete") is False:
        raise ValueError(f"{path} is incomplete")
    if "selected" in report and set(report["selected"]) != set(
        report.get("scripts", report.get("cases", {}))
    ):
        raise ValueError(f"{path} does not cover its selected cases")
    return report


def series(rows, key=None):
    return {
        engine: [row[engine] if key is None else row[engine][key] for row in rows]
        for engine in ("imre", "codon")
    }


def check_orders(name, orders, samples):
    """Check the whole schedule, even if every engine lost the same round."""
    if orders is None:
        return
    if len(samples) not in (2, 3) or any(
        len(values) != len(orders) for values in samples.values()
    ):
        raise ValueError(f"{name} disagrees with the run schedule")
    counts = Counter(map(tuple, orders))
    if counts.keys() != set(permutations(samples)) or len(set(counts.values())) != 1:
        raise ValueError(f"{name} lacks balanced permutations")


def check_rounds(name, count, orders, rows):
    if count is None and orders is None:
        return
    if not rows or not orders or len(rows) != count:
        raise ValueError(f"{name} lacks the declared rounds")
    engines = set(rows[0])
    if any(set(row) != engines for row in rows):
        raise ValueError(f"{name} changes engines across rounds")
    check_orders(name, orders, {k: [row[k] for row in rows] for k in engines})


def measurements(suite, data, issues):
    """Yield case, metric, and the unaggregated nanosecond observations."""
    if suite in ("oss", "literal", "future", "arguments", "walk", "apis"):
        for name, script in data["scripts"].items():
            if not script.get("cases"):
                if script.get("codon", {}).get("returncode"):
                    issues[name] = "Codon build failed"
                elif script.get("imre", {}).get("returncode"):
                    issues[name] = "Imre build failed"
                else:
                    raise ValueError(f"{name} has no workloads or build diagnostic")
            for job in script.get("cases", []):
                case = f"{name}/{job['job']}"
                if "excluded" in job:
                    issues[case] = f"{job['failed_engine']} output or execution failure"
                    continue
                for check in job["controls"]:
                    if "codon_error" in check:
                        issues[f"{case}/{check['name']}"] = "Codon control failed"
                check_orders(case, data.get("sample_orders"), job["samples_ns"])
                yield case, "wall", job["samples_ns"]
        return

    if suite == "reductions":
        for name, probe in data.get("application_probes", {}).items():
            if probe["codon_returncode"] != 1 or not probe["codon_diagnostic"]:
                raise ValueError(
                    f"{name} needs review. Expected a Codon build diagnostic."
                )
            issues[name] = probe["codon_diagnostic"][0]
        for name, case in data["streams"].items():
            if case["codon"]["damaged_exit"] < 0:
                issues[name + "/damaged"] = "Codon signaled after reporting the error"
            yield name, "wall", case["samples_ns"]
        return
    cases = data["cases"]
    if suite == "latency":
        for name, case in cases.items():
            if "excluded" in case:
                probe = case["probe"]
                if probe["returncode"] != 1 or not probe["diagnostic"]:
                    raise ValueError(f"missing build diagnostic for {name}")
                issues[name] = case["excluded"]
                continue
            rounds = case["samples"]
            check_rounds(name, data["samples"], case["orders"], rounds)
            metrics = ("cold_build", "cold_run", "cached_run", "edit_run")
            for row in rounds:
                if set(row) != {"codon", "imre"} or any(
                    set(values) != set(metrics) for values in row.values()
                ):
                    raise ValueError(f"{name} has incomplete CLI measurements")
            for metric in metrics:
                yield name, metric, series(rounds, metric)
    elif suite in ("apps", "apps_one", "apps_omp", "apps_taq_words"):
        if bool(data.get("taq_as_words")) != (suite == "apps_taq_words"):
            raise ValueError("TAQ word counts require a separate apps_taq_words report")
        if suite == "apps_taq_words" and set(cases) != {"word_count"}:
            raise ValueError("expected just word_count in the TAQ word report")
        if suite == "apps_one" and (
            len(data["affinity"]) != 1 or data["omp_threads"] != 1
        ):
            raise ValueError("single-core results require a single CPU and one thread")
        if suite == "apps_omp" and (
            data["omp_threads"] < 2 or data["omp_threads"] != len(data["affinity"])
        ):
            raise ValueError("OpenMP comparison requires one thread per allowed CPU")
        if probe := data.get("npbench_import"):
            if probe["imre"]["returncode"] != 1:
                raise ValueError(
                    "NumPy import is no longer a demonstrated blocker. Review NPBench kernel coverage."
                )
            issues["npbench"] = (
                f"The shared import failed with NumPy {probe['version']}. "
                f"{len(probe['kernels'])} kernels untested."
            )
        for name, case in cases.items():
            if case["status"] != "validated":
                issues[name] = case["status"]
                continue
            samples = case["samples_wall_execution_ns"]
            check_orders(name, case.get("orders"), samples)
            if "samples" in data and len(samples["imre"]) != data["samples"]:
                raise ValueError(f"{name} disagrees with the declared sample count")
            if "codon_serial" in case and "codon_serial" not in samples:
                issues[name + "/serial"] = "Codon serial build failed"
            for i, metric in enumerate(("wall", "execution")):
                yield (
                    name,
                    metric,
                    {k: [pair[i] for pair in rows] for k, rows in samples.items()},
                )
    elif suite == "kernels":
        for case in data.get("excluded", []):
            issues[f"{case['kernel']}/{case['size']}"] = case["excluded"]
        for case in cases:
            name = f"{case['kernel']}/{case['size']}/{case['rounds']}"
            check_orders(name, data.get("sample_orders"), case["samples_ns"])
            yield name, "wall", case["samples_ns"]
            if "execution" in case:
                check_orders(
                    name, data.get("sample_orders"), case["execution"]["samples_ns"]
                )
                yield name, "execution", case["execution"]["samples_ns"]
    elif suite == "records":
        for name, program in data.get("programs", {}).items():
            if "original" in program:
                issues[name + "/original"] = (
                    "Codon build failed before adapting the declaration"
                )
        for name, case in cases.items():
            orders = case["orders"]
            if len(orders) != data["samples"]:
                raise ValueError("records disagrees with the declared sample count")
            samples = case["samples_ns"]
            program = data.get("programs", {}).get(name.partition("/")[0], {})
            engines = {"imre", "codon"}
            if "codon_class" in program:
                engines.add("codon_class")
            if set(samples) != engines:
                raise ValueError(f"{name} changes engines")
            check_orders(name, orders, samples)
            yield name, "wall", samples
    elif suite == "layouts":
        for case in cases:
            name = "/".join(map(str, [case["name"], *case["argv"]]))
            check_rounds(name, data.get("samples"), case.get("orders"), case["samples"])
            for metric in ("wall", "execution"):
                yield name, metric, series(case["samples"], metric + "_ns")
    elif suite in ("runtime", "components", "files", "wide"):
        for case in cases:
            name = f"{case['package']}/{case['name']}"
            if "errors" in case:
                issues[name] = ", ".join(case["errors"]) + " failed"
            else:
                check_rounds(
                    name, data.get("samples"), case.get("orders"), case["samples_ns"]
                )
                yield name, "wall", series(case["samples_ns"])
    elif suite in ("preview", "diagnostics", "format"):
        for name, case in cases.items():
            yield (
                name,
                "wall",
                {
                    k: [sample["wall_ns"] for sample in samples]
                    for k, samples in case["samples"].items()
                },
            )
    elif suite in ("typed_memory", "process_memory"):
        for name, case in cases.items():
            orders = case["orders"]
            samples = case["samples_ns"]
            if len(orders) != data["samples"] or set(samples) != {
                "imre",
                "codon",
                "port",
            }:
                raise ValueError(f"{name} disagrees with the memory run schedule")
            check_orders(name, orders, samples)
            yield name, "wall", samples
    elif suite in ("memory", "reporter"):
        for name, case in cases.items():
            yield name, "wall", series(case["samples_ns"])
    elif suite == "tools":
        for name, case in cases.items():
            key = "live_samples" if name.startswith("live-") else "samples"
            if key in data and any(
                len(values) != data[key] for values in case["samples_ns"].values()
            ):
                raise ValueError(f"{name} disagrees with the declared sample count")
            yield name, "wall", case["samples_ns"]
    else:
        raise ValueError(f"unrecognized suite {suite!r}")


def compare(suite, name, metric, samples):
    # The fastest applicable Codon variant sets the bar for this metric.
    # Preserve separate serial and parallel times in the input report.
    runs = {
        k: samples[k]
        for k in ("imre", "codon", "codon_serial", "codon_class")
        if k in samples
    }
    if not {"codon", "imre"} <= runs.keys() or len(set(map(len, runs.values()))) != 1:
        raise ValueError(f"{suite}/{name} has missing or unbalanced samples")
    count = len(runs["imre"])
    if count < 2 or any(
        not math.isfinite(t) or t <= 0 for values in runs.values() for t in values
    ):
        raise ValueError(f"{suite}/{name} lacks positive timings")
    baseline = runs.pop("imre")
    imre = median(baseline)
    other, variant = min((median(values), k) for k, values in runs.items())

    # Remove the same round for all engines. The fastest Codon build can
    # switch when that round is absent. This is a sensitivity check only,
    # never a reason to discard a sample from the actual comparison.
    def without(i):
        def middle(values):
            return median(values[:i] + values[i + 1 :])

        return min(map(middle, runs.values())) / middle(baseline)

    return {
        "suite": suite,
        "case": name,
        "metric": metric,
        "samples": count,
        "imre_ns": imre,
        "codon_ns": other,
        "variant": variant,
        "speedup": other / imre,
        "rounds_faster": sum(
            a < b for a, b in zip(baseline, runs[variant], strict=True)
        ),
        "min_without_one_round": min(map(without, range(count))),
    }


def audit(suite, data):
    issues = {}
    results = {}
    for name, metric, samples in measurements(suite, data, issues):
        if (name, metric) in results:
            raise ValueError(f"duplicate result for {suite}/{name}/{metric}")
        results[name, metric] = compare(suite, name, metric, samples)
    if not results:
        raise ValueError(f"no comparisons in {suite}")
    return list(results.values()), issues


def require_cases(rows, previous):
    """Prevent a previously timed case from silently becoming an exclusion."""
    columns = ("suite", "case", "metric")

    def key(row):
        return tuple(row[k] for k in columns)

    with previous.open(newline="") as stream:
        reader = csv.DictReader(stream)
        if not set(columns).issubset(reader.fieldnames or ()):
            raise ValueError(f"{previous} needs suite, case and metric columns")
        required = set()
        for row in reader:
            case = key(row)
            if not all(case) or case in required:
                raise ValueError(
                    f"{previous} contains an invalid or duplicate case {case}"
                )
            required.add(case)
    if not required:
        raise ValueError(f"{previous} has no cases")
    missing = sorted(required.difference(map(key, rows)))
    if missing:
        labels = ", ".join("/".join(case) for case in missing)
        raise ValueError(
            f"{len(missing)} missing comparisons from {previous}: {labels}"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", type=Path, nargs="+")
    parser.add_argument("--csv", type=Path)
    parser.add_argument(
        "--require-cases",
        type=Path,
        help="require all suite, case and metric combinations in an earlier CSV",
    )
    args = parser.parse_args()
    rows, seen = [], set()
    for path in args.reports:
        suite = path.name.removesuffix(".gz").removesuffix(".json")
        if suite in seen:
            parser.error(f"repeated suite {suite}")
        seen.add(suite)
        samples, issues = audit(suite, load(path))
        rows.extend(samples)
        for case, problem in issues.items():
            print(f"UNSCORED {suite}/{case}  {problem}")
        for key in dict.fromkeys(row["metric"] for row in samples):
            subset = [row for row in samples if row["metric"] == key]
            lowest = min(subset, key=lambda row: row["speedup"])
            wins = sum(row["speedup"] > 1 for row in subset)
            print(
                f"{suite} {key}  {wins}/{len(subset)} faster  "
                f"minimum {lowest['speedup']:.4f}x  {lowest['case']}"
            )
    if args.require_cases:
        try:
            require_cases(rows, args.require_cases)
        except ValueError as exc:
            parser.error(str(exc))
    if args.csv:
        with args.csv.open("x", newline="") as stream:
            out = csv.DictWriter(stream, fieldnames=list(rows[0]))
            out.writeheader()
            out.writerows(rows)
    losses = [row for row in rows if row["speedup"] <= 1]
    for row in rows:
        if row["speedup"] > 1 and row["min_without_one_round"] <= 1:
            print(
                f"SENSITIVE {row['suite']}/{row['case']} {row['metric']} "
                f"{row['speedup']:.4f}x  minimum after omitting one round "
                f"{row['min_without_one_round']:.4f}x"
            )
    for row in losses:
        print(
            f"CHECK {row['suite']}/{row['case']} {row['metric']} {row['speedup']:.4f}x"
        )
    if losses:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
