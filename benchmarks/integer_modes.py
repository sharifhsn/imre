"""Compare Python-correct and signed-width policies, separately from the release scoreboard."""

import argparse
import json
import os
import re
import runpy
import statistics
import subprocess
import sys
from collections import Counter
from pathlib import Path

from codon_applications import prepare_input, reference as oracle, time_case
from dependency_profile import callgrind
from native_instructions import assembly
from native_profile import digest

CASES = {"primes": ["5000"], "fannkuch": ["9"], "set_partition": ["12"], "go": []}
# Longer applications are opt-in. Keep the short integer run unchanged.
APPLICATIONS = {"spectral_norm": [], "float": [], "nbody": ["10000"], "binary_trees": ["10"], "mandelbrot": [], "word_count": []}
# The suite's native ports declare field types for recursive records.
NATIVE_PORTS = {"go", "binary_trees"}
# Opt-in compiler probes have no bearing on the application standings.
PROBES = {
    name: Path(__file__).resolve().parent / "kernels" / f"{name}.py"
    for name in ("private_words", "sum_words", "sum_wide")
}
# Count at one named layer. Nested allocator calls are not disjoint.
COUNTERS = (
    "malloc", "calloc", "realloc", "free",
    "_rjem_malloc", "_rjem_calloc", "_rjem_realloc", "_rjem_sdallocx",
    "seq_alloc", "seq_alloc_atomic", "GC_malloc_kind", "GC_malloc", "GC_malloc_atomic",
    "GC_realloc", "__gmpz_init", "__gmpz_add", "__gmpz_sub", "__gmpz_mul", "as_z", "fresh_z",
    "imre_int_retain", "imre_int_release", "imre_list_retain", "imre_list_release",
    "imre_union_retain", "imre_union_release", "imre_record_retain", "imre_record_release",
    "imre_int_literal", "imre_int_from_i64", "imre_int_add", "imre_int_sub", "imre_int_mul",
)


def attribution(profile):
    if not profile["exclusive_sum_verified"]:
        raise ValueError("inconsistent trace totals")
    rows = profile["functions"]
    calls = Counter()
    for row in rows:
        if row["name"] in COUNTERS:
            calls[row["name"]] += row["calls"]
    return {
        "instructions": profile["total_instructions"],
        "observed_calls": dict(sorted(calls.items())),
        "top_self": [
            [row["name"], row["self_instructions"]] for row in rows[:10]
        ],
    }


def machine_code(directory, mode):
    """Attribute object PCs to the methods defined by the build being profiled."""
    names = {}
    with (directory / f"{mode}.stages" / "functions.tsv").open() as file:
        for line in file.read().splitlines()[1:]:
            name, module, qualname, _ = line.split("\t")
            if module == "__main__" and qualname in {"Board.useful", "Board.move"}:
                names[name] = qualname
    # A result projection can keep the same source location but have a
    # distinct ABI. LLVM can remove the original entry if no value escapes.
    # Attribute each surviving body once, independent of metadata order.
    listing = subprocess.check_output(
        ["nm", "--defined-only", "--format=posix", directory / mode], text=True,
    )
    defined = {row.split()[0] for row in listing.splitlines() if row.strip()}
    names = {symbol: owner for symbol, owner in names.items() if symbol in defined}
    if set(names.values()) != {"Board.useful", "Board.move"}:
        raise ValueError("Go method mapping changed")
    variants = Counter(names.values())
    return symbol_counts(directory, mode, {
        symbol: owner if variants[owner] == 1 else f"{owner} [{symbol}]"
        for symbol, owner in names.items()
    })


def symbol_counts(directory, mode, names):
    """Count instructions by physical symbol, including code inlined by LLVM."""
    counts = Counter()
    callgrind(directory / f"{mode}.cg", counts)
    physical = {}
    rows = assembly((directory / mode).resolve(), counts, names, physical=physical)
    result = {}
    for name, qualname in names.items():
        opcodes = Counter()
        static_int = executed_int = size = 0
        for symbol, _, count, line in rows:
            if symbol != name:
                continue
            size += 1
            opcode = line.split()[0]
            if count:
                opcodes[opcode] += count
            if opcode.startswith("call") and re.search(r"<(imre_int_|low_word|wrap_word|int_(?:add|sub|mul|rem|floor|pow)|__gmpz_)", line):
                static_int += 1
                executed_int += count
        if sum(opcodes.values()) != physical[name]["instructions"]:
            raise ValueError(f"inconsistent attribution for {name}")
        result[qualname] = {
            "symbol": name, "static_instructions": size, "instructions": sum(opcodes.values()),
            "executed_opcodes": dict(sorted(opcodes.items())),
            "integer_call_sites": static_int, "integer_calls": executed_int,
        }
    return result


