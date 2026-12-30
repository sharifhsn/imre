"""Reproduce the source-text input for Codon's word_count application."""

import argparse
import hashlib
import subprocess
import tarfile
from pathlib import Path

IMRE = Path(__file__).resolve().parents[2]
LIMIT = 16 * 1024 * 1024
EXPECTED = "064c5894b1b848f1a1eb6dbb05821235233bb40b8faf77329bf20d9f9abc4239"


def collect(repo, commit, result):
    with subprocess.Popen(
        ["git", "-C", repo, "archive", commit, "*.py"],
        stdout=subprocess.PIPE,
    ) as process:
        with tarfile.open(fileobj=process.stdout, mode="r|") as archive:
            for entry in archive:
                if entry.isfile():
                    source = archive.extractfile(entry).read()
                    try:
                        source.decode("utf-8")
                    except UnicodeDecodeError:
                        continue
                    result.extend(source + b"\n")
        if process.wait():
            raise ValueError(f"could not read {commit} in {repo}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("codon-checkout", "ruff-checkout", "output"):
        parser.add_argument("--" + name, required=True, type=Path)
    args = parser.parse_args()
    data = bytearray()
    collect(IMRE, "05a96670e0196e991796d8d4875af19989efab2f", data)
    collect(args.codon_checkout, "e0cf82cc62ac48e70a458a2d4c6886410482be51", data)
    collect(args.ruff_checkout, "c91f079db0180640f810e6675b95bff818f72480", data)
    if not data:
        parser.error("no UTF-8 Python sources")
    data *= (LIMIT + len(data) - 1) // len(data)
    corpus = data[:LIMIT].rsplit(b"\n", 1)[0] + b"\n"
    if hashlib.sha256(corpus).hexdigest() != EXPECTED:
        parser.error("corpus hash differs from the pinned input")
    with args.output.open("xb") as stream:
        stream.write(corpus)


if __name__ == "__main__":
    main()
