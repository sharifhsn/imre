class Unit:
    def __init__(self, s: str):
        self.text = s


def fetch() -> list[Unit]:
    print("fetch")
    return [Unit("1"), Unit("2")]


def combine() -> str:
    out = []

    out.extend(reversed(fetch()))
    line = ""
    for item in out:
        line += item.text
    return line


print(combine())
