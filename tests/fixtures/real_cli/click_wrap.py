"""Exercise the installed Click help wrapper and its visible-width subclass."""

import sys

from click.formatting import wrap_text


def example(case: str) -> str:
    if case == "empty":
        return wrap_text("", 8)
    if case == "plain":
        return wrap_text("one two three four five", 10)
    if case == "word":
        return wrap_text("a longword-example abc", 5)
    if case == "space":
        return wrap_text("  one    two   three   ", 7)
    if case == "indents":
        return wrap_text("one two three four", 9, "> ", "   ")
    if case == "visible":
        return wrap_text("\033[32mgreen\033[0m blue \033[1mred\033[0m", 10)
    if case == "ansi":
        return wrap_text("\033[31mredword\033[0m test", 4, "\033[36m>\033[0m ", "  ")
    if case == "paragraphs":
        return wrap_text("  one two\nthree\n\n  four five", 8, preserve_paragraphs=True)
    if case == "raw":
        return wrap_text("\b\n  abc def\n ghi\n\nnext", 4, preserve_paragraphs=True)
    if case == "raw-indent":
        return wrap_text("  \b\n  raw\n    block\n\nnext", 8, "* ", "  ", True)
    if case == "tabs":
        return wrap_text("\tone\ttwo\nthree", 12, preserve_paragraphs=True)
    if case == "unicode":
        return wrap_text("雪山猫 café 🌊 élève", 6)
    if case == "blank":
        return wrap_text("\n\n\n", 6, preserve_paragraphs=True)
    if case == "consecutive":
        return wrap_text(" a\n\n\n   b c\n d\n", 7, ">", ".", True)
    if case == "mixed":
        return wrap_text("abc\n\n\b\nraw raw\n\nx y z", 4, ":", " ", True)
    if case == "zero":
        return wrap_text("abc", 0)
    if case == "negative":
        return wrap_text("abc", -3)
    raise RuntimeError("unknown wrap case")


try:
    print(repr(example(sys.argv[1])))
except ValueError as error:
    print(str(error))
