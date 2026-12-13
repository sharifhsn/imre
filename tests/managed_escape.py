"""Managed (.NET) escape analysis: real `imre build --target dotnet` runs against CPython.

Each fixture is built twice with the same compiler binary, with the escape pass
on and with `IMRE_ESCAPE=0`, and both programs must print exactly what CPython
prints. The `IMRE_ESCAPE_STATS` line is checked against the expected counts, so
an accepted shape that silently stops transforming, or a rejected (escaping)
shape that starts transforming, fails the suite.

Requires the compiler built with `--features managed-dotnet` and a .NET 11 host.
"""

import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

FIXTURES = Path(__file__).resolve().parent / "fixtures/managed_escape"
STATS = re.compile(
    r"^imre escape: list-of-tuple families split into columns=(\d+) "
    r"tuple-return producers split=(\d+) call sites rewritten=(\d+) "
    r"call-site tuples scalarized=(\d+) column clones=(\d+)$",
    re.MULTILINE,
)

# fixture: (column families, producers, sites rewritten, sites scalarized, column clones)
EXPECTED = {
    # split/pick/partial/nested/keep; keep's two sites stay tuples (t == s).
    "returns": (0, 5, 12, 10, 0),
    # private (pairs + alias are one family) and failing; build returns its
    # list, escaping stores a read tuple.
    "columns": (2, 0, 0, 0, 0),
    # returned, sort(), stored read, call to a storing callee, finally,
    # class field, non-display return.
    "rejected": (0, 0, 0, 0, 0),
    # read_only, mutated, mixed, transitive (2 families); clones of count,
    # add and outer; recursive and stored callers stay unsplit.
    "param_columns": (5, 0, 0, 0, 3),
}


def build(compiler: Path, source: Path, output: Path, env: dict[str, str]) -> str:
    result = subprocess.run(
        [compiler, "build", source, "--target", "dotnet", "-o", output],
        env=env, capture_output=True, text=True, timeout=600,
    )
    assert result.returncode == 0, (source, result.stdout, result.stderr)
    return result.stderr


def run(dotnet: str, output: Path) -> subprocess.CompletedProcess[bytes]:
    # `imre build -o DIR` names the program after DIR.
    return subprocess.run([dotnet, output / f"{output.name}.dll"], capture_output=True, timeout=120)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--dotnet", default=os.environ.get("DOTNET", "dotnet"))
    parser.add_argument("--only", nargs="+", choices=sorted(EXPECTED))
    # Shared run_suites arguments for native suites are accepted and ignored.
    args, _ = parser.parse_known_args()
    names = args.only or sorted(EXPECTED)
    base = {k: v for k, v in os.environ.items() if not k.startswith("IMRE_ESCAPE")}
    passed = 0
    with tempfile.TemporaryDirectory(prefix="imre-managed-escape-") as tmp:
        directory = Path(tmp)
        for name in names:
            source = FIXTURES / f"{name}.py"
            oracle = subprocess.run([args.python, "-I", source], capture_output=True, timeout=120)
            assert oracle.returncode == 0, (name, oracle.stderr)

            # Same leaf name for both builds: the assembly is named after it.
            on = directory / "on" / name
            stderr = build(args.compiler, source, on, base | {"IMRE_ESCAPE_STATS": "1"})
            match = STATS.search(stderr)
            assert match, (name, "no IMRE_ESCAPE_STATS line", stderr)
            counts = tuple(int(group) for group in match.groups())
            assert counts == EXPECTED[name], (name, "stats", counts, EXPECTED[name])

            off = directory / "off" / name
            stderr = build(args.compiler, source, off, base | {"IMRE_ESCAPE": "0", "IMRE_ESCAPE_STATS": "1"})
            assert "imre escape: disabled" in stderr, (name, "kill switch", stderr)

            for variant in (on, off):
                got = run(args.dotnet, variant)
                want = (oracle.returncode, oracle.stdout, oracle.stderr)
                assert (got.returncode, got.stdout, got.stderr) == want, (variant, got, want)
                passed += 1
            # A rejected fixture must compile to the same program with the pass on or off.
            if not any(counts):
                same = (on / f"{on.name}.dll").read_bytes() == (off / f"{off.name}.dll").read_bytes()
                assert same, (name, "rejected shapes changed the program")
    print(f"managed escape: {passed} program runs matched CPython ({', '.join(names)})")


if __name__ == "__main__":
    main()
