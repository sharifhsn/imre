"""Run every native test case and compare it with CPython.

    python3 tests/native.py                        everything
    python3 tests/native.py containers             one topic
    python3 tests/native.py containers/dict_pop    one case (or any prefix)
    python3 tests/native.py --changed              only cases whose generated code or runtime changed
    python3 tests/native.py --shard 1/4            a quarter of everything, for one of four machines
    python3 tests/native.py --bless                rewrite expected diagnostics after an intended change

A case is a program. It lives in one of two places:

    tests/cases/TOPIC.py             small programs, separated by "#--- name" lines
    tests/fixtures/TOPIC/NAME.py     longer programs (or NAME/main.py with its modules)

There are three kinds of case, and the program says which:

    ordinary                         prints and writes exactly what CPython does, at every -O level
    #: raises ValueError             the same, then ends in that exception with CPython's message
    code()  # error: message         the compiler refuses this line, for this reason

See tests/README.md for how to add one.
"""

import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from contextlib import ExitStack
from dataclasses import dataclass, field
import difflib
import hashlib
import os
from pathlib import Path
import re
import shlex
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import traceback

sys.path.insert(0, str(Path(__file__).resolve().parent))
import argparse_cli
import comparison_allocation
import deferred_diff_allocation
import differential
import files
import float_programs
import paths
import processes
from run_suites import run_suite
import upstream_definitions

TESTS = Path(__file__).resolve().parent
CASES, FIXTURES = TESTS / "cases", TESTS / "fixtures"
RELEASE = TESTS.parent / "target" / "release"

# Topics whose fixture directory needs nothing but "run it and compare".
# Directories used by a script in SCRIPTS or by another test are not listed.
FIXTURE_TOPICS = (
    "assignments", "bytes", "callables", "calls", "classes", "comprehensions", "containers",
    "dataclasses", "decoder_optimizations", "expressions", "floats", "fstrings", "inference", "iterables",
    "iterator_pipelines", "json_records", "loop_else", "matching", "module_values", "primitives",
    "string_reuse", "text", "text_limits", "toml_records", "truthiness", "tuple_keys", "unions",
    "unpacking",
)

# Tests that need their own process, descriptor or directory setup. They share this pool,
# with one run for each optimization level.
SCRIPTS = ("io", "workspaces", "imports", "luhn", "base45")
# These hold many independent programs. Each part is a case of its own: processes/timeouts.
DIVIDED = {
    "processes": processes, "files": files, "paths": paths, "differential": differential,
    "argparse_cli": argparse_cli,
}
# Parts that measure or limit a process's memory, so they link the runtime as a user's program does.
ARCHIVE_ONLY = {"processes/pipe_buffer_allocation", "paths/fnmatch_allocation"}

# Checks that need only a directory. They run in this process.
FUNCTIONS = {
    "comparison_allocation": comparison_allocation.check,
    "deferred_diff_allocation": deferred_diff_allocation.check,
    "upstream_definitions": lambda options, directory: upstream_definitions.main(),
}
# These replace the system allocator with GNU ld, so they need a native Linux build without ASan.
ALLOCATOR_CHECKS = ("comparison_allocation", "deferred_diff_allocation")

# Run a program as __main__ with its own directory and Imre's modules importable, although -I hides them.
BOOTSTRAP = (
    f"import runpy, sys; sys.path[:0] = [sys.argv[1], {str(TESTS.parent / 'stdlib')!r}]; path = sys.argv[2]; "
    "sys.argv = [path, *sys.argv[3:]]; runpy.run_path(path, run_name='__main__')"
)
ENVIRONMENT = {"ASAN_OPTIONS": "detect_leaks=1:halt_on_error=1", "LSAN_OPTIONS": "exitcode=23"}
ANNOTATION = re.compile(r"  # error: (.*)$", re.MULTILINE)
IMRE_ERROR = re.compile(r"(?P<file>[^\n]+?):(?P<line>\d+):\d+: Imre: (?P<message>[^\n]*)")
TY_ERROR = re.compile(r"^error(\[[\w-]+\]): ([^\n]*)\n\s*--> ([^\n]+?:\d+):\d+$", re.MULTILINE)


