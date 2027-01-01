import re


PATH = re.compile(
    r""" (?P<part> [^/]+ ) # one segment
         /store (?= / | \Z )
    """,
    re.VERBOSE,
)
LINE = re.compile(r"\r(?=\n?\Z)")
LAZY = re.compile(r"(?P<run>é+?)(?=é|\Z)")


def path(value: str) -> None:
    if found := PATH.match(value):
        print(found.group(), found["part"], found.span(), found.end("part"))
        print(found.groupdict())
    print(PATH.fullmatch(value) is not None)


def region(start: int, end: int) -> None:
    value = "Ωééé!"
    if found := LAZY.match(value, start, end):
        print("match", found.group(), found.start(), found.end())
    if full := LAZY.fullmatch(value, start, end):
        print("full", full.group("run"), full.start(), full.end())


path("a/store")
path("é/store/f")
path("b/stores")
path("c/store\n")
region(1, 4)
region(1, 5)
region(2, 3)
region(3, 2)
for match in LAZY.finditer("ééé"):
    print(match.group("run"), match.span())
print(LAZY.sub("!", "ééé"))
print(re.findall(r"(a)(?=a)", "aaaa"))
print(re.findall(r"a(?=a)", "aaaa"))
print(re.fullmatch(r"a(?=b)", "ab") is None)
print(re.fullmatch(r"a+(?=a)", "aaa") is None)
print(re.sub(r"a+(?=a)", "!", "aaaa"))
print(re.findall(r"xy(?=zz?|é|\Z)", "xyzxyzzxyéxy"))
print(re.findall(r"(a)(a)(?=a)", "aaaaaa"))
print(re.findall(r"a(b)(?=c)", "ababc"))
print(LAZY.findall("ééé"))
for line in ("x\r", "y\r\n", "\r\r\n", "\r\nx", "\r\n\n", "", "\r\n", "\r"):
    print(repr(LINE.sub("!", line)))
    print(LINE.fullmatch(line) is not None)
