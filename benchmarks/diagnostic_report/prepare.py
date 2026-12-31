"""Prepare audited sources and deterministic data outside the measured runs."""

import argparse
import ast
import hashlib
import json
from pathlib import Path
import sys
import sysconfig
import zipfile

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parents[1] / "tests"))
import real_cli


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def generate(path, pages):
    teams = ("compiler", "quality", "runtime", "tools", "editor", "tests", "front-end")
    fragments = (
        "inconsistent   indentation in Python source  near the end of the statement",
        "résumé parser  rejected an unescaped quote in a multi-line  literal",
        "λ and β conflict in the generated scope for the next nested   callback",
        "display  columns differ for 東京 and São Paulo after a line break",
        "unexpected empty element after a  retained parent reference",
        "café owner  requested the same status for two different streams",
        "report   invalidated after the output writer encountered a short write",
        "雪 and emoji 🧭 survived decoding, but trimming  changed the prefix",
    )
    with path.open("wb") as f:
        for index in range(pages * 32):
            # Fixed integer recurrence independent of random's version or seed.
            sample = (index * 1103515245 + 12345) % (1 << 31)
            team = teams[(sample >> 9) % len(teams)]
            severity = 1 + (sample >> 16) % 9
            fragment = fragments[(sample >> 17) % len(fragments)]
            marker = ""
            if index % 4 == 0:
                marker = f"demo.{sample % 97}+x"
                fragment += f"  [{marker}] {marker!r} x{marker}y"
            if index % 11 == 0:
                fragment = "\033[33m" + fragment + "\033[0m"
            text = f"{index}\t{team}\t{severity}\t{marker}\t {fragment}  \n"
            f.write(text.encode("utf-8"))


def prepare(root, wheels, pages):
    assert sys.version_info[:3] == (3, 14, 5) and pages > 0
    root.mkdir(parents=True)
    wheel = wheels / "click-8.5.1-py3-none-any.whl"
    real_cli.verified(wheel, real_cli.WHEELS["click-8.5.1"])
    installed = root / "installed"
    with zipfile.ZipFile(wheel) as archive:
        for filename in archive.namelist():
            if filename.startswith("click/") and filename.endswith(".py"):
                target = installed / filename
                assert target.resolve().is_relative_to(installed)
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_bytes(archive.read(filename))

    package = root / "components/click"
    package.mkdir(parents=True)
    (package / "__init__.py").touch()
    real_cli.isolated_wrap(installed, package)
    real_cli.isolated_mask(installed, package)
    source = (installed / "click/formatting.py").read_text()
    imports = {
        "from __future__ import annotations",
        "from ._compat import term_len",
        "import collections.abc as cabc",
    }
    parts = []
    for node in ast.parse(source).body:
        text = ast.get_source_segment(source, node)
        if (isinstance(node, (ast.Import, ast.ImportFrom)) and text in imports) or (
            isinstance(node, ast.FunctionDef)
            and node.name in {"iter_rows", "wrap_text"}
            and not node.decorator_list
        ):
            parts.append(text)
    assert len(parts) == 5 and imports.issubset(parts)
    (package / "formatting.py").write_text("\n\n".join(parts) + "\n")

    stdlib = root / "stdlib"
    stdlib.mkdir()
    for name, expected in real_cli.STDLIB.items():
        src = Path(sysconfig.get_path("stdlib")) / name
        (stdlib / name).write_bytes(real_cli.verified(src, expected))

    # Same work and slot count, with one changed back edge. Both variants
    # allocate the descriptor and retain exactly the same external samples.
    program = (HERE / "report.py").read_text()
    for which in ("tracked", "control"):
        folder = root / which
        folder.mkdir()
        if which == "control":
            for old, new in (
                ("parent: Batch | None", "parent: Descriptor | None"),
                ("item.parent = batch\n", "item.parent = batch.descriptor\n"),
            ):
                assert program.count(old) == 1
                program = program.replace(old, new)
        (folder / "report.py").write_text(program)

    generate(root / "input.tsv", pages)
    manifest = {
        "pages": pages,
        "rows": 32 * pages,
        "click_wheel": digest(wheel),
        "sha256": {
            str(p.relative_to(root)): digest(p)
            for p in sorted(root.rglob("*"))
            if p.is_file()
        },
    }
    (root / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(pages, manifest["rows"], manifest["sha256"]["input.tsv"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="new work directory")
    parser.add_argument("--wheels", type=Path, required=True)
    parser.add_argument("--pages", type=int, default=3200)
    args = parser.parse_args()
    prepare(args.directory.resolve(), args.wheels, args.pages)
