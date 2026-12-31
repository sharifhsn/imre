import random


def sample(n: int) -> int:
    total = 0
    values = [3, 5, 9, 11, 14, 17]
    for i in range(n):
        total ^= int(random.random() * 9007199254740992)
        total ^= random.getrandbits(i % 69)
        total += random.randrange(2, 500, 7)
        if i % 47 == 0:
            random.shuffle(values)
            total *= values[0]
    print(values)
    return total


for seed in (7, -5, 0, 1 << 93, 7):
    random.seed(seed)
    print(sample(1223))
random.seed("sample")
print(sample(73))
