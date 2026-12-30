from typing import Optional


def read(keys: Optional[frozenset[int]]) -> None:
    if keys is None:
        print("absent")
        return
    print(len(keys), bool(keys), 4 in keys, 1 not in keys, sorted(keys))


def number(v: int) -> int:
    print("visit", v)
    if v == 5:
        raise ValueError("stop")
    return v


def fresh() -> frozenset[int]:
    print("fresh")
    return frozenset([1, 2])


def needle() -> int:
    print("number")
    return 2


try:
    read(frozenset({number(2), number(2), number(5), number(8)}))
except ValueError as e:
    print(e)
read(frozenset({number(1), number(4), number(2)}))
print(needle() in fresh())
print(fresh().__contains__(needle()))
print(len(frozenset(fresh().copy())))
