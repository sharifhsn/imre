def exchange(values: list[int], i: int, j: int) -> None:
    values[i], values[j] = values[j], values[i]


def build(n: int) -> list[int]:
    values = [0] * n
    for i in range(n):
        values[i] = i
    for i in range(n):
        values[i] += values[-1]
    return values


large = 1 << 120
items = [large, -large, 2, 3]
alias = items
for i in [1, 0, 3, -1, -4, 4, -5, large]:
    try:
        exchange(items, i, 1)
    except IndexError:
        print("invalid index")
    print(alias)
print(build(0), build(3), build(24))
