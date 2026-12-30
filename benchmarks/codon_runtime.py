"""Run the runtime suite and its larger component workloads with native Codon."""

import argparse
import base64
import difflib
import json
import os
import platform
import re
import subprocess
import sys
import tempfile
from datetime import UTC, datetime
from pathlib import Path
from statistics import median

sys.path.insert(0, str(Path(__file__).resolve().parent))

import runtime_suite as suite
from codon_native import build

sha256 = suite.benchmark.sha256
REPORT = "conformance_report"
ENGINES = ("codon", "cpython", "imre")
FILE_PROGRAMS = {
    "manifest_planner": ("__main__.py", None),
    "record_pipeline": ("__main__.py", None),
}


def adapt(package: str, file: str, source: str) -> str:
    """Adapt valid-input CLIs only. Save the exact patches with the binaries."""
    if package == "manifest_planner":
        # File._ensure_open in this Codon revision tests _state._fp.
        return (
            source.replace("from typing import TextIO\n", "")
            .replace("report: TextIO", "report")
            .replace("assert manifest.closed", "assert not manifest._state._fp")
            .replace("assert report.closed", "assert not report._state._fp")
        )
    if package == "record_pipeline":
        # Codon's dispatch needs the same concrete bound method in both
        # branches. A zero fee preserves the gross integer amount.
        return (
            re.sub(
                r"(?: ->|:) Callable\[\[(?:Record|int)\], (?:bool|int)\]", "", source
            )
            .replace("from typing import Callable\n", "")
            .replace("return gross_amount\n", "return FeePolicy(0).apply\n")
            .replace("filter(None, map(", "filter(lambda amount: amount != 0, map(")
        )
    if file == "driver.py":
        # Codon lacks the CPython cause/context attributes in the error printer.
        start = source.index("    except ", source.index("def main()"))
        end = source.index("    else:\n        with open", start)
        handler = source[start : source.index("\n", start)]
        if package == "base45_codec":
            # Codon expects a type at each except clause. These runs only
            # exercise the successful path, so propagate any failure.
            handler = "    except Exception:"
        return source[:start] + handler + "\n        raise\n" + source[end:]
    if (package, file) == ("inventory_reconciliation", "render.py"):
        return source.replace("from typing import TextIO\n", "").replace(
            "output: TextIO", "output"
        )
    if package == "telemetry_comparison" and file in ("load.py", "compare.py"):
        # align() validates both complete lists before any short-circuit query.
        code = source.replace(", strict=True", "")
        if file == "load.py":
            loop = "    for expected, actual in zip(reference, observed):"
            if code.count(loop) != 1:
                raise ValueError("telemetry alignment changed")
            code = code.replace(
                loop,
                "    if len(reference) != len(observed):\n"
                '        raise ValueError("traces: different lengths")\n' + loop,
            )
        return code
    if (package, file) == ("base45_codec", "base45/__init__.py"):
        source = source.replace(
            "    except (ValueError, KeyError, AttributeError) as exc:\n"
            '        raise ValueError("Invalid base45 string") from exc',
            "\n".join(
                f'    except {kind}:\n        raise ValueError("Invalid base45 string")'
                for kind in ("ValueError", "KeyError", "AttributeError")
            ),
        )
        # bytes(list[int]) is missing. Preserve the element checks and copy.
        return source.replace(
            "        return bytes(res)",
            """        raw = Ptr[u8](len(res))
        for i, element in enumerate(res):
            if not 0 <= element <= 255:
                raise ValueError("bytes must be in range(0, 256)")
            raw[i] = u8(element)
        return bytes(raw, len(res))""",
        )
    return source


def wide_quantities(file, code):
    """Use Codon's fixed-width integers for the 81-digit inventory fixture.

    Quantities and their sums are below 2**271 on this input. Counts,
    positions and dictionary ordering use the original representation.
    """
    if file == "load.py":
        return (
            code.replace("tuple[str, int]", "tuple[str, Int[288]]")
            .replace("if quantity < 0:", "if quantity < Int[288](0):")
            .replace(
                "        return sku, self.number(token=quantity)",
                """        try:
            return sku, Int[288](quantity)
        except ValueError:
            raise ValueError(self.label + ": invalid integer")""",
            )
        )
    if file == "model.py":
        return re.sub(
            r"\b(quantity|filled|shortage): int", r"\1: Int[288]", code
        ).replace("dict[str, int]", "dict[str, Int[288]]")
    if file == "reconcile.py":
        return (
            code.replace("dict[str, int]", "dict[str, Int[288]]")
            .replace("quantity > 0", "quantity > Int[288](0)")
            .replace("sku: 0 for", "sku: Int[288](0) for")
            .replace(")) or 0", ")) or Int[288](0)")
        )
    if file == "render.py":
        return code.replace("tuple[str, int]", "tuple[str, Int[288]]").replace(
            "shortage_total = 0", "shortage_total = Int[288](0)"
        )
    return code


