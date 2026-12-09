"""Compare immutable bytes and binary file effects with CPython."""

import argparse
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

# Validation also runs under -I; use only the trusted sibling harness directory.
sys.path.insert(0, str(Path(__file__).resolve().parent))
from comprehensions import BOOTSTRAP, cases, require_result, run, snapshot, write_files
from files import run_with_failing_output

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "bytes"

# Refusals that --strict keeps: the native codec registry holds fewer codecs than CPython.
STRICT_CODECS = {"decode_errors"}

REJECTED = {
    "blake2_float_size": 'from hashlib import blake2s\nblake2s(digest_size=1.5)\n',
    "blake2_key_type": 'from hashlib import blake2b\nblake2b(key="text")\n',
    "sha256_blake2_option": 'from hashlib import new\nnew("sha256", node_offset=1)\n',
    "bytes_unicode_literal": 'value = b"é"\n',
    "bytes_mixed_literal": 'value = b"a" "b"\n',
    "bytes_string_annotation": 'value: bytes = "wrong"\n',
    "bytes_bool_count": "print(bytes(True))\n",
    "bytes_bool_element": "print(bytes([True]))\n",
    "bytes_string_constructor": 'print(bytes("text"))\n',
    "bytes_tuple_noninteger": 'print(bytes((1, "two")))\n',
    "bytes_keywords": "print(bytes(source=3))\n",
    "bytes_mixed_add": 'print(b"a" + "b")\n',
    "bytes_mixed_compare": 'print(b"a" < "b")\n',
    "bytes_bool_index": 'print(b"a"[True])\n',
    "bytes_bool_slice": 'print(b"a"[::True])\n',
    "bytes_optional_index": 'def bad(index: int | None) -> int:\n    return b"a"[index]\n',
    "bytes_assignment": 'value = b"abc"\nvalue[0] = 1\n',
    "bytes_deletion": 'value = b"abc"\ndel value[0]\n',
    "bytes_slice_assignment": 'value = b"abc"\nvalue[:] = b"x"\n',
    "bytes_contains_memoryview": 'print(memoryview(b"a") in b"abc")\n',
    "bytes_contains_array": 'from array import array\nprint(array("B", [97]) in b"abc")\n',
    "bytes_contains_user_index": (
        "class Index:\n    def __index__(self) -> int:\n        return 97\n"
        'print(Index() in b"abc")\n'
    ),
    "shadowed_fromhex": (
        'def convert(bytes: int) -> int:\n    return bytes.fromhex("41")\n'
        "print(convert(1))\n"
    ),
    "decode_errors": 'print(b"x".decode(errors="replace"))\n',
    "bytes_iterator_escape": 'value = iter(b"abc")\n',
    "bytes_default_wrong_type": 'def bad(value: bytes = "x") -> bytes:\n    return value\n',
    "binary_text_write": 'with open("out", "wb") as stream:\n    stream.write("wrong")\n',
    "text_bytes_write": 'with open("out", "w", encoding="utf-8") as stream:\n    stream.write(b"wrong")\n',
    "binary_annotation": 'from typing import BinaryIO\nvalue: BinaryIO = open("out", "w", encoding="utf-8")\n',
    "binary_encoding": 'value = open("out", "wb", encoding="utf-8")\n',
    "binary_bool_size": 'with open("input", "rb") as stream:\n    stream.read(True)\n',
    "binary_seek_text_offset": 'with open("input", "rb") as stream:\n    stream.seek("start")\n',
    "binary_closed_write": 'with open("out", "wb") as stream:\n    stream.closed = False\n',
}

IMPORTED_REJECTIONS = {}

ERRORS = {
    "uncaught_decode": (
        'print("before")\nprint(b"\\xff".decode())\n',
        "UnicodeDecodeError",
    ),
    "uncaught_index": ('print(b""[0])\n', "IndexError"),
    "uncaught_constructor": ("print(bytes([1, 256]))\n", "ValueError"),
    "uncaught_count": ("print(bytes(-1))\n", "ValueError"),
    "uncaught_overflow": ("print(bytes(9223372036854775808))\n", "OverflowError"),
    "uncaught_slice": ('print(b"owned"[::0])\n', "ValueError"),
    "uncaught_repeat": ('print(b"ab" * 9223372036854775807)\n', "OverflowError"),
    "uncaught_file": (
        'with open("saved.bin", "wb") as stream:\n    stream.write(b"saved\\0\\xff")\n    raise ValueError("body")\n',
        "ValueError",
    ),
    "exclusive_exists": (
        'with open("exists.bin", "xb") as stream:\n    stream.write(b"saved")\nwith open("exists.bin", "xb"):\n    print("unreachable")\n',
        "FileExistsError",
    ),
}


