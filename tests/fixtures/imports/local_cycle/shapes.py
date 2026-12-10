print("shapes: start")


class Shape:
    def __init__(self, name: str) -> None:
        self.name = name


def show(shape: Shape) -> str:
    # drawing imports this module, so it cannot be imported at the top.
    from drawing import draw

    return draw(shape)


# This call starts drawing while shapes is still being initialized.
DEFAULT = show(Shape("unit"))
print("shapes: end")
