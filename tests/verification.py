"""Admission and observation for independent, deterministic program comparisons.

Receipts are immutable evidence. They are never treated as cached passes.
"""

from concurrent.futures import ThreadPoolExecutor, as_completed
from hashlib import sha256
import json
import os
from pathlib import Path
import platform
import shutil
import sys
import tempfile

import generalization as g


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":")).encode()


def key(value):
    return sha256(encode(value)).hexdigest()


def capacity(requested):
    # Leave space for compiler work. Missing resource data means one lane.
    if requested < 1:
        raise ValueError("jobs must be positive")
    try:
        mem = int(next(s for s in Path("/proc/meminfo").read_text().splitlines()
                       if s.startswith("MemAvailable:")).split()[1]) * 1024
        cgroup = Path("/sys/fs/cgroup")
        if (cgroup / "memory.max").is_file():
            limit = (cgroup / "memory.max").read_text().strip()
            if limit != "max":
                mem = min(mem, int(limit) - int((cgroup / "memory.current").read_text()))
        disk = shutil.disk_usage(tempfile.gettempdir()).free
        mib = 1024 ** 2
        return max(1, min(requested, 4, os.process_cpu_count() or 1,
                          (mem - 768 * mib) // (1200 * mib),
                          (disk - 384 * mib) // (256 * mib)))
    except (OSError, StopIteration, ValueError):
        return 1


class Receipts:
    def __init__(self, args):
        self.root = args.receipts
        self.suite = args.suite
        if not self.root:
            return
        self.root.mkdir(parents=True, exist_ok=False)
        clang = shutil.which(str(args.clang))
        if not clang and args.modes != ["check"]:
            raise FileNotFoundError(args.clang)
        self.tools = {
            "python": g.digest(Path(sys.executable)),
            "version": sys.version,
            "platform": platform.platform(),
            "compiler": g.digest(args.compiler),
            "runtime": g.digest(args.runtime),
            "clang": g.digest(Path(clang)) if clang else None,
            "driver": g.digest(Path(g.__file__)),
            "observer": g.digest(Path(__file__)),
        }
        self.put("tools", self.tools)

    def put(self, phase, body):
        item = {"phase": phase, "suite": self.suite, **body}
        data = encode(item)
        digest = sha256(data).hexdigest()
        with (self.root / (digest + ".json")).open("xb") as dest:
            dest.write(data)
        return digest

    def observer(self, saved):
        if not self.root:
            return None
        source = key(saved["program"])
        name = saved["name"]
        compiled = {}

        def capture(phase, argv, env, outcome, elapsed, binary):
            run = isinstance(outcome, dict)
            status = outcome["status"] if run else outcome[0]
            if not run:
                outcome = {"status": status, "stdout": outcome[1].hex(), "stderr": outcome[2].hex()}
            executable = g.digest(binary) if binary and binary.is_file() else None
            if phase.startswith("compile-") and status == 0:
                assert executable
                compiled[phase.removeprefix("compile-")] = executable
            if phase.startswith("execute-"):
                assert executable == compiled[phase.removeprefix("execute-")]
            inputs = {
                "tools": key(self.tools), "source": source, "stage": phase,
                "installed": saved.get("installed_modules", False),
                "argv": key(list(map(str, argv))), "environment": key(env),
                "binary": executable if run else None,
            }
            self.put(phase, {
                "name": name, "inputs": inputs, "input_id": key(inputs),
                "elapsed_ns": elapsed, "status": status,
                "binary": executable, "output_id": key(outcome),
            })

        return capture


def run(args, rows, compare):
    by_name = {s["name"]: s for s in rows}
    assert len(by_name) == len(rows)
    chosen = set(args.case or by_name)
    first = list(dict.fromkeys(args.first))
    if not chosen or not chosen <= by_name.keys() or not set(first) <= chosen:
        raise ValueError("unknown or unselected case")
    initial = set(first)
    rest = [s for s in by_name if s in chosen and s not in initial]
    lanes = capacity(args.jobs)
    book = Receipts(args)
    finished = {}
    timings = {}
    omitted = [mode for mode in ("O0", "O3", "allO3", "asan") if mode not in args.modes]
    if book.root:
        book.put("selection", {"first": first, "rest": rest, "lanes": lanes,
                               "modes": args.modes, "unselected_modes": omitted,
                               "deferred": sorted(by_name.keys() - chosen)})

    def single(name):
        saved = by_name[name]
        elapsed_ns = {}
        record = book.observer(saved)

        def observe(phase, argv, env, outcome, elapsed, binary):
            elapsed_ns[phase] = elapsed_ns.get(phase, 0) + elapsed
            if record:
                record(phase, argv, env, outcome, elapsed, binary)

        try:
            result = compare(saved, observe)
        except Exception as exc:
            result = {"name": name, "error": repr(exc)}
        ok = (result.get("reference") == saved["reference"] and
              "error" not in result and g.satisfied(result, args.modes))
        if book.root:
            book.put("result", {"name": name, "passed": ok, "row_id": key(result), "row": result,
                                "program_id": key(saved["program"])})
        return name, ok, result, elapsed_ns

    # Drain admitted jobs before returning. A failing priority group
    # never dispatches the deferred cases in exploratory mode.
    for group in (first, rest):
        if not group:
            continue
        with ThreadPoolExecutor(max_workers=min(lanes, len(group))) as pool:
            for start in range(0, len(group), lanes):
                batch = group[start:start + lanes]
                for task in as_completed(pool.submit(single, name) for name in batch):
                    name, ok, result, timings_for_case = task.result()
                    finished[name] = ok
                    timings[name] = timings_for_case
                    print(name, by_name[name]["contract"] if ok else "FAILED", flush=True)
                    if not ok:
                        print(result, file=sys.stderr, flush=True)
                if args.fail_fast and not all(finished.values()):
                    break
        if args.fail_fast and not all(finished.values()):
            break
    deferred = sorted(by_name.keys() - finished.keys())
    failed = sorted(name for name, ok in finished.items() if not ok)
    # Lane time is additive. It can exceed elapsed wall time in a pool.
    totals = {}
    for stages in timings.values():
        for phase, elapsed in stages.items():
            totals[phase] = totals.get(phase, 0) + elapsed
    sanitized = sorted(name for name, stages in timings.items() if "execute-asan" in stages)
    if book.root:
        book.put("completion", {"executed": len(finished), "failed": failed, "deferred": deferred,
                                 "unselected_modes": omitted, "stage_ns": totals,
                                 "asan_executions": sanitized})
    print("modes", ",".join(args.modes), "unselected", ",".join(omitted) or "none")
    if "asan" in args.modes:
        seconds = sum(totals.get(s, 0) for s in ("compile-asan", "execute-asan")) / 1e9
        print(f"ASan {len(sanitized)} executions, {seconds:.3f} cumulative stage seconds, "
              "leak detection off, runtime instrumentation requires separate evidence")
    print(len(finished), "executed,", len(deferred), "deferred,", len(failed), "failed")
    if failed:
        raise SystemExit(1)