def reference(
    python: str, source: Path, cwd: Path, error: str | None, runner
) -> subprocess.CompletedProcess[str]:
    # Like exceptions.py, exercise intentional finally returns on Python 3.14+.
    result = run(
        [
            python,
            "-I",
            "-B",
            "-W",
            "ignore::SyntaxWarning",
            "-c",
            BOOTSTRAP,
            str(source.parent),
            str(source),
        ],
        cwd,
        runner=runner,
    )
    require_result(result, error)
    return result


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--runtime", required=True, type=Path)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--target")
    parser.add_argument("--lto-linker", type=Path)
    parser.add_argument(
        "--opt-levels", nargs="+", choices=["0", "1", "2", "3"], default=["0", "3"]
    )
    parser.add_argument("--sanitize", action="store_true")
    args = parser.parse_args()
    assert len(set(args.opt_levels)) == len(args.opt_levels), (
        "optimization levels must be distinct"
    )
    compiler, runtime = str(args.compiler.resolve()), str(args.runtime.resolve())
    python = str(Path(args.python).resolve()) if "/" in args.python else args.python
    clang = str(Path(args.clang).resolve()) if "/" in args.clang else args.clang
    flags = ["--quiet"]
    if args.target:
        flags += ["--target", args.target]
    if args.lto_linker is not None:
        flags += ["--lto-linker", str(args.lto_linker.absolute())]
    if args.sanitize:
        flags.append("--sanitize")
    checks = 0
    with tempfile.TemporaryDirectory(prefix="imre-bytes-") as directory:
        temporary = Path(directory)
        project = temporary / "project"
        shutil.copytree(FIXTURES, project, ignore=shutil.ignore_patterns("__pycache__"))
        for name, source, error in cases(project, ERRORS):
            reference_dir = temporary / name / "reference"
            reference_dir.mkdir(parents=True)
            runner = run_with_failing_output if name == "file_failures" else subprocess.run
            expected = reference(python, source, reference_dir, error, runner)
            expected_files = snapshot(reference_dir)
            for level in args.opt_levels:
                actual_dir = temporary / name / ("O" + level)
                actual_dir.mkdir()
                binary = temporary / name / ("program-O" + level)
                built = run(
                    [
                        compiler,
                        "build",
                        str(source),
                        "--module-root",
                        str(source.parent),
                        "-o",
                        str(binary),
                        "--runtime",
                        runtime,
                        "--clang",
                        clang,
                        "--opt-level",
                        level,
                        *flags,
                    ],
                    temporary,
                )
                assert built.returncode == 0 and not built.stderr, (
                    name,
                    level,
                    built.stdout,
                    built.stderr,
                )
                actual = run([str(binary)], actual_dir, runner=runner)
                require_result(actual, error)
                assert actual.stdout == expected.stdout, (
                    name,
                    level,
                    actual.stdout,
                    expected.stdout,
                    actual.stderr,
                )
                assert snapshot(actual_dir) == expected_files, (
                    name,
                    level,
                    snapshot(actual_dir),
                    expected_files,
                )
                checks += 1
        formatter = 'def version(n: int) -> bytes:\n    return b"TZif%d" % n\n'
        invalid = 'def wrong() -> int:\n    return "bad"\n'
        for definitions in ((formatter, invalid), (invalid, formatter)):
            script = temporary / "format_contract.py"
            script.write_text("\n".join((*definitions, "print(version(3))\n")))
            result = run([compiler, "-B", str(script)], temporary)
            assert result.returncode > 0 and not result.stdout, result
            assert "expected int, got str; annotations are enforced contracts" in result.stderr, result
            checks += 1

        rejected = {name: {"main.py": source} for name, source in REJECTED.items()}
        rejected.update(IMPORTED_REJECTIONS)
        for name, files in rejected.items():
            case = temporary / "rejected" / name
            write_files(case, files)
            # Without --strict a codec or error handler is looked up when the call runs;
            # fixtures/bytes/decode_named.py runs those calls against CPython.
            strict = ["--strict"] if name in STRICT_CODECS else []
            result = run(
                [compiler, "check", *strict, str(case / "main.py"), "--module-root", str(case)],
                temporary,
            )
            assert result.returncode > 0 and result.stderr, (name, result)
            assert (
                "panicked" not in result.stderr
                and "AddressSanitizer" not in result.stderr
            ), (name, result.stderr)
            checks += 1

        # A codec named when the program runs is looked up in a registry that holds
        # fewer codecs than CPython, so check says so; a literal name gets a note
        # only when the registry lacks it, and --strict refuses the calls instead.
        noted = temporary / "codec_notes"
        write_files(
            noted,
            {
                "main.py": "def convert(data: bytes, name: str) -> str:\n"
                "    return data.decode(name)\n\n\n"
                "def main() -> None:\n"
                '    print(convert(b"a", "ascii"))\n'
                '    print("a".encode("cp1250"))\n'
                '    print("a".encode("utf-16"), b"a".decode("latin-1"))\n'
                '    print(b"a".decode("utf-16"))\n\n\n'
                "main()\n"
            },
        )
        command = [compiler, "check", str(noted / "main.py"), "--module-root", str(noted)]
        result = run(command, temporary)
        assert result.returncode == 0, result
        notes = [line for line in result.stderr.splitlines() if "note:" in line]
        assert len(notes) == 4, notes
        assert "main.py:2:24: Imre: note: this codec is named when the program runs" in notes[0], notes
        assert "main.py:7:22: Imre: note: this build lacks the codec 'cp1250'" in notes[1], notes
        assert "main.py:9:23: Imre: note: this build lacks the codec 'utf-16'" in notes[2], notes
        assert notes[3].startswith("Imre: note: standard codecs this build lacks: big5hkscs, "), notes
        result = run([*command[:2], "--strict", *command[2:]], temporary)
        assert result.returncode > 0 and "note:" not in result.stderr, result
        checks += 1
    print(
        f"Passed {checks} bytes and binary-file checks ({len(rejected)} rejections; optimization levels {args.opt_levels}; ASan={args.sanitize})"
    )


if __name__ == "__main__":
    main()
