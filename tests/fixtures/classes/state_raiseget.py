class Sample:
    def __init__(self, name: str, size: int):
        self.name = name
        self.size = size

    def __getstate__(self) -> tuple[str, int]:
        raise ValueError("missing")

    def __setstate__(self, state: tuple[str, int]) -> None:
        self.name = state[0]
        self.size = state[1]


x = Sample("λ", 4)
try:
    print(x.__getstate__())
except ValueError as exc:
    print(str(exc))
