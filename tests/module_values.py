"""Compare fixed module values and ordered initialization with CPython."""

import argparse
import os
import shutil
import sys
import tempfile
from pathlib import Path
from subprocess import CompletedProcess
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

# Validation also runs under -I; use only the trusted sibling harness directory.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from assignments import reference, require_result
from comprehensions import run as run_build, snapshot
from imports import require_success, run, write_files

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "module_values"
ERRORS = {"initialization_error": "ValueError", "entry_error": "ValueError"}
REJECTED = {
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
    # The function reads a module the later import binds; CPython raises NameError.
    "early_read_of_later_import": {
        "library.py": "def first() -> int:\n    return later.VALUE\nLIMIT = first()\nimport later\n",
        "later.py": "VALUE = 1\n",
    },
    "method_reads_later_import": {
        "library.py": "class Box:\n    def __init__(self) -> None:\n        self.value = later.VALUE\nBOX = Box()\nimport later\n",
        "later.py": "VALUE = 1\n",
    },
    "entry_early_read": {"main.py": "def read() -> int:\n    return SECOND\nFIRST = read()\nSECOND = 2\ndef last() -> None:\n    pass\n"},
    "early_class_entry_enum": {
        "main.py": 'from enum import StrEnum\ndef read() -> str:\n    return Later.ITEM.value\nVALUE = read()\nclass Later(StrEnum):\n    ITEM = "item"\nprint(VALUE)\n',
    },
    "early_class_imported_comprehension": {
        "library.py": "from dataclasses import dataclass\ndef read() -> list[bool]:\n    return [isinstance(item, Later) for item in range(2)]\nVALUE = read()\n@dataclass\nclass Later:\n    value: int\n",
    },
    "early_class_imported_pattern": {
        "library.py": "from dataclasses import dataclass\ndef matches(item: int) -> bool:\n    match item:\n        case Later():\n            return True\n    return False\ndef relay() -> bool:\n    return matches(1)\nVALUE = relay()\n@dataclass\nclass Later:\n    value: int\n",
    },
    "entry_import_after_value": {"main.py": "VALUE = 1\nimport os\ndef last() -> None:\n    pass\n"},
    "uninitialized_rebinding": {"library.py": "VALUE: int = VALUE + 1\nVALUE = 2\n"},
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
    "local_shadow": {
        "library.py": "VALUE = 1\ndef change() -> int:\n    VALUE = 2\n    return VALUE\n"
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
    # A function name rebound to a callable has two versions. A body that runs
    # between them reads the first in CPython, so it cannot use the final value.
    "rebound_function_observed": {
        "library.py": (
            "from typing import Callable\n"
            "def wrap(fn: Callable[[int], int]) -> Callable[[int], int]:\n"
            "    def inner(value: int) -> int:\n        return fn(value) + 100\n    return inner\n"
            "def legacy(value: int) -> int:\n    return value + 1\n"
            "def use(value: int) -> int:\n    return legacy(value)\n"
            "between = use(1)\nlegacy = wrap(legacy)\nafter = use(1)\n"
        ),
    },
}


def write_file_finder_data(project: Path) -> None:
    # Exercise the same discovery sequence while reading the winning package as bytes.
    original = (project / "file_finder" / "main.py").read_text(encoding="utf-8")
    execute = (
        "    scope = {}\n"
        '    exec(spec.loader.get_code("some.item"), scope)\n'
        '    assert scope["value"] == 41\n'
    )
    assert original.count(execute) == 1, "file_finder execution block changed"
    expected = ("value = 41" + os.linesep).encode("ascii")
    read = f"    assert spec.loader.get_data(init) == {expected!r}\n"
    write_files(project / "file_finder_data", {"main.py": original.replace(execute, read)})


def write_import_registries_data(project: Path) -> None:
    original = (project / "import_registries" / "main.py").read_text(encoding="utf-8")
    replacements = {
        "        scope = {}\n": "",
        "            exec(direct.get_code(name), scope)\n": (
            "            if sys.implementation.name == 'imre':\n"
            "                try:\n"
            "                    direct.get_code(name)\n"
            "                except ImportError as exc:\n"
            "                    assert type(exc) is ImportError\n"
            "                    assert exc.name == name and exc.path == filename\n"
            "                    assert 'no matching linked code' in str(exc)\n"
            "                    assert 'Declare and import the qualified module' in str(exc)\n"
            "                else:\n"
            "                    raise AssertionError('fresh unlinked source unexpectedly compiled')\n"
            "            else:\n"
            "                assert direct.get_code(name).co_filename == filename\n"
            "            assert direct.get_data(filename) == b'answer = 42\\n'\n"
        ),
        "        assert scope['answer'] == 42 and name not in sys.modules\n":
            "        assert name not in sys.modules\n",
        "        assert __import__(name).answer == 42\n": (
            "        if sys.implementation.name == 'imre':\n"
            "            try:\n"
            "                __import__(name)\n"
            "            except ImportError as exc:\n"
            "                assert type(exc) is ImportError\n"
            "                assert exc.name == name and exc.path == filename\n"
            "                assert 'no matching linked code' in str(exc)\n"
            "                assert 'Declare and import the qualified module' in str(exc)\n"
            "            else:\n"
            "                raise AssertionError('fresh unlinked module unexpectedly imported')\n"
            "        else:\n"
            "            assert __import__(name).answer == 42\n"
        ),
        "        del sys.modules[name]\n": "        sys.modules.pop(name, None)\n",
    }
    for before, after in replacements.items():
        assert original.count(before) == 1, f"import_registries block changed: {before!r}"
        original = original.replace(before, after)
    write_files(project / "import_registries_data", {"main.py": original})


def require_linked_exec_refusal(
    build: CompletedProcess[str], source: Path, binary: Path, level: str, position: str
) -> None:
    assert build.returncode == 1 and not build.stdout, build
    diagnostic = build.stderr.removeprefix(f" Compiling {source} (-O{level})\n")
    refusal = (
        f":{position}: Imre: this call may select builtins.exec without a linked body "
        "for its source. Define the handlers as Python functions and select one "
        "by name, or declare the finite modules with --include-module.\n"
    )
    assert diagnostic.endswith(refusal), diagnostic
    reported = diagnostic.removesuffix(refusal)
    assert "\n" not in reported and Path(reported).samefile(source), build.stderr
    assert not binary.exists() and not binary.with_suffix(".exe").exists(), binary


def write_distribution_archive(directory: Path) -> None:
    with ZipFile(directory / "unsupported.zip", "w") as archive:
        member = ZipInfo("unsupported")
        member.extract_version = 99
        archive.writestr(member, b"")
    with ZipFile(directory / "packages.whl", "w", ZIP_DEFLATED) as archive:
        archive.writestr("demo_tools-7.dist-info/METADATA", "Name: Renamed-Tools\r\nVersion: 2.9\r\n")
        archive.writestr("demo_tools-7.dist-info/entry_points.txt", "[cli]\nrun = demo:main\n")
        archive.writestr("demo_tools-7.dist-info/RECORD", "demo_tools-7.dist-info/METADATA,,\nmissing,,\n")
        archive.writestr("legacy.egg-info", "Name: Other\nVersion: 1\n")
    with ZipFile(directory / "replacement.whl", "w", ZIP_DEFLATED) as archive:
        archive.writestr("demo_tools-7.dist-info/METADATA", "Name: Renamed-Tools\nVersion: 3.1\n")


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
        write_distribution_archive(project / "distribution_archive")
        write_file_finder_data(project)
        write_import_registries_data(project)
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
                if case.name == "file_finder_data":
                    # The optimized filesystem-discovery links can take over 150 seconds.
                    timeout = 900
                included = {
                    "live_module_cache": ["--include-module", "pkg.replace_parent"],
                    "module_cache_cleanup": ["--include-module", "flaky"],
                }.get(case.name, [])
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
                        *included,
                        *flags,
                    ],
                    temporary,
                    timeout=timeout,
                )
                if case.name in {"file_finder", "import_registries"}:
                    position = "36:10" if case.name == "file_finder" else "61:18"
                    require_linked_exec_refusal(build, source, binary, level, position)
                    checks += 1
                    continue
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
            assert actual.returncode != 0, (name, actual.stdout, actual.stderr)
            assert "panicked" not in actual.stderr, (name, actual.stderr)
            if name.startswith("early_class_"):
                assert "references a class before it is available" in actual.stderr, actual.stderr
            if name == "early_builtin_shadow_in_callback":
                assert "calls a definition before it is available" in actual.stderr, actual.stderr
            if name == "rebound_function_observed":
                assert "may read a value before it is initialized" in actual.stderr, actual.stderr
            if name == "uninitialized_rebinding":
                assert "module value is not initialized on this path" in actual.stderr, actual.stderr
            checks += 1
    print(
        f"Passed {checks} module value checks ({len(REJECTED) + len(args.opt_levels)} rejections; optimization levels {args.opt_levels}; ASan={args.sanitize})"
    )


if __name__ == "__main__":
    main()
