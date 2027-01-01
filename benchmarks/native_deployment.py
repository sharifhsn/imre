"""Inventory ELF deployment bytes without loading or executing the target."""

import argparse
import json
import os
import re
import subprocess
from collections import deque
from hashlib import sha256
from pathlib import Path


def read_headers(path):
    text = subprocess.check_output(
        ["readelf", "-W", "-d", "-l", "-S", str(path.resolve())],
        text=True,
        env=dict(os.environ, LC_ALL="C"),
    )
    loads = []
    sections = {}
    for line in text.splitlines():
        fields = line.split()
        if fields[:1] == ["LOAD"]:
            loads.append((int(fields[4], 16), int(fields[5], 16)))
        section = re.match(
            r"\s*\[\s*\d+\]\s+(\.[^ ]+)\s+\S+\s+\S+\s+\S+\s+([a-fA-F0-9]+)\s+", line
        )
        if section:
            sections[section[1]] = int(section[2], 16)
    if not loads:
        raise ValueError(f"Expected a loadable ELF image: {path.name}")
    return {
        "needed": re.findall(r"\(NEEDED\)\s+Shared library: \[([^\]]+)\]", text),
        "load_file_bytes": sum(file_size for file_size, _ in loads),
        "load_memory_bytes": sum(memory for _, memory in loads),
        "sections": sections,
    }


def hash_file(path):
    digest = sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def inventory(programs, directories, inspect=read_headers):
    """Resolve SONAMEs only from the explicit shipping directories, in order."""
    roots = [d.resolve(strict=True) for d in directories]
    for root in roots:
        if not root.is_dir():
            raise ValueError(f"Not a library directory: {root}")
    pending = deque((p.resolve(strict=True), p.name, "program") for p in programs)
    external = set()
    images = {}
    while pending:
        path, name, role = pending.popleft()
        st = path.stat()
        identity = st.st_dev, st.st_ino
        if identity in images:
            images[identity]["names"].add(name)
            continue
        headers = inspect(path)
        images[identity] = dict(
            headers, names={name}, role=role, bytes=st.st_size, sha256=hash_file(path)
        )
        for needed in headers["needed"]:
            # An encoded path is not a name to search for under a bundle root.
            # Refuse to follow symlinks out of the declared bundle.
            if Path(needed).name != needed or needed in ("", ".", ".."):
                external.add(needed)
                continue
            for root in roots:
                candidate = root / needed
                if not candidate.is_file():
                    continue
                library = candidate.resolve(strict=True)
                if not any(library.is_relative_to(r) for r in roots):
                    raise ValueError(f"Library symlink leaves bundle: {needed}")
                pending.append((library, needed, "library"))
                break
            else:
                external.add(needed)
    files = list(images.values())
    for entry in files:
        entry["names"] = sorted(entry["names"])

    def total(role):
        return sum(e["bytes"] for e in files if e["role"] == role)

    return {
        "program_bytes": total("program"),
        "library_bytes": total("library"),
        "total_bytes": total("program") + total("library"),
        "external": sorted(external),
        "images": files,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "programs", nargs="+", type=Path, help="ELF programs shipped together"
    )
    parser.add_argument(
        "--lib-dir",
        action="append",
        type=Path,
        default=[],
        help="directory containing bundled shared libraries (repeatable)",
    )
    args = parser.parse_args()
    print(json.dumps(inventory(args.programs, args.lib_dir), indent=2))


if __name__ == "__main__":
    main()