def describe(binary, llvm=None):
    result = {"bytes": binary.stat().st_size, "sha256": digest(binary)}
    if llvm is not None:
        asm = llvm.read_text()
        result["ir_calls"] = {
            name: len(re.findall(r"\bcall\b[^\n@]*@" + name + r"\(", asm))
            for name in ("low_word", "wrap_word", "imre_int_retain", "imre_int_release",
                         "malloc", "calloc", "realloc", "free",
                         "GC_malloc", "GC_malloc_atomic", "GC_realloc", "__gmpz_init", "int_add",
                         "int_mul", "int_sub", "int_rem")
        }
    return result


def paired(samples):
    times = samples["samples_wall_execution_ns"]
    ratios = [b[0] / a[0] for a, b in zip(times["default"], times["wrap64"], strict=True)]
    return {
        "wrap_wins": sum(value < 1 for value in ratios),
        "paired_wall_ratio": statistics.median(ratios),
    }


def exact(reference, output):
    raise ValueError(f"Output mismatch {reference!r} vs {output!r}")


def payload(output):
    text, elapsed = output.rstrip().rsplit(b"\n", 1)
    if not text or not (0 < float(elapsed) < float("inf")):
        raise ValueError("expected a result and a finite positive execution time")
    return text


def memory(directory, key, command, timer, timeout=600):
    record = directory / f"{key}.time"
    proc = subprocess.run(
        [timer, "-o", record, "-f", "%e %U %S %M", *command],
        cwd=directory, capture_output=True, check=True, timeout=timeout,
    )
    if proc.stderr:
        raise ValueError(proc.stderr)
    wall, user, system, rss = record.read_text().split()
    return payload(proc.stdout), {
        "wall_s": float(wall), "user_s": float(user), "sys_s": float(system),
        "peak_kib": int(rss),
    }


def case(name, options):
    output = options.output / name
    output.mkdir()
    # Imre always uses the unmodified Python input. Keep both source hashes.
    source = PROBES.get(name, options.apps / name / "python.py")
    native = options.apps / name / "codon.codon" if name in NATIVE_PORTS else source
    operands = CASES.get(name, APPLICATIONS.get(name, []))
    if name == "set_partition":
        operands = [str(options.partition_size)]
    if name == "nbody":
        operands = [str(options.nbody_steps)]
    if name == "binary_trees":
        operands = [str(options.tree_depth)]
    input_digest = None
    if name == "word_count":
        words = prepare_input(options.word_source, output, True, options.quick_words)
        input_digest = digest(words)
        operands = [words.name]
    inputs = [sys.executable, "-IB", source, *operands]
    if options.oracles:
        reference, image = oracle(source, operands, output, options.oracles, input_digest)
        if image is not None:
            raise ValueError("integer modes expects a text-only result")
        # Keep reference reuse distinct from process timings.
        python = {"oracle": digest(options.oracles / (name + ".json"))}
    else:
        reference, python = memory(output, "cpython", inputs, options.time, timeout=4000)
    record = {
        "args": operands, "expected": reference.decode(), "cpython": python,
        "python_source": digest(source), "codon_source": digest(native),
        "native": {}, "profiles": {},
    }
    if input_digest:
        record.update(input_sha256=input_digest, input_bytes=words.stat().st_size)
    commands = {}
    for policy, mode in (("default", "python"), ("wrap64", "wrap64")):
        binary = output / policy
        llvm = output / f"{policy}.ll"
        stages = output / f"{policy}.stages"
        stages.mkdir()
        subprocess.run(
            [options.compiler, "build", source, "--no-cache", "--opt-level", "3",
             "--clang", options.clang,
             *(["--runtime", options.runtime] if options.runtime else []),
             "-C", f"int-overflow={mode}", "--emit-llvm", llvm, "-o", binary],
            cwd=output, check=True, env=dict(os.environ, IMRE_STAGES=str(stages)),
        )
        record["native"][policy] = describe(binary, llvm)
        commands[policy] = binary
    portable = ["--disable-native", "--mcpu=x86-64", "--mattr=+sse2"]
    for key, flags in (("codon", []), ("portable", portable)):
        if key == "portable" and options.skip_instructions:
            continue
        binary = output / key
        subprocess.run(
            [options.codon, "build", "-release", *flags, native, "-o", binary],
            cwd=output, check=True,
        )
        record["native"][key] = describe(binary)
        if key == "codon":
            commands[key] = binary
    for key in record["native"]:
        observed, usage = memory(output, key, [output / key, *operands], options.time)
        if observed != reference:
            exact(reference, observed)
        record["native"][key]["process"] = usage
    samples = time_case(
        commands, operands, output, options.rounds, exact, (reference, None), resource_samples=True,
    )
    record.update(paired(samples))
    (output / "samples.json").write_text(json.dumps(samples, indent=2) + "\n")
    if not options.skip_instructions:
        # The host-targeted Codon build may contain instructions Valgrind
        # cannot decode. Its portable sibling is only used for attribution.
        for key in ("default", "wrap64", "portable"):
            trace = output / f"{key}.cg"
            proc = subprocess.run(
                [options.valgrind, "--tool=callgrind", "--dump-instr=yes", "--collect-jumps=yes",
                 f"--callgrind-out-file={trace}", output / key, *operands],
                cwd=output, check=True, stdout=subprocess.PIPE,
            )
            observed = payload(proc.stdout)
            if observed != reference:
                exact(reference, observed)
            record["profiles"][key] = attribution(callgrind(trace, None))
            if name == "go" and key != "portable":
                record["profiles"][key]["physical_methods"] = machine_code(output, key)
            if name == "primes" and key != "portable":
                record["profiles"][key]["physical_methods"] = symbol_counts(output, key, {"main": "main"})
    (output / "summary.json").write_text(json.dumps(record, indent=2) + "\n")
    print(name, samples["median"], paired(samples), flush=True)


