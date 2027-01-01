"""Visible tuple hashes include nested lengths, signs and numeric equality."""
from __future__ import annotations


def snapshot(values: tuple[int, ...], include: bool) -> tuple[int, tuple[int, ...]] | tuple[int, tuple[int, ...], int]:
    if include:
        return (15, values, -1)
    return (15, values)


def optional(item: bool | None, value: int | None) -> int:
    return hash((item, value, (True, -1)))


def spread(values: tuple[int, ...]) -> int:
    return hash((False, *values, (2, 4)))


def main() -> None:
    print(spread((1, 2, 3)), spread(()))
    print(hash(()), hash((3, 3)), hash((-3, -3)))
    print(hash((True,)), hash((1,)), hash((False,)))
    print(hash((1 << 170, (-(1 << 99), -2), 9000000000000000000)))
    print(hash(((), ((), (((),),)), (None, (True, False)))))
    print(optional(None, None), optional(False, 0), optional(True, -9))
    print(hash(snapshot((1, 2, 3), True)), hash(snapshot((4, 5), False)))
    one = ("λ", b"\xff", 4)
    two = ("λ", b"\xff", 4)
    print(hash(one) == hash(two))


main()
