"""Collect one GNU gprofng experiment or render its call tree offline.

Use separate runs for timing and correctness. See benchmarks/PROFILING.md.
"""

import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from decimal import Decimal
from hashlib import sha256
from pathlib import Path

METRICS = {
    "cpu": ("e.totalcpu", "Total CPU Time", "sampled ms"),
    "bytes": ("e+heapallocbytes", "Bytes Allocated", "bytes allocated"),
    "allocations": ("e+heapalloccnt", "Allocations", "allocations"),
}
ROW = re.compile(r"^\s*([0-9]+\.?[0-9]*)([ |]+)\+-(.+)$")


def parse_tree(text, metric):
    """Decode gprofng's ASCII tree, keeping call sites and recursion distinct.

    Positions advance by two columns after a last sibling or by three
    when gprofng also prints a continuation bar. Each weight is inclusive.
    """
    _, heading, _ = METRICS[metric]
    prefix = "Functions Call Tree. Metric: Attributed " + heading
    rows = text.splitlines()
    if rows.count(prefix) != 1:
        raise ValueError(f"Expected one {heading} tree")
    result = []
    parents = []
    scale = 1000 if metric == "cpu" else 1
    for line in rows[rows.index(prefix) + 1 :]:
        match = ROW.fullmatch(line)
        if not match:
            if line.strip() and (result or "+-" in line or line.lstrip()[:1].isdigit()):
                raise ValueError(f"Unrecognized tree row: {line[:160]}")
            continue
        raw, _, name = match.groups()
        amount = Decimal(raw) * scale
        if amount != int(amount):
            raise ValueError(f"Unrepresentable weight: {raw}")
        column = line.index("+-")
        while parents and column <= parents[-1][0]:
            parents.pop()
        if parents:
            offset, parent = parents[-1]
            if column - offset not in (2, 3):
                raise ValueError(f"Broken tree indentation: {line[:160]}")
        elif result or name != "<Total>":
            raise ValueError("Missing or duplicate call tree root")
        else:
            parent = -1
        amount = int(amount)
        if parent != -1:
            result[parent]["self"] -= amount
            if result[parent]["self"] < 0:
                raise ValueError(f"Child weights exceed parent at {name}")
        parents.append((column, len(result)))
        result.append(
            {"name": name, "parent": parent, "inclusive": amount, "self": amount}
        )
    if not result or result[0]["inclusive"] == 0:
        raise ValueError("No samples. Run a longer workload or check profiler support.")
    return result


def collapsed(nodes):
    """Aggregate self weights only, so a sample belongs to one stack."""
    stacks = Counter()
    for node in nodes:
        weight = node["self"]
        if not weight:
            continue
        path = []
        while node["parent"] >= 0:
            path.append(node["name"].replace(";", ":"))
            node = nodes[node["parent"]]
        stacks[";".join(reversed(path)) or "[unattributed]"] += weight
    return stacks


def sampling_diagnostics(milliseconds, period_ms, cpu_seconds):
    """Check coverage against CPU charged to the collector and its children.

    The collector also does work, and -F off ignores forked processes.
    Treat differences as warnings, never rescale or synthesize samples.
    """
    if not period_ms:
        return {}
    count = milliseconds / period_ms
    diagnostics = {"estimated_samples": count}
    warnings = []
    if count < 200:
        warnings.append(
            f"Only about {count:g} samples. Use a longer run to compare frames."
        )
    if cpu_seconds and cpu_seconds > 0:
        coverage = milliseconds / (1000 * cpu_seconds)
        diagnostics["cpu_fraction"] = coverage
        if coverage < 0.5 or coverage > 1.5:
            warnings.append(
                f"Sample weight is {coverage:.1%} of CPU charged to the collector and its children. "
                "Check sampling support and subprocesses before attributing costs."
            )
    diagnostics["warnings"] = warnings
    return diagnostics


def annotate(nodes, symbols):
    """Join one build's symbols without merging recursion, clones or adapters."""
    rows = symbols.splitlines()
    if not rows or rows[0] != "symbol\tmodule\tqualname\tline":
        raise ValueError("Expected an Imre functions.tsv header")
    table = {}
    for row in rows[1:]:
        fields = row.split("\t")
        if len(fields) != 4:
            raise ValueError("Expected four columns in functions.tsv")
        key, module, name, line = fields
        if not key or key in table or not line.isdecimal() or int(line) < 1:
            raise ValueError(f"Invalid or duplicate source location for {key}")
        table[key] = f"{module}.{name}:{line}"
    count = 0
    for node in nodes:
        raw = node["name"]
        source = table.get(raw) or table.get(raw.partition(".")[0])
        if source:
            node["symbol"] = raw
            node["name"] = f"{source} [{raw}]"
            count += 1
    if not count:
        raise ValueError("No matching Imre functions. Check the build and symbols.")
    return count


def previous_collection(path, metric, checksum):
    """Keep sampling caveats on replay only with a matching report and tree."""
    previous = path.with_name("profile.json")
    if not previous.is_file():
        return {}
    data = json.loads(previous.read_text())
    if data.get("tree_sha256") != checksum or data.get("metric") != metric:
        return {}
    return {
        key: data[key]
        for key in (
            "label",
            "collection_cpu_s",
            "collection_wall_s",
            "period_ms",
            "profiler",
            "binary_sha256",
            "binary_bytes",
            "exit",
        )
        if key in data
    }


