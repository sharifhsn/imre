from collections.abc import Callable

# Importing this module binds the name "format" in labels.
from labels.format import Labels, byte_count

min = byte_count


def report(text: str) -> None:
    print(min(text), hash(text[-1]), [ord(c) for c in text], list(map(ord, [text, ""])))


# This comprehension runs before the assignments. The one in report runs after.
print([ord(c) for c in "Bé"])
hash = byte_count
ord = len
report("Bé")


def measure(words: list[str], max: Callable[[str], int]) -> list[int]:
    len = max

    def rest() -> list[int]:
        return list(map(len, words[1:]))

    return [max(words[0])] + rest()


words = ["é", "🐍"]
divmod = measure(words, byte_count)


def max(word: str) -> int:
    return len(word)


print(divmod, max(words[0]))
labels = Labels(word.upper() for word in words)
print(labels.words)