@dataclass(frozen=True)
class Run:
    """One execution of a built program, repeated under CPython as the reference."""

    args: tuple[str, ...] = ()
    env: dict[str, str] = field(default_factory=dict)
    memory_mib: int | None = None  # address-space limit; Linux without ASan only
    failing_output: bool = False  # provide "failing-output", which opens but rejects writes
    exact_stderr: bool = False
    raises: str | None = None  # this execution ends in an exception, although others do not


ORDINARY = (Run(),)
# How to run the few fixtures that need more than one ordinary execution.
RUNS = {
    "imports/entry_module_attribute_guard": (Run(), Run(args=("deny",), raises="ValueError")),
    "bytes/file_failures": (Run(failing_output=True),),
    "containers/private_join_memory": (Run(), Run(args=("bounded",), memory_mib=96)),
    "fstrings/ascii_integer_limit": (
        Run(),
        *(
            Run(env={"PYTHONINTMAXSTRDIGITS": limit}, exact_stderr=True)
            for limit in ("0", "640", "4301", "2147483647", "640 ", "-1")
        ),
    ),
    "text_limits/": (Run(memory_mib=128),),
}


@dataclass
class Case:
    topic: str
    name: str
    files: dict[str, str]  # relative path -> source, for a program written in tests/cases
    fixture: Path | None = None  # or the program's path in tests/fixtures
    raises: str | None = None
    errors: dict[str, str] = field(default_factory=dict)  # "file:line" -> message
    cpython: str | None = None  # CPython refuses this program too, with this exception
    last_exception_only: bool = False  # known gap: Imre omits the exceptions that led to this one
    check_only: bool = False  # compiles, but is not meant to run
    flags: tuple[str, ...] = ()  # repeat the case with these extra compiler flags
    where: str = ""

    script: bool = False  # NAME is a part of tests/TOPIC.py

    @property
    def id(self) -> str:
        return f"{self.topic}/{self.name}"

    @property
    def rejected(self) -> bool:
        return bool(self.errors)

    @property
    def runs(self) -> tuple[Run, ...]:
        return RUNS.get(self.id) or RUNS.get(self.topic + "/") or ORDINARY


class Failure(Exception):
    """A case did not behave as written."""


# --- Reading cases ---------------------------------------------------------------------------


def parse_cases(path: Path) -> list[Case]:
    """Split a topic file into its programs. tests/README.md describes the markers."""
    cases: list[Case] = []
    name = "main.py"
    for number, line in enumerate(path.read_text(encoding="utf-8").split("\n"), 1):
        if line.startswith("#--- "):
            cases.append(Case(path.stem, line[5:].strip(), {"main.py": ""}, where=f"{path}:{number}"))
            name = "main.py"
        elif not cases:
            continue  # the topic's introduction
        elif line.startswith("#+++ "):
            name = line[5:].strip()
            cases[-1].files[name] = ""
        elif line.startswith("#: "):
            add_option(cases[-1], line[3:], f"{path}:{number}")
        else:
            cases[-1].files[name] += line + "\n"
    for case in cases:
        for name, source in case.files.items():
            source = source.strip("\n") + "\n"
            for number, line in enumerate(source.split("\n"), 1):
                if found := ANNOTATION.search(line):
                    case.errors[f"{name}:{number}"] = found[1]
            # Annotations are for the reader. The compiler sees the program without them.
            case.files[name] = ANNOTATION.sub("", source)
    return cases


def add_option(case: Case, option: str, where: str) -> None:
    key, _, value = option.partition(" ")
    if key == "raises":
        case.raises = value
    elif key == "error":  # a diagnostic without a line, or in a file outside the case
        location, _, message = value.partition(": ")
        case.errors[location] = message
    elif key == "cpython-raises":
        case.cpython = value
    elif key == "also":
        case.flags += (value,)
    elif key == "last-exception-only":
        case.last_exception_only = True
    elif key == "compiles":
        case.check_only = True
    elif key != "why":
        raise SystemExit(f"{where}: unknown option {key!r}")


