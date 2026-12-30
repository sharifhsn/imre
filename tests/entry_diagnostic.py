"""Focused diagnostic loop for one unchanged client and an optional reduction.

This is not a conformance test. To measure the diagnostic-only path on a
known rejection, pass --pairs (and --runtime and --clang). Each paired
sample must reproduce the same first diagnostic with the old full driver.
"""

import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import sysconfig
from tempfile import TemporaryDirectory
from time import perf_counter

import real_cli as cli


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def invoke(cmd, env):
    result = subprocess.run(cmd, capture_output=True, env=env, timeout=360)
    if result.returncode not in (0, 1) or any(
        s in result.stderr.lower() for s in (b"internal compiler error", b"panicked", b"traceback")
    ):
        raise RuntimeError(result.stderr.decode(errors="replace")[-1000:])
    return result


def diagnose(options, env):
    with TemporaryDirectory() as folder:
        root = Path(folder)
        lib = Path(sysconfig.get_path("stdlib"))
        stdlib = root / "stdlib"
        stdlib.mkdir()
        for name, digest_ in cli.STDLIB.items():
            (stdlib / name).write_bytes(cli.verified(lib / name, digest_))
        site = cli.install(root, options.wheels)
        if options.client == "click-invoke":
            # Keep the same module root, relative filename and exact driver
            # bytes used by real_cli.py. This path reaches different code.
            src = root / "entry" / "click_invoke.py"
            src.parent.mkdir()
            src.write_bytes((Path(cli.__file__).parent / "fixtures/real_cli" / src.name).read_bytes())
        elif options.client == "click":
            src = root / "hello.py"
        else:
            src = site / "black/__main__.py"
        return invoke(
            [options.compiler, "check", src, "--reachable-only", "--stdlib-dir", stdlib,
             "--site-packages", site],
            env,
        )


def full(options, env):
    result = invoke(
        [sys.executable, "-B", cli.__file__, "--compiler", options.compiler,
         "--runtime", options.runtime, "--clang", options.clang,
         "--wheels", options.wheels, "--opt-level", "3", options.client],
        env,
    )
    count = {"black": len(cli.BLACK), "click": len(cli.CLICK), "click-invoke": 9}[options.client]
    if f"{options.client} CPython reference completed for {count} cases".encode() not in result.stdout:
        raise RuntimeError("Missing reference executions")
    return result


def fingerprint(result):
    if result.returncode == 0:
        return "ok"
    # Ignore only the temporary install root.
    match = re.search(rb"([^\s/]+/[^\s/]+\.py:\d+:\d+: Imre: .*)", result.stderr)
    if match is None:
        raise RuntimeError(result.stderr.decode(errors="replace")[-1000:])
    return match[1].decode()


def run(options, env, outer):
    start = perf_counter()
    reduced = None
    if options.probe:
        if outer:
            if invoke([sys.executable, "-BSP", options.probe], env).returncode:
                raise RuntimeError("The reduction failed under CPython")
            if not invoke([options.compiler, "check", options.probe], env).returncode:
                raise RuntimeError("The reduction should reject in full mode")
        result = invoke([options.compiler, "check", options.probe, "--reachable-only"], env)
        reduced = result.returncode, result.stderr
        if not options.pairs:
            sys.stderr.buffer.write(result.stderr)
    split = perf_counter()
    result = (full if outer else diagnose)(options, env)
    finish = perf_counter()
    if not options.pairs:
        sys.stderr.buffer.write(result.stderr)
        print("Diagnostic only. No native execution or parity claim.")
        return max(result.returncode, reduced[0] if reduced else 0)
    error = fingerprint(result)
    if error == "ok" or (reduced and reduced[0] != 1):
        raise RuntimeError("Measure known rejections only, use the full gates for successes")
    return (reduced, error), {
        "lane": "full" if outer else "focused",
        "probe_s": round(split - start, 5),
        "entry_s": round(finish - split, 5),
        "wall_s": round(finish - start, 5),
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("client", choices=("black", "click", "click-invoke"))
    p.add_argument("--compiler", required=True, type=Path)
    p.add_argument("--wheels", required=True, type=Path)
    p.add_argument("--probe", type=Path)
    p.add_argument("--pairs", type=int, default=0)
    p.add_argument("--runtime", type=Path)
    p.add_argument("--clang", default="clang-18")
    opts = p.parse_args()
    if sys.implementation.name != "cpython" or sys.version_info[:3] != (3, 14, 5):
        p.error("requires CPython 3.14.5")
    if opts.pairs < 0 or (opts.pairs and (not opts.runtime or opts.pairs % 2)):
        p.error("paired timings require a runtime and an even positive pair count")
    env = {
        k: v for k, v in os.environ.items()
        if not k.startswith(("IMRE", "PYTHON", "BLACK_", "CLICK_"))
    }
    env.update(LC_ALL="C.UTF-8", NO_COLOR="1", COLUMNS="80", PYTHONHASHSEED="0", PYTHON_COLORS="0")
    if not opts.pairs:
        return run(opts, env, False)
    print(json.dumps({
        "client": opts.client, "compiler": digest(opts.compiler), "runtime": digest(opts.runtime),
        "cpython": digest(Path(sys.executable)), "stdlib": cli.STDLIB, "wheels": cli.WHEELS,
        "driver": digest(Path(cli.__file__)), "runner": digest(Path(__file__)),
        "invocation": (digest(Path(cli.__file__).parent / "fixtures/real_cli/click_invoke.py")
                       if opts.client == "click-invoke" else None),
        "probe": digest(opts.probe) if opts.probe else None,
    }), flush=True)
    expected = None
    for pair in range(opts.pairs + 1):
        for outer in ((True, False) if pair % 2 else (False, True)):
            observed, row = run(opts, env, outer)
            if expected is None:
                expected = observed
            if observed != expected:
                raise RuntimeError("The same-input diagnostics diverged")
            reduced, error = observed
            print(json.dumps(dict(
                row, pair=pair, warmup=pair == 0, diagnostic=error,
                reduced_sha256=sha256(reduced[1]).hexdigest() if reduced else None,
            )), flush=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
