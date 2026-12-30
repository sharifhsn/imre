"""Linux benchmark harness. Verify every run outside the timed interval."""

import argparse
import csv
import json
import os
from pathlib import Path
import platform
import random
import selectors
import shutil
import statistics
import subprocess
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from prepare import HERE, digest

ENGINES = {
    "control": ("py", "old-O0", "old-O3", "new-O0", "new-O3"),
    "tracked": ("py", "new-O0", "new-O3"),
}
DENSITIES = (0, 25, 100)
ARMS = [
    (shape, density, engine)
    for shape, engines in ENGINES.items()
    for density in DENSITIES
    for engine in engines
]
METRICS = "wall_ns user_us sys_us rss_kib minor_faults major_faults voluntary preemptions".split()
COUNTERS = (
    "alloc_requests requested_bytes nonnull_frees realloc_requests collector_calls "
    "allocating_calls forced_calls allocating_cpu_ns collector_requests collector_bytes"
).split()


def table(path, fields):
    f = path.open("x", newline="", buffering=1)
    writer = csv.writer(f, lineterminator="\n")
    writer.writerow(fields)
    return f, writer


def store(path, data):
    with path.open("x") as f:
        json.dump(data, f, sort_keys=True, indent=2, ensure_ascii=False)
        f.write("\n")


def checked(command, env, *, timeout=600, data=b""):
    result = subprocess.run(
        command, env=env, input=data, capture_output=True, timeout=timeout
    )
    if result.returncode:
        raise RuntimeError(
            f"{command[0]} exited {result.returncode}: "
            + result.stderr.decode(errors="replace")[-2000:]
        )
    return result


