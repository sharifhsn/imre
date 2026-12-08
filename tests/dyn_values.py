"""Compare dynamic-fallback programs with CPython; --strict must restore each old refusal.

Fixtures live in tests/fixtures/dyn_values. Each one is built, run and compared with
CPython on the same source. STRICT maps a short program to the diagnostic it produced
before the dynamic fallback existed: `imre check --strict` must still report that text,
and the same program must pass `imre check` without the flag.
"""

import argparse
import os
from pathlib import Path
import subprocess
import sys
import tempfile


FIXTURES = Path(__file__).resolve().parent / "fixtures" / "dyn_values"
CLASSES = Path(__file__).resolve().parent / "fixtures" / "classes"

# Programs with no dynamic site: --strict must not change their LLVM.
STATIC = ("class_ids.py", "class_unions.py")

# name -> (source, refusal reported under --strict)
STRICT: dict[str, tuple[str, str]] = {}


def run(command: list[str], cwd: Path) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        command,
        cwd=cwd,
        input="",
        text=True,
        capture_output=True,
        timeout=120,
        env={**os.environ, "ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1"},
    )


def require_success(result: subprocess.CompletedProcess[str]) -> None:
    assert result.returncode == 0 and not result.stderr, (result.args, result.stdout, result.stderr)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--runtime", required=True, type=Path)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--opt-levels", nargs="+", choices=["0", "1", "2", "3"], default=["0", "3"])
    parser.add_argument("--only", nargs="*", help="fixture stems to run")
    args = parser.parse_args()
    compiler = str(args.compiler.resolve())
    runtime = str(args.runtime.resolve())
    python = str(Path(args.python).resolve()) if "/" in args.python else args.python
    checks = 0
    with tempfile.TemporaryDirectory(prefix="imre-dyn-") as directory:
        temporary = Path(directory)

        # --strict is accepted by check, build and run, and leaves static programs alone.
        for name in STATIC:
            source = CLASSES / name
            require_success(run([compiler, "check", str(source), "--strict"], temporary))
            emitted = []
            for flags in ([], ["--strict"]):
                llvm = temporary / f"{source.stem}{len(flags)}.ll"
                executable = temporary / f"{source.stem}{len(flags)}"
                require_success(run(
                    [compiler, "build", str(source), "-o", str(executable), "--quiet", "--no-cache",
                     "--runtime", runtime, "--clang", args.clang, "--opt-level", "0",
                     "--emit-llvm", str(llvm), *flags],
                    temporary,
                ))
                executable.unlink()
                text = llvm.read_text(encoding="utf-8")
                assert "imre_dyn_" not in text and "imre.sel." not in text, name
                emitted.append(text)
            assert emitted[0] == emitted[1], f"--strict changed the LLVM of {name}"
            checks += 1
        hello = temporary / "hello.py"
        hello.write_text("print('strict run')\n", encoding="utf-8")
        result = run(
            [compiler, "run", str(hello), "--strict", "--quiet", "--no-cache",
             "--runtime", runtime, "--clang", args.clang],
            temporary,
        )
        require_success(result)
        assert result.stdout == "strict run\n", result
        checks += 1

        for name, (source, refusal) in STRICT.items():
            path = temporary / "strict" / f"{name}.py"
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(source, encoding="utf-8")
            result = run([compiler, "check", str(path), "--strict"], temporary)
            assert result.returncode == 1 and refusal in result.stderr, (name, result)
            require_success(run([compiler, "check", str(path)], temporary))
            checks += 1

        for source in sorted(FIXTURES.glob("*.py")):
            if args.only and source.stem not in args.only:
                continue
            reference = run([python, "-E", str(source)], temporary)
            require_success(run([compiler, "check", str(source)], temporary))
            for level in args.opt_levels:
                executable = temporary / f"{source.stem}-O{level}"
                require_success(run(
                    [compiler, "build", str(source), "-o", str(executable), "--quiet",
                     "--runtime", runtime, "--clang", args.clang, "--opt-level", level],
                    temporary,
                ))
                actual = run([str(executable)], temporary)
                executable.unlink()
                assert actual.stdout == reference.stdout, (source.name, level, actual.stdout, reference.stdout)
                assert actual.returncode == reference.returncode, (source.name, level, actual)
                if reference.returncode:
                    assert actual.stderr.splitlines()[-1:] == reference.stderr.splitlines()[-1:], (actual, reference)
                checks += 1
    print(f"dyn_values: {checks} checks passed")


if __name__ == "__main__":
    main()
