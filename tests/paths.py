"""Compare sealed POSIX paths, directory consumption, and filesystem effects."""

import argparse
import os
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

if sys.flags.optimize:
    raise SystemExit("validation requires Python assertions")

sys.path.insert(0, str(Path(__file__).resolve().parent))
import files

FIXTURES = Path(__file__).resolve().parent / "fixtures" / "paths"

# Native paths retain Imre's Unicode-scalar string domain. Unix surrogateescape
# names cannot be represented; exercise the explicit boundary and retry cleanup.
INVALID_NAMES = """from pathlib import Path
import os
for turn in range(4):
    assert os.listdir(b'invalid-names')[0] == b'\\xff.json'
    try:
        os.listdir('invalid-names')
        print('unexpected text name')
    except UnicodeDecodeError:
        pass
    try:
        for path in Path('invalid-names').iterdir():
            print('unexpected path')
    except UnicodeDecodeError:
        print('invalid directory entry')
    try:
        for path in Path('invalid-names').glob('*.json'):
            print('unexpected glob path')
    except UnicodeDecodeError:
        print('invalid glob entry')
print(Path('input.txt').is_file())
"""


def seed(directory: Path, *, stat_clock: bool = False) -> None:
    directory.mkdir()
    for name, data in {
        "input.txt": "alpha\r\néλ🙂\rzero\0tail\n".encode(),
        "empty.txt": b"",
        "invalid.txt": b"valid prefix\xffinvalid",
        "sentinel.txt": b"preserve this output",
        "output.txt": b"truncate old data completely",
        "denied.txt": b"secret",
    }.items():
        (directory / name).write_bytes(data)
    tree = directory / "tree"
    tree.mkdir()
    for name in ["a.json", "b.json", "c.json", "z.json", "λ.json", "α🙂.json", ".hidden.json", "[a].json", "literal[.json", "upper.JSON", "note.txt"]:
        (tree / name).write_text(name, encoding="utf-8")
    (tree / "nested.json").mkdir()
    (tree / "nested.json" / "inside.json").write_text("ignored descendant")
    (tree / "dangling.json").symlink_to("missing-target")
    (directory / "empty-directory").mkdir()
    (directory / "nested" / "only").mkdir(parents=True)
    (directory / "nested" / "only" / "child.json").write_text("nested")
    for name in ["eager", "lazy", "sorted-eager", "sorted-lazy", "mutate-eager", "mutate-lazy"]:
        (directory / name).mkdir()
        (directory / name / "old.json").write_text("old")
    (directory / "file-link").symlink_to("input.txt")
    (directory / "directory-link").symlink_to("tree", target_is_directory=True)
    (directory / "dangling-link").symlink_to("missing")
    (directory / "loop-a").symlink_to("loop-b")
    (directory / "loop-b").symlink_to("loop-a")
    for index in range(64):
        (directory / f"chain-{index}").symlink_to(
            "input.txt" if index == 63 else f"chain-{index + 1}"
        )
    (directory / "repeated-link").symlink_to("directory-link/../directory-link")
    (directory / "trailing-link").symlink_to("input.txt/")
    (directory / "absolute-link").symlink_to("/tmp", target_is_directory=True)
    (directory / "command").touch(mode=0o755)
    if stat_clock:
        timestamp = directory / "stat-clock"
        timestamp.touch()
        os.utime(timestamp, ns=(-1, 6_100_000_000_123_456_789))
    (directory / "denied").mkdir()
    (directory / "denied" / "secret.json").write_text("secret")
    (directory / "denied").chmod(0)
    (directory / "denied.txt").chmod(0)


def snapshot(directory: Path) -> dict:
    """Capture exact bytes, directory membership, and symlink destinations."""
    # Restore only the fixture's deliberate access barriers after execution.
    (directory / "denied").chmod(0o700)
    (directory / "denied.txt").chmod(0o600)
    result = {}
    for parent, directories, names in os.walk(directory, followlinks=False):
        for name in directories + names:
            path = Path(parent) / name
            mode = path.lstat().st_mode
            value = ("link", os.readlink(path)) if stat.S_ISLNK(mode) else (
                ("directory", None) if stat.S_ISDIR(mode) else ("file", path.read_bytes())
            )
            result[str(path.relative_to(directory))] = value
    return result


def check_fnmatch_allocation(binary: Path) -> None:
    import resource
    import select

    with subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                          stderr=subprocess.PIPE) as child:
        try:
            assert select.select([child.stdout], [], [], 30)[0]
            assert child.stdout.readline() == b"ready\n"
            pages = int(Path(f"/proc/{child.pid}/statm").read_text().split()[0])
            cap = pages * os.sysconf("SC_PAGESIZE") + 512 * 1024
            resource.prlimit(child.pid, resource.RLIMIT_AS, (cap, cap))
            stdout, stderr = child.communicate(b"x", timeout=30)
        finally:
            child.kill()
    observed = (child.returncode, stdout, stderr)
    assert observed == (0, b"refused\nTrue\n", b""), observed


