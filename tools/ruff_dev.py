"""Run Cargo against a local flat Ruff and ty checkout with a private lockfile.

Example: python3 tools/ruff_dev.py ../ruff build -p imre-compiler --profile edit
"""

import argparse
import json
import re
import subprocess
import tempfile
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def overlay(lock: str, fork: Path, directory: Path) -> Path:
    """Translate just the atomic frontend source from git to local paths."""
    packages = tomllib.loads(lock)["package"]
    sources = {
        p.get("source")
        for p in packages
        if p["name"].startswith(("ty_", "ruff_"))
        and p.get("source", "").startswith("git+")
    }
    if len(sources) != 1:
        raise ValueError(
            f"expected one git source for Ruff and ty, found {len(sources)}"
        )
    (source,) = sources
    matched = re.fullmatch(r"git\+([^?]+)\?rev=([a-f0-9]{40})#\2", source)
    if not matched:
        raise ValueError("Ruff requires an exact git revision")
    crates = [p["name"] for p in packages if p.get("source") == source]
    if len(crates) != len(set(crates)) or not {
        "ty_python_core",
        "ruff_python_ast",
    } <= set(crates):
        raise ValueError("expected matching parser and semantic crates")
    # Use Cargo's patch mechanism so dependencies between local packages
    # are resolved as one graph. A paths override can silently mix sources.
    private = directory / "Cargo.lock"
    lines = [
        "[resolver]",
        "lockfile-path = " + json.dumps(str(private), ensure_ascii=False),
        "",
        f"[patch.{json.dumps(matched[1])}]",
    ]
    for name in crates:
        path = fork / "crates" / name
        metadata = tomllib.loads((path / "Cargo.toml").read_text(encoding="utf-8"))
        if metadata["package"]["name"] != name:
            raise ValueError(f"expected {name} in {path}")
        lines.append(
            f"{name} = {{ path = {json.dumps(str(path), ensure_ascii=False)} }}"
        )

    entry = f'source = "{source}"\n'
    if lock.count(entry) != len(crates):
        raise ValueError("unrecognized Cargo.lock format")
    private.write_text(lock.replace(entry, ""), encoding="utf-8")
    config = directory / "fork.toml"
    config.write_text("\n".join(lines) + "\n", encoding="utf-8")
    return config


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("fork", type=Path)
    parser.add_argument(
        "command",
        choices=("build", "check", "clippy", "test", "tree", "metadata", "run"),
    )
    parser.add_argument("options", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="imre-ruff-") as folder:
        try:
            config = overlay(
                (ROOT / "Cargo.lock").read_text(encoding="utf-8"),
                args.fork.resolve(strict=True),
                Path(folder).resolve(),
            )
        except (KeyError, OSError, ValueError) as exc:
            parser.error(str(exc))
        cmd = [
            "cargo",
            args.command,
            "--config",
            str(config),
            "--locked",
            *args.options,
        ]
        return subprocess.run(cmd, check=False, cwd=ROOT).returncode


if __name__ == "__main__":
    raise SystemExit(main())
