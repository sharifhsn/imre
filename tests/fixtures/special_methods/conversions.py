class Ratio:
    def __init__(self, top: int, bottom: int) -> None:
        self.top = top
        self.bottom = bottom

    def __int__(self) -> int:
        return self.top // self.bottom

    def __float__(self) -> float:
        return self.top / self.bottom

    def __bytes__(self) -> bytes:
        return b"ratio"

    def __format__(self, spec: str) -> str:
        if spec == "":
            return f"{self.top}/{self.bottom}"
        if spec == "pct":
            return f"{100 * self.top // self.bottom}%"
        return f"<{spec}>"

    def __round__(self) -> int:
        return (2 * self.top + self.bottom) // (2 * self.bottom)

    def __hash__(self) -> int:
        return self.top * 31 + self.bottom


class Bag:
    def __init__(self, items: list[int]) -> None:
        self.items = items

    def __len__(self) -> int:
        return len(self.items)

    def __contains__(self, item: object) -> bool:
        print("Bag.__contains__")
        if isinstance(item, int):
            return item in self.items
        return False


class Flag:
    def __init__(self, on: bool, size: int) -> None:
        self.on = on
        self.size = size

    def __bool__(self) -> bool:
        return self.on

    def __len__(self) -> int:
        return self.size


def main() -> None:
    r = Ratio(7, 2)
    print(int(r), float(r), bytes(r), round(r), hash(r))
    print(format(r, "pct"), format(r), f"{r}", f"{r:pct}", f"[{r:>5}]")
    empty = Bag([])
    full = Bag([1, 2, 3])
    print(len(empty), len(full))
    print(bool(empty), bool(full))
    if full:
        print("full is true")
    if not empty:
        print("empty is false")
    print(2 in full, 5 in full, 2 not in full, "x" in full)
    # __bool__ wins over __len__.
    print(bool(Flag(False, 3)), bool(Flag(True, 0)))
    print("yes" if Flag(True, 0) else "no")


main()
