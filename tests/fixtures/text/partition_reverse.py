def around(value: str, sep: str) -> None:
    try:
        left, inner, right = value.rpartition(sep)
        print(repr(left), repr(inner), repr(right))
        print(repr(value.partition(sep)), left + inner + right == value)
    except ValueError as exc:
        print("invalid", str(exc))


for value in ["", "a", "ababa", "aaaaa", "abababa", "-x--", "λ🦉λ🦉λ", "e\u0301é", "\x00🌱\x00"]:
    for separator in ["", "a", "ab", "aba", "aa", "-", "λ🦉λ", "é", "\x00", "not in this value"]:
        around(value, separator)
