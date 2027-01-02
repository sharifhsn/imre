"""Time factories with an immutable offset and a shared mutable binding."""

import sys
from time import time


def lookup(offset):
    def read(index):
        return (index + offset) & 4095

    return read


def counter(n):
    def step():
        nonlocal n
        n += 1
        return n

    def read():
        return n

    return step, read


def tables(limit):
    total = 0
    for i in range(limit):
        read = lookup(i & 1023)
        total += read(i) + read(i >> 2)
    return total


def counters(limit):
    total = 0
    for i in range(limit):
        step, read = counter(i & 1023)
        total += step() + step() + read()
    return total


n = int(sys.argv[1])
start = time()
if sys.argv[2] == "read":
    print(tables(n))
else:
    print(counters(n))
print(time() - start)
