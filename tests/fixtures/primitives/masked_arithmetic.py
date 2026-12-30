"""Only the masked result may discard high bits of Python integers."""


def advance(seed: int, count: int) -> int:
    state = seed
    for i in range(count):
        state = (state * 4294967311 + 19) & 0xFFFFFFFF
    return state


def sparse(state: int, count: int) -> int:
    for i in range(count):
        state = 0x2FFFFFFFFFFFFF0F & (i - state * state)
    return state


def mix(state: int, count: int) -> tuple[int, int]:
    i = -9
    for i in range(count):
        state = (((state << 5) ^ (state + 1)) | 16) & 0xFFFFFFFF
    return state, i


def remainder(state: int, count: int) -> tuple[int, int]:
    i = -9
    for i in range(count):
        state = (7 - state * 123456789) % 4294967296
    return state, i


def parameters(state: int, multiplier: int, offset: int, count: int) -> int:
    for i in range(count):
        state = (state * multiplier - offset + i) & 0xFFFFFFFF
    return state


def neighbors(x: int) -> None:
    product = x * x
    print(product & 255, product)
    print((x * x >> 63) & 255, (x * x // 7) & 255)
    print((x * 3) & -2, (x * 3) & 0xFFFFFFFFFFFFFFFF)


def below_zero(x: int) -> None:
    i = 0
    for i in range(-4611686018427387904, -4611686018427387600):
        x = ((x << 63) - i * x + 7) & 0x3FFFFFFFFFFFFFFF
    else:
        print(x, i)


def trace(x: int) -> int:
    print(x)
    return x


def effects(x: int) -> None:
    print(0 & (trace(x) * trace(2)))
    try:
        print((trace(3) // x + trace(4)) & 255)
    except ZeroDivisionError:
        print("division by zero")


def split_product(x: int, n: int) -> int:
    for i in range(n):
        factor = x * 4 + 1
        product = x * factor + i
        x = (product ^ 7) & 0xFFFFFFFFFFFF
    return x


def visible_product(x: int) -> None:
    product = x * x
    x = product & 255
    print(product, x)


huge = (1 << 140) + 17
visible_product(huge)
for seed in [-huge, -1, 0, 0xFFFFFFFF, huge]:
    for count in [0, 1, 17]:
        print(advance(seed, count), sparse(seed, count), seed)
    neighbors(seed)
    print(parameters(seed, -huge, huge * huge, 515))
# Check both sides of successive batch boundaries.
for count in [0, 1, 255, 256, 257, 258, 512, 513, 514, 515]:
    print(advance(huge, count), mix(-huge, count), remainder(huge, count))
    print(split_product(-huge, count))
effects(0)
effects(huge)
below_zero(-huge)


def shifted(x: int, n: int) -> tuple[int, int]:
    i = -42
    for i in range(-13, n - 13):
        x = ((x << 3) - x + 17) & 0x3FFFFFFFFFFFFFFF
    return x, i


for count in [-1, 0, 1, 256, 257, 258, 513, 1025]:
    print(shifted(-huge, count), remainder(-huge, count))
