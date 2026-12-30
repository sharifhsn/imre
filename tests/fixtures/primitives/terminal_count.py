def no_matches(n: int) -> bool:
    count = 0
    for i in range(2, n):
        if n % i == 0:
            count += 1
    return count == 0


def raises(n: int) -> bool:
    count = 0
    for i in range(-1, n):
        if n % i == 0:
            count += 1
    return count == 0


def logged(i: int) -> int:
    print(i)
    return i


def effects(n: int) -> bool:
    count = 0
    for i in range(n):
        if logged(i) == 0:
            count += 1
    return count != 0


for n in [-3, 0, 2, 4, 5, 123, 997]:
    print(no_matches(n))
try:
    print(raises(4))
except ZeroDivisionError:
    print("zero")
print(effects(5))
