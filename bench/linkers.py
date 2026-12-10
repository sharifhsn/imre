#!/usr/bin/env python3
"""Linker comparison for Imre's native (LLVM) builds: ld.bfd, lld, mold, wild.

usage: linkers.py --imre IMRE --runtime LIB.a --out DIR [--link-runs N] [--build-runs N]

Per program (the five hyperfine_suite workloads plus the pipeline example):
  1. emit the program's LLVM IR once and compile it once with clang -O3 -c (identical object for every linker);
  2. hyperfine -N the link step alone: the exact clang link line Imre uses, with --ld-path=LINKER;
  3. hyperfine the full `imre build --no-cache` with -C link-arg=--ld-path=LINKER;
  4. check every linked binary's output (workload oracles from hyperfine_suite; CPython for the example).
Reuses hyperfine_suite.py's hyperfine(), pinning, I/O-pressure wait and benchmark lock. All JSON is kept in --out.
"""

import argparse
import fcntl
import json
import shlex
import shutil
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, "/home/lain/lain/projects/cilly/.hill-climb/tools")
import os  # noqa: E402

os.environ.setdefault("HF_WORK", "/home/lain/lain-e2e-tmp/linkers-work")
import hyperfine_suite as H  # noqa: E402

LINKERS = {
    "bfd": "/usr/bin/ld.bfd",
    "lld": "/usr/bin/ld.lld",
    "mold": "/home/lain/.local/bin/mold",
    "wild": "/home/lain/.local/bin/wild",
}
LIBS = ["-ldl", "-lpthread", "-lm", "-lrt", "-lutil", "-Wl,--gc-sections", "-Wl,-z,relro,-z,now"]
EXAMPLE = Path("/home/lain/lain/projects/imre-site/llvm_pipeline.py")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--imre", type=Path, required=True)
    p.add_argument("--runtime", type=Path, required=True)
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--link-runs", type=int, default=20)
    p.add_argument("--build-runs", type=int, default=10)
    p.add_argument("--only", nargs="*")
    a = p.parse_args()
    out = a.out.resolve()
    out.mkdir(parents=True, exist_ok=True)
    work = Path("/home/lain/lain-e2e-tmp/linkers-build")
    shutil.rmtree(work, ignore_errors=True)
    work.mkdir(parents=True)
    imre, rt = str(a.imre.resolve()), str(a.runtime.resolve())
    env = {**H.BASE_ENV, "PATH": "/usr/bin:/bin"}

    # program -> (source, module root, workloads to verify with)
    progs = {k: (H.EX / s, r, wls) for k, (s, r, _dll, wls) in H.BUILDS.items()}
    ex = work / "squares.py"
    sys.path.insert(0, str(EXAMPLE.parent))
    import llvm_pipeline
    ex.write_text(llvm_pipeline.EXAMPLE)
    progs["squares"] = (ex, None, [])
    run_cases = {c[0]: c for c in H.cases(Path("/nonexistent"), work)}

    summary = {"linkers": {k: v for k, v in LINKERS.items()}, "imre": imre, "runtime": rt,
               "method": f"hyperfine; link -N warmup 3 runs {a.link_runs}; build warmup 1 runs {a.build_runs}; "
                         f"taskset -c {H.CPUS}", "programs": {}}
    with open(H.BENCH_LOCK, "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        for prog, (src, root, wls) in progs.items():
            if a.only and prog not in a.only:
                continue
            d = work / prog
            d.mkdir()
            root_args = ["--module-root", str(root)] if root else []
            base = [imre, "build", str(src), *root_args, "--no-cache", "--allocator", "system", "-q"]
            ll, obj = d / f"{prog}.ll", d / f"{prog}.o"
            subprocess.run([*base, "-o", str(d / "seed"), "--emit-llvm", str(ll)], env=env, check=True)
            subprocess.run(["clang", "-O3", "-Wno-override-module", "-c", str(ll), "-o", str(obj)], check=True)
            rec = {"object_bytes": obj.stat().st_size, "link": {}, "build": {}, "binary_bytes": {}, "verified": {}}
            links = {}
            for name, path in LINKERS.items():
                exe = d / f"{prog}-{name}"
                links[name] = ["clang", str(obj), rt, *LIBS, f"--ld-path={path}", "-o", str(exe)]
                subprocess.run(links[name], check=True)
                rec["binary_bytes"][name] = exe.stat().st_size
                rec["verified"][name] = verify(prog, exe, wls, run_cases, ex)
            # Delete outputs before every run: rewriting the same file makes ext4 flush on close and adds
            # hundreds of ms to some links (seen as link > full build for lld/mold).
            link_clean = "rm -f " + " ".join(shlex.quote(str(d / f"{prog}-{n}")) for n in LINKERS)
            rec["link"] = H.hyperfine(links, out / f"link-{prog}.json", d, env, a.link_runs, 3, prepare=link_clean)
            builds = {name: [*base, "-o", str(d / f"b-{name}"), "-C", f"link-arg=--ld-path={path}"]
                      for name, path in LINKERS.items()}
            clean = "rm -f " + " ".join(shlex.quote(str(d / f"b-{n}")) for n in LINKERS)
            rec["build"] = H.hyperfine({n: shlex.join(c) for n, c in builds.items()}, out / f"build-{prog}.json",
                                       d, env, a.build_runs, 1, shell=True, prepare=clean)
            for name in LINKERS:  # the binary a full build produces must behave too (prepare deleted the timed ones)
                subprocess.run(builds[name], env=env, check=True)
                rec["verified"][name] = rec["verified"][name] and verify(prog, d / f"b-{name}", wls, run_cases, ex)
            summary["programs"][prog] = rec
            print(prog, {n: (round(rec["link"][n]["median"], 1), round(rec["build"][n]["median"], 1),
                             rec["verified"][n]) for n in LINKERS}, flush=True)
            (out / "summary.json").write_text(json.dumps(summary, indent=1))


def verify(prog, exe, wls, run_cases, example):
    if prog == "squares":
        want = subprocess.run(["python3", "-I", str(example)], capture_output=True, text=True).stdout
        return subprocess.run([str(exe)], capture_output=True, text=True).stdout == want
    for wl in wls:
        name, cwd, env, stdin, cmds, check = run_cases[wl][:6]
        argv = [str(exe), *cmds["native"][1:]]
        r = subprocess.run(argv, cwd=cwd, env=env, capture_output=True, check=True,
                           input=stdin.read_bytes() if stdin else b"")
        check("native", r)  # raises on a wrong answer
    return True


if __name__ == "__main__":
    main()
