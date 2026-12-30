"""Trace actual warning output and call locations against CPython 3.14.5."""
import argparse
import json
import os
from pathlib import Path
import sys
from tempfile import TemporaryDirectory

import generalization as g
from generalization_cases import Case


DECL = """\
import warnings

class Meter:
    def __init__(self, count: int):
        self.count = count

    @property
    @warnings.deprecated("old read Ω")
    def value(self) -> int:
        print("get")
        return self.count

    @value.setter
    @warnings.deprecated("old write Δ")
    def value(self, n: int) -> None:
        print("set", n)
        self.count = n
"""
CALLS = """\
m = Meter(3)
print(m.value)
m.value = 5
print(m.value)
"""


def programs():
    for name, use, mode in [
        ("entry", CALLS, ""),
        ("always", CALLS, "always"),
        ("loop", "m = Meter(1)\nfor i in range(3):\n    print(m.value)\n", "default"),
        ("indirect", "def read(m: Meter) -> int:\n    return m.value\nprint(read(Meter(2)))\n", "always"),
        ("source_order", "m = Meter(1)\ndef rhs() -> int:\n    print('rhs')\n    return 9\ndef owner() -> Meter:\n    print('owner')\n    return m\nowner().value = rhs()\n", "always"),
    ]:
        prefix = f"warnings.simplefilter({mode!r}, DeprecationWarning)\n" if mode else ""
        for imported in (False, True):
            definitions = {"meters.py": DECL} if imported else {}
            source = ("import warnings\nfrom meters import Meter\n" if imported else DECL) + prefix + use
            yield name + ("_import" if imported else ""), source, definitions


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for key in ("compiler", "runtime", "clang"):
        p.add_argument("--" + key, required=True, type=Path)
    p.add_argument("--modes", nargs="+", choices=["cp", "check", "O0", "O3", "allO3", "asan"],
                   default=["O0", "O3", "allO3", "asan"])
    p.add_argument("--case", action="append")
    args = p.parse_args()
    if sys.implementation.name != "cpython" or sys.version_info[:3] != (3, 14, 5):
        p.error("requires CPython 3.14.5")
    args.stdlib_dir = None
    for key in ("compiler", "runtime", "clang"):
        setattr(args, key, getattr(args, key).absolute())
    env = {k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH") if k in os.environ}
    env.update(LANG="C.UTF-8", LC_ALL="C.UTF-8", TZ="UTC", NO_COLOR="1",
               PYTHON_COLORS="0", PYTHONHASHSEED="0", PYTHONDONTWRITEBYTECODE="1",
               ASAN_OPTIONS="detect_leaks=0:halt_on_error=1")
    failed = 0
    seen = set()
    with TemporaryDirectory() as tmp:
        root = Path(tmp)
        site = root / "site"
        site.mkdir()
        env.update(HOME=tmp, TMPDIR=tmp)
        for name, source, modules in programs():
            if args.case and name not in args.case:
                continue
            seen.add(name)
            lines = []
            for i, line in enumerate(source.splitlines(), 1):
                if ".value" not in line:  # @value.setter contains no .value
                    continue
                msg = "old write Δ" if ".value =" in line else "old read Ω"
                lines.append(f"$SOURCE:{i}: DeprecationWarning: {msg}\n  {line.strip()}\n")
            expected = "".join(lines).encode()
            assert expected
            case = Case("warnings", name, source, modules=modules)
            row = g.one(args, root, site, case, env, expected_stderr=expected)
            ok = args.modes == ["cp"] or (
                row["full"] == row["reachable"] == "ok" and all(
                    row.get(m) == "match" for m in args.modes if m not in {"cp", "check"}
                )
            )
            # The byte comparison above uses the actual temporary filename.
            # Move it to a reproducible spelling only in the saved evidence.
            for value in row.values():
                if isinstance(value, dict) and "stderr" in value:
                    value["stderr"] = bytes.fromhex(value["stderr"]).replace(
                        os.fsencode(root / name / "entry.py"), b"$SOURCE"
                    ).decode("utf-8", errors="backslashreplace")
            failed += int(not ok)
            print(json.dumps(row, sort_keys=True, ensure_ascii=False), flush=True)
        assert seen and (not args.case or set(args.case) == seen)
    return int(failed != 0)


if __name__ == "__main__":
    raise SystemExit(main())
