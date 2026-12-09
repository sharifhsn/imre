import re

ldh = re.compile(r"(?!..--)[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\Z")
after = re.compile(r"(?<=\$)(\d+)(?:\.\d+)?")
before = re.compile(r"(\w+)(?=,)")
negated = re.compile(r"(?<!un)(happy)")
repeat = re.compile(r"(\w)\1")
word = re.compile(r"\b(\w+) \1\b")
tail = re.compile(r"foo(?!bar)(\w*)$")
digits = re.compile(r"(?=\d)\d{3}")


def check(text: str) -> None:
    first = ldh.match(text)
    if first:
        print("ldh", text, first.group(0))
        print(first.span())
    else:
        print("ldh", text, None)
    found = ldh.search(text)
    print("search", text, found is not None)


def money(text: str) -> None:
    m = after.search(text)
    if m:
        print("after", m.group(), m.group(1))
        print(m.span())
    else:
        print("after", None)


def pairs(text: str) -> None:
    m = repeat.search(text)
    w = word.search(text)
    if m:
        print("repeat", m.group(), m.start())
    if w:
        print("word", w.group(1))
        print(w.span())


def endings(text: str) -> None:
    m = tail.match(text)
    if m:
        print("tail", m.group(1))
    else:
        print("tail", None)


for text in ["abc.def", "ab--c!", "a", "ab-c", "xx--", "-a"]:
    check(text)
money("cost $12.50 now")
money("cost 12.50 now")
pairs("hello so the the end")
endings("foobaz")
endings("foobar")
b = before.search("alpha,beta")
if b:
    print(b.group(1))
    print(b.span())
n = negated.search("unhappy happy")
if n:
    print(n.start())
print([m.span() for m in before.finditer("a,b,c d,e")])
print([m.group(1) for m in negated.finditer("happy unhappy happy")])
print(before.sub(r"<\1>", "a,b,c d,e"))
print(negated.sub("glad", "unhappy happy happy"))
