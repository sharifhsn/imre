"""Exercise the original Click mask on synthetic strings only."""

import sys

from click.termui import _mask_hidden_input


def sample(case: str) -> tuple[str, str]:
    if case == "empty":
        return "empty '' or middle", ""
    if case == "only":
        return "fish", "fish"
    if case == "miss":
        return "ordinary input", "red"
    if case == "token":
        return "red (red), red/red; 'red'! reddish", "red"
    if case == "digit":
        return "1 10 a1 21 1.1 '_1' '1'", "1"
    if case == "underscore":
        return "a_b _b b_ b 'b' '_b_'", "b"
    if case == "prefix":
        return "a ab caba ba [ab] 'ab'", "ab"
    if case == "metachar":
        return "a.+(b)? a.+(b)?! aXYZb 'a.+(b)?'", "a.+(b)?"
    if case == "whitespace":
        return "a b  a b\na b 'a b'", "a b"
    if case == "combining":
        return "é é\u0301 e\u0301 _é \u0301é 雪é é²", "é"
    if case == "numbers":
        return "Ⅷv v² 𝟚v v㊿ αv v! v", "v"
    if case == "unicode":
        return "🐍🌊 雪🌊 🌊雪 🌊\u200c '🌊'", "🌊"
    if case == "quote":
        return """a'b "a'b" 'a\\'b' xa'b""", "a'b"
    if case == "backslash":
        return r"raw \w \word \\w '\\w'", r"\w"
    if case == "newline":
        return "a\nb 'a\\nb' xa\nb", "a\nb"
    if case == "nul":
        return "a\x00b 'a\\x00b' xa\x00b", "a\x00b"
    if case == "overlap":
        return "a!!! ! !!", "!!"
    if case == "mask":
        return "mask: *** '***' *****", "***"
    raise RuntimeError("unknown case")


message, value = sample(sys.argv[1])
print(repr(_mask_hidden_input(message, value)))
