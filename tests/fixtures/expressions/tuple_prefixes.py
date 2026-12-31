"""Equal static tuple types need not have equal runtime lengths."""

from pathlib import Path


def compare(left: tuple[str, ...], right: tuple[str, ...]) -> None:
    print(left == right, left != right, left < right, left > right)
    print((left, 3) < (right, 1), (left, 2) >= (right, 3))


def run() -> None:
    shorter = Path("/reports/final")
    longer = shorter / "index"
    compare(shorter.parts, longer.parts)
    compare(longer.parts, shorter.parts)
    compare(shorter.parts, shorter.parts)
    compare(longer.parts, Path("/reports/log").parts)
    compare(Path(".").parts, shorter.parts)
    compare(shorter.parts, Path(".").parts)
    print(max([shorter, longer], key=lambda item: item.parts))
    print(max([longer, shorter], key=lambda item: item.parts))


run()