def fixture_cases(topic: str) -> list[Case]:
    root = FIXTURES / topic
    programs = [path for path in root.glob("*.py") if not path.name.startswith("_")]
    return [
        Case(topic, path.parent.name if path.name == "main.py" else path.stem, {}, path, where=str(path))
        for path in sorted([*programs, *root.glob("*/main.py")])
    ]


def load_cases() -> list[Case]:
    cases = [case for path in sorted(CASES.glob("*.py")) for case in parse_cases(path)]
    for topic in FIXTURE_TOPICS:
        cases += fixture_cases(topic)
    for name, source in float_programs.generated().items():
        cases.append(Case("floats", name, {"main.py": source}, where=float_programs.__file__))
    for topic, module in DIVIDED.items():
        cases += [
            Case(topic, name, {}, program, where=str(program or module.__file__), script=True)
            for name, program in module.parts().items()
        ]
    for case in cases:
        case.raises = case.raises or FIXTURE_RAISES.get(case.id)
        case.flags = case.flags or FIXTURE_FLAGS.get(case.id, ())
    ids = [case.id for case in cases]
    if duplicates := {i for i in ids if ids.count(i) > 1}:
        raise SystemExit(f"duplicate cases: {', '.join(sorted(duplicates))}")
    return cases


FIXTURE_RAISES = {
    "module_values/initialization_error": "ValueError",
    "module_values/entry_error": "ValueError",
}
FIXTURE_FLAGS = {"classes/weak_proxy": ("--all-definitions",)}
# These build because the program never reaches part of a library. A check of every definition refuses them.
REACHABLE_ONLY = {"module_values/unused_constants", "module_values/version_guard"}


def diagnostics(output: str, project: Path) -> dict[str, str]:
    """Read compiler errors as {"file:line": message}, in Imre's own form or ty's."""
    output = output.replace(f"{project}/", "").replace(str(project), ".").strip()
    if found := {where: f"{rule} {message}" for rule, message, where in TY_ERROR.findall(output)}:
        return found
    if found := IMRE_ERROR.match(output):
        return {f"{found['file']}:{found['line']}": found["message"]}
    location, _, message = output.partition("\n")[0].rpartition(".py: ")
    return {f"{location}.py" if location else "imre": message}


# --- Running cases ---------------------------------------------------------------------------


def execute(command, cwd: Path, *, env=None, timeout=60, memory_mib=None):
    limit = None
    if memory_mib is not None:
        import resource

        def limit() -> None:
            resource.setrlimit(resource.RLIMIT_AS, (memory_mib << 20, memory_mib << 20))

    return subprocess.run(
        command, cwd=cwd, stdin=subprocess.DEVNULL, capture_output=True, timeout=timeout,
        env={**os.environ, **ENVIRONMENT, **(env or {})}, preexec_fn=limit, check=False,
    )


def snapshot(directory: Path) -> dict[str, bytes | None]:
    """Every file and directory the program left behind."""
    return {
        str(path.relative_to(directory)): None if path.is_dir() else path.read_bytes()
        for path in sorted(directory.rglob("*"))
    }


def exception_report(stderr: bytes) -> list[str]:
    """Exception messages and chaining separators, without Python's stack frames."""
    lines = stderr.decode(errors="replace").splitlines()
    return [line for line in lines if line and not line[0].isspace() and not line.startswith("Traceback")]


def show(label: str, expected, actual) -> str:
    as_lines = lambda value: (  # noqa: E731
        value.decode(errors="backslashreplace") if isinstance(value, bytes) else str(value)
    ).splitlines()
    diff = difflib.unified_diff(as_lines(expected), as_lines(actual), "expected", "actual", lineterm="", n=2)
    return f"{label}\n" + "\n".join(list(diff)[:60])


def listing(errors: dict[str, str]) -> str:
    return "\n".join(f"{where}: {message}" for where, message in sorted(errors.items()))


