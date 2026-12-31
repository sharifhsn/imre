def order(text: str) -> tuple[str, int]:
    print(text)
    return text, len(text)


def count(x: int) -> int:
    print("count", x)
    return x


def ordering(n: int) -> None:
    left = order("α") * count(n)
    right = count(n) * order("bc")
    print(left, right, (1,) + left + ("q",), left + right)
    print(len(left), left is right)


for n in [-2, 0, 1, 2, 3]:
    ordering(n)
print((1, "x", None) * 2)
print(2 * (None, 1, "x"))
print(("a",) * True, False * ("b",), 3 * ())


def display(n: int) -> None:
    left = ("é", 5) * n
    y = ("foo",) + left + (False,)
    print(y, y[0].upper(), not y[-1])
    print(len(y), len(left))
    values = ("a", "b") * n + ("end",)
    print(tuple(values), list(values))


for i in [0, 1, 3]:
    display(i)


def f(i: int) -> tuple[int, str, int, str]:
    return (i, "cat") * 2


def g(i: int) -> None:
    row = (i, "x")
    print(row * 1, f(i), i * (), (row * 2)[2] + 3, row * False)
    print(len((i,) * 300))


g(4)
