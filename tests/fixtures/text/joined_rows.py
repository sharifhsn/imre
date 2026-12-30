def row(label: str, coordinate: int, left: list[int], right: list[int]) -> None:
    print("\t".join([
        label, str(coordinate), "", str(coordinate),
        ",".join(str(n) for n in left) + ",",
        ",".join(str(n) for n in right) + ",",
    ]))


def change(values: list[int]) -> str:
    print("change", values.pop())
    return "middle"


def effects(values: list[int], number: int) -> None:
    alias = values
    print("|".join([
        ",".join(str(n) for n in values),
        str(number),
        change(alias),
        ",".join(str(n) for n in values),
    ]))


def extend(values: list[int], n: int) -> int:
    if n == 2:
        values.append(3)
    return -n


def ranges(sep: str, start: int, stop: int, step: int) -> None:
    print(sep.join(str(i) for i in range(start, stop, step)))
    print(sep.join([str(i) for i in range(start, stop, step)]))


row("", 0, [], [])
values = [-1, 0, 1 << 90]
row("左\0🙂", -(1 << 63), values, values)
effects(values, 3)

live = [1, 2]
print(" ".join(str(extend(live, i)) for i in live))
print("🙂\0".join([str(i) for i in live]))
print("-".join(str(i) for i in live if i != 2))
print(change(live).join(str(i) for i in live))
ranges(",", 1, 1, -1)
ranges("", 3, -3, -2)
ranges(",", (1 << 62) - 2, (1 << 62) + 2, 1)
ranges("雪", -(1 << 96), 1 << 97, 1 << 96)
print(":".join(str(i) for i in range((1 << 96) + 2, 1 << 96, -1)))
try:
    ranges(",", 1, 1, 0)
except ValueError as error:
    print(error)

# Even a late error after a large field must leave stdout untouched.
huge = 10**4300
try:
    row("x" * 65537, 12, [5], [8, huge])
except ValueError as error:
    print(error)
try:
    effects(values, huge)
except ValueError as error:
    print(error)
try:
    print(":".join([str(i) for i in range(huge - 1, huge + 1)]))
except ValueError as error:
    print(error)
row("after", 7, values, [])
