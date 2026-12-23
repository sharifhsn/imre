"""Compare native argparse namespace values, help, usage, and unwinding with CPython."""

import argparse
import json
import os
import subprocess
import sys
import tempfile
from pathlib import Path

FIXTURES = Path(__file__).parent / "fixtures" / "argparse"
CASES = {
    "list_defaults": [[], ["--help"], ["--items"], ["--items", "a", "b", "--extra", "c"]],

    "entry": [[], ["--help"], ["-a", str(FIXTURES / "entry.py")],
              ["--adjacency-list", str(FIXTURES / "entry.py")]],
    "class_constants": [[], ["--as-class"], ["--optional"], ["--as-class", "--optional"],
                        ["--help"], ["--as-class=value"], ["--text", "<class 'tuple'>"]],
    "boolean_options": [
        [], ["--help"], ["-x"], ["-xxv"], ["--fe"], ["--no-f"], ["--no-q"], ["--no"],
        ["--no-extra", "--extra"], ["--feature", "--no-feature"], ["--quiet=no"],
        ["--no-extra=x"], ["-vx", "--no-quiet"], ["--no-f", "-x", "--no-e"],
        ["prefix"], ["prefix", "+ββ"], ["prefix", "++m", "--no-e"],
        ["prefix", "++no-mode"], ["prefix", "/v"], ["prefix", "--help"],
    ],
    "mutually_exclusive": [
        ["suppressed", "--help"], ["suppressed"], ["suppressed", "--spam", "x", "--secret", "y"],
        ["suppressed", "--secret", "x", "--visible", "y"],
        [], ["-aaa"], ["-ab"], ["-ba"], ["-hba"], ["-ahb"], ["-abh"], ["-hab=2"],
        ["-ahi"], ["-ahi", "bad"], ["-abi", "bad"], ["-a", "--integer", "bad"],
        ["-a", "--integer", "3"], ["-i", "3", "-i", "4"], ["-a", "--pick"],
        ["-a", "path", "--pick=x"], ["-a", "--pick=x", "path"], ["-a", "--", "file"],
        ["-a", "--unknown"], ["empty"], ["empty", "--help"], ["child", "run"],
        ["child", "run", "--help"], ["child", "run", "-x"], ["child", "run", "-x", "-y", "1"],
        ["toggle"], ["toggle", "--help"], ["toggle", "--no-fe"], ["toggle", "--no-feature", "-ff"],
        ["toggle", "-f", "--no-feature"], ["toggle", "-fxh"], ["toggle", "-hfx"],
        ["toggle", "--no-feature", "-x"], ["toggle", "-x", "--no-feature"],
    ],
    "numbers": [
        [], ["--help"], ["-i", "１２_３"], ["-i", "123456789012345678901234567890"],
        ["-i", "0" * 4301], ["-i", "\x1c34\x1f"],
        ["-i", "bad", "-i", "1"], ["-i", "bad", "--help"], ["--help", "-i", "bad"],
        ["--scale=-0.0"], ["--scale", "1e-1000"], ["--scale=inf"], ["--scale=nan"],
        ["--scale=\U00011de0"],
        ["--scale", "1", "--scale", "bad"],
        ["--ids", "-02", "0_4"], ["--ids", "3", "bad"], ["--ids", "3", "2"],
        ["--choice=0.0"], ["--choice=2"], ["--maybe"], ["--maybe=01"], ["--maybe=42"],
        ["--unit", "ab"], ["--unit=c", "-.１２"], ["--label"], ["--label=-42"],
        ["--note", "red"], ["--note=42"],
    ],
    "format": [
        [], ["--help"], ["--mode", "text", "--fast", "--choice", "a"], ["--mode", "invalid"], ["--unknown"],
        ["empty", "--help"], ["empty", "--nil", "ok", "--a", "value"], ["empty", "--nil"],
        ["hidden", "--help"], ["hidden", "--param1"], ["hidden", "--param1", "--param2"],
    ],
    "blank_help": [[], ["format"], ["print"], ["parse"]],
    "display_labels": [[], ["--help"], ["bad"], ["5"], ["2", "a", "b"]],
    "counts": [
        [], ["a"], ["a", "b"], ["a", "b", "c", "d", "e"],
        ["--", "a", "b"], ["a", "--", "--", "b"], ["a", "b", "-v", "c"],
        ["a", "-v", "b", "c"], ["a", "b", "--", "-v"],
        ["--pair", "-v", "--flag", "a", "b"], ["--pair", "a", "--", "b"],
        ["--pair=x", "y"], ["--maybe", "--flag", "a", "b"], ["--maybe=", "a", "b"],
        ["--items", "--flag", "a", "b"], ["--items=x", "a", "b"], ["--help"],
    ],
    "groups": [[], ["--help"], ["foo", "check", "--help"], ["foo", "check"],
               ["--first", "a", "-v", "--alt=b", "foo", "check", "--long-setting", "c"]],
    "explicit_args": [[], ["first"], ["--", "-x"], ["first", "extra"], ["--help"]],
    "reader": [
        [],
        ["--help"],
        ["--it"],
        ["--in"],
        ["--items"],
        ["--items", "red", "green"],
        ["--items=red", "green"],
        ["--items", "-0.125", "-.９", "--verbose"],
        ["--items", "-\U00011de0"],
        ["--item-kind=blue", "--items", "red"],
        ["--items", "red", "--", "tail"],
        ["--help=none"],
        ["-=", "--help"],
        ["-=value"],
        ["-hhh=x"],
        ["-hh-x"],
        ["-hx"],
        ["--label", "--items", "a"],
        ["--unknown", "red", "--help"],
        ["--items", "one", "--items=two", "--verbose", "--verbose"],
        [
            "--items",
            "red",
            "--output",
            "dir/file",
            "--label",
            "☃",
            "--input-path",
            ".//x/",
            "--item-kind",
            "long-blue",
        ],
        ["--verbose=x", "--items", "red"],
        ["--items", "a", "--debug", "--locations", ".", "foo//bar"],
        ["--items", "a", "--locations=/foo/./bar"],
    ],
    "commands": [
        [],
        ["--help"],
        ["unknown"],
        ["--", "read"],
        ["--", "--help"],
        ["read", "--help"],
        ["write", "--help"],
        ["--label", "sample", "read"],
        ["read", "--first", "dir/a", "--second", "dir/b"],
        ["write"],
        ["write", "--text", "okay"],
        ["write", "--text"],
        ["read", "--text", "a"],
        ["--other", "write"],
        ["--other", "write", "--text", "ok", "extra"],
    ],
    "positionals": [
        [], ["check"], ["check", "base"], ["check", "base", "compare"],
        ["format", "base", "compare", "-v"], ["-vv", "format", "/a", "./b"],
        ["check", "--verbose", "base", "compare", "-cjson"],
        ["check", "-vcjson", "base", "compare"],
        ["check", "-c", "text", "base", "compare"],
        ["check", "--mode=text", "base", "compare"],
        ["check", "--", "-base", "--compare"],
        ["check", "base", "compare", "extra"], ["other", "base", "compare"],
        ["check", "base", "compare", "--mode", "missing"],
        ["-vh"], ["-hv"], ["-v=1"], ["-hv=xx"], ["-vh=xx"], ["-hc"], ["-hc", "other"],
        ["check", "base", "compare", "--"], ["check", "base", "compare", "-v", "--"],
        ["check", "base", "compare", "extra", "--"], ["-vv=1"], ["-vx", "check", "b", "c"],
        ["--mo", "json", "check", "base", "compare"],
    ],
    "many_positionals": [
        [], ["--"], ["one"], ["./one", "two/./three"], ["-v", "one", "two"],
        ["one", "-v", "two"], ["one", "--", "-v", "--"], ["--", "--", "tail"],
        ["one", "--unknown", "two"], ["--unknown", "one"], ["one", "--help"],
    ],
    "flag_actions": [[], ["--help"], ["-v"], ["-vvv"], ["-vqvfq"], ["-s", "-n", "--pi", "--toggle"],
                     ["-q", "-q", "-q"], ["--off"], ["--off=x"], ["-s=x"], ["-v=3"], ["-vh"],
                     ["-v=f", "--help"], ["--help", "--off=x"], ["-f", "extra"]],
    "method_args": [[]],
    "known_args": [
        [], ["--help"], ["--foo", "F", "--bar", "--baz"], ["--foo"],
        ["one", "two", "--unknown", "-v", "three"], ["-vvv", "π", "one", "两"],
        ["-vx", "--foo", "F"], ["a", "--", "b", "--", "c"], ["--", "--", "tail"],
        ["commands", "run"], ["commands", "--unknown", "run", "--flag", "--child", "tail"],
        ["commands", "--parent=x", "run", "a", "--flag", "b"], ["commands", "bad"],
        ["commands", "--unknown"], ["commands", "run", "--help"],
        ["commands", "--parent=x", "--before", "r", "--flag", "--after"], ["repeat"],
    ],
    "numeric_defaults": [[], ["--help"], ["word"], ["--amount", "2"], ["--amount=2", "word"],
                         ["--amount", "bad", "--help"], ["--help", "--amount", "bad"],
                         ["range", "--big", "4999", "100000000000000000001"],
                         ["radix", str(2**80)], ["radix", str(2**80 + 3)], ["radix", "--help"]],
    "two": [[], ["--help"], ["--mo=lar"], ["--flag"], ["--paths", "one", "two"]],
    "optional_commands": [
        [], ["-v"], ["run"], ["r", "--value", "x"], ["-v", "start", "--value=-v"],
        ["list", "a"], ["ls"], ["invalid"], ["--help"], ["r", "--help"], ["start", "--bogus"],
        ["--", "run"], ["absent"], ["absent", "run"], ["absent", "run", "--mark"],
        ["absent", "t"], ["absent", "--help"], ["required"], ["required", "r", "--value=1"],
        ["required", "list"], ["required", "--help"], ["required", "r", "--help"],
        ["required", "bad"], ["required", "--", "list"],
        ["named"], ["named", "bad"], ["named", "g"], ["named", "go-now", "--help"],
        ["named", "--help"], ["empty"], ["empty", "bad"], ["empty", "--help"],
        ["empty-required"], ["empty-required", "--key=ok"], ["empty-required", "bad"],
        ["named", "two words"], ["named", ""], ["named", "Δ"], ["dispatch"],
        ["dispatch", "r", "--value=selected"], ["dispatch", "ls", "name"],
    ],
    "spellings": [[], ["+h"], ["++help"], ["++hel"], ["--help"], ["++value=x"], ["/v", "v"],
                  ["+xz"], ["+x+z"], ["+xZ"], ["+"], ["++v", "x"], ["--", "++value"],
                  ["abbrev"], ["abbrev", "-h"], ["abbrev", "-foo"], ["abbrev", "-foob=x"],
                  ["abbrev", "-fabc"], ["abbrev", "-foor", "y"], ["abbrev", "-foobar=a"],
                  ["abbrev", "-3-2"], ["abbrev", "-f", "-2"], ["abbrev", "--help"]],
}


