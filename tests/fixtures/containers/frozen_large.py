def fill() -> frozenset[int]:
    items: list[int] = []
    for n in range(24000):
        items.append(((1 << 89) + n % 1603) * (-1 if n % 2 else 1))
    return frozenset(items)


values = fill()
print(len(values), 1 << 89 in values, -(1 << 89) in values)
print(sorted(values)[0], sorted(values)[-1])
