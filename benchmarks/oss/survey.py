"""Check upstream scripts in isolation without executing them."""

import os
import re
import shutil
import subprocess
import tempfile
from pathlib import Path


def _check(compiler, path, *options):
    result = subprocess.run(
        [compiler, "check", path, *options],
        env={**os.environ, "IMREFLAGS": "--no-cache"},
        capture_output=True,
        text=True,
        timeout=60,
    )
    if result.returncode == 0:
        return None
    prefix = re.escape(str(path))
    error = re.match(rf"{prefix}:([1-9]\d*:[1-9]\d*): Imre: (\S.*)", result.stderr)
    if result.returncode != 1 or not error:
        raise RuntimeError(
            f"Unexpected check result for {path.name} (exit {result.returncode})\n"
            f"{result.stdout}{result.stderr}"
        )
    message = error[2].replace(str(path.parent), ".")
    return f"{error[1]} {message}"


def run(scripts, compiler, work: Path, raw):
    for row in scripts:
        source = row["source"]
        with tempfile.TemporaryDirectory(dir=work) as directory:
            path = Path(directory).resolve() / Path(source).name
            shutil.copyfile(raw(source, row["sha256"]), path)
            row["default"] = _check(compiler, path)
            row["reachable"] = _check(compiler, path, "--reachable-only")
            if "workload" in row and (error := row["default"] or row["reachable"]):
                raise RuntimeError(
                    f"Previously promoted {source} failed a check at {error}"
                )
    return scripts