# Start CPython once per program, then fork for each command line. Most of a short run is startup.
REFERENCE = """
import argparse, json, os, runpy, sys, tempfile, traceback
import _colorize, gettext, shutil, textwrap
source, results = sys.argv[1], []
sys.path[0] = os.path.dirname(source)
for arguments, environment in json.load(sys.stdin):
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        if not (child := os.fork()):
            os.dup2(out.fileno(), 1), os.dup2(err.fileno(), 2)
            os.environ.update(environment)
            sys.argv = [source, *arguments]
            status = 0
            try:
                runpy.run_path(source, run_name="__main__")
            except SystemExit as stop:
                status = stop.code or 0
                if not isinstance(status, int):
                    print(status, file=sys.stderr)
                    status = 1
            except BaseException:
                traceback.print_exc()
                status = 1
            sys.stdout.flush(), sys.stderr.flush()
            os._exit(status)
        status = os.waitstatus_to_exitcode(os.waitpid(child, 0)[1])
        out.seek(0), err.seek(0)
        results.append((status, out.read().decode("latin-1"), err.read().decode("latin-1")))
json.dump(results, sys.stdout)
"""


def references(python, source, samples):
    completed = subprocess.run(
        [python, "-c", REFERENCE, source], input=json.dumps(samples), capture_output=True, text=True,
        timeout=60, check=True,
    )
    return [
        (status, out.encode("latin-1"), err.encode("latin-1"))
        for status, out, err in json.loads(completed.stdout)
    ]


