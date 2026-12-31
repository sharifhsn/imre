class Unit:
    def __init__(self, s: str):
        self.text = s


def combine(extra: list[Unit] | None = None) -> str:
    out = extra if extra is not None else []
    incoming = [Unit("x"), Unit("ζ")]
    out.extend(reversed(incoming))
    line = ""
    for item in out:
        line += item.text
    return line


print(combine())
given = [Unit("a")]
print(combine(given), len(given))
