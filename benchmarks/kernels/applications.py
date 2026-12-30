"""Run the routing, planning, storage and search CLIs on reproducible inputs."""

import json
import os
import random
import re
import runpy
import subprocess
import sys
import tempfile
from contextlib import chdir
from hashlib import sha256
from pathlib import Path
from types import SimpleNamespace

ROOT = Path(__file__).resolve().parents[2]
APPS = ROOT / "benchmarks/applications"
EXAMPLES = ROOT / "examples"
TARGET = ROOT / "target/apps"


def grid(path, width):
    rng = random.Random(42)
    nodes = width * width
    arcs = 4 * width * (width - 1)
    with path.open("w") as graph:
        print("p sp", nodes, arcs, file=graph)
        for a in range(1, nodes + 1):
            for b in (a + 1, a + width):
                if b > nodes or (b == a + 1 and a % width == 0):
                    continue
                weight = rng.randint(1, 1000)
                print("a", a, b, weight, file=graph)
                print("a", b, a, weight, file=graph)
    return nodes, arcs


def ruff_sources(manifest, smoke):
    host = subprocess.check_output(
        ["rustc", "--print", "host-tuple"], text=True
    ).strip()
    meta = json.loads(
        subprocess.check_output(
            [
                "cargo",
                "metadata",
                "--locked",
                "--format-version",
                "1",
                "--filter-platform",
                host,
            ],
            cwd=ROOT,
        )
    )
    parser = next(p for p in meta["packages"] if p["name"] == "ruff_python_parser")
    ruff = Path(parser["manifest_path"]).parents[2]
    paths = subprocess.check_output(
        ["git", "ls-files", "*.rs"], cwd=ruff, text=True
    ).splitlines()
    if smoke:
        paths = paths[:32]
    manifest.write_text("\n".join(paths) + "\n")
    digest = sha256(manifest.read_bytes())
    hits = []
    for path in paths:
        data = (ruff / path).read_bytes()
        digest.update(sha256(data).digest())
        for n, line in enumerate(data.splitlines(), 1):
            if b"TODO" in line:
                hits.append(f"{path}:{n}\n")
    if not hits:
        raise ValueError("source corpus contains no matches")
    return ruff, len(paths), digest.hexdigest(), "".join(hits)


def stage_package(directory, root, entry, sources):
    # Codon searches CODON_PATH for .codon files on absolute imports.
    # Keep the exact Python bytes and directory tree.
    for module in {entry, *sources}:
        if module.is_relative_to(root):
            copy = (directory / module.relative_to(root)).with_suffix(".codon")
            copy.parent.mkdir(exist_ok=True, parents=True)
            copy.write_bytes(module.read_bytes())
    return (directory / entry.relative_to(root)).with_suffix(".codon")


def explicit_errors(source):
    """Keep the condition and message, without Codon's source location suffix."""
    adjusted, count = re.subn(
        r'^( +)assert (len\(words\) [>=]= [12]), ("[^"\n]*")$',
        r"\1if not (\2):\n\1    raise AssertionError(\3)",
        source,
        flags=re.MULTILINE,
    )
    if count != 2:
        raise ValueError("unexpected batch assertion sites")
    return adjusted


