"""Nullable table keys preserve distinct missing, None, zero and empty states."""

from typing import Final


ZERO = 0
LABELS: Final = {None, ZERO, 1, None}


def lookup(key: int | None) -> bool:
    return key in LABELS


def main() -> None:
    print(len(LABELS), lookup(None), lookup(0), lookup(2))
    large = 1 << 140
    values = {large, -1, None, 0}
    values.add(None)
    print(len(values), None in values, 0 in values, 1 << 140 in values)
    values.discard(None)
    print(len(values), None in values, 0 in values)
    words: set[str | None] = {"", "ab", None}
    words.add("".join(["a", "b"]))
    print(len(words), None in words, "" in words)
    raw = {None, b"ok", b""}
    print(len(raw), b"" in raw, None in raw)
    seen = 0
    for word in words:
        if word is None:
            seen += 1
    print(seen)
    index: dict[int | None, str] = {None: "missing", 0: "zero", large: "large"}
    print(index[0], index[None], index[large])


main()
