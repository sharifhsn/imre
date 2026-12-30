def index(values: list[str]) -> int:
    values.append("late")
    return -1


data = ["one", "two", "three"]
alias = data
print(data.pop(0), alias)
print(alias.pop(index(data)), data)
print(data.pop(-2), data)
del alias[-1]
print(data)
big = 10000000000000000000000000000000
numbers = [big, 2, 4, big + 1]
print(numbers.pop(True), numbers.pop(False), numbers)
del numbers[-2]
print(numbers.pop(), numbers)
flags = [True, False, True]
print(flags.pop(1), flags)
maybe: list[str | None] = ["a", None, "b"]
print(maybe.pop(1) is None, len(maybe), maybe[0] == "a")
rows = [["x"], ["y"]]
row = rows.pop(0)
row.append("z")
print(len(rows), rows[0], row)
