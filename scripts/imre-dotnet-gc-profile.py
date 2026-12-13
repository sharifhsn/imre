#!/usr/bin/env python3
"""Profile-guided GC configuration for an `imre build --target dotnet` bundle.

The .NET workstation GC starts every process with small budgets (on Aster: 16 MB for small
objects, 3 MB for the large object heap). A short program whose large arrays stay live hits
the LOH budget early and takes a blocking, compacting gen2 over everything it has built. The
Imre runtime can instead start inside a no-GC region ("nursery") sized by the runtimeconfig
properties Imre.NurseryBytes / Imre.NurseryLohBytes. Whether that pays off depends on the
program's survival rate, which only a representative run can show: fresh region memory costs
first-touch page faults, where a cheap low-survival GC would have reused warm pages.

This tool measures one representative workload and decides:

  1. natural run: GC count and pause with the nursery off;
  2. sizing run: inside a 1 GiB region, total small/large allocation and live bytes at exit;
  3. if the natural run's collections were expensive (on average at least --min-pause-per-gc,
     i.e. much of the heap survived them), time nursery-off against a nursery sized to the
     measured allocation (+25%, rounded up to 1 MiB) with interleaved runs, and keep the
     nursery only if it is faster by more than the noise.

It prints a JSON report and, with --apply, writes the chosen properties into the bundle's
runtimeconfig.json (Imre.NurseryBytes = 0 records "measured, not worth it"). Train it on an
input that is representative of production but is not your benchmark input.

usage: imre-dotnet-gc-profile.py BUNDLE [--workdir DIR] [--stdin FILE] [--rounds N]
                                  [--apply] [--dotnet PATH] -- PROGRAM-ARGS...
"""
from __future__ import annotations

import argparse
import json
import math
import os
import random
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

MIB = 1 << 20
PROFILE_REGION = 1 << 30


def find_app(bundle: Path) -> tuple[Path, Path]:
    configs = sorted(bundle.glob("*.runtimeconfig.json"))
    if len(configs) != 1:
        sys.exit(f"{bundle}: expected exactly one *.runtimeconfig.json")
    name = configs[0].name.removesuffix(".runtimeconfig.json")
    dll = bundle / f"{name}.dll"
    if not dll.exists():
        sys.exit(f"{bundle}: missing {dll.name}")
    return dll, configs[0]


def with_properties(config: dict, props: dict) -> dict:
    out = json.loads(json.dumps(config))
    cp = out.setdefault("runtimeOptions", {}).setdefault("configProperties", {})
    for key, value in props.items():
        if value is None:
            cp.pop(key, None)
        else:
            cp[key] = value
    return out


class Runner:
    def __init__(self, args: argparse.Namespace, scratch: Path) -> None:
        self.args = args
        self.scratch = scratch
        self.dll, config_path = find_app(args.bundle)
        self.config = json.loads(config_path.read_text())
        self.variants: dict[str, Path] = {}
        self.stdin = Path(args.stdin).read_bytes() if args.stdin else b""
        self.expected: bytes | None = None

    def variant(self, name: str, props: dict) -> Path:
        """A copy of the bundle whose runtimeconfig carries `props`."""
        target = self.scratch / f"bundle-{name}"
        if target.exists():
            shutil.rmtree(target)
        shutil.copytree(self.args.bundle, target)
        (target / f"{self.dll.stem}.runtimeconfig.json").write_text(
            json.dumps(with_properties(self.config, props), indent=2) + "\n"
        )
        self.variants[name] = target
        return target

    def run(self, bundle: Path) -> float:
        work = Path(tempfile.mkdtemp(dir=self.scratch, prefix="run-"))
        try:
            if self.args.workdir:
                shutil.copytree(self.args.workdir, work, dirs_exist_ok=True)
            env = dict(os.environ)
            if self.args.dotnet:
                env.setdefault("DOTNET_ROOT", str(Path(self.args.dotnet).parent))
            start = time.perf_counter_ns()
            done = subprocess.run(
                [self.args.dotnet or "dotnet", str(bundle / self.dll.name), *self.args.program],
                input=self.stdin, cwd=work, env=env, capture_output=True,
            )
            elapsed = (time.perf_counter_ns() - start) / 1e6
            if done.returncode != 0 and not self.args.allow_failure:
                sys.exit(f"program failed ({done.returncode}):\n{done.stderr.decode(errors='replace')[-2000:]}")
            if self.expected is None:
                self.expected = done.stdout
            elif done.stdout != self.expected:
                sys.exit("program output differs between runs; the tool needs a deterministic workload")
            return elapsed
        finally:
            shutil.rmtree(work, ignore_errors=True)

    def profile(self, name: str, props: dict) -> dict:
        out = self.scratch / f"profile-{name}.json"
        bundle = self.variant(f"profile-{name}", {**props, "Imre.GcProfile": str(out)})
        self.run(bundle)
        if not out.exists():
            sys.exit("no GC profile written: the program did not reach Runtime.FinishProgram, "
                     "or its runtime predates Imre.GcProfile")
        return json.loads(out.read_text())


