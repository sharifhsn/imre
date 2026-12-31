"""Check exact draw order and fallbacks around machine-word boundaries."""

import random


def sample() -> None:
    random.seed(187)
    for n in range(67):
        limit = 1 << n
        print(random.getrandbits(n), random.randrange(limit), random.randint(-limit, limit))
        print(random.randrange(limit, -limit, -7), random.randrange(-limit, limit, 5))
        print(random.choice(range(-500, 100, 9)))
    print(random.getrandbits(137))
    print(random.randrange(0, 1 << 127, 3))
    print(random.randrange(-(1 << 127), 1 << 127, 1 << 101))
    print(random.randint(1 << 100, (1 << 100) + 10))
    print(random.randrange(0, -(1 << 120), -(1 << 126)))
    for n in [0, -1]:
        try:
            print(random.randrange(n))
        except ValueError as e:
            print(str(e))
    print(random.getrandbits(32))


sample()
