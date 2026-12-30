def update(data: dict[int, int], key: int, change: int) -> None:
    data[key] = data.pop(key) + change


def alter(data: dict[int, int], key: int, amount: int) -> None:
    data[key] += 3 - (amount & 15)


def consume(data: dict[int, int], key: int, other: int) -> None:
    data[other] = data.pop(key) + 2


def move_default(data: dict[int, int], key: int) -> None:
    data[key] = data.pop(key, 999) + 1


values = {((i * 101) ^ 61) - 2000: i for i in range(512)}
for i in range(3600):
    key = (((i % 512) * 101) ^ 61) - 2000
    alter(values, key, i)
    update(values, key, -5)
    if i % 199 == 0:
        print(key, values[key], len(values))

first = 61 - 2000
second = (101 ^ 61) - 2000
update(values, first, 1 << 150)
update(values, first, 3)
update(values, second, (1 << 62) - 1)
update(values, second, 2000)
print(len(values), values[first], values[second])
consume(values, first, second)
try:
    update(values, first, 1)
except KeyError:
    print("missing")
move_default(values, first)
update(values, first, 1)
for k in values:  # noqa: PLC0206  # Exercise lookup after reinsertion as well as order.
    print(k, values[k])
