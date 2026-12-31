"""Compare separately checked, uncached native programs with CPython 3.14.5."""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys
from time import perf_counter_ns
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parent))
from generalization_cases import WHEELS, cases, heldout, install
from real_cli import STDLIB, verified


def digest(path):
    with path.open("rb") as stream:
        h = sha256()
        while block := stream.read(1048576):
            h.update(block)
        return h.hexdigest()


def command(argv, env, cwd, timeout):
    child = subprocess.run(
        argv, env=env, cwd=cwd, input=b"", capture_output=True, timeout=timeout
    )
    return child.returncode, child.stdout, child.stderr


def execute(argv, env, temp, case):
    with TemporaryDirectory(dir=temp) as d:
        root = Path(d)
        for filename, content in (case.data or {}).items():
            dest = root / filename
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(content)
        code, out, err = command(argv, env, root, 30)
        files = {
            p.relative_to(root).as_posix(): digest(p)
            for p in sorted(root.rglob("*"))
            if p.is_file()
        }
        return dict(status=code, stdout=out.hex(), stderr=err.hex(), files=files)


def diagnostic(result, root, args):
    code, out, err = result
    msg = (err or out).decode("utf-8", "replace")
    for path, tag in [
        (root, "$RUN"),
        (args.compiler.parent, "$BIN"),
        (args.runtime.parent, "$LIB"),
        (Path.cwd(), "$ROOT"),
    ]:
        msg = msg.replace(str(path), tag)
    if (
        code not in (0, 1)
        or "panicked" in msg
        or "internal compiler error" in msg.lower()
    ):
        raise RuntimeError(f"compiler failed ({code}) {msg[:360]}")
    return "ok" if not code else (msg.strip() or f"exit {code}")[:510]


def one(args, root, site, case, env, *, expected_stderr=b""):
    """Compare raw output, including any explicitly pinned diagnostics."""
    directory = root / case.name
    directory.mkdir()
    src = directory / "entry.py"
    src.write_text(case.source)
    for name, source in (case.modules or {}).items():
        dest = directory / name
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(source)
    local = env | {"PYTHONPATH": os.pathsep.join(map(str, [directory, site]))}

    def phase(name, argv, *, binary=None, run=False):
        # Timings cover one subprocess and its observable effects. Hash
        # artifacts afterwards, outside the measured interval.
        start = perf_counter_ns()
        result = (execute(argv, local, root, case) if run else
                  command(argv, local, directory, 300))
        elapsed = perf_counter_ns() - start
        observe = getattr(args, "observe", None)
        if observe:
            observe(name, argv, local, result, elapsed, binary)
        return result

    def oracle(path):
        result = phase("oracle", [sys.executable, "-BSP", path], run=True)
        stderr = expected_stderr.replace(b"$SOURCE", os.fsencode(path)).replace(
            b"$CASE", os.fsencode(directory)
        )
        if result["status"] or bytes.fromhex(result["stderr"]) != stderr:
            raise RuntimeError(
                f"CPython {case.name}: "
                + bytes.fromhex(result["stderr"]).decode(errors="replace")[-380:]
            )
        return result

    expected = oracle(src)
    if case.reference is not None:
        installed = directory / "reference.py"
        installed.write_text(case.reference)
        assert expected == oracle(installed), case.name
    result = dict(
        name=case.name,
        family=case.family,
        contract=case.expected,
        modules={
            p: sha256(s.encode()).hexdigest() for p, s in (case.modules or {}).items()
        },
        inputs={p: sha256(b).hexdigest() for p, b in (case.data or {}).items()},
        source_sha256=digest(src),
        reference=expected,
    )
    if args.modes == ["cp"]:
        return result
    base = [src, "--site-packages", site]
    if args.stdlib_dir:
        base += ["--stdlib-dir", args.stdlib_dir]
    for target, flags in (("full", []), ("reachable", ["--reachable-only"])):
        outcome = phase("check-" + target, [args.compiler, "check", *base, *flags])
        result[target] = diagnostic(outcome, root, args)
    if result["reachable"] != "ok":
        return result
    for mode in args.modes:
        if mode in {"check", "cp"} or (mode == "allO3" and result["full"] != "ok"):
            continue
        flags = ["--opt-level", "3" if mode in ("O3", "allO3") else "0"]
        if mode == "allO3":
            flags.append("--all-definitions")
        if mode == "asan":
            flags.append("--sanitize")
        with TemporaryDirectory(dir=root) as build:
            native = Path(build) / "program"
            outcome = phase(
                "compile-" + mode,
                [
                    args.compiler,
                    "build",
                    *base,
                    "--no-cache",
                    "--quiet",
                    "--runtime",
                    args.runtime,
                    "--clang",
                    args.clang,
                    *flags,
                    "-o",
                    native,
                ],
                binary=native,
            )
            state = diagnostic(outcome, root, args)
            if state != "ok":
                result[mode] = {"error": state}
                continue
            got = phase("execute-" + mode, [native], binary=native, run=True)
            result[mode] = "match" if got == expected else got
    return result


