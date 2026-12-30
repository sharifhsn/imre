class Unit:
    def __init__(self, s: str):
        self.text = s


def combine() -> str:
    empty = None
    out = [] if None is empty else empty
    incoming = [Unit("x"), Unit("ζ")]
    out.extend(reversed(incoming))
    line = ""
    for item in out:
        line += item.text
    return line


print(combine())