def parts() -> dict[str, Path | None]:
    """The independent parts of this suite, with the program each one builds."""
    return {
        **{path.stem: path for path in sorted(FIXTURES.glob("*.py"))},
        **{path.parent.name: path for path in sorted(FIXTURES.glob("*/main.py"))},
        "invalid_names": None,
        "fnmatch_allocation": None,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True, type=Path)
    parser.add_argument("--runtime", required=True, type=Path)
    parser.add_argument("--python", default=sys.executable)
    parser.add_argument("--clang", default="clang")
    parser.add_argument("--target")
    parser.add_argument("--lto-linker", type=Path)
    parser.add_argument("--opt-levels", nargs="+", choices=["0", "1", "2", "3"], default=["0", "3"])
    parser.add_argument("--sanitize", action="store_true")
    parser.add_argument("--only", nargs="+", choices=list(parts()), default=list(parts()), help="run only these parts")
    args = parser.parse_args()
    assert len(set(args.opt_levels)) == len(args.opt_levels)
    compiler = str(args.compiler.resolve())
    flags = ["--quiet", "--runtime", str(args.runtime.resolve()), "--clang", args.clang]
    if args.target:
        flags += ["--target", args.target]
    if args.lto_linker:
        flags += ["--lto-linker", str(args.lto_linker.absolute())]
    if args.sanitize:
        flags += ["--sanitize"]
    checks = 0
    version = files.run([args.python, "-I", "-c", "import sys; print(sys.version_info >= (3, 14))"], FIXTURES)
    files.check_result(version, None, "CPython version")
    assert version.stdout.strip() == b"True", "path validation requires a CPython 3.14+ oracle; pass --python"
    with tempfile.TemporaryDirectory(prefix="imre-paths-") as directory:
        temporary = Path(directory)
        for name, source in parts().items():
            if source is None or name not in args.only:
                continue
            runner = files.run_with_failing_output if name == "failures" else subprocess.run
            project = temporary / name
            project.mkdir()
            reference_dir = project / "cpython"
            seed(reference_dir, stat_clock=name == "path_stat")
            cwd = "empty-directory" if name == "removed_cwd" else "."
            reference = files.run([args.python, "-E", "-B", str(source)], reference_dir / cwd, limit_descriptors=name == "cleanup", runner=runner)
            files.check_result(reference, None, f"CPython {name}")
            stdout = reference.stdout
            expected_files = snapshot(reference_dir)
            for level in args.opt_levels:
                binary = project / f"native-O{level}"
                built = files.run([compiler, "build", str(source), "--module-root", str(source.parent), "-o", str(binary), "--opt-level", level, *flags], temporary)
                assert built.returncode == 0 and not built.stderr, (name, level, built.stderr.decode())
                native_dir = project / f"imre-O{level}"
                seed(native_dir, stat_clock=name == "path_stat")
                actual = files.run([str(binary)], native_dir / cwd, limit_descriptors=name == "cleanup", runner=runner)
                files.check_result(actual, None, f"Imre {name} O{level}")
                assert actual.stdout == stdout, (name, level, actual.stdout, stdout)
                assert snapshot(native_dir) == expected_files, (name, level, "filesystem effects differ")
                binary.unlink()
                checks += 1
        source = temporary / "invalid_names.py"
        source.write_text(INVALID_NAMES)
        bad = temporary / "invalid-names"
        bad.mkdir()
        if "invalid_names" in args.only and files.write_non_utf8_filename(os.fsencode(bad) + b"/\xff.json"):
            (temporary / "input.txt").touch()
            for level in args.opt_levels:
                binary = temporary / f"invalid-names-O{level}"
                built = files.run([compiler, "build", str(source), "-o", str(binary), "--opt-level", level, *flags], temporary)
                assert built.returncode == 0 and not built.stderr, built.stderr.decode()
                actual = files.run([str(binary)], temporary, limit_descriptors=True)
                files.check_result(actual, None, "invalid filename boundary")
                assert actual.stdout == (b"invalid directory entry\ninvalid glob entry\n" * 4 + b"True\n"), actual.stdout
                binary.unlink()
                checks += 1
        if sys.platform == "linux" and not args.sanitize and "fnmatch_allocation" in args.only:
            for level in args.opt_levels:
                binary = Path(directory) / f"fnmatch-allocation-O{level}"
                subprocess.run([compiler, "build", FIXTURES / "fnmatch_allocation/probe.py",
                                *flags, "--opt-level", level, "-o", binary], check=True)
                check_fnmatch_allocation(binary)
                checks += 1
    print(f"Passed {checks} path checks (optimization levels {args.opt_levels}; ASan={args.sanitize}; CPython 3.14+ oracle)")


if __name__ == "__main__":
    main()
