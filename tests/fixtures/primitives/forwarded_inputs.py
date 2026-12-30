def apply_indexed(operation, values):
    return [operation((k, values)) for k in range(len(values))]


def combine(pair):
    position, row = pair
    return row[position] * 2.5 + row[position - 1]


def reflect(pair):
    position, row = pair
    return row[-position - 1]


def transform(values):
    return apply_indexed(reflect, apply_indexed(combine, values))


def repeat(rounds):
    for i in range(rounds):
        row = [float(i), 3.0, -7.0]
        result = None
        for _ in range(4):
            result = transform(row)
            row = transform(result)
        print(row, result)


def may_be_empty(n: int) -> None:
    value = None
    for _ in range(n):
        value = 5
    print(value)


repeat(0)
repeat(3)
may_be_empty(0)
may_be_empty(1)