def fast_half(samples: list[float]) -> float:
    s = sorted(samples)
    return statistics.fmean(s[: max(1, len(s) // 2)])


def bootstrap_diff(a: list[float], b: list[float], reps: int = 2000) -> tuple[float, float]:
    """95% interval of fast_half(b) - fast_half(a)."""
    rng = random.Random(0)
    diffs = sorted(
        fast_half(rng.choices(b, k=len(b))) - fast_half(rng.choices(a, k=len(a)))
        for _ in range(reps)
    )
    return diffs[int(0.025 * reps)], diffs[int(0.975 * reps)]


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("bundle", type=Path)
    ap.add_argument("--workdir", type=Path, help="directory copied fresh into each run's cwd")
    ap.add_argument("--stdin", help="file fed to the program's stdin")
    ap.add_argument("--rounds", type=int, default=20)
    ap.add_argument("--margin", type=float, default=1.25)
    ap.add_argument("--min-pause-per-gc", type=float, default=1.0,
                    help="ms; below this average default-GC pause the region is not considered")
    ap.add_argument("--apply", action="store_true", help="write the decision into the bundle")
    ap.add_argument("--dotnet", default=os.environ.get("DOTNET"))
    ap.add_argument("--allow-failure", action="store_true", help="accept a nonzero exit status")
    argv = sys.argv[1:]
    split = argv.index("--") if "--" in argv else len(argv)
    args = ap.parse_args(argv[:split])
    args.program = argv[split + 1:]

    with tempfile.TemporaryDirectory(prefix="imre-gc-profile-") as tmp:
        runner = Runner(args, Path(tmp))
        off = {"Imre.NurseryBytes": "0", "Imre.NurseryLohBytes": None}
        natural = runner.profile("natural", off)
        sizing = runner.profile("sizing", {"Imre.NurseryBytes": str(PROFILE_REGION),
                                           "Imre.NurseryLohBytes": str(PROFILE_REGION // 2)})
        # Inside the profiling region the only earlier GC is the one that opens the region.
        if not sizing["in_region_at_exit"] or sizing["gen0"] > 1:
            sys.exit("the program outgrew the profiling region; a nursery cannot cover it")
        soh, loh = sizing["soh_since_last_gc"], sizing["loh_since_last_gc"]
        loh_size = math.ceil(loh * args.margin / MIB) * MIB
        total = math.ceil(soh * args.margin / MIB) * MIB + loh_size
        report = {
            "natural": natural,
            "allocation": {"soh_bytes": soh, "loh_bytes": loh, "live_bytes_at_exit": sizing["live_bytes"]},
            "candidate": {"Imre.NurseryBytes": total, "Imre.NurseryLohBytes": loh_size},
        }
        per_gc_ms = natural["pause_ms"] / natural["gen0"] if natural["gen0"] else 0.0
        report["natural_pause_per_gc_ms"] = round(per_gc_ms, 3)
        if natural["gen0"] == 0:
            report["decision"] = "off"
            report["reason"] = "the program never collects with default budgets"
        elif per_gc_ms < args.min_pause_per_gc:
            # Cheap collections mean little survives: the default GC recycles warm pages for
            # almost nothing, and a region would trade that for fresh-page faults. This guard
            # does not depend on input size, unlike the timed contest below (a region sized to
            # a small training input is the worst case on a larger production input).
            report["decision"] = "off"
            report["reason"] = (f"default collections average {per_gc_ms:.2f} ms (< "
                                f"{args.min_pause_per_gc} ms): low survival, nothing to save")
        else:
            fitted = runner.variant("fitted", {"Imre.NurseryBytes": str(total),
                                               "Imre.NurseryLohBytes": str(loh_size)})
            plain = runner.variant("off", off)
            times: dict[str, list[float]] = {"off": [], "fitted": []}
            runner.run(plain), runner.run(fitted)  # warm the page cache
            for r in range(args.rounds):
                order = [("off", plain), ("fitted", fitted)]
                for name, bundle in order if r % 2 == 0 else order[::-1]:
                    times[name].append(runner.run(bundle))
            lo, hi = bootstrap_diff(times["off"], times["fitted"])
            report["timing_ms"] = {
                "off_fast_half": round(fast_half(times["off"]), 2),
                "fitted_fast_half": round(fast_half(times["fitted"]), 2),
                "fitted_minus_off_95ci": [round(lo, 2), round(hi, 2)],
                "rounds": args.rounds,
            }
            report["decision"] = "nursery" if hi < 0 else "off"
            report["reason"] = ("faster in every bootstrap resample's 95% interval" if hi < 0
                                else "no reliable gain over the default GC")
        chosen = (report["candidate"] if report["decision"] == "nursery"
                  else {"Imre.NurseryBytes": 0, "Imre.NurseryLohBytes": None})
        report["apply"] = chosen
        if args.apply:
            _, config_path = find_app(args.bundle)
            props = {k: (None if v is None else str(v)) for k, v in chosen.items()}
            config_path.write_text(json.dumps(with_properties(runner.config, props), indent=2) + "\n")
            report["applied_to"] = str(config_path)
        print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
