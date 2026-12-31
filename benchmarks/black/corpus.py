"""Pin complete real-world source directories for unmodified Black comparisons."""

import argparse
import hashlib
import json
from pathlib import Path

PROJECTS = {
    "black": {"repository": "psf/black", "revision": "26.12.0", "paths": ["src"]},
    "ruff": {
        "repository": "astral-sh/ruff",
        "revision": "091d4521d657eaf85659b8f20830507f99bb532c",
        "paths": ["scripts"],
    },
    "uv": {
        "repository": "astral-sh/uv",
        "revision": "6b2d39dcc390293d51c9c0d2bbcd650f4bcbfdce",
        "paths": ["scripts"],
    },
    "cpython": {
        "repository": "python/cpython",
        "revision": "5607950ef232dad16d75c0cf53101d9649d89115",
        "paths": [
            "Lib/asyncio",
            "Lib/collections",
            "Lib/json",
            "Lib/unittest",
            "Lib/urllib",
        ],
    },
}


def digest(path: Path) -> str:
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def collect(root: Path) -> dict:
    manifest = {}
    for name, spec in PROJECTS.items():
        repo = root / name
        files = {}
        for subdir in spec["paths"]:
            directory = repo / subdir
            if not directory.is_dir() or directory.is_symlink():
                raise ValueError(f"directory missing or symlinked: {directory}")
            selected = sorted(directory.rglob("*.py"))
            if not selected:
                raise ValueError(f"no Python files in {directory}")
            for path in selected:
                relative = path.relative_to(repo).as_posix()
                if (
                    not path.is_file()
                    or path.is_symlink()
                    or path.resolve() != repo.resolve() / relative
                    or relative in files
                ):
                    raise ValueError(f"expected a unique, regular file: {path}")
                files[relative] = {"bytes": path.stat().st_size, "sha256": digest(path)}
        manifest[name] = {**spec, "files": files}
        print(name, len(files), sum(v["bytes"] for v in files.values()), flush=True)
    return manifest


def verify(root: Path, pin: Path) -> dict:
    actual = collect(root)
    if json.loads(pin.read_bytes()) != actual:
        raise ValueError(f"input corpus differs from {pin}")
    return actual


def main() -> None:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument(
        "root", type=Path, help="directory containing black/, ruff/, uv/ and cpython/"
    )
    p.add_argument(
        "--manifest", type=Path, default=Path(__file__).with_name("inputs.json")
    )
    p.add_argument("--record", action="store_true", help="create a new input manifest")
    args = p.parse_args()
    if args.record:
        data = collect(args.root)
        with args.manifest.open("x", encoding="utf-8", newline="\n") as fp:
            json.dump(data, fp, indent=2)
            fp.write("\n")
    else:
        verify(args.root, args.manifest)
    print("input manifest", digest(args.manifest))


if __name__ == "__main__":
    main()
