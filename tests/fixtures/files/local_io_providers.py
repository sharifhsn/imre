import random


def make() -> int:
    import errno as errors
    import random as rng

    print(errors.EEXIST)
    return rng.randrange(1 << 32)


random.seed(42)
print(make(), random.randrange(1 << 32), make())
