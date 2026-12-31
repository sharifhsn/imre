import re


def show(text: str, start: int, end: int) -> None:
    pattern = re.compile(r"(a|ab)")
    m = pattern.search(text, start, end)
    if m is not None:
        print("search", m.group(), m.group(1), m.start(), m.end())
    n = pattern.match(text, start, end)
    if n is not None:
        print("match", n.group(), n.start(), n.end())
    t = pattern.fullmatch(text, start, end)
    if t is not None:
        print("full", t.group(), t.group(1), t.start(), t.end())
    print(start, end, m is None, n is None, t is None)


for lo in [-8, 0, 1, 2, 3, 4, 5, 7, 9]:
    for hi in [-1, 0, 1, 3, 4, 6, 8, 14]:
        show("🐍éabcaβ", lo, hi)


print(re.compile(r"^ab").match("xab", 1) is None)
print(re.compile(r"ab$").match("éabx", 1, 3) is not None)
print(re.compile(r"ab$").match("😀ab\nx", 1, 4) is not None)
print(re.compile(r"ab$").fullmatch("😀ab\nx", 1, 4) is None)
print(re.compile(r"\bab", re.ASCII).match("xab", 1) is None)
print(re.compile(r"\bab", re.ASCII).match("-ab", 1) is not None)
print(re.compile(r"ab\b", re.ASCII).match("xabx", 1, 3) is not None)
print(re.compile(r"^ab", re.MULTILINE).match("é\nabx", 2) is not None)
print(re.compile("aa").search("aa", True) is None)
print(re.compile("").fullmatch("😀", 100, 200) is not None)
print(re.compile("").match("abc", 2, 1) is not None)
print(re.compile("x").search("text", 2) is not None)
print(re.compile("a*").match("abc", 2, 1) is None)
print(re.compile("()").match("abc", 2, 1) is not None)
print(re.compile("").search("abc", 2, 1) is None)
print(re.compile("").fullmatch("abc", 2, 1) is None)
