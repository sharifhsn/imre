"""Native object reuse on Linux. Requires a direct Clang executable."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import subprocess
import tempfile


def check(root, compiler, clang):
    cache = root / "cache"
    env = dict(os.environ, IMRE_CACHE_DIR=str(cache), IMRE_TIMINGS="1")
    entry = root / "main.py"
    helper = root / "part.py"
    helper.write_text("def f(x):return x+1\n")
    entry.write_text("from part import f\nprint(f(42))\n")

    def build(*flags, state, expected=b"43\n", dest="app", cc=clang, **extra):
        target = root / dest
        cmd = [
            compiler,
            "build",
            entry,
            "-I",
            root,
            "--quiet",
            "--clang",
            cc,
            "-o",
            target,
            *flags,
        ]
        if state == "disabled":
            cmd += ["--no-cache"]
        proc = subprocess.run(
            cmd, env={**env, **extra}, capture_output=True, text=True, timeout=90
        )
        assert proc.returncode == 0, (cmd, proc.stderr)
        marker = "native_cache="
        if state == "disabled":
            assert marker not in proc.stderr, proc.stderr
        else:
            assert marker + state in proc.stderr, (cmd, proc.stderr)
        result = subprocess.run([target], check=True, capture_output=True, timeout=10)
        assert (result.stdout, result.stderr) == (expected, b""), result
        return target.read_bytes()

    def compare(*flags, **kwargs):
        direct = build(*flags, state="disabled", **kwargs)
        cold = build(*flags, state="miss", **kwargs)
        warm = build(*flags, state="hit", **kwargs)
        assert direct == cold == warm, (flags, kwargs)
        return direct

    first = compare()
    compare("--ubsan")
    compare("--opt-level", "0")
    compare("-C", "int-overflow=wrap64")
    compare("--line-tables")
    compare("--profile")
    assert first == build("--no-cache", "--cache-dir", cache, state="disabled")
    assert first == build(state="hit")
    # Corruption must result in a rebuild, including when file sizes agree.
    entries = list(cache.rglob("*.bin"))
    assert entries
    for e in entries:
        data = bytearray(e.read_bytes())
        data[-1] ^= 1
        e.write_bytes(data)
    assert first == build(state="miss")
    assert first == build(state="hit")

    helper.write_text("def f(x):return x+2\n")
    compare(expected=b"44\n")
    # A higher-priority include is introduced after recording the first
    # object. Its next update has the same size and restored mtime.
    inc = root / "include"
    inc.mkdir()
    header = inc / "stdint.h"
    include = {"CPATH": str(inc), "expected": b"44\n"}
    compare(**include)
    header.write_text("#include_next <stdint.h>\ntypedef int alias_x;\n")
    compare(**include)
    mtime = header.stat().st_mtime_ns
    header.write_text("#include_next <stdint.h>\ntypedef int alias_y;\n")
    os.utime(header, ns=(mtime, mtime))
    compare(**include)

    # Force C++ exception tables, a wide payload and a source map.
    entry.write_text("def stream(n):\n yield n*n\n" "print(next(stream(1<<40)))\n")
    expected = f"{1<<80}\n".encode()
    compare(expected=expected)
    stage = root / "stage"
    compare("--profile", expected=expected, IMRE_STAGES=str(stage))
    assert (stage / "sources.tsv").is_file()
    entry.write_text("\n" + entry.read_text())
    compare("--profile", expected=expected, IMRE_STAGES=str(stage))
    # Only mapped builds consume source coordinates.
    build(state="hit", expected=expected)
    wrapper = root / "clang-wrapper"
    wrapper.write_text('#!/bin/sh\nexec "$TEST_CLANG" "$@"\n')
    wrapper.chmod(0o700)
    build(state="bypass", expected=expected, cc=wrapper, TEST_CLANG=str(clang))

    entry.write_text("print(124)\n")
    with ThreadPoolExecutor(max_workers=3) as pool:
        # Workers can reach the key before or after the first publication.
        def concurrent(i):
            target = root / f"app-{i}"
            result = subprocess.run(
                [compiler, "build", entry, "--clang", clang, "-o", target],
                capture_output=True,
                text=True,
                timeout=90,
                env=env,
            )
            assert not result.returncode, result.stderr
            assert any("native_cache=" + s in result.stderr for s in ("miss", "hit"))
            return target.read_bytes()

        results = list(pool.map(concurrent, range(3)))
    final = build(state="hit", expected=b"124\n")
    assert all(blob == final for blob in results)
    # A cache entry must never substitute for source checking or replace a
    # working executable on a compiler failure.
    entry.write_text("if True\n")
    bad = subprocess.run(
        [compiler, "build", entry, "--clang", clang, "-o", root / "app"],
        env=env,
        capture_output=True,
        text=True,
        timeout=10,
    )
    assert bad.returncode and "native_cache=hit" not in bad.stderr
    assert (root / "app").read_bytes() == final


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--compiler", type=Path, required=True)
    parser.add_argument("--clang", default="clang")
    opts = parser.parse_args()
    with tempfile.TemporaryDirectory() as td:
        check(Path(td), opts.compiler, opts.clang)
    print("ok native cache")


if __name__ == "__main__":
    main()
