import re
from re import escape as quote

MARK = r"<\g<0>>"


def check(value: str, text: str) -> None:
    print(repr(re.subn(re.escape(value), MARK, text)))
    print(repr(re.sub(rf"(?<!\w){quote(value)}(?!\w)", "X", text)))
    print(repr(re.subn(r"(?<=\w)" + quote(value) + r"(?=\W)", "y", text)))
    print(repr(re.subn(r"(?<!\W)" + quote(value), r"\g<0>!", text)))
    print(repr(re.subn(rf"{re.escape(value)}(?!\W)", r"\\", text)))
    print(repr(re.subn(rf"(?<=\W){re.escape(value)}", "", text)))
    print(repr(re.subn(rf"{re.escape(value)}(?=\w)", "a\n", text)))


for value in ["", "é", "x", "!", "!!", "αβ", "🌿", "a+b", "\\", "a\n", "\x00"]:
    for text in ["", "—", "a!!!", "a!!a", "aaa", "éx _x xⅦx .x. x²x", "x\u0301x"]:
        check(value, text)
    check(value, value + "a" + value + "_" + value + " " + value)
