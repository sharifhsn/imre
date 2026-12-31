"""Check that invalid decorator origins fail before the class body can run."""

import argparse
import json
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", type=Path, required=True)
    args = parser.parse_args()
    if sys.implementation.name != "cpython" or sys.version_info[:3] != (3, 14, 5):
        parser.error("requires CPython 3.14.5")
    data = Path(__file__).resolve().parents[1] / "docs/real-cli/decorator-origins.jsonl"
    compiler = args.compiler.resolve(strict=True)
    tests = [json.loads(row) for row in data.read_text().splitlines()]
    seen = set()
    for test in tests:
        name = test["name"]
        if not name.isidentifier() or name in seen:
            raise ValueError(name)
        seen.add(name)
        with TemporaryDirectory() as tmp:
            script = Path(tmp) / (name + ".py")
            script.write_text(test["source"], encoding="utf-8")
            oracle = subprocess.run(
                [sys.executable, "-IBS", script], capture_output=True, timeout=30
            )
            if (oracle.returncode != 1 or oracle.stdout
                    or oracle.stderr.decode().splitlines()[-1:] != [test["expected"]]):
                raise RuntimeError((name, "unexpected CPython behavior", oracle))
            for mode, options in [("full", []), ("reachable", ["--reachable-only"])]:
                result = subprocess.run(
                    [compiler, "check", script, *options], capture_output=True, timeout=90
                )
                lines = result.stderr.decode().replace(tmp, "$RUN").splitlines()
                if (result.returncode != 1 or b"panicked" in result.stderr
                        or not lines or lines[0][:230] != test[mode]):
                    raise RuntimeError((name, mode, "diagnostic changed", result))
        print(name, test["expected"].partition(":")[0], "rejected in both modes")
    if not tests:
        raise ValueError("empty input")


if __name__ == "__main__":
    main()
