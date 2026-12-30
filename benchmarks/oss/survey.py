"""Check upstream scripts in isolation without executing them."""

import os
import re
import shutil
import subprocess
import tempfile
import tomllib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

STDLIB = Path(__file__).resolve().parents[2] / "crates/imre-compiler/stdlib"


def _check(compiler, path, *options):
    result = subprocess.run(
        [compiler, "check", path, *options],
        env={**os.environ, "IMREFLAGS": "--no-cache"},
        check=False,
        capture_output=True,
        text=True,
        timeout=60,
    )
    if result.returncode == 0:
        return None
    prefix = re.escape(str(path.parent))
    error = re.match(
        rf"{prefix}/([^:\n]+):([1-9]\d*:[1-9]\d*): Imre: (\S.*)", result.stderr
    )
    if result.returncode != 1 or not error:
        raise RuntimeError(
            f"Unexpected check result for {path.name} (exit {result.returncode})\n"
            f"{result.stdout}{result.stderr}"
        )
    file, location, message = error.groups()
    if file != path.name:
        # Imre gives embedded modules a virtual path beside the entry script.
        if not re.fullmatch(r"(\w+/)*\w+\.py", file) or not (STDLIB / file).is_file():
            raise RuntimeError(f"Diagnostic in unknown source for {path.name}: {file}")
        location = f"stdlib/{file}:{location}"
    return f"{location} {message.replace(str(path.parent), '.')}"


def run(scripts, compiler, work: Path, raw):
    with ThreadPoolExecutor(max_workers=4) as pool:
        files = list(pool.map(lambda row: raw(row["source"], row["sha256"]), scripts))
    for row, file in zip(scripts, files, strict=True):
        source = row["source"]
        with tempfile.TemporaryDirectory(dir=work) as directory:
            path = Path(directory).resolve() / Path(source).name
            shutil.copyfile(file, path)
            row["default"] = _check(compiler, path)
            row["reachable"] = _check(compiler, path, "--reachable-only")
            if row["reachable"] and not row["default"]:
                raise RuntimeError(
                    f"{source} passed strict checking but failed with "
                    f"--reachable-only at {row['reachable']}"
                )
            error = row["default"] or row["reachable"]
            if error and ("workload" in row or row.get("accepted")):
                raise RuntimeError(f"Previously accepted {source} failed at {error}")
    return scripts


def sample():
    pins = tomllib.loads(Path(__file__).with_name("sample.toml").read_text())
    accepted = set(pins["accepted"])
    workloads = pins["workloads"]
    rows = []
    for project, files in pins["projects"].items():
        repo, _ = project.rsplit("/", 1)
        for path, digest in files.items():
            row = {"source": f"{project}/{path}", "sha256": digest}
            key = f"{repo}/{path}"
            if key in workloads:
                row["workload"] = workloads.pop(key)
            elif key in accepted:
                row["accepted"] = True
                accepted.remove(key)
            rows.append(row)
    if (
        workloads
        or accepted
        or len(rows) != 100
        or len({row["sha256"] for row in rows}) != 100
    ):
        raise ValueError("Expected 100 distinct scripts including all accepted pins")
    return rows


def first_blocker(error):
    """Group repeated reasons, keeping the original diagnostics in the artifact."""
    message = error.split(" ", 1)[1]
    for prefix in (
        "unsupported standard-library import",
        "unsupported sealed standard-library export",
    ):
        if message.startswith(prefix):
            return prefix
    return message.split(". ", 1)[0]
