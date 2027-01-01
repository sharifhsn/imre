"""Exercise both integer tags and negative heap values with exact signed sums."""
import time


def reduce_pairs(items: list[int], passes: int) -> int:
    result = 0
    for i in range(passes):
        items[0] = i
        result += sum(items)
    return result


def run() -> None:
    items = [0]
    for i in range(256):
        items.append(5000000000000000000 + i)
        items.append(-5000000000000000000)
    start = time.time()
    print(reduce_pairs(items, 256))
    print(time.time() - start)


run()
