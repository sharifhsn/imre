"""Exercise real Clang line tables, imported symbols and trace attribution."""

import argparse
import csv
import json
import os
import subprocess
import sys
import tempfile
from hashlib import sha256
from pathlib import Path

PROFILER = Path(__file__).resolve().parents[2] / "benchmarks" / "native_instructions.py"


def run(args):
    with tempfile.TemporaryDirectory() as root:
        path = Path(root)
        entry = path / "main.py"
        entry.write_text(
            "from helper import triple\nimport sys\nprint(triple(len(sys.argv)))\n"
        )
        module = path / "helper.py"
        module.write_text("def triple(n):\n    π=n; return π*3\n")
        exe = path / "app"
        native = path / "app.c"
        stage = path / "maps"
        base = [
            args.compiler,
            "build",
            entry,
            "-I",
            path,
            "--clang",
            args.clang,
            "--quiet",
            "-o",
            exe,
        ]
        subprocess.run(
            [*base, "--emit-c", native, "--line-tables"],
            env=dict(os.environ, IMRE_STAGES=str(stage)),
            check=True,
        )
        symbols = stage / "functions.tsv"
        metadata = stage / "sources.tsv"
        marker = sha256(metadata.read_bytes()).hexdigest()
        assert f"imre-{marker}.c" in native.read_text().splitlines()[0]
        assert "\thelper\ttriple\t" in symbols.read_text()
        with metadata.open(newline="") as f:
            rows = [
                r for r in csv.DictReader(f, delimiter="\t") if r["op"] == "Binary(Mul)"
            ]
        [row] = rows
        assert row["module"] == "helper" and row["qualname"] == "triple"
        assert (int(row["line"]), int(row["column"])) == (2, 17), row
        assert (
            module.read_bytes()[int(row["start"]) : int(row["end"])].decode() == "π*3"
        )
        expected = path / "expected"
        expected.write_bytes(b"3\n")
        output = path / "output"
        profiler = [sys.executable, "-B", PROFILER, "--source-map", metadata]
        subprocess.run(
            [*profiler, "--expected", expected, "--output", output, "--", exe],
            check=True,
        )
        results = json.loads((output / "profile.json").read_bytes())
        locations = results["locations"]
        assert locations["mapped"] > 0
        assert (
            locations["executable"] + locations["outside_executable"]
            == results["total_instructions"]
        )
        assert (
            sum(locations["unmapped"].values()) + locations["mapped"]
            == locations["executable"]
        )
        metadata.write_bytes(metadata.read_bytes().replace(b"\thelper\t", b"\tother\t"))
        bad = subprocess.run(
            [
                *profiler,
                "--output",
                path / "stale",
                "--trace",
                output / "callgrind.out",
                "--binary",
                exe,
                "--sha256",
                sha256(exe.read_bytes()).hexdigest(),
            ],
            capture_output=True,
            check=False,
        )
        assert bad.returncode and b"does not match executable" in bad.stderr, bad.stderr
        subprocess.run(base, check=True)
        assert marker.encode() not in exe.read_bytes()
        assert subprocess.check_output([exe]) == expected.read_bytes()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--compiler", required=True)
    parser.add_argument("--clang", required=True)
    run(parser.parse_args())