def programs_for(args):
    if args.wide_inventory:
        name = "inventory_reconciliation"
        return {name: suite.PROGRAMS[name]}
    return FILE_PROGRAMS if args.files else suite.PROGRAMS


def prepare(args):
    compiler = args.codon.resolve(strict=True)
    if sha256(compiler) != build.CI_COMPILER:
        raise ValueError(
            f"use the official Linux CI executable for {build.CI_REVISION}"
        )
    for name, expected in build.CI_LIBRARIES.items():
        if sha256(compiler.parent.parent / "lib/codon" / name) != expected:
            raise ValueError(f"unexpected Codon library {name}")
    dest = args.output.resolve()
    dest.mkdir(parents=True, exist_ok=False)
    record = {
        "codon": build.CI_REVISION,
        "compiler": build.CI_COMPILER,
        "libraries": build.CI_LIBRARIES,
        "wide_inventory": args.wide_inventory,
        "files": {},
        "commands": {},
        "binaries": {},
    }
    programs = programs_for(args)
    for name, (entry, _) in programs.items():
        if name == REPORT:
            # Reuse the existing native platform adapter and its build record.
            (dest / name).symlink_to(args.codon_report.resolve(strict=True))
        else:
            print("Staging", name, flush=True)
            root = suite.EXAMPLES / name
            path = dest / "src" / name
            files = sorted(p for p in root.glob("*.py") if p.name != "checks.py")
            if name == "base45_codec":
                files.append(root / "base45/__init__.py")
            if name == "manifest_planner":
                for dep in ("incremental_planner", "batch_planner"):
                    files.extend(sorted((suite.EXAMPLES / dep).glob("*.py")))
            for file in files:
                relative = file.relative_to(suite.EXAMPLES).as_posix()
                target = dest / "src" / relative
                if name == "manifest_planner":
                    target = target.with_suffix(".codon")
                target.parent.mkdir(parents=True, exist_ok=True)
                source = file.read_text()
                code = adapt(*relative.split("/", 1), source)
                if args.wide_inventory:
                    code = wide_quantities(file.name, code)
                target.write_text(code)
                record["files"][relative] = {
                    "original": sha256(file),
                    "adapted": sha256(target),
                    "diff": "".join(
                        difflib.unified_diff(
                            source.splitlines(True),
                            code.splitlines(True),
                            fromfile=relative,
                            tofile=relative,
                        )
                    ),
                }
            cmd = [
                compiler,
                "build",
                "-release",
                "-numerics=py",
                (path / entry).with_suffix(".codon")
                if name == "manifest_planner"
                else path / entry,
                "-o",
                dest / name,
            ]
            record["commands"][name] = list(map(str, cmd))
            subprocess.run(
                cmd,
                env={
                    **os.environ,
                    "CODON_PATH": str(
                        path.parent if name == "manifest_planner" else path
                    ),
                    "CODON_PYTHON": "/nonexistent/imre-native-codon-libpython.so",
                },
                check=True,
            )
        record["binaries"][name] = sha256(dest / name)
    (dest / "build.json").write_text(json.dumps(record, indent=2) + "\n")


def file_workloads(work):
    """Reuse both independent validators, including the complete file inventory."""
    import manifest_benchmark as manifest
    import record_benchmark as records

    def materialize(program, validator, row, size):
        case = validator.case_from_record(row["case"])
        expected = validator.oracle(case)
        directory = work / case.label
        directory.mkdir()
        validator.materialize(case, directory)
        report = "reports/plan.txt" if program == "manifest_planner" else "report.txt"

        def validate(process):
            validator.check_result(case, expected, process, directory)

        return suite.Case(
            case.label,
            size,
            program,
            directory,
            case.arguments,
            expected["stdout"].encode(),
            expected["files"][report],
            report,
            validate,
        )

    for row in records.workloads([32, 4096], 2**20):
        yield materialize(
            "record_pipeline",
            records.validator,
            row,
            f"{row['repetitions']} x {row['records']} records",
        )
    for shape, size, changes in manifest.existing.DEFAULT_WORKLOADS:
        if changes != "all":
            continue
        planner = manifest.incremental
        case = planner.make_workload(size, 20261017, shape, changes)
        seed = {
            "label": f"{shape}-{changes}",
            "input": planner.input_text(case.tasks, case.changes),
        }
        for mixed in (False, True):
            row = manifest.manifest_workload(seed, mixed, 2)
            yield materialize(
                "manifest_planner",
                manifest.validator,
                row,
                f"{row['requests']} requests, {size} tasks",
            )


