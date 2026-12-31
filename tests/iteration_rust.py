"""Time one real Rust correction through first surfaced differential verdict.

The pinned compiler remains unchanged. Only a temporary copy of the runtime
is edited. Both arms start from a built, observed mismatch, write identical
source and rebuild with Cargo. Each comparison uses a fresh CPython process
and uncached native compilation. This measures diagnostic latency, not the
performance of emitted code.
"""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import perf_counter_ns as clock
from types import SimpleNamespace

sys.path.insert(0, str(Path(__file__).resolve().parent))
import generalization as g
from generalization_cases import Case


ROOT = Path(__file__).resolve().parents[1]
REPAIRED = """        // The shared kind table also contains qualified names. Use a
        // single projection for builtins, library and user-defined types.
        self.diagnostic_name().rsplit('.').next().unwrap()"""
ORIGINAL = """        self.named().map_or_else(
            || self.kind.name(),
            |descriptor| descriptor.qualified_name().rsplit('.').next().unwrap(),
        )"""
SOURCE = """import csv
try:
    raise csv.Error("oops")
except Exception as fault:
    seen=type(fault)
    print(seen.__module__,seen.__name__,seen.__qualname__)
    print(type(fault).__module__,type(fault).__name__)
"""
FULL = ["O0", "O3", "allO3", "asan"]


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--compiler", type=Path, required=True)
    p.add_argument("--target", type=Path, required=True, help="exclusive Cargo target directory")
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--clang", default="clang-18")
    p.add_argument("--pairs", type=int, default=4)
    p.add_argument("--require-reproducible", action="store_true",
                   help="also fail on byte differences between incremental runtime archives")
    args = p.parse_args()
    if not __debug__ or sys.implementation.name != "cpython" or sys.version_info[:3] != (3, 14, 5):
        p.error("use CPython 3.14.5 with assertions enabled")
    if args.pairs < 2 or args.pairs % 2 or len(os.sched_getaffinity(0)) != 1:
        p.error("use an even number of pairs on one isolated CPU")
    compiler = args.compiler.resolve(strict=True)
    clang = Path(shutil.which(args.clang) or args.clang).absolute()
    target = args.target.resolve()
    cargo = ["cargo", "+1.101.0", "build", "--offline", "--locked", "-j1", "-p", "imre-runtime"]
    env = {k: os.environ[k] for k in ("PATH", "LD_LIBRARY_PATH") if k in os.environ}
    env.update(LANG="C.UTF-8", LC_ALL="C.UTF-8", TZ="UTC", NO_COLOR="1", PYTHON_COLORS="0",
               PYTHONHASHSEED="0", PYTHONDONTWRITEBYTECODE="1", TINT="玉", COLUMNS="80",
               ASAN_OPTIONS="detect_leaks=0:halt_on_error=1")
    build_env = os.environ | {"CARGO_TARGET_DIR": str(target), "RUSTUP_TOOLCHAIN": "1.101.0",
                              "CARGO_INCREMENTAL": "1", "CARGO_PROFILE_DEV_DEBUG": "0"}
    case = Case("exceptionmeta", "library_csv", SOURCE)
    runtime = target / "debug/libimre_runtime.a"
    # Do not permit the rebuilt archive to replace a frozen compiler or runtime.
    if compiler.is_relative_to(target) or args.out.resolve().is_relative_to(target):
        p.error("store compiler and results outside the working target directory")
    with args.out.open("x") as log, TemporaryDirectory() as tmp:
        work = Path(tmp)
        for name in ("Cargo.toml", "Cargo.lock", "rust-toolchain.toml", "README.md"):
            shutil.copy2(ROOT / name, work)
        shutil.copytree(ROOT / "crates", work / "crates")
        src = work / "crates/imre-runtime/src/objects/exceptions.rs"
        fixed = src.read_text()
        assert fixed.count(REPAIRED) == 1
        old = fixed.replace(REPAIRED, ORIGINAL)

        def inputs(body):
            # Every invocation writes one of two fixed source images. Cargo
            # incremental archives may vary even for identical inputs.
            items = [(p.relative_to(work).as_posix(),
                      sha256(body.encode()).hexdigest() if p == src else g.digest(p))
                     for p in sorted(work.rglob("*")) if p.is_file()]
            return sha256(json.dumps(items, separators=(",", ":")).encode()).hexdigest()

        images = (inputs(old), inputs(fixed))
        assert images[0] != images[1]

        def put(**data):
            print(json.dumps(data, sort_keys=True), file=log, flush=True)

        put(phase="context", compiler=g.digest(compiler), driver=g.digest(Path(__file__)),
            python=g.digest(Path(sys.executable)), clang=g.digest(clang),
            oracle=sys.version, source=g.digest(src), lock=g.digest(work / "Cargo.lock"),
            pin=g.digest(work / "rust-toolchain.toml"), cargo=cargo, incremental=True,
            debug=0, cpu=next(iter(os.sched_getaffinity(0))), pairs=args.pairs,
            images=images, rustc=subprocess.check_output(["rustc", "+1.101.0", "-vV"], text=True),
            cargo_version=subprocess.check_output(["cargo", "+1.101.0", "-V"], text=True).strip(),
            require_reproducible=args.require_reproducible)

        def build(body):
            edit = clock()
            stage = src.with_suffix(".pending")
            stage.write_text(body)
            stage.replace(src)
            begin = clock()
            proc = subprocess.run(cargo, env=build_env, cwd=work, capture_output=True, timeout=1200)
            if proc.returncode or b"Compiling imre-runtime " not in proc.stderr:
                raise RuntimeError(proc.stderr.decode()[-1500:])
            return edit, begin, clock()

        def compare(modes):
            stages = {}
            outputs = {}
            verified_at = None

            def observe(phase, argv, environment, output, elapsed, binary):
                nonlocal verified_at
                stages[phase] = elapsed
                outputs[phase] = output
                if (phase == "execute-O0" and output == outputs["oracle"]
                        and all(outputs[s][0] == 0
                                for s in ("check-full", "check-reachable", "compile-O0"))):
                    # The same build also supplies a within-arm cutoff. This
                    # excludes later modes without relying on equal build costs.
                    verified_at = clock()

            probe = SimpleNamespace(compiler=compiler, runtime=runtime, clang=clang, modes=modes,
                                    stdlib_dir=None, observe=observe)
            with TemporaryDirectory() as d:
                root = Path(d)
                site = root / "site"
                site.mkdir()
                row = g.one(probe, root, site, case, env | {"HOME": d, "TMPDIR": d})
                return verified_at, row, stages

        expected = None
        hashes = {False: set(), True: set()}
        times = {"full": [], "focused": []}
        for pair in range(-1, args.pairs):
            order = ("full", "focused")
            if pair % 2:
                order = order[::-1]
            for arm in order:
                build(old)
                previous = g.digest(runtime)
                hashes[False].add(previous)
                assert src.read_bytes() == old.encode()
                _, before, _ = compare(["O0"])
                assert g.digest(runtime) == previous
                ref = before["reference"]
                if expected is None:
                    expected = ref
                assert ref == expected and before["full"] == before["reachable"] == "ok"
                want = bytes.fromhex(ref["stdout"])
                assert want == b"_csv Error Error\n_csv Error\n"
                assert before["O0"] == ref | {"stdout": b"_csv Error Error\n_csv _csv.Error\n".hex()}
                modes = FULL if arm == "full" else ["O0"]
                start, write, built = build(fixed)
                verified_at, after, stages = compare(modes)
                assert after["reference"] == expected and g.satisfied(after, modes)
                end = clock()
                assert built < verified_at <= end
                digest = g.digest(runtime)
                assert previous != digest and src.read_bytes() == fixed.encode()
                hashes[True].add(digest)
                put(phase="sample", pair=pair, arm=arm, warmup=pair < 0, stages_ns=stages,
                    input=after["source_sha256"], runtime=digest, previous=previous,
                    before=before["O0"], expected=expected, edit_ns=write-start,
                    build_ns=built-write, result_ns=end-built, elapsed_ns=end-start,
                    o0_verdict_ns=verified_at-start, remaining_ns=end-verified_at,
                    deferred=FULL[len(modes):], outcome="match")
                print(pair, arm, round((end-start)/1e9, 3), "seconds", flush=True)
                if pair >= 0:
                    times[arm].append(end-start)
        assert hashes[False].isdisjoint(hashes[True])
        assert inputs(fixed) == images[1] and inputs(old) == images[0]
        reproducible = all(len(versions) == 1 for versions in hashes.values())
        put(phase="summary", before=sorted(hashes[False]), after=sorted(hashes[True]),
            reproducible=reproducible,
            median_ns={arm: median(data) for arm, data in times.items()})
        if not reproducible:
            print("Incremental archive hashes varied. Each sample tested its own build.",
                  file=sys.stderr)
            if args.require_reproducible:
                raise SystemExit(1)


if __name__ == "__main__":
    main()