def stats(values):
    ordered = sorted(values)
    return {
        "median": statistics.median(values),
        "p95": ordered[(95 * len(ordered) - 1) // 100],
        "min": ordered[0],
        "max": ordered[-1],
    }


def arms(treatments=ARMS, seed=31817):
    # An even Williams design. Each treatment appears once in every
    # position and immediately follows each other treatment once per block.
    n = len(treatments)
    assert n % 2 == 0
    keys = list(treatments)
    random.Random(seed).shuffle(keys)
    pattern = [0]
    for i in range(1, n // 2):
        pattern.extend([i, n - i])
    pattern.append(n // 2)
    rows = [[keys[(i + offset) % n] for i in pattern] for offset in range(n)]
    assert all(set(column) == set(treatments) for column in zip(*rows))
    assert len({pair for row in rows for pair in zip(row, row[1:])}) == n * (n - 1)
    return rows


# The repeated-process check concentrates on O3 and amortizes startup.
# It is separate from the fresh, all-engine comparison above.
REPEATED = [
    (shape, density, "new-O3") for shape in ENGINES for density in DENSITIES
] + [
    (shape, density, engine)
    for shape, engine in (("control", "old-O3"), ("tracked", "py"))
    for density in DENSITIES
]
REPEAT_PASSES = 5


def repeated_rounds():
    return arms(REPEATED, 8011) + arms(REPEATED, 8012)


class Run:
    def __init__(self, args):
        self.args = args
        if not __debug__ or sys.version_info[:3] != (3, 14, 5):
            raise RuntimeError("use CPython 3.14.5 with assertions enabled")
        self.root = args.directory.resolve()
        self.out = self.root / "results"
        self.bin = self.root / "bin"
        self.out.mkdir(exist_ok=True)
        self.bin.mkdir(exist_ok=True)
        os.chdir(self.root)
        self.manifest = json.loads(Path("manifest.json").read_text())
        for name, expected in self.manifest["sha256"].items():
            assert digest(Path(name)) == expected, name
        self.env = {
            k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH") if k in os.environ
        }
        self.env.update(
            LANG="C.UTF-8",
            LC_ALL="C.UTF-8",
            TZ="UTC",
            PYTHONHASHSEED="0",
            PYTHONPATH=str(self.root / "components"),
            PYTHON_COLORS="0",
            PYTHONDONTWRITEBYTECODE="1",
            NO_COLOR="1",
            HOME=str(self.root),
            COLUMNS="80",
            TMPDIR=str(self.root),
        )
        if args.cpu is not None:
            os.sched_setaffinity(0, {args.cpu})
            assert os.sched_getaffinity(0) == {args.cpu}

    def command(self, arm, passes=1):
        shape, density, engine = arm
        target = (
            [sys.executable, "-BSP", f"{shape}/report.py"]
            if engine == "py"
            else [self.bin / f"{shape}-{engine}"]
        )
        return [*target, str(density), str(passes)]

    def verify(self, stdout, passes=1):
        if stdout != self.expected["stdout"].encode() * passes:
            raise RuntimeError(f"stdout mismatch: {stdout[:250]!r}")
        if digest(Path("report.txt")) != self.expected["report_sha256"]:
            raise RuntimeError("report bytes differ from installed CPython reference")

    def reference(self):
        results = []
        for package in ("installed", "components"):
            for arm in ARMS:
                if arm[2] != "py":
                    continue
                env = self.env | {"PYTHONPATH": str(self.root / package)}
                result = checked(self.command(arm), env)
                assert not result.stderr, result.stderr[:400]
                if not results:
                    self.expected = {
                        "stdout": result.stdout.decode(),
                        "report_sha256": digest(Path("report.txt")),
                        "report_bytes": Path("report.txt").stat().st_size,
                    }
                    assert int(result.stdout.split()[1]) == self.manifest["rows"]
                self.verify(result.stdout)
                results.append([package, *arm])
                print("reference", package, *arm, flush=True)
        store(self.out / "reference.json", self.expected | {"verified": results})
        shutil.copyfile("manifest.json", self.out / "manifest.json")

    def launch(self, command, env=None):
        metrics = self.root / "last.metrics"
        result = checked([self.bin / "sample", metrics, *command], env or self.env)
        fields = list(map(int, metrics.read_text().split()))
        assert len(fields) == len(METRICS)
        return result, fields

    def compile(self, compiler, runtime, shape, level, binary, extra=()):
        command = [
            compiler,
            "build",
            f"{shape}/report.py",
            "--no-cache",
            "--quiet",
            "--clang",
            self.args.clang,
            "--opt-level",
            str(level),
            "--runtime",
            runtime,
            "--stdlib-dir",
            self.root / "stdlib",
            "--site-packages",
            self.root / "components",
            "-o",
            binary,
            *extra,
        ]
        result, metrics = self.launch(command)
        assert not result.stderr and not result.stdout, result.stderr[:600]
        return metrics

    def build(self):
        checked(
            [self.args.clang, "-O2", HERE / "sample.c", "-o", self.bin / "sample"],
            self.env,
        )
        tools = {
            "new": (self.args.compiler, self.args.runtime),
            "old": (self.args.previous_compiler, self.args.previous_runtime),
        }
        binaries = {}
        libraries = {}
        f, writer = table(
            self.out / "builds.csv",
            ["trial", "shape", "engine", "bytes", "text", "data", "bss", *METRICS],
        )
        targets = [
            (shape, engine)
            for shape, engines in ENGINES.items()
            for engine in engines
            if engine != "py"
        ]
        with f:
            for trial in range(self.args.trials):
                for shape, engine in (targets if trial % 2 == 0 else targets[::-1]):
                    compiler, runtime = tools[engine[:3]]
                    name = f"{shape}-{engine}"
                    path = self.bin / name
                    metrics = self.compile(compiler, runtime, shape, engine[-1], path)
                    sections = list(
                        map(
                            int,
                            checked(["size", "-B", path], self.env)
                            .stdout.splitlines()[-1]
                            .split()[:3],
                        )
                    )
                    writer.writerow(
                        [trial, shape, engine, path.stat().st_size, *sections, *metrics]
                    )
                    binaries[name] = digest(path)
                    needed = [
                        line.split("[", 1)[1].split("]", 1)[0]
                        for line in checked(["readelf", "-d", path], self.env)
                        .stdout.decode()
                        .splitlines()
                        if "(NEEDED)" in line
                    ]
                    assert needed and not any("libpython" in lib for lib in needed)
                    libraries[name] = sorted(needed)
                    print("build", trial, name, metrics[0] / 1e9, flush=True)
        model = next(
            line.split(":", 1)[1].strip()
            for line in Path("/proc/cpuinfo").read_text().splitlines()
            if line.startswith("model name")
        )
        store(
            self.out / "build.json",
            {
                "tools": {
                    key: [digest(p) for p in pair] for key, pair in tools.items()
                },
                "binaries": binaries,
                "dynamic_libraries": libraries,
                "sample_sha256": digest(self.bin / "sample"),
                "libc": platform.libc_ver(),
                "trials": self.args.trials,
                "clang": checked([self.args.clang, "--version"], self.env)
                .stdout.decode()
                .splitlines()[0],
                "python": sys.version,
                "python_sha256": digest(Path(sys.executable)),
                "system": [
                    platform.system(),
                    platform.release(),
                    platform.machine(),
                    model,
                ],
                "affinity": sorted(os.sched_getaffinity(0)),
            },
        )

    def inputs(self, *, binaries=True, gate=False):
        self.expected = json.loads((self.out / "reference.json").read_text())
        assert self.manifest == json.loads((self.out / "manifest.json").read_text())
        assert len(self.expected["verified"]) == 12
        if binaries:
            build = json.loads((self.out / "build.json").read_text())
            assert sorted(os.sched_getaffinity(0)) == build["affinity"]
            assert digest(Path(sys.executable)) == build["python_sha256"]
            assert digest(self.bin / "sample") == build["sample_sha256"]
            for which, paths in (
                ("new", (self.args.compiler, self.args.runtime)),
                ("old", (self.args.previous_compiler, self.args.previous_runtime)),
            ):
                for path, wanted in zip(paths, build["tools"][which], strict=True):
                    if path is not None:
                        assert digest(path) == wanted, (which, path.name)
            for name, expected in build["binaries"].items():
                assert digest(self.bin / name) == expected
            if gate:
                assert json.loads((self.out / "verified.json").read_text()) == {
                    "arms": [list(row) for row in ARMS],
                    "build": digest(self.out / "build.json"),
                    "reference": digest(self.out / "reference.json"),
                }

    def run_one(self, arm, passes=1):
        # A missing write must never inherit a good hash from the last process.
        Path("report.txt").write_bytes(b"")
        result, metrics = self.launch(self.command(arm, passes))
        assert not result.stderr, result.stderr[:400]
        self.verify(result.stdout, passes)
        return metrics

    def gate(self):
        self.inputs()
        for arm in ARMS:
            metrics = self.run_one(arm)
            print("verified", *arm, metrics[0] / 1e9, metrics[3], flush=True)
        store(
            self.out / "verified.json",
            {
                "arms": ARMS,
                "build": digest(self.out / "build.json"),
                "reference": digest(self.out / "reference.json"),
            },
        )

    def measure(self):
        self.sample_rounds(arms(), "runs.csv", 1)

    def repeat(self):
        self.sample_rounds(repeated_rounds(), "repeated.csv", REPEAT_PASSES)

    def sample_rounds(self, rounds, filename, passes):
        self.inputs(gate=True)
        with (self.out / "lifecycle.csv").open(newline="") as stream:
            rows = list(csv.DictReader(stream))
        assert tuple(int(r["density"]) for r in rows) == DENSITIES
        for row in rows:
            assert int(row["python_after_gc"]) == int(row["after_force"]) == 0
            assert int(row["periodic_drops"]) + int(row["before_force"]) == int(
                row["python_before_gc"]
            )
        extra = ["passes"] if passes != 1 else []
        f, writer = table(
            self.out / filename,
            ["round", "position", "shape", "density", "engine", *extra, *METRICS],
        )
        with f:
            for index, order in enumerate([rounds[-1], *rounds], -1):
                start = time.monotonic()
                for position, arm in enumerate(order):
                    metrics = self.run_one(arm, passes)
                    writer.writerow(
                        [index, position, *arm, *([passes] if extra else []), *metrics]
                    )
                print(
                    "warmup" if index == -1 else f"round {index}",
                    round(time.monotonic() - start, 3),
                    "s",
                    flush=True,
                )
        self.inputs(gate=True)

    def memory(self):
        self.inputs(gate=True)
        f, writer = table(
            self.out / "memory.csv",
            [
                "shape",
                "density",
                "engine",
                "pass",
                "VmRSS_kib",
                "RssAnon_kib",
                "VmHWM_kib",
            ],
        )
        with f:
            for arm in ARMS:
                if arm[-1].endswith("O0"):
                    continue
                passes = self.args.memory_passes
                command = self.command(arm, passes) + ["memory"]
                print("memory", *arm, passes, flush=True)
                with selectors.DefaultSelector() as sel, subprocess.Popen(
                    command,
                    env=self.env,
                    stdout=subprocess.PIPE,
                    stderr=subprocess.PIPE,
                    stdin=subprocess.PIPE,
                ) as process:
                    try:
                        sel.register(process.stdout, selectors.EVENT_READ)
                        for step in range(1, passes + 1):
                            if not sel.select(180):
                                raise TimeoutError(f"pass {step} did not finish: {arm}")
                            line = process.stdout.readline()
                            self.verify(line)
                            status = Path(f"/proc/{process.pid}/status").read_text()
                            sizes = {
                                x.split(":")[0]: int(x.split()[1])
                                for x in status.splitlines()
                                if x.startswith(("VmRSS:", "RssAnon:", "VmHWM:"))
                            }
                            writer.writerow(
                                [
                                    *arm,
                                    step,
                                    sizes["VmRSS"],
                                    sizes["RssAnon"],
                                    sizes["VmHWM"],
                                ]
                            )
                            process.stdin.write(b"next\n")
                            process.stdin.flush()
                        stdout, stderr = process.communicate(timeout=120)
                        assert (
                            not stdout and not stderr and not process.returncode
                        ), stderr[:400]
                    finally:
                        if process.poll() is None:
                            process.kill()
                            process.wait()

    def sanitize(self):
        self.inputs(gate=True)
        env = self.env | {"ASAN_OPTIONS": "detect_leaks=0:halt_on_error=1"}
        passed = []
        for shape in ENGINES:
            binary = self.bin / f"{shape}-asan"
            self.compile(
                self.args.compiler, self.args.runtime, shape, 0, binary, ["--sanitize"]
            )
            for density in DENSITIES:
                Path("report.txt").write_bytes(b"")
                result = checked([binary, str(density), "1"], env)
                assert not result.stderr, result.stderr[:400]
                self.verify(result.stdout)
                print("ASan", shape, density, flush=True)
                passed.append([shape, density])
        store(
            self.out / "asan.json",
            {
                "passed": passed,
                "ASAN_OPTIONS": env["ASAN_OPTIONS"],
                "level": 0,
            },
        )

    def counters(self):
        self.inputs(gate=True)
        f, writer = table(
            self.out / "counters.csv",
            ["shape", "density", "engine", "trial", *COUNTERS, *METRICS],
        )
        with f:
            for shape, engine in (
                ("control", "old-O3"),
                ("control", "new-O3"),
                ("tracked", "new-O3"),
            ):
                compiler, runtime = (
                    (self.args.previous_compiler, self.args.previous_runtime)
                    if engine == "old-O3"
                    else (self.args.compiler, self.args.runtime)
                )
                binary = self.bin / f"{shape}-{engine}-counter"
                obj = binary.with_suffix(".o")
                names = ["malloc", "calloc", "realloc", "posix_memalign", "free"]
                options = ["-fno-builtin", "-O2", "-Wall", "-Wextra", "-Werror"]
                if shape == "tracked":
                    options.append("-DCOLLECT")
                    names.append("imre_record_collect_cycles")
                checked(
                    [self.args.clang, *options, "-c", HERE / "counters.c", "-o", obj],
                    self.env,
                )
                flags = ["-C", f"link-arg={obj}"]
                for name in names:
                    flags.extend(["-C", f"link-arg=-Wl,--wrap={name}"])
                self.compile(compiler, runtime, shape, 3, binary, flags)
                for trial in range(self.args.trials):
                    for density in DENSITIES:
                        Path("report.txt").write_bytes(b"")
                        result, metrics = self.launch([binary, str(density), "1"])
                        self.verify(result.stdout)
                        fields = result.stderr.split()
                        assert (
                            fields[0] == b"COUNTERS"
                            and len(fields) == len(COUNTERS) + 1
                        )
                        values = list(map(int, fields[1:]))
                        assert values[0] > 0
                        if shape == "tracked":
                            assert values[4] > self.manifest["rows"] and values[6] == 1
                        writer.writerow(
                            [shape, density, engine, trial, *values, *metrics]
                        )
                        print(
                            "counters",
                            shape,
                            engine,
                            trial,
                            density,
                            *values,
                            flush=True,
                        )

    def lifecycle(self):
        self.inputs(gate=True)
        binary = self.bin / "tracked-watch"
        obj = binary.with_suffix(".o")
        checked(
            [
                self.args.clang,
                "-O2",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-c",
                HERE / "observe.c",
                "-o",
                obj,
            ],
            self.env,
        )
        flags = ["-C", f"link-arg={obj}"]
        for name in (
            "imre_record_try_new",
            "imre_record_try_new_sized",
            "imre_record_collect_cycles",
        ):
            flags.extend(["-C", f"link-arg=-Wl,--wrap={name}"])
        self.compile(self.args.compiler, self.args.runtime, "tracked", 3, binary, flags)
        f, writer = table(
            self.out / "lifecycle.csv",
            [
                "density",
                "expected_cyclic",
                "python_before_gc",
                "python_after_gc",
                "observed",
                "peak_keys",
                "effective_periodic_calls",
                "periodic_drops",
                "before_force",
                "after_force",
            ],
        )
        with f:
            for density in DENSITIES:
                pages = self.manifest["pages"]
                cyclic = sum((i * 37) % 100 < density for i in range(pages)) * 33
                Path("report.txt").write_bytes(b"")
                ref = checked(
                    [
                        sys.executable,
                        "-BSP",
                        HERE / "lifecycle.py",
                        "tracked/report.py",
                        str(density),
                        "1",
                    ],
                    self.env,
                )
                assert not ref.stderr, ref.stderr[:400]
                lines = ref.stdout.splitlines(keepends=True)
                assert len(lines) == 2 and lines[1].split()[0] == b"CPGC", lines[:2]
                self.verify(lines[0])
                before, after = map(int, lines[1].split()[1:])
                assert before == cyclic and after == 0, (density, before, after, cyclic)
                Path("report.txt").write_bytes(b"")
                test = checked([binary, str(density), "1"], self.env)
                self.verify(test.stdout)
                fields = test.stderr.split()
                assert len(fields) == 7 and fields[0] == b"WEAK", fields[:10]
                values = list(map(int, fields[1:]))
                created, peak, calls, drops, forced, remaining = values
                assert created == pages * 33 and peak <= created and calls <= drops
                assert drops + forced == cyclic and remaining == 0, (
                    density,
                    cyclic,
                    values,
                )
                writer.writerow([density, cyclic, before, after, *values])
                print("lifecycle", density, cyclic, before, after, *values, flush=True)

    def profile(self):
        self.inputs(gate=True)
        passes = self.args.profile_passes
        profiles = []
        for arm in [
            ("control", 100, "old-O3"),
            ("control", 100, "new-O3"),
            ("tracked", 0, "new-O3"),
            ("tracked", 100, "new-O3"),
        ]:
            label = "-".join(map(str, arm))
            exp = f"{label}.er"
            print("profiling", label, passes, flush=True)
            self.run_one(arm)
            Path("report.txt").write_bytes(b"")
            command = [
                "gprofng",
                "collect",
                "app",
                "-p",
                "hi",
                "-F",
                "off",
                "-a",
                "off",
                "-o",
                exp,
                *self.command(arm, passes),
            ]
            start = time.monotonic_ns()
            before = os.times()
            result = checked(command, self.env, timeout=2400)
            after = os.times()
            wall = time.monotonic_ns() - start
            assert not result.stderr, result.stderr[:400]
            heading, sep, stdout = result.stdout.partition(b"\n")
            assert sep and heading.startswith(
                b"Creating experiment directory "
            ), heading
            self.verify(stdout, passes)
            header = checked(["gprofng", "display", "text", "-header", exp], self.env)
            [interval] = [
                line.strip()
                for line in header.stdout.decode().splitlines()
                if line.strip().startswith("Clock-profiling, interval =")
            ]
            data = checked(
                ["gprofng", "display", "text", "-functions", exp],
                self.env,
            )
            assert not data.stderr, data.stderr[:400]
            lines = data.stdout.decode().splitlines()
            assert any("<Total>" in line for line in lines[:12])
            assert "Exclusive Total CPU Time" in "\n".join(lines[:6])
            # Keep the leading exclusive time rows verbatim and lower-ranked
            # collector frames as context. Avoid archiving machine state.
            keep = [
                line
                for i, line in enumerate(lines)
                if i < 84
                or "imre_record_collect_cycles" in line
                or "records::cycles::" in line
            ]
            with (self.out / f"profile-{label}.txt").open("x") as f:
                f.write("\n".join(keep) + "\n")
            profiles.append(
                {
                    "label": label,
                    "passes": passes,
                    "executable_sha256": digest(self.bin / f"{arm[0]}-{arm[2]}"),
                    "clock": interval,
                    "function_lines": len(lines),
                    "saved_lines": len(keep),
                    "profile_wall_ns": wall,
                    "children_user_s": round(
                        after.children_user - before.children_user, 6
                    ),
                    "children_sys_s": round(
                        after.children_system - before.children_system, 6
                    ),
                }
            )
            print(
                "sampled",
                label,
                interval,
                next(line for line in lines if "<Total>" in line),
                flush=True,
            )
        store(
            self.out / "profiles.json",
            {
                "profiles": profiles,
                "tool": checked(["gprofng", "--version"], self.env)
                .stdout.decode()
                .splitlines()[0],
                "settings": "-p hi -F off -a off",
            },
        )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "directory", type=Path, help="working tree created by prepare.py"
    )
    parser.add_argument(
        "--cpu",
        type=int,
        help="limit this harness and children to a single available CPU",
    )
    for key in (
        "compiler",
        "runtime",
        "previous-compiler",
        "previous-runtime",
        "clang",
    ):
        parser.add_argument("--" + key, type=lambda s: Path(s).resolve())
    parser.add_argument(
        "--trials", type=int, default=3, help="build and diagnostic repetitions"
    )
    parser.add_argument("--memory-passes", type=int, default=16)
    parser.add_argument("--profile-passes", type=int, default=40)
    parser.add_argument(
        "steps",
        nargs="+",
        choices=(
            "reference",
            "build",
            "gate",
            "measure",
            "repeat",
            "memory",
            "counters",
            "sanitize",
            "lifecycle",
            "profile",
        ),
    )
    args = parser.parse_args()
    if min(args.trials, args.memory_passes, args.profile_passes) < 1:
        parser.error("trial and pass counts must be positive")
    if set(args.steps) & {"build", "counters", "sanitize", "lifecycle"}:
        if not all((args.compiler, args.runtime, args.clang)):
            parser.error("supply --compiler --runtime --clang for native builds")
    if set(args.steps) & {"build", "counters"}:
        if not all((args.previous_compiler, args.previous_runtime)):
            parser.error(
                "supply --previous-compiler and --previous-runtime for the control"
            )
    run = Run(args)
    for step in args.steps:
        getattr(run, step)()


if __name__ == "__main__":
    main()
