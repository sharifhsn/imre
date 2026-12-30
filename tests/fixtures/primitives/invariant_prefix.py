def update(xs: list[float]) -> list[float]:
    return [x * 2.5 - 1.0 for x in xs]


def score(rounds: int, size: int) -> float:
    total = 0.0
    for _ in range(rounds):
        xs = [1.0] * size
        for _step in range(4):
            xs = update(xs)
        for x in xs:
            total += x
    return total


def checked(rounds: int, divisor: int) -> float:
    value = 0.0
    for _ in range(rounds):
        row = [6.0]
        for j in range(2):
            row = [row[0] / (divisor - j)]
        value += row[0]
    return value


def changing(rounds: int) -> float:
    seed = 3.0
    total = 0.0
    for index in range(rounds):
        row = [seed] * (index + 1)
        for _ in range(2):
            row = update(row)
        seed = row[0]
        total += row[index]
    return total


def noisy(row: list[float]) -> list[float]:
    print("called", row)
    return update(row)


def observable(n: int) -> None:
    total = 0.0
    for _ in range(n):
        row = [1.0, 2.0]
        for _ in range(2):
            row = noisy(row)
        total += row[0]
    print(total)


for count in [-1, 0, 1, 4]:
    print(score(count, 3), score(count, 0), changing(count))
    try:
        print(checked(count, 1))
    except ZeroDivisionError:
        print("division")
    print(checked(count, 9))
observable(3)


def apply_all(operation, numbers):
    return [operation((i, numbers)) for i in range(len(list(numbers)))]


def difference(pair):
    i, numbers = pair
    return numbers[i] - numbers[i - 1]


def weighted(rounds):
    total = 0.0
    counts = range(rounds)
    for _ in counts:
        row = [2.0, -1.0, 0.5, 1.0]
        last = None
        for _step in range(3):
            last = apply_all(difference, row)
            row = apply_all(difference, last)
        a = b = 0.0
        for current, prior in zip(row, last):
            a += current * prior
            b += current
        total += a + b
    return total


print(weighted(0), weighted(1), weighted(7))
