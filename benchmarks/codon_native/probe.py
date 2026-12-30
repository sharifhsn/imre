"""Check additional benchmark entry points with native Codon, without adapters."""

import argparse
import hashlib
import json
import os
import re
import runpy
import shutil
import subprocess
import tempfile
from pathlib import Path

from build import CI_COMPILER, CI_LIBRARIES, CI_REVISION, ROOT


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def sources(work):
    examples = ROOT / "examples"
    benchmarks = ROOT / "benchmarks"
    ruff = examples / "ruff_ecosystem"
    crc = examples / "google_crc32c"
    # For .py imports Codon searches relative to the entry point. Its
    # CODON_PATH search only accepts .codon files. Keep the package and
    # driver adjacent without changing either source.
    overlay = work / "overlay"
    shutil.copytree(crc / "overlay", overlay)
    shutil.copyfile(crc / "driver.py", overlay / "driver.py")
    live = work / "live"
    shutil.copytree(ruff / "ruff_ecosystem", live / "ruff_ecosystem")
    shutil.copyfile(live / "ruff_ecosystem/__main__.py", live / "main.py")
    zip_driver = work / "stream.py"
    zip_driver.write_text(
        runpy.run_path(str(benchmarks / "zip_member_stream.py"))["DRIVER"]
    )
    return {
        "http": (benchmarks / "http/serve.py", benchmarks / "http"),
        "zip_member_stream": (zip_driver, work),
        "google_crc32c": (overlay / "driver.py", overlay),
        "ruff_live": (live / "main.py", live),
        "ruff_diagnostics": (ruff / "replay.py", ruff),
        "ruff_format": (ruff / "format_replay.py", ruff),
        "memory_report": (
            examples / "memory_report/upstream/memory_report.py",
            examples / "memory_report/upstream",
        ),
        "diagnostics": (
            benchmarks / "applications/diagnostics.py",
            benchmarks / "applications",
        ),
        "fastq": (benchmarks / "applications/fastq.py", benchmarks / "applications"),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--codon", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    compiler = args.codon.resolve(strict=True)
    if sha256(compiler) != CI_COMPILER:
        parser.error(f"expected the official Linux CI executable for {CI_REVISION}")
    for name, expected in CI_LIBRARIES.items():
        if sha256(compiler.parent.parent / "lib/codon" / name) != expected:
            parser.error(f"unexpected Codon library {name}")
    flags = ["-release", "-numerics=py"]
    report = {
        "codon": CI_REVISION,
        "compiler": CI_COMPILER,
        "libraries": CI_LIBRARIES,
        "flags": flags,
        "programs": {},
    }
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        for name, (source, root) in sources(work).items():
            binary = work / name
            result = subprocess.run(
                [compiler, "build", *flags, source, "-o", binary],
                env=dict(
                    os.environ,
                    CODON_PATH=str(root),
                    CODON_PYTHON="/nonexistent/imre-native-codon-libpython.so",
                ),
                cwd=work,
                check=False,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
            )
            diagnostic = re.sub(
                r"\x1b\[[0-9;]*m", "", result.stdout.decode(errors="replace")
            )
            diagnostic = diagnostic.replace(tmp, "<work>").replace(str(ROOT), "<root>")
            report["programs"][name] = {
                "source": sha256(source),
                "returncode": result.returncode,
                "diagnostic": diagnostic.splitlines()[:12],
                "binary": sha256(binary) if result.returncode == 0 else None,
            }
            print(name, result.returncode, diagnostic[:160], flush=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
