"""Preserve the first branch, the final index and arbitrary precision."""


def count(first: bool, flag: bool, total: int, step: int, limit: int) -> int:
    i = -19
    for i in range(0, limit, step):
        if first:
            print("first", i)
            flag = not flag
            first = False
        if flag:
            total += 3
        else:
            total += 2
            total += 5
    print(first, flag, i)
    return total


def toggling(n: int, flag: bool) -> int:
    result = 0
    for i in range(n):
        if flag:
            result += 1
            flag = i % 3 != 1
        else:
            flag = True
    return result


def guarded_error(n: int, active: bool) -> int:
    total = 0
    flag = True
    for i in range(n):
        if active:
            flag = 1 // i == 0
        if flag:
            total += 1
    return total


for length in [-1, 0, 1, 2, 1023, 1024, 2049]:
    for value in [False, True]:
        for initial in [-11, (1 << 62) - 7, 1 << 80]:
            print(count(False, value, initial, 1, length))
            print(count(True, value, initial, 1, length))
        print(toggling(length, value))
        try:
            print(guarded_error(length, value))
        except ZeroDivisionError:
            print("first failed")
for stride in [-1, 0, 2, 1 << 71]:
    try:
        print(count(True, False, 3, stride, 2100))
    except ValueError:
        print("bad stride")
