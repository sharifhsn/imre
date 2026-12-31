"""Supplement gprofng with Valgrind diagnostics on the verified O3 executables."""

import argparse
from pathlib import Path
import re
import shutil
import subprocess
import sys

sys.path.insert(0, str(Path(__file__).resolve().parent))
from run import Run, checked, digest, store, table

TARGETS = [
    ("control", 100, "old-O3"),
    ("control", 100, "new-O3"),
    ("tracked", 0, "new-O3"),
    ("tracked", 25, "new-O3"),
    ("tracked", 100, "new-O3"),
]
MEMCHECK = [
    "--leak-check=full",
    "--show-leak-kinds=all",
    "--errors-for-leak-kinds=definite,indirect,possible",
    "--error-exitcode=40",
]
ANNOTATE = ["--auto=no", "--threshold=100", "--show-percs=yes"]
LOSSES = (
    "definitely lost",
    "indirectly lost",
    "possibly lost",
    "still reachable",
    "suppressed",
)


def memstats(log):
    numbers = re.search(
        r"total heap usage:\s*([\d,]+) allocs, ([\d,]+) frees, ([\d,]+) bytes allocated",
        log,
    )
    errors = re.search(r"ERROR SUMMARY: ([\d,]+) errors from ([\d,]+) contexts", log)
    if not numbers or not errors:
        raise ValueError("incomplete Memcheck report")
    fields = list(numbers.groups())
    for kind in LOSSES:
        match = re.search(
            re.escape(kind) + r":\s*([\d,]+) bytes in ([\d,]+) blocks", log
        )
        if match:
            fields.extend(match.groups())
        elif "All heap blocks were freed" in log:
            fields.extend(["0", "0"])
        else:
            raise ValueError(f"missing Memcheck result for {kind}")
    fields.extend(errors.groups())
    return [int(x.replace(",", "")) for x in fields]


def top_rows(text):
    """Return total Ir, selected counts and the leading rows as emitted."""
    lines = text.splitlines()
    [total] = [line for line in lines if line.rstrip().endswith("PROGRAM TOTALS")]
    value = int(total.split()[0].replace(",", ""))
    [start] = [i for i, line in enumerate(lines) if line.endswith("file:function")]
    kept = [total, "", lines[start], lines[start + 1]]
    counts = {}
    for i, line in enumerate(lines[start + 2 :]):
        if not line.strip():
            break
        # Name matches are for this benchmark's specific runtime ABI.
        selected = False
        for key, pattern in (
            ("collect", ":imre_record_collect_cycles "),
            ("regex", ":imre_regex_replace "),
            ("write", "text_memory::TextMemory>::write "),
            ("edge", "records::cycles::Graph>::edge "),
        ):
            if pattern in line:
                assert key not in counts
                counts[key] = int(line.split()[0].replace(",", ""))
                selected = True
        if selected or i < 32 or "records::cycles::" in line:
            kept.append(line)
    assert value > 0 and len(kept) > 20
    return value, counts, "\n".join(kept) + "\n"


def normalize(data, root, installed):
    # Preserve counts and traces. Remove transient process IDs and build roots.
    text = data.replace(str(root) + "/", "")
    if installed != Path("/usr"):
        text = text.replace(str(installed) + "/", "valgrind/")
    text = re.sub(r"==\d+==", "==PID==", text)
    text = re.sub(r"Parent PID: \d+", "Parent PID: PID", text)
    return "\n".join(line.rstrip() for line in text.splitlines()) + "\n"


def summary(root, loader, mode, full):
    if mode == "callgrind":
        records = []
        for key in ("no", "yes"):
            result = checked([loader, "--inclusive=" + key, *ANNOTATE, full], root.env)
            assert not result.stderr, result.stderr[:400]
            records.append(top_rows(result.stdout.decode()))
        (total, excl, top), (other, incl, stacks) = records
        assert total == other
        fields = [total]
        for name in ("collect", "edge", "regex", "write"):
            fields.extend([excl.get(name, 0), incl.get(name, 0)])
        return fields, "Exclusive Ir\n" + top + "\nInclusive Ir\n" + stacks
    output = full.read_text()
    return memstats(output), output