def components(work, wide_only=False):
    """Use each package's own corpus, default sizes and inner repetition counts."""
    inv = suite.inventory_benchmark
    for item in inv.corpus():
        if wide_only and item.label != "boundary-128":
            continue
        directory = work / item.label
        directory.mkdir()
        inv.validator.materialize(item, directory)
        expected = inv.validator.oracle(item)
        yield suite.Case(
            item.label,
            item.label,
            "inventory_reconciliation",
            directory,
            item.arguments,
            expected["stdout"].encode(),
            expected["files"]["report.txt"],
        )

    if wide_only:
        return
    base, luhn = suite.base45_benchmark, suite.luhn_benchmark
    codec, _ = base.validator.load_upstream_tests()
    checksum, _ = luhn.validator.load_upstream()
    for package, rows, validator, implementation in [
        ("base45_codec", base.workloads(codec, 2**21), base.validator, codec),
        (
            "luhn_checksum",
            luhn.workloads(checksum, [16, 256, 4096], 2**24, luhn.validator.OPERATIONS),
            luhn.validator,
            checksum,
        ),
    ]:
        for row in rows:
            directory = work / package / row["label"]
            directory.mkdir(parents=True)
            payload = base64.b64decode(row["input_base64"], validate=True)
            (directory / "input.bin").write_bytes(payload)
            op, reps = row["operation"], row["repetitions"]
            expected = validator.oracle(implementation, op, payload, reps)
            yield suite.Case(
                row["label"],
                f"{reps} x {len(payload)} input bytes",
                package,
                directory,
                [op, "input.bin", "report.txt", str(reps)],
                expected["stdout"].encode(),
                expected["output"],
            )

    trace = suite.telemetry_benchmark
    for row in trace.workloads([16, 256, 4096], 2**20, trace.SCENARIOS):
        case = trace.validator.case_from_record(row["case"])
        directory = work / case.label
        directory.mkdir()
        trace.validator.materialize(case, directory)
        expected = trace.validator.oracle(case)
        yield suite.Case(
            case.label,
            f"{row['repetitions']} repetitions",
            "telemetry_comparison",
            directory,
            case.arguments,
            expected["stdout"].encode(),
            expected["files"]["report.txt"],
        )


