"""Sum a mutable list of ordinary signed integers without overflow."""
import time


def reduce_rows(items: list[int], passes: int) -> int:
    result = 0
    for i in range(passes):
        items[i % len(items)] = i - 128
        result += sum(items)
    return result


def run() -> None:
    items = [i - 2048 for i in range(4096)]
    start = time.time()
    print(reduce_rows(items, 1024))
    print(time.time() - start)


run()