def applications(args, measure, shared):
    comparison = "codon" if args.codon else "rust"
    if not args.codon:
        subprocess.run(
            [
                "cargo",
                "build",
                "--release",
                "--locked",
                "--manifest-path",
                APPS / "Cargo.toml",
                "--target-dir",
                TARGET,
                "--bin",
                "road-routing",
                "--bin",
                "source-search",
            ],
            check=True,
        )
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)

        def build(name, py, *sources, root=None):
            root = root or py.parent
            native = work / name
            reference = TARGET / "release" / name
            if args.codon:
                reference = work / (name + "-codon")
                source = py
                library = root
                if py.name == "__main__.py":
                    library = work / (name + "-modules")
                    source = stage_package(library, root, py, sources)
                subprocess.run(
                    [args.codon, "build", *args.codon_flags, source, "-o", reference],
                    env={**os.environ, "CODON_PATH": str(library)},
                    check=True,
                )
            subprocess.run(
                [
                    args.compiler,
                    "build",
                    py,
                    "--module-root",
                    root,
                    "--reachable-only",
                    "--no-cache",
                    "--opt-level",
                    "3",
                    "--clang",
                    args.clang,
                    "--runtime",
                    args.runtime,
                    *args.link_flags,
                    "-o",
                    native,
                ],
                check=True,
            )
            commands = {
                "cpython": [sys.executable, "-EsB", py],
                "imre": [native],
                comparison: [reference],
            }
            files = [Path(__file__), py, *sources]
            if args.codon:
                files = [path for path in files if path.suffix == ".py"]
            else:
                files.extend([APPS / "Cargo.lock", APPS / "Cargo.toml"])
            provenance = {
                "sources": {str(p.relative_to(ROOT)): shared.sha256(p) for p in files},
                "binaries": {
                    "imre": shared.sha256(native),
                    comparison: shared.sha256(reference),
                },
            }
            return commands, provenance

        commands, meta = build(
            "road-routing",
            EXAMPLES / "road_routing.py",
            EXAMPLES / "route_planner.py",
            APPS / "roads.rs",
        )
        graph = work / "graph"
        width = 8 if args.smoke else 260
        nodes, arcs = grid(graph, width)
        meta["input_sha256"] = shared.sha256(graph)
        queries = [f"1,{nodes}", f"{width},{nodes - width + 1}"]
        # Verified by independent reverse Dijkstra searches using heapq.
        distances = "3073\n3974\n" if args.smoke else "120876\n122473\n"
        for name, pairs, expected in (
            ("roads_load", [], f"{nodes} {arcs}\n"),
            ("roads", queries, distances),
        ):
            yield (
                measure(
                    commands,
                    (name, nodes, len(pairs)),
                    args.samples,
                    expected=expected,
                    argv=[graph, *pairs],
                )
                | meta
            )

        if args.codon:
            # The original terrain benchmark has no Rust implementation.
            commands, meta = build(
                "terrain", shared.SOURCE, ROOT / "benchmarks/validate.py"
            )
            meta["validation"] = shared.validate(commands["imre"][0], sys.executable)
            for width in (8,) if args.smoke else (32, 128, 256):
                stdin = shared.input_text(width, 3, 42).encode("ascii")
                expected = shared.run(commands["cpython"], stdin, timeout=120)["stdout"]
                yield (
                    measure(
                        commands,
                        ("route_planner", width, 3),
                        args.samples,
                        stdin,
                        expected=expected,
                    )
                    | meta
                    | {"input_sha256": sha256(stdin).hexdigest()}
                )

            yield from planners(args, build, measure, shared)
            yield from storage(args, build, measure)

        commands, meta = build("source-search", APPS / "search.py", APPS / "search.rs")
        manifest = work / "manifest"
        ruff, count, digest, expected = ruff_sources(manifest, args.smoke)
        meta["input_sha256"] = digest
        with chdir(ruff):
            row = measure(
                commands,
                ("source_search", count, 1),
                args.samples,
                expected=expected,
                argv=[manifest],
            )
        yield row | meta


def storage(args, build, measure):
    """Include the three unchanged storage probes at layout_profile's sizes."""
    commands, meta = build("storage", ROOT / "benchmarks/fixtures/layout_storage.py")
    for size in (32,) if args.smoke else (1000, 10000):
        total = size * (size - 1) // 2
        even = (size + 1) // 2
        for mode, (name, expected) in enumerate(
            (
                ("optionals", 2 * total),
                ("records", 2 * total + even + 5 * size),
                ("sequences", total + even + 9 * size),
            )
        ):
            stdin = f"{mode}\n{size}\n".encode("ascii")
            yield (
                measure(
                    commands,
                    ("storage_" + name, size, 1),
                    args.samples,
                    stdin,
                    expected=f"{expected}\n",
                )
                | meta
                | {"input_sha256": sha256(stdin).hexdigest()}
            )


