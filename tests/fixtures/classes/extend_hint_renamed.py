class Marker:
    def __init__(self, s: str):
        self.text = s


def join() -> str:
    blocks = []
    later = [Marker("x"), Marker("ζ")]
    blocks.extend(reversed(later))
    line = ""
    for item in blocks:
        line += item.text
    return line


print(join())