class Harness:
    def __init__(self, options: argparse.Namespace, scratch: Path) -> None:
        self.options, self.scratch = options, scratch
        self.compiler = str(options.compiler)
        self.limits = sys.platform == "linux" and not options.sanitize
        self.build_timeout = 300 if options.lto_linker else 60
        self.shared = self.link_runtime()
        self.flags = ["--quiet", "--clang", options.clang]
        if options.target:
            self.flags += ["--target", options.target]
        if options.lto_linker:
            # Keep the ld.lld name: it selects the linker flavor.
            self.flags += ["--lto-linker", str(options.lto_linker.absolute())]
        if options.sanitize:
            self.flags.append("--sanitize")
        if options.changed:
            self.passed = options.changed_dir
            self.passed.mkdir(parents=True, exist_ok=True)
            inputs = [Path(__file__), *sorted(TESTS.glob("*.py")), options.runtime, Path(shutil.which(options.clang) or options.clang)]
            self.toolchain = hashlib.sha256(
                b"".join(hashlib.sha256(path.read_bytes()).digest() for path in inputs)
                + repr((self.flags, options.opt_levels, sys.version, options.python)).encode()
            )

    def link_runtime(self) -> Path:
        """Link the runtime once, as a shared library, instead of into every program.

        Linking the archive takes about half of a small program's build. SCRIPTS, FUNCTIONS and
        ARCHIVE_ONLY still link it, as do the wheel, cache and platform suites.
        """
        options = self.options
        if sys.platform != "linux" or options.target or options.lto_linker:
            return options.runtime
        library = self.scratch / "libimre_runtime.so"
        linker = [flag.removeprefix("link-arg=") for flag in os.environ.get("IMREFLAGS", "").split()
                  if flag.startswith("link-arg=-fuse-ld=")]
        result = execute([
            options.clang, "-shared", *linker, "-Wl,--whole-archive", str(options.runtime), "-Wl,--no-whole-archive",
            "-ldl", "-lpthread", "-lm", "-lrt", "-lutil", "-o", str(library),
        ], self.scratch, timeout=self.build_timeout)
        if result.returncode:
            raise SystemExit(f"could not link the shared runtime\n{result.stderr.decode(errors='replace')}")
        return library

    def run(self, case: Case) -> str | None:
        """Raise Failure unless the case behaves as written; return why it was skipped, if it was."""
        if case.script:
            return self.part(case)
        directory = self.scratch / "run" / case.topic / case.name
        directory.mkdir(parents=True)
        program = self.write_program(case, directory / "project")
        try:
            if case.rejected or case.check_only:
                self.check(case, program)
                return None
            key = self.generated_code(case, program, directory) if self.options.changed else None
            if key and key.exists():
                return "unchanged"
            self.compare(case, program, directory)
            if key:
                key.touch()
            return None
        finally:
            shutil.rmtree(directory, ignore_errors=True)

    def write_program(self, case: Case, project: Path) -> Path:
        if case.fixture:
            return self.scratch / "fixtures" / case.fixture.relative_to(FIXTURES)
        for name, source in case.files.items():
            path = project / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(source, encoding="utf-8")
        return project / "main.py"

    def check(self, case: Case, program: Path) -> None:
        for extra in ((), *((flag,) for flag in case.flags)):
            command = [self.compiler, "check", str(program), "--module-root", str(program.parent), *extra]
            result = execute(command, program.parent)
            output = result.stderr.decode(errors="replace")
            if case.check_only:
                if result.returncode or output:
                    raise Failure(f"expected this program to compile\n{output}")
                continue
            if result.returncode != 1:
                raise Failure(f"expected a compiler error, but check exited {result.returncode}\n{output}")
            if (actual := diagnostics(output, program.parent)) != case.errors:
                raise Failure(show("wrong diagnostic", listing(case.errors), listing(actual)))
        if case.cpython:
            reference = self.reference(program, self.scratch, Run())
            if reference.returncode != 1 or not exception_report(reference.stderr)[-1].startswith(case.cpython):
                raise Failure(f"CPython no longer raises {case.cpython}\n{reference.stderr.decode()}")

    def reference(self, program: Path, cwd: Path, run: Run):
        # -I ignores PYTHON* variables, so leave it out when a run sets one.
        isolation = ["-B"] if run.env else ["-I", "-B", "-W", "ignore::SyntaxWarning"]
        start = ["-c", BOOTSTRAP, str(program.parent), str(program)] if not run.env else [str(program)]
        return self.start([self.options.python, *isolation, *start, *run.args], cwd, run)

    def start(self, command: list[str], cwd: Path, run: Run):
        with ExitStack() as cleanup:
            if run.failing_output:
                target = "/dev/full"
                if sys.platform == "darwin":
                    # Reopening the socket succeeds, but writes fail with EDESTADDRREQ.
                    sock = cleanup.enter_context(socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM))
                    sock.set_inheritable(True)
                    target = f"/dev/fd/{sock.fileno()}"
                link = cwd / "failing-output"
                link.symlink_to(target)
                cleanup.callback(link.unlink)
            return execute(command, cwd, env=run.env, memory_mib=run.memory_mib)

    def build(self, program: Path, binary: Path, *extra: str):
        command = [
            self.compiler, "build", str(program), "--module-root", str(program.parent),
            "-o", str(binary), "--runtime", str(self.shared), *self.flags, *extra,
        ]
        return execute(command, self.scratch, timeout=self.build_timeout)

    def compare(self, case: Case, program: Path, directory: Path) -> None:
        if case.fixture and case.id not in REACHABLE_ONLY:
            # Building skips definitions the program never reaches; check does not.
            result = execute([self.compiler, "check", str(program), "--module-root", str(program.parent)], self.scratch)
            if result.returncode or result.stderr:
                raise Failure(f"check failed\n{result.stderr.decode(errors='replace')}")
        runs = [run for run in case.runs if self.limits or run.memory_mib is None]
        references = []
        for index, run in enumerate(runs):
            cwd = directory / f"cpython-{index}"
            cwd.mkdir()
            result = self.reference(program, cwd, run)
            if not run.exact_stderr:
                self.verify_outcome(run.raises or case.raises, "CPython", result)
            references.append((result, snapshot(cwd)))
        for level in self.options.opt_levels:
            for extra in ((), *((flag,) for flag in case.flags)):
                binary = directory / "program"
                archive = ("--runtime", str(self.options.runtime)) if any(run.memory_mib for run in runs) else ()
                built = self.build(program, binary, "--opt-level", level, *extra, *archive)
                label = " ".join([f"-O{level}", *extra])
                if built.returncode or built.stderr:
                    raise Failure(f"build failed at {label}\n{built.stderr.decode(errors='replace')}")
                for index, (run, (expected, files)) in enumerate(zip(runs, references, strict=True)):
                    cwd = directory / f"native-{index}"
                    cwd.mkdir()
                    actual = self.start([str(binary), *run.args], cwd, run)
                    self.verify(case, label, run, expected, actual)
                    if (left := snapshot(cwd)) != files:
                        raise Failure(show(f"files differ from CPython at {label}", files, left))
                    shutil.rmtree(cwd)
                binary.unlink()

    def verify_outcome(self, raises: str | None, label: str, result) -> None:
        report = exception_report(result.stderr)
        if raises is None:
            good = result.returncode == 0 and not result.stderr
        else:
            good = result.returncode == 1 and bool(report) and f"{report[-1]}:".startswith(f"{raises}:")
        if not good or b"Sanitizer" in result.stderr:
            wanted = f"to end in {raises}" if raises else "to succeed quietly"
            stderr = result.stderr.decode(errors="replace")[-4000:]
            raise Failure(f"expected {label} {wanted}, but it exited {result.returncode}\n{stderr}")

    def verify(self, case: Case, label: str, run: Run, expected, actual) -> None:
        if actual.stdout != expected.stdout:
            raise Failure(show(f"stdout differs from CPython at {label}", expected.stdout, actual.stdout)
                          + f"\nexit {actual.returncode}: {actual.stderr.decode(errors='replace')[-2000:]}")
        if run.exact_stderr:
            if (actual.returncode, actual.stderr) != (expected.returncode, expected.stderr):
                raise Failure(show(f"stderr differs from CPython at {label}", expected.stderr, actual.stderr))
            return
        raises = run.raises or case.raises
        self.verify_outcome(raises, label, actual)
        ours, theirs = exception_report(actual.stderr), exception_report(expected.stderr)
        if case.last_exception_only:
            ours, theirs = ours[-1:], theirs[-1:]
        if raises and ours != theirs:
            raise Failure(show(f"exception differs from CPython at {label}", expected.stderr, actual.stderr))

    def generated_code(self, case: Case, program: Path, directory: Path) -> Path | None:
        """Name this case by everything that decides its result, without optimizing or linking.

        The front end takes a few milliseconds; clang takes most of a build. Emit the
        LLVM IR, stop before clang, and skip the case if exactly that IR already passed.
        """
        key = self.toolchain.copy()
        inputs = [path for path in sorted(program.parent.rglob("*")) if path.is_file()]
        key.update(repr((case.raises, case.runs, [path.read_bytes() for path in inputs])).encode())
        ir = directory / "program.ll"
        for level in self.options.opt_levels:
            for extra in ((), *((flag,) for flag in case.flags)):
                ir.unlink(missing_ok=True)
                self.build(program, directory / "unused", "--opt-level", level, *extra,
                           "--emit-llvm", str(ir), "--clang", "/bin/false")
                if not ir.is_file():
                    return None
                key.update(ir.read_bytes())
        return self.passed / key.hexdigest()

    def script(self, script: tuple[str, str | None]) -> str | None:
        options, (name, level) = self.options, script
        if check := FUNCTIONS.get(name):
            if name in ALLOCATOR_CHECKS and (not self.limits or options.target):
                return "needs a native Linux build without ASan"
            directory = self.scratch / name
            directory.mkdir()
            try:
                check(options, directory)
            except (AssertionError, subprocess.CalledProcessError) as error:
                raise Failure("".join(traceback.format_exception(error))) from error
            return None
        self.start_script(name, f"{name}-O{level}", options.runtime, [level])
        return None

    def part(self, case: Case) -> str | None:
        key = None
        if self.options.changed and case.fixture:
            directory = self.scratch / "run" / case.topic / case.name
            directory.mkdir(parents=True)
            key = self.generated_code(case, case.fixture, directory)
            if key and key.exists():
                return "unchanged"
        runtime = self.options.runtime if case.id in ARCHIVE_ONLY else self.shared
        self.start_script(case.topic, f"{case.topic}-{case.name}", runtime, self.options.opt_levels, "--only", case.name)
        if key:
            key.touch()
        return None

    def start_script(self, name: str, log_name: str, runtime: Path, levels: list[str], *arguments: str) -> None:
        options = self.options
        command = [
            sys.executable, str(TESTS / f"{name}.py"), *arguments, "--compiler", self.compiler,
            "--runtime", str(runtime), "--python", options.python, "--clang", options.clang,
            "--opt-levels", *levels,
        ]
        if options.target:
            command += ["--target", options.target]
        if options.lto_linker:
            command += ["--lto-linker", str(options.lto_linker.absolute())]
        if options.sanitize:
            command.append("--sanitize")
        with (self.scratch / f"{log_name}.log").open("w+") as log:
            if status := run_suite(command, log, options.kill_failed_children):
                log.seek(0)
                raise Failure(f"exited {status}\n" + "\n".join(log.read().splitlines()[-40:]))


