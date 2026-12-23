"""Check a fixed set of native standard library programs against CPython."""

import argparse
import gzip
import importlib
import inspect
import json
import math
import platform
import re
import subprocess
import sys
import tempfile
import textwrap
import tomllib
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

HERE = Path(__file__).resolve().parent
REFUSALS = HERE / "refusals.txt"


def programs():
    for name in sorted(sys.stdlib_module_names):
        if not name.startswith("_"):
            yield f"imports/{name}", f"import {name}\n"

    calls = tomllib.loads((HERE / "calls.toml").read_text())
    for module, forms in calls.items():
        library = importlib.import_module(module)
        public = {
            name
            for name in getattr(library, "__all__", dir(library))
            if not name.startswith("_")
            and callable(getattr(library, name))
            and (module == "itertools" or not inspect.isclass(getattr(library, name)))
        }
        if public != forms.keys():
            raise ValueError(
                f"Callable inventory changed in {module}: {public ^ forms.keys()}"
            )
        for name, body in forms.items():
            yield f"calls/{module}.{name}", f"import {module}\n{body.rstrip()}\n"

    examples = tomllib.loads((HERE / "examples.toml").read_text())
    for module, forms in examples.items():
        for name, body in forms.items():
            case = f"{module}.{name}"
            imports = f"import {module}\n"
            body = body.rstrip() + "\n"
            yield f"script/{case}", imports + body
            while body.startswith("import "):
                line, _, body = body.partition("\n")
                imports += line + "\n"
            if case != "functools.lru_cache":  # Already a function.
                body = (
                    "def main() -> None:\n" + textwrap.indent(body, "    ") + "main()\n"
                )
            yield f"function/{case}", imports + body


def run(cmd, path):
    return subprocess.run(cmd, cwd=path, capture_output=True, timeout=60, check=False)


def execute(cmd, path):
    (path / "data.txt").write_text("hello")
    (path / "text.gz").write_bytes(gzip.compress(b"hello"))
    (path / "in.json").write_text('{"a":"yes"}')
    result = run(cmd, path)
    result.check_returncode()
    outputs = {}
    for name in ("copy", "out.json", "output.gz"):
        file = path / name
        if file.exists():
            data = file.read_bytes()
            outputs[name] = gzip.decompress(data) if name.endswith(".gz") else data
            file.unlink()
    return result.stdout, result.stderr, outputs


def matches(case, native, reference):
    if native == reference:
        return True
    if (
        case in ("calls/math.gamma", "calls/math.lgamma")
        and native[1:] == reference[1:]
    ):
        x, y = float(native[0]), float(reference[0])
        return native[0] == f"{x}\n".encode() and math.isclose(x, y, rel_tol=1e-15)
    return False


def compare(args, case, source, path):
    probe = path / "probe.py"
    probe.write_text(source)
    bare = case.startswith("imports/")
    if not bare:
        reference = execute([sys.executable, "-I", probe], path)
    check = run([args.compiler, "check", probe], path)
    if check.returncode:
        error = check.stderr.decode().partition("\n")[0].replace(str(path), ".")
        if check.returncode == 1 and re.match(
            r"^.+\.py:[1-9]\d*:[1-9]\d*: Imre: \S", error
        ):
            return {"status": "refused", "diagnostic": error}
        check.check_returncode()
    if bare:
        return {"status": "accepted"}
    binary = path / "native"
    run(
        [
            args.compiler,
            "build",
            probe,
            "--no-cache",
            "--runtime",
            args.runtime,
            "--clang",
            args.clang,
            "--opt-level",
            "3",
            "-o",
            binary,
        ],
        path,
    ).check_returncode()
    observed = execute([binary], path)
    if not matches(case, observed, reference):
        return {
            "status": "mismatch",
            "native": repr(observed),
            "reference": repr(reference),
        }
    return {"status": "matched"}


def report(cases):
    totals = defaultdict(Counter)
    for case, result in cases.items():
        group, name = case.split("/")
        if group == "calls":
            totals[f"Calls · {name.split('.')[0]}"][result["status"]] += 1
        totals[group][result["status"]] += 1
    bare = totals.pop("imports")
    print("## Native standard library compatibility")
    print(f"\nThe compiler accepted {bare['accepted']} of {bare.total()} bare imports.")
    print(
        "These counts describe specific programs. Each match requires a native run.\n"
    )
    print("| Programs | Matched | Refused | Errors | Total |")
    print("|---|---:|---:|---:|---:|")
    labels = {
        "calls": "Call probes across six modules",
        "script": "Module examples",
        "function": "Function examples",
    }
    for group in sorted(totals):
        row = totals[group]
        errors = row["error"] + row["mismatch"]
        print(
            f"| {labels.get(group, group)} | {row['matched']} | {row['refused']} | {errors} | {row.total()} |"
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, default=Path("target/release/imre"))
    parser.add_argument(
        "--runtime", type=Path, default=Path("target/release/libimre_runtime.a")
    )
    parser.add_argument("--clang", default="clang-18")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--promote",
        action="store_true",
        help="remove newly passing cases from refusals.txt",
    )
    args = parser.parse_args()
    if (
        sys.version_info[:2] != (3, 14)
        or sys.implementation.name != "cpython"
        or sys.platform != "linux"
    ):
        parser.error("this inventory requires Linux CPython 3.14")
    args.compiler = args.compiler.resolve(strict=True)
    args.runtime = args.runtime.resolve(strict=True)
    probes = dict(programs())
    sizes = Counter(case.split("/")[0] for case in probes)
    if sizes != {"imports": 194, "calls": 125, "script": 60, "function": 60}:
        parser.error(f"review the changed inventory {sizes}")
    refusals = set(REFUSALS.read_text().splitlines())
    if unknown := refusals - probes.keys():
        parser.error(f"refusals with no probe: {unknown}")

    def test(case):
        source = probes[case]
        with tempfile.TemporaryDirectory() as work:
            try:
                result = compare(args, case, source, Path(work))
            except subprocess.CalledProcessError as e:
                result = {"status": "error", "diagnostic": f"{e}\n{e.stderr!r}"}
            except (OSError, ValueError, subprocess.TimeoutExpired) as e:
                result = {"status": "error", "diagnostic": str(e)}
        return case, {"source": source, **result}

    with ThreadPoolExecutor(max_workers=args.jobs) as pool:
        cases = dict(pool.map(test, probes))
    artifact = {"python": sys.version, "platform": platform.platform(), "cases": cases}
    args.output.write_text(json.dumps(artifact, indent=2) + "\n")
    report(cases)

    failures = []
    promoted = set()
    for case, result in cases.items():
        if result["status"] in ("matched", "accepted"):
            if case in refusals:
                promoted.add(case)
        elif result["status"] != "refused" or case not in refusals:
            failures.append(case)
            print(case, result, file=sys.stderr)
    if failures:
        raise SystemExit(f"{len(failures)} failures. See {args.output}.")
    if promoted:
        if not args.promote:
            raise SystemExit(
                "Review new passes and rerun with --promote: "
                + ", ".join(sorted(promoted))
            )
        REFUSALS.write_text(
            "".join(case + "\n" for case in sorted(refusals - promoted))
        )


if __name__ == "__main__":
    main()
