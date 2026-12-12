"""Indexed comparisons preserve each operand's source and evaluation site."""


def first_diff(a: str, b: str, n: int, skip: int) -> int:
    for i in range(n):
        if i == skip:
            continue
        if a[i] != b[i]:
            return i
    return n


def count(a: str, b: str) -> int:
    total = 0
    for i in range(len(a)):
        if "x" == a[i] == b[i]:
            total += 1
    return total


def repeated(a: str, b: str) -> int:
    for i in range(len(a)):
        if a[i] == b[i] == a[i]:
            continue
        return i
    return -1


def replace_source(a: str, b: str) -> int:
    for i in range(len(a)):
        if a[i] != b[i]:
            return i
        b = "ac"
    return -1


def replace_index(a: str, b: str) -> int:
    for i in range(len(a)):
        i = 1 - i
        if a[i] != b[i]:
            return i
    return -1


print("mismatch", first_diff("éx", "éy", 2, -1))
print("skip", first_diff("éx", "é", 2, 1))
try:
    print("read", first_diff("éx", "é", 2, -1))
except IndexError:
    print("read IndexError")
print("early", first_diff("xé", "y", 2, -1))
print("empty", first_diff("", "", 0, -1))
print("rebind", replace_source("ab", "ab"))
print("short", count("a", ""))
try:
    print("needed", count("x", ""))
except IndexError:
    print("needed IndexError")
print("index", replace_index("az", "bx"))
print("repeat", repeated("aé🙂", "aéZ"))
print("resume", count("ax", "yx"))
print("alignment", first_diff("A界x", "A🙂y", 3, 1))
