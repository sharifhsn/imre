"""Slices of a variadic positional parameter preserve Python tuple identity."""


def tail(*parts: str) -> list[str]:
    result = list(parts[1:])
    result.append("end")
    return result


def clipped(*names: str) -> tuple[str, ...]:
    return names[-200:200:1]


def observe(*values: str) -> None:
    same = values[:]
    forwarded = clipped(*values)
    print(values is same, same is forwarded, len(forwarded))
    print("/".join(tail(*values)))
    print("_".join(values[::-1]))


def bounds(stop: int, *values: int) -> int:
    n = 0
    for item in values[1:stop:2]:
        n += item
    return n


observe()
observe("one")
observe("a", "b", "c")
print(bounds(4, 2, 3, 4, 5, 6), bounds(-1, 9, 8, 7))


def stride(step: int, *values: int) -> int:
    return len(values[::step])


try:
    print(stride(0, 1, 2, 3))
except ValueError as error:
    print(str(error))