def compare(args, work):
    codon = args.codon.resolve(strict=True)
    imre = args.imre.resolve(strict=True)
    record = json.loads((codon / "build.json").read_text())
    if record["codon"] != build.CI_REVISION:
        raise ValueError("wrong Codon revision")
    if record.get("wide_inventory", False) != args.wide_inventory:
        raise ValueError("inventory width differs from the selected build")
    for path, info in record["files"].items():
        if sha256(suite.EXAMPLES / path) != info["original"]:
            raise ValueError(f"changed source: {path}")
    commands, hashes = {}, {}
    programs = programs_for(args)
    for name, (entry, _) in programs.items():
        python = (
            ["-m", name] if entry == "__main__.py" else [suite.EXAMPLES / name / entry]
        )
        commands[name] = {
            "cpython": [sys.executable, "-s", *python],
            "imre": [imre / name],
            "codon": [codon / name],
        }
        hashes[name] = {k: sha256(Path(v[0])) for k, v in commands[name].items()}
        if hashes[name]["codon"] != record["binaries"][name]:
            raise ValueError(f"changed binary: {name}")
    env = {
        "PATH": os.defpath,
        "LANG": "C.UTF-8",
        "HOME": str(work),
        "PYTHONPATH": os.pathsep.join(
            map(str, (suite.EXAMPLES, suite.ROOT / "stdlib"))
        ),
        "PYTHONHASHSEED": "0",
        "PYTHON_JIT": "0",
        "PYTHONDONTWRITEBYTECODE": "1",
        "CODON_PYTHON": "/nonexistent/imre-native-codon-libpython.so",
        "OMP_NUM_THREADS": "1",
    }
    result = {
        "started": datetime.now(UTC).isoformat(),
        "revision": subprocess.check_output(
            ["git", "rev-parse", "HEAD"], cwd=suite.ROOT, text=True
        ).strip(),
        "dirty": bool(
            subprocess.check_output(["git", "status", "--porcelain"], cwd=suite.ROOT)
        ),
        "platform": platform.platform(),
        "cpu": suite.benchmark.pin_cpu(args.cpu),
        "python": sys.version,
        "sha256": hashes,
        "adapters": record,
        "component_workloads": args.components,
        "file_workloads": args.files,
        "wide_inventory": args.wide_inventory,
        "samples": args.samples,
        "cases": [],
        "complete": False,
    }
    cases = (
        file_workloads(work)
        if args.files
        else components(work, args.wide_inventory)
        if args.components or args.wide_inventory
        else suite.fixtures(work)
    )
    for case in cases:
        print(case.name, end=" ", flush=True)
        binaries = commands[case.package]
        # Check the oracle and both natives separately before timing. A compiler
        # failure, crash or output difference cannot be a comparison.
        failed = {}
        for engine in ENGINES:
            try:
                suite.measure(
                    case,
                    binaries,
                    env,
                    engines=(engine,),
                    warmups=0,
                    rounds=1,
                    timeout=args.timeout,
                )
            except (
                AssertionError,
                ValueError,
                RuntimeError,
                FileNotFoundError,
                subprocess.TimeoutExpired,
            ) as err:
                failed[engine] = str(err)
        if failed:
            print("failed", failed, flush=True)
            result["cases"].append(
                {"name": case.name, "package": case.package, "errors": failed}
            )
        else:
            engines = ("codon", "imre") if args.components or args.files else ENGINES
            values = suite.measure(
                case,
                binaries,
                env,
                engines=engines,
                rounds=args.samples,
                timeout=args.timeout,
            )
            values["orders"] = [list(row) for row in values["samples_ns"]]
            result["cases"].append(values)
            print(
                " ".join(
                    f"{k} {median(s[k] for s in values['samples_ns']) / 1e6:.3f} ms"
                    for k in engines
                ),
                flush=True,
            )
        args.output.write_text(json.dumps(result, indent=2) + "\n")
    result["complete"] = True
    args.output.write_text(json.dumps(result, indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_subparsers(dest="action", required=True)
    builder = action.add_parser(
        "prepare", help="build the Codon CLIs into a fresh directory"
    )
    builder.add_argument("--codon", type=Path, required=True, help="pinned CI compiler")
    group = builder.add_mutually_exclusive_group(required=True)
    group.add_argument(
        "--wide-inventory",
        action="store_true",
        help="build the Int[288] inventory port",
    )
    group.add_argument(
        "--files", action="store_true", help="manifest and record pipeline"
    )
    group.add_argument(
        "--codon-report",
        type=Path,
        help="conformance_report from codon_native/build.py --codon-ci",
    )
    builder.add_argument("--output", type=Path, required=True)
    run = action.add_parser(
        "compare", help="check outputs and time prebuilt applications"
    )
    run.add_argument("--codon", type=Path, required=True, help="prepared directory")
    run.add_argument(
        "--imre",
        type=Path,
        required=True,
        help="Imre binaries named after each package",
    )
    run.add_argument("--cpu", type=int, required=True)
    run.add_argument("--output", type=Path, required=True)
    run.add_argument("--samples", type=int, default=suite.ROUNDS)
    run.add_argument("--timeout", type=int, default=1200, help="seconds per command")
    group = run.add_mutually_exclusive_group()
    group.add_argument(
        "--wide-inventory",
        action="store_true",
        help="run the large inventory control with Int[288]",
    )
    group.add_argument(
        "--files", action="store_true", help="manifest and record pipeline"
    )
    group.add_argument(
        "--components",
        action="store_true",
        help="all four individual benchmark matrices",
    )
    args = parser.parse_args()
    if args.action == "prepare":
        prepare(args)
        return
    if (
        sys.flags.optimize
        or sys.implementation.name != "cpython"
        or sys.version_info < (3, 14)
    ):
        parser.error("use CPython 3.14+ with assertions enabled")
    cycle = 2 if args.components or args.files else 6
    if args.timeout < 1:
        parser.error("the timeout must be positive")
    if args.samples < cycle or args.samples % cycle:
        parser.error(f"use a positive multiple of {cycle} samples")
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.touch(exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="imre-codon-runtime-") as tmp:
        compare(args, Path(tmp))


if __name__ == "__main__":
    main()