def render(text, metric, output, metadata, symbols=None):
    nodes = parse_tree(text, metric)
    if symbols is not None:
        raw = symbols.read_bytes()
        metadata = dict(
            metadata,
            symbols_sha256=sha256(raw).hexdigest(),
            annotated_nodes=annotate(nodes, raw.decode("utf-8")),
        )
        (output / "functions.tsv").write_bytes(raw)
    data = dict(metadata, metric=metric, unit=METRICS[metric][2], nodes=nodes)
    if metric == "cpu":
        data.update(
            sampling_diagnostics(
                nodes[0]["inclusive"],
                data.get("period_ms"),
                data.get("collection_cpu_s"),
            )
        )
        for warning in data.get("warnings", ()):
            print(warning, file=sys.stderr)
    (output / "profile.json").write_text(json.dumps(data, indent=2) + "\n")
    stacks = collapsed(nodes)
    (output / "profile.folded").write_text(
        "".join(f"{key} {value}\n" for key, value in stacks.most_common())
    )
    template = Path(__file__).with_name("native_profile.html").read_text()
    # Symbols can contain arbitrary source text, including </script>.
    payload = json.dumps(data, ensure_ascii=True).replace("<", "\\u003c")
    (output / "index.html").write_text(template.replace("/*PROFILE*/", payload))
    print(f"{nodes[0]['inclusive']:,} {data['unit']} in {len(stacks):,} stacks")


def digest(path):
    with path.open("rb") as stream:
        digest = sha256()
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
        return digest.hexdigest()


def collect(args):
    # Import here so saved profiles can also be rendered on Windows.
    import resource

    def collected_cpu():
        usage = resource.getrusage(resource.RUSAGE_CHILDREN)
        return usage.ru_utime + usage.ru_stime

    out = args.output
    command = args.command
    exe = shutil.which(command[0])
    if not exe:
        raise ValueError(f"Command not found: {command[0]}")
    exe = Path(exe).resolve()
    binary_hash = digest(exe)
    cpu = args.metric == "cpu"
    flags = ["-p", str(args.period_ms)] if cpu else ["-p", "off", "-H", "on"]
    env = dict(os.environ, LC_ALL="C")
    with tempfile.TemporaryDirectory(dir=out) as scratch:
        experiment = str(Path(scratch).resolve() / "target.er")
        with (
            (out / "stdout").open("xb") as stdout,
            (out / "stderr").open("xb") as stderr,
        ):
            start_cpu = collected_cpu()
            start_wall = time.monotonic()
            run = subprocess.run(
                [
                    "gprofng",
                    "collect",
                    "app",
                    "-a",
                    "off",
                    "-F",
                    "off",
                    *flags,
                    "-o",
                    experiment,
                    *command,
                ],
                env=env,
                stdout=stdout,
                stderr=stderr,
                check=False,
            )
            wall_s = time.monotonic() - start_wall
            cpu_s = collected_cpu() - start_cpu
        if run.returncode != args.expect_exit:
            raise ValueError(
                f"Profiled command exited {run.returncode}, see {out}/stderr"
            )
        display = ["gprofng", "display", "text"]
        with (out / "display.log").open("xb") as errors:
            for key, flags in (
                ("tree", ["-metrics", METRICS[args.metric][0] + ":name", "-calltree"]),
                ("functions", ["-functions"]),
                ("overview", ["-overview"]),
            ):
                with (out / f"{key}.txt").open("xb") as report:
                    subprocess.run(
                        [*display, *flags, experiment],
                        env=env,
                        stdout=report,
                        stderr=errors,
                        check=True,
                    )
    if binary_hash != digest(exe):
        raise ValueError("Target changed during profiling")
    return {
        "label": args.label or exe.name,
        "binary_sha256": binary_hash,
        "binary_bytes": exe.stat().st_size,
        "exit": run.returncode,
        "collection_cpu_s": cpu_s,
        "collection_wall_s": wall_s,
        "period_ms": args.period_ms if cpu else None,
        "profiler": subprocess.check_output(
            ["gprofng", "--version"], text=True, env=env
        ).splitlines()[0],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--metric", choices=METRICS, default="cpu")
    parser.add_argument("--period-ms", type=int, default=5)
    parser.add_argument("--label")
    parser.add_argument(
        "--symbols", type=Path, help="functions.tsv from the same Imre build"
    )
    parser.add_argument("--expect-exit", type=int, default=0)
    parser.add_argument(
        "--tree", type=Path, help="Render saved text without executing anything"
    )
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if args.command[:1] == ["--"]:
        args.command = args.command[1:]
    if bool(args.command) == bool(args.tree) or args.period_ms < 1:
        parser.error(
            "Supply either a command or --tree, and use a positive sampling period"
        )
    args.output.mkdir(mode=0o700, parents=True, exist_ok=False)
    if args.tree:
        text = args.tree.read_text()
        data = previous_collection(
            args.tree, args.metric, sha256(text.encode()).hexdigest()
        )
        data["label"] = args.label or data.get("label", args.tree.name)
    else:
        data = collect(args)
        text = (args.output / "tree.txt").read_text()
    data["tree_sha256"] = sha256(text.encode()).hexdigest()
    render(text, args.metric, args.output, data, args.symbols)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as exc:
        sys.exit(str(exc))
