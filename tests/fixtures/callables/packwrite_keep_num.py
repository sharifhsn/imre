def echo(parts: tuple[int, ...]) -> tuple[int, ...]:
    return parts


def receive(*parts: int) -> None:
    before = echo(parts)
    parts = (8,9)
    print(before is parts, len(before), len(parts), before[0], parts[0])


data = (1,2,3)
receive(*data)
print(data)