# --- Updating expected diagnostics -------------------------------------------------------------


def bless(harness: Harness, cases: list[Case]) -> int:
    """Rewrite each changed diagnostic where it is written. Review the result with git diff."""
    changed = 0
    for case in cases:
        if not case.rejected:
            continue
        project = harness.scratch / "bless"
        shutil.rmtree(project, ignore_errors=True)
        program = harness.write_program(case, project)
        result = execute([harness.compiler, "check", str(program), "--module-root", str(project)], project)
        if result.returncode != 1:
            print(f"{case.id}: not blessed, because check exited {result.returncode}")
            continue
        errors = diagnostics(result.stderr.decode(errors="replace"), project)
        if errors != case.errors:
            path, _, line = case.where.rpartition(":")
            annotate(Path(path), case, errors)
            changed += 1
    print(f"Rewrote {changed} cases. Review them with: git diff {CASES.relative_to(TESTS.parent)}")
    return 0


def annotate(path: Path, case: Case, errors: dict[str, str]) -> None:
    text = path.read_text(encoding="utf-8")
    before, marker, rest = text.partition(f"#--- {case.name}\n")
    body, following, after = rest.partition("\n#--- ")
    options = [line for line in body.split("\n") if line.startswith("#: ") and not line.startswith("#: error ")]
    program = render(case.files, errors)
    path.write_text(before + marker + "\n".join([*options, program]) + following + after, encoding="utf-8")


