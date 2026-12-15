def observe(value: int, visits: list[int]) -> int:
    visits.append(value)
    return value


def replace_item(values: list[int]) -> int:
    values[0] = 0
    return 1


def spread(a: int, b: int, c: int) -> int:
    return max(a, b, c) - min(a, b, c)


large = 1000000000000000000000000000000
assert spread(3, 1, 2) == 2
assert spread(-large, 1, large) == 2 * large
assert spread(large, large, large) == 0


def bounds(values: dict[str, int]) -> int:
    return max(values.values()) - min(values.values())


assert bounds({"first": 2, "second": 39, "third": 4}) == 37


def list_bounds(values: list[int]) -> int:
    return max(values) - min(values)


assert list_bounds([-large, 5, large, large]) == 2 * large
assert list_bounds([-4]) == 0
assert max([3, 1, 2]) == 3
assert min(range(5, -2, -1)) == -1
empty: list[int] = []
try:
    min(empty)
except ValueError as error:
    print(str(error))
try:
    max([])
except ValueError as error:
    print(str(error))

visits: list[int] = []
print(min(observe(n, visits) for n in [large, -large, -large]))
print(len(visits))
print(visits[0])
print(max(observe(n, visits) for n in [-large, 0, large] if n))
print(len(visits))
print(visits[-1])
print(max(i + j for i in [1, 2] for j in [3]))
try:
    min(n for n in [1] if n < 0)
except ValueError as error:
    print(str(error))
try:
    max(n for n in range(0))
except ValueError as error:
    print(str(error))
try:
    min(10 // observe(n, visits) for n in [2, 0, 7])
except ZeroDivisionError:
    print(visits[-1])

visits = []
print(max(observe(1, visits), observe(large, visits), observe(-large, visits)))
print(min(observe(-large, visits), observe(-large, visits)))
print(repr(visits))


# The first argument must survive a mutation performed by the next argument.
values = [-large - 1]
print(min(values[0], replace_item(values)))
visits = []
try:
    max(observe(1, visits), 1 // observe(0, visits), observe(7, visits))
except ZeroDivisionError:
    print(repr(visits))


def replace_words(words: list[str]) -> str:
    words.clear()
    words.append("β")
    return "default"


words: list[str] = []
print(min(words, default="empty"), max(words, default="empty"))
words.extend(["λ", "a", "λ"])
print(min(words, default="!"), max(words, default="最高"))
print(min(words, default=replace_words(words)))
print(max([4, 4, -2], default=19))
