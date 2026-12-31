class Unit:
    def __init__(self, s: str):
        self.text = s


def combine() -> str:
    out = []

    out.extend([Unit("first"), Unit("π")])
    line = ""
    for item in out:
        line += item.text
    return line


print(combine())
