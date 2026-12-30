"""Compare published memory reports and repeated decoding with native Codon."""

import argparse
import gzip
import json
import os
import shlex
import subprocess
import sys
import tempfile
from pathlib import Path
from types import SimpleNamespace

import benchmark as shared
import memory_benchmark as reports
import memory_process_benchmark as processes
from codon_native import build as native

HERE = Path(__file__).resolve().parent
PACKAGE = reports.validator.PACKAGE
NATIVE = HERE / "codon_native"
NAMES = ("memory-port", "memory-port-compute")
RUNNER = "memory-port-run"
FLAGS = ["-release", "-numerics=py"]


def replace(source, before, after, count=1):
    if source.count(before) != count:
        raise ValueError(f"unexpected memory adapter site {before!r}")
    return source.replace(before, after)


def shared_sources():
    """Use the same native records, sorting and platform adapter as the tool suite."""
    generated = {}
    for name in native.FILES["memory_report"]:
        source = (PACKAGE / name).read_text()
        code, _ = native.adapt(source, "memory_report/" + name)
        generated["memory_report/" + Path(name).stem + ".codon"] = code
    for adapter, target in (
        ("sort", "codon_sort"),
        ("live_tempfile", "tempfile"),
        ("live_platform", "codon_platform"),
    ):
        generated[target + ".codon"] = (NATIVE / (adapter + ".py")).read_text()
    generated["memory_report/publish.codon"] = (PACKAGE / "publish.py").read_text()

    # Both input paths use exactly the same native record constructor.
    model = (NATIVE / "memory_model.py").read_text()
    generated["memory_report/model.codon"] = replace(
        model,
        "    return MemoryReport(",
        "    return from_json(data)\n\n\ndef from_json(data: json.JSON) -> MemoryReport:\n    return MemoryReport(",
    )
    return generated


def sources():
    generated = shared_sources()
    entry = (NATIVE / "memory_compare.py").read_text()
    entry = replace(
        entry,
        'len(argv) != 6 or argv[1] != "compare"',
        'len(argv) != 7 or "--output" not in argv',
    )
    entry = replace(entry, "argv[2::2], argv[3::2]", "argv[1::2], argv[2::2]")
    entry = replace(
        entry,
        "print(render_summary(projects))",
        'write_report(Path(flags["--output"]), render_summary(projects))',
    )
    generated[NAMES[0] + ".py"] = (
        "from memory_report.publish import write_report\n" + entry
    )

    compute = (PACKAGE / "compute.py").read_text()
    compute = replace(
        compute,
        "from imre.json import decode",
        "import json\nfrom .model import from_json",
    )
    compute = replace(
        compute, "decode(text, MemoryReport)", "from_json(json.loads(text))", 2
    )
    generated["memory_report/compute.codon"] = compute
    generated[NAMES[1] + ".py"] = "import memory_report.compute\n"
    return generated


def fingerprints(generated):
    return {name: native.digest(code.encode()) for name, code in generated.items()}


def process_sources():
    """Compile the prepared-project workflow against the live platform."""
    generated = shared_sources()
    entry, _ = native.adapt((PACKAGE / "run.py").read_text(), "memory_report/run.py")
    entry = replace(
        entry,
        "from imre.json import decode",
        "import json\nfrom .model import from_json",
    )
    entry = replace(
        entry,
        "decode(result.stdout, MemoryReport)",
        "from_json(json.loads(result.stdout))",
    )
    entry = replace(
        entry, "decode(manifest_text, PreparedProjects)", "_projects(manifest_text)"
    )
    entry += """

def _projects(text: str) -> PreparedProjects:
    projects: list[PreparedProject] = []
    for project in json.loads(text)["projects"].values():
        projects.append(PreparedProject(
            project["name"].as_str(), project["cwd"].as_str(),
            [arg.as_str() for arg in project["argv"].values()]))
    return PreparedProjects(projects)
"""
    generated["memory_report/run.codon"] = entry
    platform = (NATIVE / "live_subprocess.py").read_text()
    platform = replace(
        platform,
        "    stderr: str",
        """    stderr: str

    def check_returncode(self):
        if self.returncode:
            raise CalledProcessError("child failed: " + str(self.returncode))""",
    )
    # This platform requires a finite child limit. The outer command limit
    # applies to every engine and expires first.
    generated["subprocess.codon"] = replace(
        platform, "timeout: float)", "timeout: float = 3600.0)"
    )
    generated[RUNNER + ".py"] = """from sys import argv
from pathlib import Path
from memory_report.run import run_prepared
from memory_report.render import render_summary
from memory_report.publish import write_report

if argv[1] != "run" or len(argv) not in (10, 12):
    raise ValueError("expected prepared projects and a report path")
flags = dict(zip(argv[2::2], argv[3::2]))
projects = run_prepared(Path(flags["--projects"]), flags["--old-ty"],
                        flags["--new-ty"], flags.get("--capture-dir"))
write_report(Path(flags["--output"]), render_summary(projects))
"""
    return generated


