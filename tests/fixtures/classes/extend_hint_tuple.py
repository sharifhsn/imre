class Unit:
    def __init__(self, s: str):
        self.text = s


def combine() -> str:
    out = []
    incoming = (Unit("1"), Unit("2"))
    out.extend(reversed(incoming))
    line = ""
    for item in out:
        line += item.text
    return line


print(combine())
