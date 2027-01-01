"""Exercise a private, fixed-size ring of integer history values."""
import time


def compute(n: int, seed: int) -> int:
    history = [seed, 3, 5, 7, 11, 13, 17, 19]
    for i in range(n):
        at = i & 7
        history[at] += history[(i + 3) & 7]
        history[at - 8] = (history[at] * 31 + i) & 65535
    return history[0] + history[7]


start = time.time()
print(compute(1000000, 41))
print(time.time() - start)
