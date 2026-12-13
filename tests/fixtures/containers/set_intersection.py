def numbers() -> set[int]:
    print("left")
    return {2, 3}


def items() -> list[int]:
    print("right")
    return [2, 2, 4]


def seen(n: int) -> int:
    print(n)
    return n


left = numbers()
both = left.intersection({1, 3})
both.add(9)
print(3 in both, 9 in left)
print(len(numbers().intersection(items())))
print(len(left.intersection(seen(i) for i in range(6))))
empty: set[int] = set()
print(len(empty.intersection(seen(i) for i in range(3))))
print(len({"cut"}.intersection(["a", "cut", "b"])))
