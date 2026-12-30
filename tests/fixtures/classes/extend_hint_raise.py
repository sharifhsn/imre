class Unit:
    def __init__(self, s: str):
        self.text = s


def reversed(source: list[Unit]) -> list[Unit]:
    raise RuntimeError("not built in")


def combine() -> str:
    out = []
    incoming = [Unit("x"), Unit("ζ")]
    out.extend(reversed(incoming))
    line = ""
    for item in out:
        line += item.text
    return line


try:
    print(combine())
except RuntimeError as exc:
    print(str(exc))
