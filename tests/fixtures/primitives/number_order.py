def choose(x: int | float, label: str) -> int | float:
    print(label)
    return x


def compare(x: int | float, y: int | float) -> None:
    print(x < y, x <= y, x > y, x >= y, x == y, x != y)
    print(0.5 < x, 5 <= x, y > 0.25, y >= 1)
    print(choose(x, "left") > choose(y, "right"))


compare(9007199254740993, 9007199254740992.0)
compare(9007199254740992.0, 9007199254740993)
compare(0, -0.0)
compare(float("nan"), 0)
compare(1 << 1100, float("inf"))
compare(-1, 1)
compare(1.5, 1.5)
