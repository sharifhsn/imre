def folded(start: int, stop: int, step: int) -> tuple[int, int]:
    values = range(start, stop, step)
    total = 0
    i = 99
    for i in values:
        total += i
    else:  # noqa: PLW0120 - exercise the exhaustion edge
        total += 7
    return total, i


def rebound(n: int) -> int:
    values = range(n)
    total = 0
    for i in values:
        values = range(3)
        if i == 6:
            break
        total += i
    for j in values:
        total += j
    return total


print(folded(0, 4097, 1), folded(8, 5000, 2), folded(4097, 0, -1))
print(folded(0, 5, -1), folded(0, 1 << 100, 1 << 99))
print(folded(-(1 << 70), 0, 1 << 69), rebound(0), rebound(19))


# A script value can shadow a builtin function.
sum = 0
numbers = range(90_000)
for k in numbers:
    sum = sum + k
print(sum)

divmod = 1
print(divmod)
