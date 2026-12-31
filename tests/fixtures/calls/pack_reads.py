def combine(*parts: str) -> str:
    if not parts:
        return "empty"
    if len(parts) == 1:
        return parts[0]
    return ":".join(part for part in parts)


def forward(*items: str) -> str:
    if items:
        return combine(*items)
    return combine()


def labels(words: list[str]) -> None:
    for word in words:
        print(forward(word), forward(word, word))


def offset(at: int, /, *chunks: bytes) -> None:
    print(bool(chunks))
    try:
        print(chunks[at])
    except IndexError as error:
        print(str(error))


def change(values: list[int]) -> int:
    values[0] += 1
    return values[0]


def first(*values: int, later: int) -> None:
    print(values[0], values[1], later)


def prefixed(prefix: int, /, *values: int, later: int) -> None:
    print(prefix, values[0], later)


def snapshot(numbers: list[int]) -> None:
    first(*numbers, later=change(numbers))
    prefixed(0, *numbers, later=change(numbers))
    value = numbers[0]
    first(value, value, later=(value := value + 1))
    text = str(value)
    print(combine(text, (text := text + "!")))


print(forward(), forward(""), forward("α", "β", "γ"))
labels(["", "one", "β"])
offset(0)
offset(-1, b"first", b"last")
offset(-3, b"first", b"last")
offset(2**1000, b"only")
snapshot([4, 5])
