print("marker start")


class Sentinel:
    def __init__(self, name: str) -> None:
        self.name = name

    def __repr__(self) -> str:
        return "<" + self.name + ">"

    @property
    def label(self) -> str:
        return self.name.upper()


_marker = Sentinel("missing")
LABEL = _marker.label
import late

print("marker after import", late.VALUE)


def show() -> str:
    return repr(_marker) + " " + LABEL + " " + str(late.VALUE)
