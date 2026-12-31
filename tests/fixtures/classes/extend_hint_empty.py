class Unit:
    def __init__(self, s: str):
        self.text = s


def combine() -> str:
    none = None
    out = none if none is not None else []
    incoming = [Unit("x"), Unit("ζ")]
    out.extend(reversed(incoming))
    line = ""
    for item in out:
        line += item.text
    return line


print(combine())
