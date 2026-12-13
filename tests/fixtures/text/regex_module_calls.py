import re
from re import escape, finditer, fullmatch, purge, subn


def matches() -> None:
    if m := fullmatch(r"(?P<word>a|ab)", "ab"):
        print(m.group("word"), m.start(), m.end())
    if m := fullmatch(r"(a+?)(a*)", "aaa"):
        print(m.groups())
    print(fullmatch("a", "xa") is None, fullmatch("a", "ax") is None)
    print(fullmatch("x*", "") is not None)
    print(fullmatch(r"\w+", "é", flags=re.ASCII) is None)
    print(fullmatch(b"\xff+", b"\xff\xff") is not None)
    anchored = re.compile(r"a$")
    print(anchored.match("a\n") is not None)
    print(anchored.fullmatch("a\n") is None)
    print(fullmatch(anchored, "a") is not None)
    print(anchored.match("a\n") is not None)
    if m := fullmatch(r"(?s:(.+?))$", "é🦀\n"):
        print(m.group(1), m.start(1), m.end(1))
    print(fullmatch("^x$", "x\n", re.MULTILINE) is None)
    print(fullmatch(r"\d+", "۱۲۳") is not None)
    print(fullmatch(r"\d+", "۱۲۳", re.ASCII) is None)
    for found in finditer("^a+", "é\naaa\na", re.MULTILINE):
        print(found.group(0), found.start(), found.end())


def cache_lifetime() -> None:
    old = re.compile("a+")
    cursor = finditer(old, "éa aa")
    first = next(cursor)
    print(old is re.compile("a+"))
    purge()
    purge()
    print(old is re.compile("a+"))
    print(first.start(), next(cursor).end(), old.match("a") is not None)


matches()
cache_lifetime()
print(subn(r"(?P<a>a)(b)?", r"<\2\g<a>>", "éaba"))
print(subn("a", "", "none"))
print(re.compile("abc$").subn("x", "abc\n"))
print(escape("()[]{}?*+-|^$\\.&~# %'/:_!é"))
print(escape(b"\xff\t\n\r\v\f \x00"))
