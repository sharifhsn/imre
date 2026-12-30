from math import factorial


def pair(n: int) -> int:
    return factorial(n) + factorial(n + 1)


for value in range(25):
    print(pair(value))
for invalid in [-1, -(1 << 100), 1 << 100]:
    try:
        print(pair(invalid))
    except ValueError:
        print("negative")
    except OverflowError:
        print("too large")