def satisfied(row, modes):
    if modes == ["cp"]:
        return True
    if row["contract"] in {"reject", "gap"}:
        if row["family"] == "reader":
            return all("__self__.name" in row[check] for check in ("full", "reachable"))
        return row["full"] != "ok" and row["reachable"] != "ok"
    if (row["full"] == "ok") != (row["contract"] == "match"):
        return False
    return row["reachable"] == "ok" and all(
        row.get(m) == "match"
        for m in modes
        if m not in {"cp", "check"} and (m != "allO3" or row["full"] == "ok")
    )


def main():
    if (
        not __debug__
        or sys.implementation.name != "cpython"
        or sys.version_info[:3] != (3, 14, 5)
    ):
        raise RuntimeError("use CPython 3.14.5 with assertions enabled")
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("compiler", "runtime", "clang", "stdlib-dir", "wheels", "results"):
        parser.add_argument(
            "--" + option,
            type=lambda value: Path(value).absolute(),
            required=option != "stdlib-dir",
        )
    parser.add_argument("--only", nargs="+")
    parser.add_argument(
        "--modes",
        nargs="+",
        choices=["cp", "check", "O0", "O3", "allO3", "asan"],
        default=["O0", "O3", "allO3"],
    )
    args = parser.parse_args()
    if not args.results.parent.is_dir() or args.results.exists():
        parser.error("choose a new result file in an existing directory")
    if args.stdlib_dir:
        for filename, expected in STDLIB.items():
            verified(args.stdlib_dir / filename, expected)
    env = {k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH") if k in os.environ}
    env.update(
        LANG="C.UTF-8",
        LC_ALL="C.UTF-8",
        TZ="UTC",
        NO_COLOR="1",
        PYTHON_COLORS="0",
        PYTHONHASHSEED="0",
        PYTHONDONTWRITEBYTECODE="1",
        TINT="玉",
        COLUMNS="80",
        ASAN_OPTIONS="detect_leaks=0:halt_on_error=1",
    )
    failures = 0
    with TemporaryDirectory() as d, args.results.open("x") as out:
        root = Path(d)
        site = root / "site"
        install(args.wheels, site)
        env.update(HOME=d, TMPDIR=d)
        programs = [*cases(), *heldout(site)]
        known = {p.name for p in programs}
        assert len(known) == len(programs)
        assert not args.only or all(n in known for n in args.only)
        assert all(
            p.expected in {"match", "reachable", "gap", "reject"} for p in programs
        )
        header = dict(
            python=sys.version.split()[0],
            compiler=digest(args.compiler),
            runtime=digest(args.runtime),
            clang=digest(args.clang),
            ASAN_OPTIONS=env["ASAN_OPTIONS"],
            modes=args.modes,
            wheels=WHEELS,
        )
        print(json.dumps(header, sort_keys=True), file=out, flush=True)
        for case in programs:
            if args.only and case.name not in args.only:
                continue
            row = one(args, root, site, case, env)
            passed = satisfied(row, args.modes)
            failures += int(not passed)
            print(json.dumps(row, sort_keys=True), file=out, flush=True)
            print(
                ("gap" if row["contract"] == "gap" else "ok") if passed else "FAIL",
                case.name,
                *(
                    "ok" if row.get(k) in ("ok", "match") else "no"
                    for k in ("full", "reachable", *args.modes)
                    if k in row
                ),
                flush=True,
            )
    print(f"{failures} unmet expectations")
    return int(bool(failures))


if __name__ == "__main__":
    sys.exit(main())
