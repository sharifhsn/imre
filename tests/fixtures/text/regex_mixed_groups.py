import re


def captures(match: re.Match | None) -> None:
    if match is None:
        return
    first = match.groupdict()
    second = match.groupdict()
    print(repr(first), first.get("missing") is None)
    optional = first.get("tail")
    print(optional is None, bool(optional), repr(match.groupdict().get("head")))
    first["head"] = None
    print(repr(first["head"]), repr(second["head"]), repr(match.group("head")))


captures(re.match(r"(?P<head>a)(?P<tail>b)?", "a"))
captures(re.match(rb"(?P<head>a)(?P<tail>b)?", b"ab"))
captures(re.match(rb"(?P<head>a)(?P<tail>b)?", b"a"))
captures(re.match(r"(?P<head>a)(?P<tail>b*)", "a"))
