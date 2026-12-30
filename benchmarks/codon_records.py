"""Compare the workloads behind Imre's length and record-reuse counters."""

import argparse
import itertools
import json
import os
import subprocess
import sys
from pathlib import Path

import benchmark
import list_length_profile
import record_reuse
import record_reuse_scenic
from codon_applications import build
from codon_native.build_cache import cached_build, codon_identity

FLAGS = ["-release", "-numerics=py"]
MODES = {
    "length": ["distinct", "alias", "private"],
    "rotate": ["unique", "shared"],
    "scenic": [""],
    "scenic_timing": [""],
}


def generate(folder, grid, sample):
    # This generator checks the upstream source and input digests before copying.
    subprocess.run(
        [sys.executable, record_reuse_scenic.__file__, grid, sample, folder],
        check=True,
    )
    (folder / "rotate.py").write_text(record_reuse.SOURCE)
    (folder / "length.py").write_text(list_length_profile.program())


def expected(folder):
    def python(name, mode=""):
        argv = [mode] if mode else []
        return benchmark.run(
            [sys.executable, "-I", folder / f"{name}.py", *argv], b"", 60
        )["stdout"]

    values = {
        (name, mode): python(name, mode)
        for name, modes in MODES.items()
        for mode in modes
    }
    scores = python("scenic_reference")
    rows = scores.splitlines()
    if len(rows) != 25 or values["scenic", ""] != scores:
        raise ValueError("the traversal differs from the upstream grid")
    if values["scenic_timing", ""] != f"{sum(map(int, rows)) * 1500}\n":
        raise ValueError("the repeated traversal has an incorrect checksum")
    return values


def native_declaration(text, *, by_value):
    header = "from dataclasses import dataclass\n"
    if text.count(header) != 1 or text.count("@dataclass") != 1:
        raise ValueError("expected a single dataclass declaration")
    text = text.replace(header, "")
    frozen = "@dataclass(frozen=True)\nclass Point("
    if by_value and frozen not in text:
        raise ValueError("only the frozen grid point can use a value tuple")
    decorator = "@tuple" if by_value else "@dataclass"
    return text.replace(frozen, decorator + "\nclass Point(")


def reference(args, directory, source, identity, engine):
    binary = directory / engine
    key = {
        "toolchain": identity,
        "script": source.name,
        "source": benchmark.sha256(source),
    }

    def compile_reference():
        command = [args.codon, "build", *FLAGS, source, "-o", binary]
        return build(command, directory, engine)

    if args.codon_builds:
        cache = args.codon_builds / source.stem / key["source"]
        result = cached_build(cache, key, binary, compile_reference)
    else:
        result = compile_reference()
    return dict(result, source=key["source"])


def compile_program(args, directory, source, identity):
    binaries = {name: directory / name for name in ("imre", "codon")}
    command = [
        args.compiler,
        "build",
        source,
        "--runtime",
        args.runtime,
        "--clang",
        args.clang,
        "--whole-program",
        "--no-cache",
        "--opt-level",
        "3",
        "-o",
        binaries["imre"],
    ]
    result = {
        "source": benchmark.sha256(source),
        "imre": build(command, directory, "imre"),
    }

    probe = reference(args, directory, source, identity, "codon")
    result["codon"] = probe
    if probe["returncode"] == 1 and probe["diagnostic"] and source.stem != "length":
        result["original"] = probe
        grid = source.stem in ("scenic", "scenic_timing")
        if grid:
            binaries["codon_class"] = directory / "codon_class"
        if (directory / "codon.log").exists():
            (directory / "codon.log").rename(directory / "original.log")
        for engine in ("codon", "codon_class") if grid else ("codon",):
            adapted = directory / (engine + "_input") / source.name
            adapted.parent.mkdir()
            adapted.write_text(
                native_declaration(
                    source.read_text(), by_value=grid and engine == "codon"
                )
            )
            result[engine] = reference(args, directory, adapted, identity, engine)
    for engine, path in binaries.items():
        if result[engine]["returncode"]:
            raise ValueError(
                f"{source.name} failed on {engine}: {result[engine]['diagnostic']}"
            )
        result[engine]["sha256"] = benchmark.sha256(path)
    return binaries, result


def measure(binaries, mode, answer, orders):
    times = {name: [] for name in binaries}

    def sample(engine):
        argv = [mode] if mode else []
        result = benchmark.run([binaries[engine], *argv], b"", 60)
        if result["stdout"] != answer:
            raise ValueError(f"{engine} differs from CPython for {mode!r}")
        return result["elapsed_ns"]

    for name in binaries:
        sample(name)
    for order in orders:
        for name in order:
            times[name].append(sample(name))
    return {"stdout": answer, "samples_ns": times, "orders": orders}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("compiler", "runtime", "codon", "grid", "sample", "output"):
        parser.add_argument("--" + name, required=True, type=Path)
    parser.add_argument("--clang", default="clang-18")
    parser.add_argument("--cpu", type=int)
    parser.add_argument("--codon-builds", type=Path)
    parser.add_argument("--samples", type=benchmark.positive_int, default=12)
    args = parser.parse_args()
    if args.samples % 6:
        parser.error("choose a multiple of six samples")
    args.compiler = args.compiler.resolve(strict=True)
    args.runtime = args.runtime.resolve(strict=True)
    args.codon = args.codon.resolve(strict=True)
    args.clang = benchmark.executable(args.clang)
    folder = args.output.resolve()
    folder.mkdir(parents=True)
    os.environ.update(
        CODON_PYTHON="/nonexistent/imre-native-codon-libpython.so",
        OMP_NUM_THREADS="1",
        PYTHONHASHSEED="0",
    )
    cpu = benchmark.pin_cpu(args.cpu)
    generate(folder, args.grid, args.sample)
    reference = expected(folder)
    hashes = {
        str(p): benchmark.sha256(p)
        for p in (
            Path(__file__),
            args.compiler,
            args.runtime,
            args.codon,
            Path(args.clang),
            *(args.codon.parent.parent / "lib/codon").glob("libcodon*.so"),
            args.grid,
            args.sample,
            folder / "scenic_reference.py",
        )
    }
    identity = codon_identity(args.codon, hashes, FLAGS)
    report = {
        "cpu": cpu,
        "sha256": hashes,
        "codon_identity": identity,
        "python": sys.version,
        "samples": args.samples,
        "selected": [f"{name}/{mode}" if mode else name for name, mode in reference],
        "programs": {},
        "cases": {},
    }
    programs = {}
    for name in MODES:
        work = folder / name
        work.mkdir()
        programs[name], report["programs"][name] = compile_program(
            args, work, folder / (name + ".py"), identity
        )
    for (name, mode), answer in reference.items():
        label = f"{name}/{mode}" if mode else name
        block = list(itertools.permutations(programs[name]))
        orders = block * (args.samples // len(block))
        report["cases"][label] = measure(programs[name], mode, answer, orders)
    (folder / "records.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