def planners(args, build, measure, shared):
    """Run the existing deterministic planner workloads and independent oracles."""
    suites = ROOT / "benchmarks"

    def package(name, app, *harnesses):
        commands, meta = build(
            name,
            app.ENTRY,
            *harnesses,
            *app.package_sources(),
            root=app.PACKAGE_ROOT,
        )
        commands["cpython"] = app.python_command(sys.executable)
        return commands, meta

    def run(name, size, text, expected, seed, *, check_errors=False):
        stdin = text.encode()
        details = meta | {"input_sha256": sha256(stdin).hexdigest(), "seed": seed}
        case = name, size, 1
        if check_errors:
            # Error rendering is observable. Only compare a mixed batch if
            # both compilers reproduce the recovered errors byte for byte.
            for engine in ("cpython", "imre", "codon"):
                actual = shared.run(commands[engine], stdin, timeout=120)["stdout"]
                if actual == expected:
                    continue
                if engine != "codon":
                    raise ValueError(f"{name} {engine} disagrees with the batch oracle")
                print(f"{name} {size} Codon output mismatch", flush=True)
                return details | {
                    "kernel": name,
                    "size": size,
                    "excluded": "Codon output mismatch",
                    "expected_sha256": sha256(expected.encode()).hexdigest(),
                    "actual_sha256": sha256(actual.encode()).hexdigest(),
                }
        return measure(commands, case, args.samples, stdin, expected=expected) | details

    validator = suites / "dependency_validate.py"
    dep = SimpleNamespace(**runpy.run_path(str(validator)))
    commands, meta = package("dependency", dep, validator)
    sizes = (32,) if args.smoke else (128, 512, 2048, 8192)
    for shape in ("layered", "wide"):
        for size in sizes:
            if args.planner and size == sizes[-1] and shape == "layered":
                continue  # The prebuilt --planner pair covers this input.
            tasks = dep.make_workload(size, 42, shape)
            lookup = tasks[size // 2].name
            yield run(
                "dependency_" + shape,
                size,
                dep.input_text(tasks, lookup),
                dep.expected_output(tasks, lookup),
                42,
            )

    harnesses = [
        suites / f"{kind}_{action}.py"
        for kind in ("batch", "incremental")
        for action in ("benchmark", "validate")
    ]
    suite = SimpleNamespace(**runpy.run_path(str(harnesses[0])))
    seed = 20261017
    inc = suite.incremental
    commands, meta = package("incremental", inc, *harnesses[2:])
    inputs = []
    for shape, size, changes in suite.existing.DEFAULT_WORKLOADS:
        if args.smoke:
            size = 48
        case = inc.make_workload(size, seed, shape, changes)
        text = inc.input_text(case.tasks, case.changes)
        expected = inc.oracle(case.tasks, case.changes)["output"]
        label = f"{shape}_{changes}"
        inputs.append((label, size, text))
        yield run("incremental_" + label, size, text, expected, seed)

    commands, meta = package("batch", suite.validator, *harnesses)
    mismatches = []
    for label, size, text in inputs:
        for mixed in (False, True):
            job = suite.batch_workload({"label": label, "input": text}, mixed, 2)
            row = run(
                "batch_" + job["label"],
                size,
                job["input"],
                job["expected_stdout"],
                seed,
                check_errors=mixed,
            )
            yield row
            if "excluded" in row:
                mismatches.append((size, job))

    if not mismatches:
        return
    # Retain each original mismatch above. Only the extra Codon build
    # changes. Never normalize stdout or change the oracle.
    app = suite.validator
    with tempfile.TemporaryDirectory() as tmp:
        library = Path(tmp)
        source = stage_package(
            library, app.PACKAGE_ROOT, app.ENTRY, app.package_sources()
        )
        parser = source.with_name("parse.codon")
        parser.write_text(explicit_errors(parser.read_text()))
        binary = library / "batch-explicit"
        subprocess.run(
            [args.codon, "build", *args.codon_flags, source, "-o", binary],
            env={**os.environ, "CODON_PATH": str(library)},
            check=True,
        )
        commands = commands | {"codon": [binary]}
        meta = meta | {
            "binaries": meta["binaries"] | {"codon": shared.sha256(binary)},
            "codon_explicit_assertions_sha256": shared.sha256(parser),
        }
        for size, job in mismatches:
            yield run(
                "batch_explicit_" + job["label"],
                size,
                job["input"],
                job["expected_stdout"],
                seed,
                check_errors=True,
            )
