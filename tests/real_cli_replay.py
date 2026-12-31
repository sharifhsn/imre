"""Replay the standalone programs saved with a real CLI regression report."""

import argparse
import copy
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import sys
from tempfile import TemporaryDirectory

sys.path.insert(0, str(Path(__file__).resolve().parent))
import generalization
import verification
from generalization_cases import Case


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("suite", help="evidence stem under docs/real-cli")
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--runtime", type=Path, required=True)
    parser.add_argument("--clang", default="clang-18")
    parser.add_argument("--case", action="append", default=[])
    parser.add_argument("--check-only", action="store_true")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--first", action="append", default=[], help="run this prior failure first")
    parser.add_argument("--fail-fast", action="store_true", help="stop admission after a failed batch")
    parser.add_argument("--receipts", type=Path, help="new directory for per-stage records")
    parser.add_argument("--mode", action="append", choices=["O0", "O3", "allO3", "asan"],
                        help="repeat for each requested mode, default O0 and O3")
    args = parser.parse_args()
    if args.mode and args.check_only:
        parser.error("--mode and --check-only are mutually exclusive")
    if not __debug__ or sys.implementation.name != "cpython" or sys.version_info[:3] != (3, 14, 5):
        parser.error("requires CPython 3.14.5 with assertions enabled")
    if not re.fullmatch("[a-z0-9-]+", args.suite):
        parser.error("expected a suite name")
    args.compiler = args.compiler.resolve(strict=True)
    args.runtime = args.runtime.resolve(strict=True)
    args.stdlib_dir = None
    args.modes = ["check"] if args.check_only else list(dict.fromkeys(args.mode or ["O0", "O3"]))
    path = Path(__file__).resolve().parents[1] / "docs/real-cli" / (args.suite + ".jsonl")
    rows = [json.loads(line) for line in path.read_text().splitlines()]
    if not rows or rows[0]["format"] != "imre-cli-programs-v1":
        parser.error("expected a report with embedded source programs")
    header = rows[0]
    assert len(rows) - 1 == header["cases"]
    assert header["matches"] == sum(r["contract"] == "match" for r in rows[1:])
    assert all(r["contract"] in {"match", "reject", "gap", "reachable"} for r in rows[1:])
    assert header.get("reachable", 0) == sum(r["contract"] == "reachable" for r in rows[1:])
    assert header.get("installed", 0) == sum(r.get("installed_modules", False) for r in rows[1:])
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

    def compare(saved, observe):
        options = copy.copy(args)
        options.observe = observe
        name = saved["name"]
        assert re.fullmatch("[a-zA-Z0-9_-]+", name)
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            site = root / "site"
            site.mkdir()
            local = env | {"HOME": tmp, "TMPDIR": tmp}
            program = saved["program"]
            assert sha256(program["source"].encode()).hexdigest() == saved["source_sha256"]
            modules = program.get("modules", {})
            for member, source in modules.items():
                assert not Path(member).is_absolute() and ".." not in Path(member).parts
                assert sha256(source.encode()).hexdigest() == saved["modules"][member]
            assert set(modules) == set(saved["modules"])
            packages = site
            if saved.get("installed_modules"):
                # Keep the entry's import root separate from checked modules
                # supplied through --site-packages. Isolate identically named
                # modules across cases for the interpreter as well.
                packages = site / name
                packages.mkdir()
                for member, source in modules.items():
                    dest = packages / member
                    dest.parent.mkdir(parents=True, exist_ok=True)
                    dest.write_text(source)
                modules = {}
            case = Case(
                args.suite, name, program["source"], saved["contract"], modules=modules
            )
            return generalization.one(options, root, packages, case, local)

    verification.run(args, rows[1:], compare)


if __name__ == "__main__":
    main()
