class Unit:
    def __init__(self, s: str):
        self.text = s


def reversed(source: list[Unit]) -> list[int]:
    print("own")
    return [3, 4]


def combine() -> str:
    out = []
    incoming = [Unit("x"), Unit("ζ")]
    out.extend(reversed(incoming))
    line = ""
    for item in out:
        line += str(item)
    return line


print(combine())
