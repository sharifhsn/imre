from time import perf_counter


def total(n: int) -> int:
    count = 0
    for i in range(n):
        count += (4611686018427387905 ^ i).bit_count()
    return count


t = perf_counter()
print(total(300000))
print(perf_counter() - t)
