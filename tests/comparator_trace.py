"""Compare every pair and the post-error permutation to CPython 3.14.5."""
import hashlib
import itertools
import json
import random
import subprocess
import sys


def trials():
    for n in range(8):
        yield from itertools.product(range(3), repeat=n)
    rng = random.Random(47531)
    for n in [8, 13, 31, 32, 33, 48, 62, 63, 64, 65, 66, 77, 89, 100, 127, 128,
              129, 143, 191, 240, 255, 256, 257, 317, 509, 512, 799, 1000, 2047, 4096]:
        for bound in [2, 5, 51, 3 * n]:
            yield [rng.randrange(bound) for _ in range(n)]
        for width in [7, 42, 68, 129]:
            yield [(-i // width) * width + i % width + n + width for i in range(n)]
            yield [((i // width) % 2) * n + i for i in range(n)]
        yield [i // 5 for i in reversed(range(n))]
        yield [abs(i - n // 2) for i in range(n)]


class Stop(Exception):
    pass


def reference(keys, reverse, stop):
    pairs = []

    class Item:
        def __init__(self, i):
            self.i = i

        def __lt__(self, other):
            pairs.extend((self.i, other.i))
            if len(pairs) == 2 * stop:
                raise Stop
            return keys[self.i] < keys[other.i]

    values = [Item(i) for i in range(len(keys))]
    raised = 0
    try:
        values.sort(reverse=reverse)
    except Stop:
        raised = 1
    return [raised, *(v.i for v in values)], pairs


def run(driver):
    digest = hashlib.sha256()
    programs = failures = comparisons = largest = 0
    for keys in trials():
        for reverse in (False, True):
            def compare(stop):
                nonlocal programs, comparisons, failures, largest
                request = " ".join(map(str, (int(reverse), stop, *keys))) + "\n"
                driver.stdin.write(request)
                driver.stdin.flush()
                raw = driver.stdout.readline()
                result, trace = raw.split("|")
                expected, pairs = reference(keys, reverse, stop)
                observed = list(map(int, result.split()))
                actual = list(map(int, trace.split()))
                if expected != observed or pairs != actual:
                    at = next((i for i, (a, b) in enumerate(zip(pairs, actual)) if a != b), min(len(pairs), len(actual)))
                    raise AssertionError((programs, len(keys), keys[:14], reverse, stop, at, pairs[at:at+10], actual[at:at+10], expected[:12], observed[:12]))
                failures += expected[0]
                comparisons += len(pairs) // 2
                programs += 1
                largest = max(largest, len(keys))
                digest.update((request + raw).encode())
                return len(pairs) // 2

            count = compare(0)
            if len(keys) <= 6:
                stops = range(1, count + 1)
            else:
                stops = sorted({1, 2, 5, 9, 33, 64, 125, count // 3, count // 2, count - 2, count - 1, count})
            for stop in stops:
                if 0 < stop <= count:
                    compare(stop)
    print(json.dumps(dict(programs=programs, comparisons=comparisons,
                          exceptions=failures, max_length=largest,
                          transcript_sha256=digest.hexdigest()), sort_keys=True))


if __name__ == "__main__":
    assert sys.implementation.name == "cpython" and sys.version_info[:3] == (3, 14, 5)
    with subprocess.Popen([sys.argv[1]], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as driver:
        run(driver)
        driver.stdin.close()
        assert driver.wait() == 0
