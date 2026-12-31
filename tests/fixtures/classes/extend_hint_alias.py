class Unit:
    def __init__(self, s: str):
        self.text = s


def combine() -> str:
    out = []
    incoming = [Unit("x"), Unit("ζ")]
    out.extend(reversed(incoming))
    incoming[0].text = "updated"
    line = ""
    for item in out:
        line += item.text
    return line


print(combine())