def render(files: dict[str, str], errors: dict[str, str]) -> str:
    """Write a case's files with each diagnostic on its own line of the program."""
    remaining, blocks, options = dict(errors), [], []
    for name, source in files.items():
        lines = source.rstrip("\n").split("\n")
        for number in range(1, len(lines) + 1):
            if (message := remaining.pop(f"{name}:{number}", None)) is not None:
                lines[number - 1] += f"  # error: {message}"
        blocks += lines if name == "main.py" else [f"#+++ {name}", *lines]
    options = [f"#: error {where}: {message}" for where, message in remaining.items()]
    return "\n".join([*options, *blocks]) + "\n"


# --- Command line ----------------------------------------------------------------------------


def parse_options() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    clang = next((name for name in ("clang-18", "clang") if shutil.which(name)), "clang")
    parser.add_argument("filters", nargs="*", help="topics, cases or prefixes (default: everything)")
    parser.add_argument("--compiler", type=Path, default=RELEASE / "imre")
    parser.add_argument("--runtime", type=Path, default=RELEASE / "libimre_runtime.a")
    parser.add_argument("--python", default=sys.executable, help="CPython 3.14 to compare with")
    parser.add_argument("--clang", default=clang)
    parser.add_argument("--target")
    parser.add_argument("--lto-linker", type=Path)
    parser.add_argument("--opt-levels", nargs="+", choices=["0", "1", "2", "3"], default=["0", "3"])
    parser.add_argument("--sanitize", action="store_true", help="build with AddressSanitizer")
    parser.add_argument("--workers", type=int, default=getattr(os, "process_cpu_count", os.cpu_count)() or 1)
    parser.add_argument("--changed", action="store_true", help="skip programs whose generated code already passed")
    parser.add_argument("--bless", action="store_true", help="accept the compiler's current diagnostics")
    parser.add_argument("--list", action="store_true", help="print the selected cases and stop")
    parser.add_argument("--shard", metavar="I/N", help="run one of N equal shares, for N machines")
    parser.add_argument("--slowest", type=int, default=0, metavar="N", help="print the N slowest cases")
    parser.add_argument("--kill-failed-children", action="store_true",
                        help="stop processes left behind by a failed script (POSIX)")
    options = parser.parse_args()
    options.compiler, options.runtime = options.compiler.resolve(), options.runtime.resolve()
    if os.path.dirname(options.python):
        options.python = os.path.abspath(options.python)
    lld = shutil.which(options.clang.replace("clang", "ld.lld")) or shutil.which("ld.lld")
    if sys.platform == "linux" and lld and not options.lto_linker:
        # Imre links its own toolchain with LLD, but --clang selects the slower system linker.
        os.environ["IMREFLAGS"] = f"{os.environ.get('IMREFLAGS', '')} -C link-arg=-fuse-ld=lld"
    options.changed_dir = TESTS.parent / "target" / "native-tests"
    return options


