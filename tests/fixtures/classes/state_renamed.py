class Parcel:
    def __init__(source, tag: str, weight: int):
        source.tag = tag
        source.weight = weight

    def __getstate__(source) -> tuple[str, int]:
        return (source.tag, source.weight)

    def __setstate__(source, state: tuple[str, int]) -> None:
        source.tag = state[0]
        source.weight = state[1]


x = Parcel("λ", 4)
original = x.__getstate__()
print(original)
x.__setstate__(("changed", 152))
print(x.tag, x.weight)
x.__setstate__(original)
print(x.__getstate__())
