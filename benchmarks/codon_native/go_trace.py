"""Generate and verify a deterministic, untimed trace of the Go application."""

import argparse
import hashlib
from pathlib import Path

SOURCE = "12ace3a9a23259542b2f2bd77b55e5f5953f4bf2d19a15fdf877ae9c3764fbff"
PROGRAM = "fa05cadf67c3ae83c74de43dfc47f0ccccfad9e670edecfd3becb7dba3f7caaa"
TRACE = "4c0b91e6f740afee4e57fa4bafb79f05ea3bf87be168de1e8fcbade7e78e8b74"

SAMPLES = """

def sample(seed: int, opening: int) -> None:
    random.seed(seed)
    board = Board()
    for i in range(opening):
        board.move(board.random_move())
    chosen = computer_move(board)
    print(seed, opening, chosen, random.randrange(9223372036854775807))


sample(0, 0)
sample(7, 0)
sample(31, 0)
sample(91, 23)
sample(666, 101)
"""


def check(payload: bytes, expected: str) -> None:
    actual = hashlib.sha256(payload).hexdigest()
    if actual != expected:
        raise SystemExit(f"expected SHA-256 {expected}, got {actual}")


def generate(source: Path, output: Path) -> None:
    data = source.read_bytes()
    check(data, SOURCE)
    code = data.decode().partition("def versus_cpu()")[0].rstrip()
    move = "        self.history.append(pos)"
    score = "        wins = board.score(BLACK) >= board.score(WHITE)"
    if code.count(move) != 1 or code.count(score) != 1:
        raise SystemExit("unexpected move or result site")
    code = code.replace(move, move + "\n        print(pos, self.color, self.zobrist.hash)")
    code = code.replace(
        score,
        "        print(int(board.score(BLACK) * 2), int(board.score(WHITE) * 2))\n" + score,
    )
    program = (code + SAMPLES).encode()
    check(program, PROGRAM)
    with output.open("xb") as stream:
        stream.write(program)


def verify(reference: Path, native: Path) -> None:
    expected = reference.read_bytes()
    actual = native.read_bytes()
    check(expected, TRACE)
    if expected != actual:
        for i, (left, right) in enumerate(zip(expected.splitlines(), actual.splitlines()), 1):
            if left != right:
                raise SystemExit(f"row {i} differs, Python {left!r}, Imre {right!r}")
        raise SystemExit(f"trace lengths or line endings differ ({len(expected)}, {len(actual)})")
    print(f"{len(expected.splitlines()):,} matching rows, SHA-256 {TRACE}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["generate", "verify"])
    parser.add_argument("source", type=Path)
    parser.add_argument("target", type=Path)
    args = parser.parse_args()
    if args.action == "generate":
        generate(args.source, args.target)
    else:
        verify(args.source, args.target)


if __name__ == "__main__":
    main()