def main() -> int:
    options = parse_options()
    selects = lambda name: not options.filters or any(  # noqa: E731
        name == f or name.startswith(f if "/" in f else f + "/") for f in options.filters
    )
    cases = [case for case in load_cases() if selects(case.id)]
    scripts = {f"{name}/script-O{level}": (name, level) for name in SCRIPTS for level in options.opt_levels}
    scripts |= {f"{name}/script": (name, None) for name in FUNCTIONS}
    scripts = [(label, script) for label, script in scripts.items() if selects(label)]
    if options.shard:
        index, count = map(int, options.shard.split("/"))
        if not 1 <= index <= count:
            raise SystemExit("--shard must be from 1/N to N/N")
        cases, scripts = cases[index - 1 :: count], scripts[index - 1 :: count]
    if options.list:
        print("\n".join([*(label for label, _ in scripts), *(case.id for case in cases)]))
        return 0
    if not cases and not scripts:
        raise SystemExit(f"no case matches {shlex.join(options.filters)}; try --list")
    version = execute([options.python, "-I", "-c", "import sys; print(sys.implementation.name, *sys.version_info[:2])"], TESTS)
    if version.stdout.split() != [b"cpython", b"3", b"14"]:
        raise SystemExit(f"--python must be CPython 3.14, not {version.stdout.decode().strip()}")

    with ExitStack() as cleanup:
        if options.changed:
            # Generated code contains source paths, so a repeated run needs the same ones.
            scratch = options.changed_dir / "scratch"
            shutil.rmtree(scratch, ignore_errors=True)
            scratch.mkdir(parents=True)
            cleanup.callback(shutil.rmtree, scratch, ignore_errors=True)
        else:
            scratch = cleanup.enter_context(tempfile.TemporaryDirectory(prefix="imre-native-"))
        harness = Harness(options, Path(scratch).resolve())
        # Copy fixtures, so that nothing a program or CPython writes can reach the repository.
        for topic in {case.topic for case in cases if case.fixture and not case.script}:
            shutil.copytree(FIXTURES / topic, harness.scratch / "fixtures" / topic,
                            ignore=shutil.ignore_patterns("__pycache__"))
        if options.bless:
            return bless(harness, cases)
        started = time.monotonic()
        failures, times, skipped = [], [], 0

        def timed(name: str, function, argument):
            began = time.monotonic()
            try:
                return name, function(argument), None, time.monotonic() - began
            except (Failure, subprocess.TimeoutExpired) as error:
                return name, None, str(error), time.monotonic() - began

        # Rejections take milliseconds, so they fill in the end of the run.
        cases.sort(key=lambda case: (case.rejected, not case.script, -(case.fixture.stat().st_size if case.fixture else 0)))
        with ThreadPoolExecutor(options.workers) as pool:
            pending = [pool.submit(timed, label, harness.script, script) for label, script in scripts]
            pending += [pool.submit(timed, case.id, harness.run, case) for case in cases]
            where = {case.id: case.where for case in cases}
            for done in as_completed(pending):
                name, skip, error, elapsed = done.result()
                times.append((elapsed, name))
                skipped += skip is not None
                if error is not None:
                    failures.append(name)
                    print(f"FAIL {name}  {where.get(name, '')}\n{error}\n", flush=True)
        for elapsed, name in sorted(times, reverse=True)[: options.slowest]:
            print(f"{elapsed:6.2f}s  {name}")
        rejected = sum(case.rejected for case in cases)
        print(
            f"{len(times) - len(failures)} passed, {len(failures)} failed in {time.monotonic() - started:.1f}s: "
            f"{len(cases) - rejected} programs at -O{',-O'.join(options.opt_levels)}, {rejected} rejections, "
            f"{len(scripts)} scripts" + (f"; {skipped} unchanged" if options.changed else "")
        )
        if failures:
            print(f"Rerun: python3 tests/native.py {shlex.join(sorted(failures))}")
        return bool(failures)


if __name__ == "__main__":
    raise SystemExit(main())
