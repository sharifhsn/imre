from __future__ import annotations

Parts = tuple[int | str, ...]


def parts(text: str | None) -> Parts | None:
    if text is not None:
        return tuple(
            token.lower() if not token.isdigit() else int(token)
            for token in text.split(".")
        )
    return None


def mixed(text: str) -> tuple[str | int, ...]:
    return tuple(int(c) if c.isdigit() else c for c in text)


def select(token: str) -> int | str:
    return int(token) if token.isdigit() else token.upper()


def values(parts: list[str]) -> tuple[str | int, ...]:
    return tuple(select(item) for item in parts if item)


print(parts(None))
print(parts("1.b.022.CC"))
print(mixed("54Q"))
print(parts(""))
print(values(["ABC", "002", "", "a", "18446744073709551617"]))
try:
    print(parts("one.21.².three"))
except ValueError as error:
    print(str(error))
