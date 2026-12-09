print("lazy.data: start")
TABLE: tuple[int, ...] = (10, 20, 30)
NAMES: tuple[str, ...] = ("a", "b", "c")


def total() -> int:
    return sum(TABLE)


print("lazy.data: end")