def prepare(checkout, output, cases):
    """Apply the pinned upstream suite's own serial source preparation."""
    suite = runpy.run_path(str(checkout / "bench/refresh.py"))
    root = output / "sources"
    for name in cases:
        if name in PROBES:
            continue
        target = root / name
        target.mkdir(parents=True)
        for backend in (("python", "codon") if name in NATIVE_PORTS else ("python",)):
            code, origin, _ = suite["application_source"](name, backend, False)
            (target / (backend + Path(origin).suffix)).write_text(code)
    return root


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    inputs = parser.add_mutually_exclusive_group(required=True)
    inputs.add_argument("--checkout", type=Path, help="Trusted Codon checkout with bench/refresh.py")
    inputs.add_argument("--apps", type=Path, help="Previously staged codon_applications sources")
    parser.add_argument("--oracles", type=Path, help="Cache CPython outputs by exact source, arguments and interpreter instead of timing Python")
    parser.add_argument("--runtime", type=Path, help="Archive for the tagged reference compiler")
    for option in ("compiler", "codon", "clang", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=12)
    parser.add_argument("--word-source", type=Path, help="Source corpus for Codon's word_count")
    parser.add_argument("--quick-words", action="store_true", help="Use the suite's 64 KiB prefix for profiling")
    parser.add_argument("--tree-depth", type=int, default=10)
    parser.add_argument("--partition-size", type=int, default=int(CASES["set_partition"][0]))
    parser.add_argument("--nbody-steps", type=int, default=10000)
    parser.add_argument("--case", action="append", choices=[*CASES, *APPLICATIONS, *PROBES])
    parser.add_argument("--valgrind", default="valgrind")
    parser.add_argument("--time", default="/usr/bin/time")
    parser.add_argument("--skip-instructions", action="store_true")
    args = parser.parse_args()
    if "word_count" in (args.case or []) and args.word_source is None:
        parser.error("word_count requires --word-source")
    if args.partition_size < 2:
        parser.error("partition size must provide at least one element")
    if args.tree_depth < 1:
        parser.error("tree depth must be positive")
    if args.nbody_steps < 1:
        parser.error("nbody steps must be positive")
    if len(os.sched_getaffinity(0)) != 1 or args.rounds < 6 or args.rounds % 6:
        parser.error("pin one CPU and supply a positive multiple of six rounds")
    for key, path in vars(args).items():
        if isinstance(path, Path):
            setattr(args, key, path.absolute())
    args.output.mkdir(parents=True)
    tools = {k: digest(getattr(args, k)) for k in ("compiler", "codon", "clang")}
    if args.runtime:
        tools["runtime"] = digest(args.runtime)
    tools.update(python=digest(Path(sys.executable)), cpu=list(os.sched_getaffinity(0)))
    (args.output / "tools.json").write_text(json.dumps(tools, indent=2) + "\n")
    cases = args.case or CASES
    if args.checkout:
        args.apps = prepare(args.checkout, args.output, cases)
    for name in cases:
        case(name, args)


if __name__ == "__main__":
    main()
