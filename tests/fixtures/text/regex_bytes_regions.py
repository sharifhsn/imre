import re


def run(data: bytes, pos: int, end: int) -> None:
    p = re.compile(rb"([a-z]+)")
    print(p.search(data, pos, end) is None)
    print(p.fullmatch(data, pos, end) is None)
    m = p.match(data, pos, end)
    if m is None:
        print("miss")
    else:
        print(m.start(), m.end(), m.group(), m.group(1))


for i in range(-1, 8):
    for j in range(-1, 8):
        run(b"0ab\xffcd", i, j)
