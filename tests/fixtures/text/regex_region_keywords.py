import re


def arg(n: int) -> int:
    print("bound", n)
    return n


def subject() -> str:
    print("subject")
    return "🏁aab"


def run() -> None:
    p = re.compile("a+")
    m = p.match(endpos=arg(3), string=subject(), pos=arg(1))
    if m is not None:
        print(m.group(), m.start(), m.end())
    print(p.search(subject(), endpos=arg(1)) is None)
    print(p.fullmatch(string="aa") is None)


run()
