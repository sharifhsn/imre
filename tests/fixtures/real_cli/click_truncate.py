"""Check Click's visible cuts at and inside ANSI color spans."""

import sys

from click._textwrap import _truncate_visible


def example(case: str) -> str:
    if case == "empty":
        return ""
    if case == "plain":
        return "word wrap"
    if case == "unicode":
        return "é🐍e\u0301東京"
    if case == "opening":
        return "\x1b[1;31mRed!"
    if case == "closing":
        return "end\x1b[0m"
    if case == "adjacent":
        return "\x1b[0m\x1b[1m\x1b[32m"
    if case == "mixed":
        return "🐍\x1b[32mgreen\x1b[0m🌊"
    if case == "invalid":
        return "a\x1b[?🐍\x1b[0m!"
    if case == "partial":
        return "é\x1b[32"
    if case == "multiline":
        return "\x1b[1mline\n\x1b[0mnext"
    raise RuntimeError("unknown cut example")


text = example(sys.argv[1])
for width in range(-1, len(text) + 3):
    print(width, repr(_truncate_visible(text, width)))