def run_mode(run, mode, tool, annotator, debug, raw):
    if mode == "callgrind":
        names = ["instructions"] + [
            name + "_" + side
            for name in ("collect", "edge", "regex", "write")
            for side in ("exclusive", "inclusive")
        ]
    else:
        names = (
            ["allocations", "frees", "requested_bytes"]
            + [
                kind.replace(" ", "_") + "_" + field
                for kind in LOSSES
                for field in ("bytes", "blocks")
            ]
            + ["errors", "contexts"]
        )
    f, writer = table(
        run.out / f"{mode}.csv",
        ["shape", "density", "engine", "passes", "exit", *names],
    )
    issues = []
    specs = [(arm, 1) for arm in TARGETS]
    if mode == "memcheck":
        specs.append((("tracked", 100, "new-O3"), 3))
    with f:
        for arm, passes in specs:
            label = "-".join(map(str, (mode, *arm, passes)))
            print("start", label, flush=True)
            log = raw / (label + ".log")
            dump = raw / (label + ".out")
            assert not log.exists() and not dump.exists()
            opts = [f"--callgrind-out-file={dump}"] if mode == "callgrind" else MEMCHECK
            command = [
                tool,
                *debug,
                f"--tool={mode}",
                f"--log-file={log}",
                *opts,
                *run.command(arm, passes),
            ]
            Path("report.txt").write_bytes(b"")
            test = subprocess.run(
                command, env=run.env, input=b"", capture_output=True, timeout=2400
            )
            if test.returncode not in ((0, 40) if mode == "memcheck" else (0,)):
                raise RuntimeError(
                    f"{label} exited {test.returncode}, inspect {log.name}"
                )
            assert not test.stderr, test.stderr[:400]
            run.verify(test.stdout, passes)
            if test.returncode:
                issues.append(label)
            fields, report = summary(
                run, annotator, mode, dump if mode == "callgrind" else log
            )
            if mode == "callgrind":
                assert bool(fields[2]) == (arm[0] == "tracked")
            with (run.out / (label + ".txt")).open("x") as dest:
                dest.write(normalize(report, run.root, tool.parent.parent))
            writer.writerow([*arm, passes, test.returncode, *fields])
            print(
                "verified output", label, "exit", test.returncode, *fields, flush=True
            )
    return issues


def startup(run, tool, debug):
    """Locate exit findings that also occur without creating any user objects."""
    args = run.args
    directory = run.root / "startup"
    directory.mkdir()
    source = directory / "report.py"
    source.write_text("pass\n")
    expected = checked([sys.executable, "-BSP", source], run.env)
    assert not expected.stderr and not expected.stdout
    rows = []
    for revision, compiler, runtime in (
        ("old", args.previous_compiler, args.previous_runtime),
        ("new", args.compiler, args.runtime),
    ):
        label = f"startup-{revision}-O3"
        binary = run.bin / label
        log = directory / (label + ".log")
        assert not binary.exists()
        run.compile(compiler, runtime, "startup", 3, binary)
        test = subprocess.run(
            [tool, *debug, "--tool=memcheck", f"--log-file={log}", *MEMCHECK, binary],
            input=b"",
            env=run.env,
            capture_output=True,
            timeout=300,
        )
        assert test.returncode in (0, 40)
        assert (test.stdout, test.stderr) == (expected.stdout, expected.stderr)
        text = normalize(log.read_text(), run.root, tool.parent.parent)
        with (run.out / (label + ".txt")).open("x") as dest:
            dest.write(text)
        rows.append(
            {
                "label": label,
                "executable_sha256": digest(binary),
                "exit": test.returncode,
                "memstats": memstats(text),
            }
        )
        print(label, test.returncode, rows[-1]["memstats"], flush=True)
    run.inputs(gate=True)
    store(
        run.out / "startup.json",
        {
            "build": digest(run.out / "build.json"),
            "source_sha256": digest(source),
            "valgrind_sha256": digest(tool),
            "memcheck": MEMCHECK,
            "runs": rows,
        },
    )
    return int(any(row["exit"] for row in rows))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--cpu", type=int)
    parser.add_argument("--valgrind", type=Path, default=shutil.which("valgrind"))
    parser.add_argument(
        "--library", type=Path, help="optional local VALGRIND_LIB directory"
    )
    parser.add_argument(
        "--debug", type=Path, help="optional root for matching debug symbols"
    )
    parser.add_argument(
        "--startup-only",
        action="store_true",
        help="run only the two empty-program diagnostics",
    )
    tools = ["compiler", "runtime", "previous-compiler", "previous-runtime", "clang"]
    for option in tools:
        parser.add_argument("--" + option, type=Path)
    args = parser.parse_args()
    for option in tools:
        name = option.replace("-", "_")
        path = getattr(args, name)
        if path:
            setattr(args, name, path.resolve())
        elif args.startup_only:
            parser.error("--startup-only requires --" + option)
    if not args.valgrind:
        parser.error("install Valgrind with callgrind_annotate")
    tool = args.valgrind.absolute()
    annotate = tool.with_name("callgrind_annotate")
    debug = [f"--extra-debuginfo-path={args.debug.resolve()}"] if args.debug else []
    lib = args.library.resolve() if args.library else None
    run = Run(args)
    run.inputs(gate=True)
    if lib:
        run.env["VALGRIND_LIB"] = str(lib)
    if args.startup_only:
        return startup(run, tool, debug)
    raw = run.root / "valgrind-raw"
    raw.mkdir()
    version = checked([tool, "--version"], run.env).stdout.decode().strip()
    errors = []
    for mode in ("callgrind", "memcheck"):
        errors.extend(run_mode(run, mode, tool, annotate, debug, raw))
    run.inputs(gate=True)
    store(
        run.out / "valgrind.json",
        {
            "valgrind": version,
            "valgrind_sha256": digest(tool),
            "annotator_sha256": digest(annotate),
            "build": digest(run.out / "build.json"),
            "memcheck": MEMCHECK,
            "annotate": ANNOTATE,
            "nonzero_diagnostics": errors,
        },
    )
    if errors:
        print(
            "Memcheck reported findings. Review memcheck.csv and the matching reports.",
            file=sys.stderr,
        )
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
