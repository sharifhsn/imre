"""Compare full-size Chaos outputs without scoring differing images."""

import argparse
import hashlib
import json
from pathlib import Path

WIDTH = HEIGHT = 2048
HEADER = f"P6\n{WIDTH} {HEIGHT}\n255\n".encode("ascii")
REFERENCE = "02824530e4f075c38375c5681d6590977bd6ffb2ac93a651a15ea2d2bc286cbf"


def pixels(path):
    data = path.read_bytes()
    if not data.startswith(HEADER) or len(data) != len(HEADER) + 3 * WIDTH * HEIGHT:
        raise ValueError(f"{path} is not a complete P6 Chaos image")
    red = data[len(HEADER) :: 3]
    if red != data[len(HEADER) + 1 :: 3] or red != data[len(HEADER) + 2 :: 3]:
        raise ValueError(f"unexpected RGB values in {path}")
    if red.count(0) + red.count(255) != WIDTH * HEIGHT:
        raise ValueError(f"unexpected gray values in {path}")
    return hashlib.sha256(data).hexdigest(), red


def compare(reference, candidates):
    expected, image = pixels(reference)
    if expected != REFERENCE:
        raise ValueError("expected the CPython 3.14.5 reference with seed 1234")
    rows = {}
    for name, path in {"cpython": reference, **candidates}.items():
        digest, observed = pixels(path)
        rows[name] = {
            "sha256": digest,
            "black": observed.count(0),
            "white": observed.count(255),
            "different_pixels": sum(a != b for a, b in zip(image, observed, strict=True)),
        }
    return {
        "width": WIDTH,
        "height": HEIGHT,
        "iterations": 1_000_000,
        "seed": 1234,
        "timings": False,
        "outputs": rows,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("cpython", "imre", "codon"):
        parser.add_argument(f"--{key}", required=True, type=Path)
    parser.add_argument("--imre-upstream", type=Path)
    args = parser.parse_args()
    candidates = {"imre": args.imre, "codon": args.codon}
    if args.imre_upstream is not None:
        candidates["imre_upstream"] = args.imre_upstream
    report = compare(args.cpython, candidates)
    print(json.dumps(report, indent=2))
    # This is a differential report. A mismatch on either side excludes
    # the case from the timing comparison, including a Codon mismatch.
    if any(row["different_pixels"] for row in report["outputs"].values()):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
