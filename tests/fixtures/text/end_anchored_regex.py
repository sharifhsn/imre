import re


LINES = re.compile(r"(.*?(?:\r\n|\n|\r|$))")
FINAL = re.compile(r"(?P<outer>(?P<tail>é*$))")
ENDS = re.compile(r"(?P<line>$)")


def lines(text: str) -> None:
    print(repr(text))
    for match in LINES.finditer(text):
        print(match.span(), match.end(1), repr(match.group(1)))
    print([match[0] for match in LINES.finditer(text)])
    print(LINES.findall(text))
    print(LINES.subn(r"<\1>", text))
    print(ENDS.findall(text))
    print(ENDS.subn("!", text))
    print(re.findall(r"\Z", text))
    print(re.subn(r"\Z", "/", text))
    for match in FINAL.finditer(text):
        print(match.span(), match.span(1), match.span(2))
        print(match.groupdict())
    if first := FINAL.search(text):
        print(first.span("outer"), first.span("tail"), first["outer"] == first.group())
    print(FINAL.fullmatch(text) is not None)
    print(FINAL.subn(r"[\g<outer>/\g<tail>]", text))


for source in ("", "\n", "\r", "x", "z\r\n", "α\néé\n", "\r\n\n", "\r\r", "\féé", "a\nb\vc", "😀\n"):
    lines(source)

# An empty match before the final LF can be followed by a consuming
# alternative at that exact position. Here the lazy dot can expand.
for value in ("x\n", "\n", "éé\n", "x", "x\n\n", ""):
    for found in re.finditer(r"((?s:.*?)$)", value):
        print(found.span(), repr(found[1]))
    print(re.subn(r"((?s:.*?)$)", r"[\1]", value))
    print(re.findall(r"\n|$", value))

if partial := FINAL.match("Ωéé\nx", 1, 4):
    print(partial.groupdict())
    print(partial.span(2))
if whole := FINAL.fullmatch("Ωéé\nx", 1, 3):
    print(whole.span(2))
print(FINAL.fullmatch("Ωéé\nx", 1, 4) is None)
