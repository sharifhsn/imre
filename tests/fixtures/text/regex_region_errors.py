import re


def run(n: int) -> None:
    p = re.compile("abc")
    try:
        print(p.search("abc", n) is None)
    except OverflowError as exc:
        print(str(exc))
    try:
        print(p.match("abc", 0, n) is None)
    except OverflowError as exc:
        print(str(exc))
    try:
        print(p.fullmatch(b"abc", n, 3) is None)
    except (OverflowError, TypeError) as exc:
        print(str(exc))


run(0)
run(2**63 - 1)
run(2**63)
run(-(2**63))
run(-(2**63) - 1)
