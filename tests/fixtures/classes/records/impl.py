class Model:
    label: int

    def __init__(self, label: int) -> None:
        self.label = label


class Counter(Model):
    hits: int