def build(args):
    root = args.codon
    source = root / "source"
    generated = process_sources() if args.process else sources()
    source.mkdir(parents=True)
    for name, code in generated.items():
        path = source / name
        path.parent.mkdir(exist_ok=True)
        path.write_text(code)
    library = args.platform_library.resolve(strict=True)
    compiler = args.compiler.resolve(strict=True)
    files = [
        compiler,
        library,
        *(compiler.parent.parent / "lib/codon").glob("libcodon*.so"),
    ]
    record = {
        "generated": fingerprints(generated),
        "commands": [],
        "sha256": {str(path): shared.sha256(path) for path in files},
        "binaries": {},
    }
    for name in (RUNNER,) if args.process else NAMES:
        binary = root / name
        command = [
            str(compiler),
            "build",
            *FLAGS,
            "-exe",
            "-o",
            str(binary),
            str(source / (name + ".py")),
            "--linker-flags",
            shlex.join([str(library), "-Wl,-rpath," + str(library.parent)]),
        ]
        print("Building", name, flush=True)
        subprocess.run(
            command,
            cwd=source,
            env={**os.environ, "CODON_PATH": str(source)},
            check=True,
        )
        record["commands"].append(command)
        record["binaries"][name] = shared.sha256(binary)
    (root / "build.json").write_text(json.dumps(record, indent=2) + "\n")


def workloads():
    validator = reports.validator
    empty = validator.case("empty-control", validator.report(), validator.report())
    yield reports.describe(empty, 0, "empty-schema-valid-reports"), empty, False
    for info, value in reports.workloads([32, 256], [(256, 1), (4, 64)]):
        yield info, value, False
        if info.get("mode") == "full":
            for rounds in (0, 8):
                compute = validator.compute_case(value, rounds)
                description = {
                    **info,
                    "rounds": rounds,
                    "label": compute.label,
                    "arguments": list(compute.arguments),
                }
                if not rounds:
                    description["expected_markdown_sha256"] = validator.digest(b"")
                    description["expected_markdown_bytes"] = 0
                yield description, compute, True


def result(info, measured):
    engines = measured["gates"]
    # measure checks the full output and tree after every invocation.
    # Keep the hashes once and the original order and duration for every sample.
    return {
        **info,
        "controls": {
            name: {
                "command": gate["command"],
                "returncode": gate["returncode"],
                "stdout": native.digest(gate["stdout"].encode()),
                "stderr": native.digest(gate["stderr"].encode()),
                "files": gate["files"],
                "directories": gate["directories"],
                "symlinks": gate.get("symlinks", {}),
            }
            for name, gate in engines.items()
        },
        "orders": [row["order"] for row in measured["samples"]],
        "samples_ns": {
            name: [row[name]["elapsed_ns"] for row in measured["samples"]]
            for name in engines
        },
    }


def verify_build(directory, generated, names):
    build_record = json.loads((directory / "build.json").read_text())
    if build_record["generated"] != fingerprints(generated):
        raise ValueError("rebuild the Codon memory entry points after source changes")
    for name in names:
        if shared.sha256(directory / name) != build_record["binaries"][name]:
            raise ValueError(f"changed Codon binary {name}")
    for path, expected in build_record["sha256"].items():
        if shared.sha256(Path(path)) != expected:
            raise ValueError(f"changed build dependency {path}")
    return build_record


def engine_commands(args, compute=False, process=False):
    name = NAMES[int(compute)]
    python = (
        reports.validator.compute_python_command
        if compute
        else reports.validator.python_command
    )
    codon = args.process_runner / RUNNER if process else args.codon / name
    return {
        "imre": [str(args.imre / name)],
        "codon": [str(codon)],
        "port": python(sys.executable),
    }


