def apply(items: list[int], scale: int) -> tuple[int, ...]:
    def multiply(item: int) -> int:
        return item * scale

    return tuple(map(multiply, items))


print(apply([1, 2, 3], 9))
print(apply([], 5))
