"""The default is exact. Tests also run these expressions in wrap64 mode."""


class Counter:
    def __init__(self, n: int) -> None:
        self.value = n


def change(cell: Counter, value: int) -> int:
    cell.value = ~value
    return value


def record(x: int, y: int) -> None:
    cell = Counter(x)
    alias = cell
    old = [cell.value]
    cell.value += change(alias, y)
    print(alias.value, hash(cell.value), old[0])
    alias.value = x
    try:
        cell.value //= y
    except ZeroDivisionError:
        print("unchanged", alias.value)
    else:
        print(alias.value)
    print(Counter(alias.value).value ^ y)
    previous = cell.value
    alias.value = ~y
    cell.value += previous
    print(alias.value)


def mix(x: int, y: int) -> int:
    return (x + y) * (x - y) ^ (~x & y)


def chain(x: int, y: int) -> int:
    step = 0
    while step < 3:
        x = mix(y=y, x=x)
        step += 1
    return x if x < 0 else ~x


def floor(x: int, y: int) -> int:
    return x // y


def pair(x: int, y: int) -> None:
    print(x + y, x - y, x * y, (x * y + y) // 3)
    print(x, y, x < y, (x + y) < 0, x >> 2)
    print(mix(x, y), x | y, x ^ y, x == y, x >= y, hash(y))
    print(chain(x, y))
    if y != 0:
        print(floor(x, y), x % y, divmod(x, y))
        qs = [x]
        qs[0] //= y
        print(qs[0])
    cell = Counter(x)
    cell.value *= y
    items = [x]
    items[0] -= y
    x += y
    print(cell.value, items[0], x)


def boundary(start: int, stop: int, step: int) -> None:
    seen = 0
    for i in range(start, stop, step):
        print(i)
        seen += 1
        i = 5
        if seen > 4:
            break
        continue
    else:
        print("end", seen)


def ring(x: int, y: int, index: int) -> int:
    buf = [x, y, ~x, -y]
    for step in range(7):
        current = (step + index) & 3
        buf[current] += buf[(current + 1) & 3]
        buf[current - 4] ^= y
        buf[step & 1] = buf[current] * x
    return len(buf) + buf[index]


def write(index: int, d: int) -> int:
    buf = [4, 5]
    buf[index] = 8 // d
    return buf[-1]


def update(index: int, d: int) -> int:
    buf = [4, 5]
    buf[index] += 8 // d
    return buf[-1]


def run() -> None:
    values = [
        -170141183460469231731687303715884105731,
        -9223372036854775808,
        -4611686018427387905,
        -1,
        0,
        1,
        4611686018427387903,
        4611686018427387904,
        9223372036854775807,
        170141183460469231731687303715884105735,
    ]
    for x in values:
        print(-x, +x, ~x, abs(x), x**5, pow(x, 4))
        for shift in [0, 1, 42, 62, 63, 64, 65, 127]:
            cell = Counter(x)
            cell.value <<= shift
            print(x << shift, x >> shift, cell.value)
        for y in values:
            pair(x, y)
            record(x, y)
            print(ring(x, y, -4), ring(x, y, 3))

    for index in [-9223372036854775808, -3, -2, -1, 1, 2, 9223372036854775807]:
        for d in [0, 2]:
            try:
                print(write(index, d))
            except (IndexError, ZeroDivisionError) as error:
                print(str(error))
            try:
                print(update(index, d))
            except (IndexError, ZeroDivisionError) as error:
                print(str(error))

    boundary(9223372036854775803, 9223372036854775807, 3)
    boundary(-9223372036854775804, -9223372036854775808, -3)
    boundary(0, -9223372036854775808, -9223372036854775808)
    boundary(4, 1, 2)
    print(2**64, -2**63, (-3)**41, 2 ** -2)
    print(int("-18446744073709551617"), int("0x1_ffff_ffff_ffff_ffff", 16))
    print(int(b"9223372036854775808"), int("  +١_٢٣٤  "), int(True))
    for value in [0.0, -1.5, 9223372036854775808.0, -18446744073709555712.0, 1.0e100]:
        print(int(value))
    for n in [-1, 0]:
        try:
            print(3 << n)
        except ValueError as err:
            print(str(err))
        try:
            print(7 >> n)
        except ValueError as err:
            print(str(err))
        try:
            print(floor(-7, n))
        except ZeroDivisionError as err:
            print(str(err))
        try:
            print(3 % n)
        except ZeroDivisionError as err:
            print(str(err))


run()
