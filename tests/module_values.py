"""Compare fixed module values and ordered initialization with CPython."""

import argparse
import shutil
import sys
import tempfile
from pathlib import Path

# Validation also runs under -I; use only the trusted sibling harness directory.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from assignments import reference, require_result
from comprehensions import run as run_build, snapshot
from imports import require_success, run, write_files

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "module_values"
ERRORS = {"initialization_error": "ValueError", "entry_error": "ValueError"}
REJECTED = {
    "early_member_read": {
        "main.py": "def read() -> int:\n    return SECOND\nBEFORE = read()\nFIRST, SECOND = 1, 2\n",
    },
    "early_branch_read": {"main.py": 'def read() -> str:\n    return VALUE\nBEFORE = read()\nif BEFORE:\n    VALUE = "yes"\nelse:\n    VALUE = "no"\ndef last() -> None:\n    pass\n'},
    "incomplete_branch_value": {"main.py": 'import sys\nif len(sys.argv) > 1:\n    VALUE = "yes"\ndef read() -> str:\n    return VALUE\nprint(read())\n'},
    "branch_layout_conflict": {"main.py": 'import sys\nif len(sys.argv) > 1:\n    VALUE = "yes"\nelse:\n    VALUE = 42\ndef read() -> str:\n    return VALUE\nprint(read())\n'},
    "metadata_local_before_import": {
        "main.py": "import importlib.metadata as info\ndef lookup() -> str:\n    result = info.version('example')\n    import importlib.metadata as info\n    return result\nprint(lookup())\n",
    },
    "early_namedtuple_imported": {
        "library.py": 'from collections import namedtuple\ndef early() -> str:\n    return Late("before").value\nVALUE = early()\nLate = namedtuple("Late", "value")\n',
    },
    "early_builtin_shadow_in_callback": {
        "main.py": "def relay(label: str) -> None:\n    print(label)\nrelay('before')\ndef print(label: str) -> None:\n    pass\nrelay('after')\n",
    },
    "entry_call_before_definition": {"main.py": "VALUE = make()\ndef make() -> int:\n    return 1\n"},
    "entry_early_read": {"main.py": "def read() -> int:\n    return SECOND\nFIRST = read()\nSECOND = 2\n"},
    "premature_local_read": {
        "main.py": (
            "def submit():\n"
            "    global state\n"
            "    state = 'sent'\n"
            "def retry():\n"
            "    print(state)\n"
            "    state = 'queued'\n"
            "state = 'draft'\n"
            "submit()\n"
            "retry()\n"
        ),
    },
    "entry_early_write": {
        "main.py": (
            "def reset():\n"
            "    global count\n"
            "    count = 0\n"
            "reset()\n"
            "count = 1\n"
        ),
    },
    "walrus_updates_global_in_entry": {
        "main.py": (
            "def current() -> str: return latest\n"
            "latest = 'Draft'\n"
            "rendered = [(latest := title) for title in ['Review', 'Release']]\n"
            "print(rendered, current())\n"
        ),
    },
    "walrus_updates_global_in_function": {
        "main.py": (
            "def render(titles: list[str]) -> list[str]:\n"
            "    global latest\n"
            "    return [(latest := title) for title in titles]\n"
            "latest = 'Draft'\n"
            "print(render(['Review', 'Release']), latest)\n"
        ),
    },
    "global_handler_with_local_in_body": {
        "main.py": (
            "status = 0\n"
            "def report():\n"
            "    if False:\n"
            "        global status\n"
            "    try:\n"
            "        raise ValueError('failed')\n"
            "    except ValueError as status:\n"
            "        print(status, [status for status in (1, 2)])\n"
            "report()\n"
        ),
    },
    "global_without_initializer": {
        "main.py": (
            "def current() -> str: return latest\n"
            "def update(title: str):\n"
            "    global latest\n"
            "    latest = title\n"
            "print(current())\n"
        ),
    },
    "loop_overwrites_docstring": {
        "main.py": (
            '"""Original title"""\n'
            "def title(): return __doc__\n"
            "for __doc__ in ('Draft', 'Release'): pass\n"
            "print(title())\n"
        ),
    },
    "comprehension_overwrites_docstring": {
        "main.py": (
            '"""Original title"""\n'
            "titles = [(__doc__ := title) for title in ('Draft', 'Release')]\n"
            "print(titles, __doc__)\n"
        ),
    },
    "early_class_entry_enum": {
        "main.py": 'from enum import StrEnum\ndef read() -> str:\n    return Later.ITEM.value\nVALUE = read()\nclass Later(StrEnum):\n    ITEM = "item"\nprint(VALUE)\n',
    },
    "early_class_imported_comprehension": {
        "library.py": "from dataclasses import dataclass\ndef read() -> list[bool]:\n    return [isinstance(item, Later) for item in range(2)]\nVALUE = read()\n@dataclass\nclass Later:\n    value: int\n",
    },
    "early_class_imported_pattern": {
        "library.py": "from dataclasses import dataclass\ndef matches(item: int) -> bool:\n    match item:\n        case Later():\n            return True\n    return False\ndef relay() -> bool:\n    return matches(1)\nVALUE = relay()\n@dataclass\nclass Later:\n    value: int\n",
    },
    "entry_import_after_computation": {"main.py": "VALUE = 1 + 2\nimport os\ndef last() -> None:\n    pass\n"},
    "uninitialized_rebinding": {"library.py": "VALUE: int = VALUE + 1\nVALUE = 2\n"},
    "wrong_deferred_value": {
        "library.py": "size: int\ndef change() -> None:\n    global size\n    size = None\n"
    },
    "wrong_deferred_type": {
        "library.py": "size: int\ndef change() -> None:\n    global size\n    size = 'bad'\n"
    },
    "annotation_without_initializer": {"library.py": "VALUE: int\n"},
    "direct_early_read": {"library.py": "FIRST = SECOND\nSECOND = 2\n"},
    "early_function_read": {
        "library.py": "def read() -> int:\n    return VALUE\nFIRST = read()\nVALUE = 2\n"
    },
    "transitive_early_read": {
        "library.py": "def read() -> int:\n    return VALUE\ndef relay() -> int:\n    return read()\nFIRST = relay()\nVALUE = 2\n"
    },
    "comprehension_early_read": {
        "library.py": "def read() -> list[int]:\n    return [VALUE for index in range(2)]\nFIRST = read()\nVALUE = 2\n"
    },
    "constructor_early_read": {
        "library.py": "class Reader:\n    value: int\n    def __init__(self) -> None:\n        self.value = VALUE\nFIRST = Reader()\nVALUE = 2\n"
    },
    "method_early_read": {
        "library.py": "class Reader:\n    value: int\n    def __init__(self) -> None:\n        self.value = 0\n    def read(self) -> int:\n        return VALUE\nINSTANCE = Reader()\nFIRST = INSTANCE.read()\nVALUE = 2\n"
    },
    "call_before_definition": {
        "library.py": "VALUE = make()\ndef make() -> int:\n    return 1\n"
    },
    "transitive_late_definition": {
        "library.py": "def first() -> int:\n    return second()\nVALUE = first()\ndef second() -> int:\n    return 1\n"
    },
    "wrong_annotation": {"library.py": 'VALUE: int = "wrong"\n'},
    "wrong_mutation": {
        "library.py": 'VALUES: dict[str, int] = {"a": 1}\ndef change() -> None:\n    VALUES["a"] = "wrong"\n'
    },
    "wrong_global_rebinding": {
        "library.py": 'VALUE: int = 1\ndef change() -> None:\n    global VALUE\n    VALUE = "wrong"\n'
    },
    "qualified_wrong_type": {
        "main.py": "import library\nlibrary.VALUE = True\n",
        "library.py": "VALUE: int = 1\n",
    },
    "conditional_export": {
        "main.py": "from library import VALUE\n",
        "library.py": "if True:\n    VALUE = 1\n",
    },
}


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--runtime", required=True, type=Path)
    parser.add_argument("--python", default=sys.executable, help="CPython 3.14 reference executable")
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--target")
    parser.add_argument("--lto-linker", type=Path)
    parser.add_argument(
        "--opt-levels", nargs="+", choices=["0", "1", "2", "3"], default=["0", "3"]
    )
    parser.add_argument("--sanitize", action="store_true")
    args = parser.parse_args()
    version = run(
        [
            args.python, "-I", "-c",
            "import platform; print(platform.python_implementation(), platform.python_version())",
        ],
        Path.cwd(),
    )
    require_success(version)
    if not version.stdout.startswith("CPython 3.14."):
        parser.error(f"--python must select CPython 3.14; {args.python} reported {version.stdout.strip()}")
    compiler, runtime = str(args.compiler.resolve()), str(args.runtime.resolve())
    flags = []
    if args.target:
        flags += ["--target", args.target]
    if args.lto_linker:
        flags += ["--lto-linker", str(args.lto_linker.absolute())]
    if args.sanitize:
        flags.append("--sanitize")
    checks = 0
    with tempfile.TemporaryDirectory(prefix="imre-module-values-") as directory:
        temporary = Path(directory)
        project = temporary / "project"
        shutil.copytree(FIXTURES, project, ignore=shutil.ignore_patterns("__pycache__"))
        for case in sorted(project.iterdir()):
            source = case / "main.py"
            error = ERRORS.get(case.name)
            expected_dir = temporary / case.name / "reference"
            expected_dir.mkdir(parents=True)
            expected = reference(args.python, source, expected_dir, error)
            expected_files = snapshot(expected_dir)
            for level in args.opt_levels:
                actual_dir = temporary / case.name / f"O{level}"
                actual_dir.mkdir()
                binary = actual_dir / "program"
                timeout = 300 if args.lto_linker else 60
                build = run_build(
                    [
                        compiler,
                        "build",
                        str(source),
                        "--module-root",
                        str(case),
                        "--runtime",
                        runtime,
                        "--clang",
                        args.clang,
                        "--opt-level",
                        level,
                        "-o",
                        str(binary),
                        *flags,
                    ],
                    temporary,
                    timeout=timeout,
                )
                require_success(build)
                actual = run([str(binary)], actual_dir)
                require_result(actual, error)
                binary.unlink()
                assert actual.stdout == expected.stdout, (
                    case.name,
                    level,
                    expected.stdout,
                    actual.stdout,
                )
                assert snapshot(actual_dir) == expected_files, (
                    case.name,
                    level,
                    expected_files,
                    snapshot(actual_dir),
                )
                checks += 1
        for name, files in REJECTED.items():
            case = temporary / f"reject-{name}"
            write_files(case, {"main.py": "import library\n", **files})
            actual = run([compiler, "check", str(case / "main.py")], temporary)
            assert actual.returncode == 1 and actual.stderr, (name, actual.stdout, actual.stderr)
            assert "panicked" not in actual.stderr, (name, actual.stderr)
            if name == "entry_early_read":
                assert 'main.py:3:1: Imre: this statement may read "SECOND"' in actual.stderr, actual.stderr
            if name == "premature_local_read":
                assert 'main.py:5:11: Imre: "state" may be read before it is assigned' in actual.stderr, actual.stderr
            if name == "entry_early_write":
                assert 'main.py:4:1: Imre: this statement may update "count"' in actual.stderr, actual.stderr
            if name in {"loop_overwrites_docstring", "comprehension_overwrites_docstring"}:
                assert 'this target cannot update shared global "__doc__"' in actual.stderr, actual.stderr
            if name.startswith("walrus_updates_global_"):
                message = 'main.py:3:14: Imre: this target cannot update shared global "latest"'
                assert message in actual.stderr, actual.stderr
                assert "separate `latest = value` statement" in actual.stderr, actual.stderr
            if name == "global_handler_with_local_in_body":
                message = 'main.py:7:26: Imre: this target cannot update shared global "status"'
                assert message in actual.stderr, actual.stderr
            if name == "global_without_initializer":
                assert "Initialize it with a top-level `latest = ...`" in actual.stderr, actual.stderr
            if name.startswith("early_class_"):
                assert 'may use "Later" before the definition' in actual.stderr, actual.stderr
            if name == "early_builtin_shadow_in_callback":
                assert 'may use "print" before the definition on line 4 runs' in actual.stderr, actual.stderr
            if name == "uninitialized_rebinding":
                assert "module value is not initialized on this path" in actual.stderr, actual.stderr
            checks += 1
    print(
        f"Passed {checks} module value checks ({len(REJECTED)} rejections; optimization levels {args.opt_levels}; ASan={args.sanitize})"
    )


if __name__ == "__main__":
    main()
