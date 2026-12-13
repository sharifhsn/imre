"""Report native blockers for the pinned sample without executing any sample code."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import survey
from run import Cache, HERE


def check(row, compiler, cache):
    cached = cache.raw(row["source"], row["sha256"])
    with tempfile.TemporaryDirectory(dir=cache.path) as tmp:
        path = Path(tmp).resolve() / Path(row["source"]).name
        shutil.copyfile(cached, path)
        first = survey._check(compiler, path)
        reachable = survey._check(compiler, path, "--reachable-only")
        result = subprocess.run(
            [compiler, "check", path, "--all-blockers", "--blockers-json", "-"],
            env={**os.environ, "IMREFLAGS": "--no-cache"},
            capture_output=True, text=True, timeout=300,
        )
        if result.returncode != int(first is not None):
            raise RuntimeError(f"{row['source']}: check mismatch\n{result.stderr}")
        # Native and ty diagnostics may use different roots for the same file.
        text = result.stdout.replace(f"{path.parent}/", "")
        if path.parent.is_relative_to(Path.cwd()):
            text = text.replace(f"{path.parent.relative_to(Path.cwd())}/", "")
        report = json.loads(text)
        if (not report["complete"] or report["blockers"]) and first is None:
            raise RuntimeError(f"Unexpected blockers for {row['source']}")
        if hashlib.sha256(path.read_bytes()).hexdigest() != row["sha256"]:
            raise RuntimeError(f"Modified source: {row['source']}")
        return dict(row, default=first, reachable=reachable, report=report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("compiler", type=Path)
    parser.add_argument("--cache", type=Path, default=HERE.parent / "local/oss")
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    cache = Cache(args.cache, args.offline)
    with ThreadPoolExecutor(max_workers=3) as pool:
        rows = list(pool.map(lambda r: check(r, args.compiler.resolve(), cache), survey.sample()))
    print(json.dumps(rows, indent=2, ensure_ascii=False))


if __name__ == "__main__":
    main()