def cases_for(args, report, paths, provenance):
    if not args.process_runner:
        for info, value, compute in workloads():
            yield info, value, compute, False
        return

    with tempfile.TemporaryDirectory(prefix="imre-memory-projects-") as temp:
        options = SimpleNamespace(
            artifact_dir=Path(temp),
            process_layouts=[(64, 1), (2, 32)],
            compute_rounds=8,
            timeout=args.timeout,
        )
        directory, real, captures, jobs = processes.materialize_workloads(
            options, paths, provenance
        )
        report["captures"] = captures
        witness = processes.validate_real_captures(
            directory, real[1], engine_commands(args, process=True), paths, args.timeout
        )
        report["validation"] = json.loads(Path(witness["record"]).read_text())

        def snapshot():
            return {
                str(path.relative_to(directory)): shared.sha256(path)
                if path.is_file()
                else None
                for path in sorted(directory.rglob("*"))
            }

        report["inputs"] = snapshot()
        for job in jobs:
            process = not job["compute"] and not job["filesystem"]
            yield job["description"], processes.load_case(job), job["compute"], process
        if snapshot() != report["inputs"]:
            raise ValueError("changed prepared projects or captures during the run")


def compare(args):
    args.imre = args.imre.resolve(strict=True)
    build_record = verify_build(args.codon, sources(), NAMES)
    binaries = [
        directory / name for directory in (args.imre, args.codon) for name in NAMES
    ]
    files = [
        *binaries,
        Path(__file__),
        Path(reports.__file__),
        HERE / "memory_validate.py",
        HERE / "memory_process.py",
        Path(processes.__file__),
        Path(sys.executable),
        *PACKAGE.glob("*.py"),
        *(PACKAGE / "sample").glob("*.json"),
    ]
    paths = {}
    provenance = None
    cases = {}
    report = {
        "cpu": shared.pin_cpu(args.cpu),
        "build": build_record,
        "samples": args.samples,
        "warmups": args.warmups,
        "cases": cases,
        "complete": False,
    }
    if args.process_runner:
        args.process_runner = args.process_runner.resolve(strict=True)
        report["process_build"] = verify_build(
            args.process_runner, process_sources(), [RUNNER]
        )
        paths = {
            "python": Path(sys.executable),
            "producer": args.producer.resolve(strict=True),
        }
        provenance = processes.pinned_projects(args, paths)
        files.extend([args.process_runner / RUNNER, *paths.values()])
    report["sha256"] = {str(path): shared.sha256(path) for path in files}
    args.output.parent.mkdir(parents=True, exist_ok=True)
    for info, value, compute, process in cases_for(args, report, paths, provenance):
        commands = engine_commands(args, compute, process)
        with tempfile.TemporaryDirectory() as temp:
            measured = reports.measure(
                info,
                value,
                commands,
                Path(temp),
                args,
                compute=compute,
                prepared_process=process,
                environment_override=processes.process_api.environment()
                if args.process_runner
                else None,
            )
        if value.label in cases:
            raise ValueError(f"duplicate workload {value.label}")
        cases[value.label] = result(info, measured)
        print(
            value.label,
            {
                engine: row["median_seconds"]
                for engine, row in measured["summary"].items()
            },
            flush=True,
        )
        with gzip.open(args.output, "wt") as stream:
            json.dump(report, stream)
    if report["sha256"] != {str(path): shared.sha256(path) for path in files}:
        raise ValueError("changed input during the run")
    report["complete"] = True
    with gzip.open(args.output, "wt") as stream:
        json.dump(report, stream)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    compile_parser = sub.add_parser("build")
    compile_parser.add_argument("--compiler", type=Path, required=True)
    compile_parser.add_argument("--platform-library", type=Path, required=True)
    compile_parser.add_argument(
        "--process", action="store_true", help="build the prepared-project entry point"
    )
    compare_parser = sub.add_parser("compare")
    compare_parser.add_argument("--imre", type=Path, required=True)
    process_options = (
        "--process-runner",
        "--producer",
        "--old-ty",
        "--new-ty",
        "--ruff-source",
    )
    for flag in process_options:
        compare_parser.add_argument(flag, type=Path)
    compare_parser.add_argument("--output", type=Path, required=True)
    compare_parser.add_argument("--cpu", type=int)
    compare_parser.add_argument("--timeout", type=shared.positive_float, default=600)
    compare_parser.add_argument("--samples", type=shared.positive_int, default=12)
    compare_parser.add_argument("--warmups", type=shared.positive_int, default=2)
    for child in (compile_parser, compare_parser):
        child.add_argument("--codon", type=Path, required=True)
    args = parser.parse_args()
    os.environ.pop("CODON_PATH", None)
    os.environ["CODON_PYTHON"] = "/nonexistent/imre-native-codon-libpython.so"
    args.codon = args.codon.resolve()
    if args.action == "build":
        build(args)
    else:
        given = [getattr(args, flag[2:].replace("-", "_")) for flag in process_options]
        if any(given) and not all(given):
            parser.error(
                "the process comparison requires " + ", ".join(process_options)
            )
        if args.output.exists() or args.samples % 6:
            parser.error("use a new output and a positive multiple of six samples")
        compare(args)


if __name__ == "__main__":
    main()
