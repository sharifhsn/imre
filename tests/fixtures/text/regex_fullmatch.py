import re
from re import fullmatch


def valid_digest(text: str) -> bool:
    if re.fullmatch(r"[0-9a-fA-F]{64}", text) is None:
        return False
    return True


digest = "09aAfF28" * 8
for value in [digest, digest[:-1], digest + "0", digest + "\n", ""]:
    print(valid_digest(value))
for bad in ["/", ":", "@", "G", "g", "３", "\x00"]:
    print(valid_digest(digest[:31] + bad + digest[32:]))


def lengths(text: str) -> None:
    print(fullmatch(r"[a-c]{2,4}", text) is not None)
    print(re.compile(r"[a-c]*?").fullmatch(text) is None)
    print(bool(re.fullmatch(r"a{2,}", text)))
    if fullmatch(r"[a-c]?", text):
        print("zero or one")
    if not fullmatch(r" [a-c]+  # letters", text, flags=re.VERBOSE):
        print("no run")


for value in ["", "a", "aa", "abc", "aaaa", "aaaaa", "abd", "ab\n", "é"]:
    lengths(value)


def classes(text: str) -> None:
    print(bool(fullmatch(r"[\x00-\x7f]*", text)), bool(fullmatch(r"[^0-9]+", text)))
    print(bool(fullmatch(r"\d+", text)), bool(fullmatch(r"\d+", text, re.ASCII)))
    print(bool(fullmatch(r"\w+", text)), bool(fullmatch(r"\w+", text, re.ASCII)))
    print(
        bool(fullmatch(r"(?i:[a-z]+)", text)),
        bool(fullmatch(r"(?i:[a-z]+)", text, re.ASCII)),
    )


for value in [
    "",
    "abcZ",
    "12",
    "_",
    "\x00\x7f",
    "\x80",
    "٣",
    "９",
    "İ",
    "ı",
    "ſ",
    "K",
    "🦀",
]:
    classes(value)


def matches(text: str) -> None:
    if match := fullmatch(r"[a-z]*", text):
        print(repr(match.group()), match.start(), match.end())
    found = fullmatch(r"([a-z]+)?", text)
    if found is not None:
        print(found.group(1), found.start(1), found.end(1))


for value in ["", "abc", "é"]:
    matches(value)


def subject(text: str) -> str:
    print("evaluated", text)
    return text


for value in ["1", "123", "12"]:
    if fullmatch(r"[0-9]{2}", subject(value)):
        print("two digits")


def bytes_pattern(value):
    return bool(fullmatch(rb"[0-9]+", value))


try:
    print(bytes_pattern("12"))
except TypeError:
    print("text subject with bytes pattern")