def parts() -> dict[str, Path | None]:
    """The independent parts of this suite, with the program each one builds."""
    return {**{name: FIXTURES / f"{name}.py" for name in CASES}, "literal_default": None, "refusals": None}


def result(command, env):
    completed = subprocess.run(
        command, env=env, capture_output=True, timeout=30, check=False
    )
    return completed.returncode, completed.stdout, completed.stderr


def main():
    options = argparse.ArgumentParser(description=__doc__)
    options.add_argument("--compiler", required=True, type=Path)
    options.add_argument("--runtime", required=True, type=Path)
    options.add_argument("--python", default=sys.executable)
    options.add_argument("--clang", default="clang")
    options.add_argument("--target")
    options.add_argument("--lto-linker", type=Path)
    options.add_argument("--opt-levels", nargs="+", default=["0", "3"])
    options.add_argument("--sanitize", action="store_true")
    options.add_argument("--only", nargs="+", choices=list(parts()), default=list(parts()), help="run only these parts")
    args = options.parse_args()
    compile_flags = [
        "--quiet",
        "--clang",
        args.clang,
        "--runtime",
        args.runtime.resolve(),
    ]
    if args.target:
        compile_flags += ["--target", args.target]
    if args.lto_linker:
        compile_flags += ["--lto-linker", args.lto_linker.absolute()]
    if args.sanitize:
        compile_flags += ["--sanitize"]
    checks = 0
    with tempfile.TemporaryDirectory(prefix="imre-argparse-") as directory:
        for name, cases in CASES.items():
            if name not in args.only:
                continue
            source = FIXTURES / (name + ".py")
            native = Path(directory) / name
            samples = [(arguments, 80, False) for arguments in cases]
            for width in (16, 34, 55, 111):
                for arguments in (["--help"], ["--not-an-option"]):
                    samples.extend((arguments, width, color) for color in (False, True))
                if name == "spellings":
                    samples.extend(([mode, "--unknown"], width, color) for mode in ("bare", "pos") for color in (False, True))
                if name == "groups":
                    samples.extend((["foo", "check", "--help"], width, color) for color in (False, True))
                if name == "blank_help":
                    samples.extend(([], width, color) for color in (False, True))
            # How COLUMNS is read does not depend on the parser.
            if name == "reader":
                for width in (" 34\t", "+3_4", "٣٤", "3__4", "9" * 20, "0" * 4300 + "34"):
                    samples.append((["--help"], width, False))
                for separator in ("\x1c", "\x1d", "\x1e", "\x1f"):
                    samples.append((["--help"], separator + "34" + separator, False))
            settings = [
                {"COLUMNS": str(width), "PYTHON_COLORS": "1" if color else "0"} for _, width, color in samples
            ]
            expectations = references(
                args.python, str(source), [(sample[0], env) for sample, env in zip(samples, settings)]
            )
            for level in args.opt_levels:
                subprocess.run(
                    [
                        args.compiler,
                        "build",
                        source,
                        "-o",
                        native,
                        "--opt-level",
                        level,
                        *compile_flags,
                    ],
                    check=True,
                )
                for (arguments, width, color), env, expected in zip(samples, settings, expectations, strict=True):
                    actual = result(
                        [native, *arguments],
                        {**os.environ, **env, "ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1"},
                    )
                    if expected != actual:
                        raise AssertionError(
                            (name, arguments, width, color, expected, actual)
                        )
                    checks += 1
        if "literal_default" in args.only:
            # An integer written in the source is already a value. A large hex
            # default/const remains usable even when decimal argv conversion is limited.
            source = Path(directory) / "literal_default.py"
            literal = "0x" + "f" * 600
            source.write_text(
                "import argparse\ndef read():\n    parser = argparse.ArgumentParser()\n"
                f"    parser.add_argument('-n', nargs='?', type=int, default={literal}, const={literal})\n"
                "    parser.add_argument('--choice', type=int, choices=[2], metavar='N')\n"
                "    return parser.parse_args()\n"
                f"try:\n    print(read().n == {literal})\n"
                "except ValueError as error:\n    print('ValueError', str(error))\n"
            )
            native = Path(directory) / "bin" / source.name
            native.parent.mkdir()
            env = {**os.environ, "PYTHONINTMAXSTRDIGITS": "640", "PYTHON_COLORS": "0"}
            for level in args.opt_levels:
                subprocess.run([args.compiler, "build", source, "-o", native, "--opt-level", level, *compile_flags], check=True)
                for arguments in ([], ["-n"], ["-n", "1" + "0" * 650], ["--help"], ["--choice", "3"]):
                    expected = result([args.python, source, *arguments], env)
                    actual = result([native, *arguments], env)
                    if actual != expected:
                        raise AssertionError(("literal_default", arguments, level, expected, actual))
                    checks += 1
        if "refusals" in args.only:
            # The successful guard relies on a stable receiver and a read-only field.
            source = Path(directory) / "bad_field.py"
            prelude = "from argparse import ArgumentParser\nfrom pathlib import Path\ndef read():\n    p = ArgumentParser()\n    p.add_argument('--out', type=Path)\n    return p.parse_args()\na = read()\n"
            invalid_field_reads = [
                "a.out = Path('else')",
                "print(a.out.name)",
                "if a.out:\n    a = read()\n    print(a.out.name)",
                "if a.out is None:\n    print(a.out.name)",
                "if None is not a.out:\n    a = read()\n    print(a.out.name)",
                "if a.out is None:\n    pass\nelse:\n    a = read()\n    print(a.out.name)",
            ]
            for statement in invalid_field_reads:
                source.write_text(prelude + statement + "\n")
                check = subprocess.run(
                    [args.compiler, "check", source], capture_output=True, check=False
                )
                if check.returncode != 1:
                    raise AssertionError(statement)
            # A repeated parse must share the same mutable list until overridden.
            source.write_text(
                "import argparse\np = argparse.ArgumentParser()\n"
                "p.add_argument('--items', nargs='+', default=['first'])\n"
                "args = p.parse_args()\nargs.items.append('last')\nprint(p.parse_args().items)\n"
            )
            checked = subprocess.run([args.compiler, "check", source], capture_output=True)
            if checked.returncode != 1 or b"require a single direct parse_args" not in checked.stderr:
                raise AssertionError(checked.stderr)
            # An entry parser cannot escape the local declaration.
            source.write_text(
                "from argparse import ArgumentParser\np = ArgumentParser()\n"
                "alias = p\nalias.add_argument('--out')\nprint(p.parse_args().out)\n"
            )
            checked = subprocess.run([args.compiler, "check", source], capture_output=True)
            if checked.returncode != 1:
                raise AssertionError("escaping entry parser")
            source = Path(directory) / "unchecked_command.py"
            source.write_text(
                "import argparse\nclass Target: pass\n"
                "def run():\n"
                "    parser = argparse.ArgumentParser()\n"
                "    parser.add_argument('--label')\n"
                "    parser.parse_args([], namespace=Target())\n"
                "run()\n"
            )
            checked = subprocess.run([args.compiler, "check", source], capture_output=True)
            if checked.returncode != 1 or b"custom argparse namespace has no fixed native implementation" not in checked.stderr:
                raise AssertionError(checked.stderr)
            # A field unique to one child is accessible only after dispatch.
            commands = (FIXTURES / "commands.py").read_text()
            for wrong in ["print(args.text)", "print(args.first)"]:
                source.write_text(commands.replace("    print(args.label)", "    " + wrong))
                checked = subprocess.run([args.compiler, "check", source], capture_output=True)
                if checked.returncode != 1:
                    raise AssertionError(wrong)
            alias_source = (FIXTURES / "optional_commands.py").read_text()
            source.write_text(alias_source.replace("print(repr(namespace.value))", "print(repr(namespace.name))"))
            checked = subprocess.run([args.compiler, "check", source], capture_output=True)
            if checked.returncode != 1 or b"unknown field" not in checked.stderr:
                raise AssertionError(checked.stderr)
            source.write_text(commands.replace("    return args\n", "    print(args.text)\n    return args\n"))
            checked = subprocess.run([args.compiler, "check", source], capture_output=True)
            if checked.returncode != 1 or b"unknown field" not in checked.stderr:
                raise AssertionError(checked.stderr)
            source.write_text(
                "import argparse\ndef count(args: argparse.Namespace) -> int:\n    return 1\n"
                "print(count(0))  # ty: ignore[invalid-argument-type]\n"
            )
            checked = subprocess.run([args.compiler, "check", source], capture_output=True)
            if checked.returncode != 1 or b"argparse.Namespace requires" not in checked.stderr:
                raise AssertionError(checked.stderr)
            source.write_text(
                "import argparse\n"
                "def parse(choices: list[str]) -> argparse.Namespace:\n"
                "    parser = argparse.ArgumentParser(prog='parser')\n"
                "    parser.add_argument('--item', nargs='+')\n"
                "    return parser.parse_args(choices)\n"
                "print(parse([]).item is None)\n"
            )
            subprocess.run([args.compiler, "check", source], check=True)
    print(
        f"Validated {checks} argparse process comparisons"
    )


if __name__ == "__main__":
    main()
