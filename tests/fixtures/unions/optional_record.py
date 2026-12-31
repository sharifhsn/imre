from typing import Optional

Label = tuple[int, Optional[str]]


def read(pair: Label) -> str:
    i, note = pair
    if note is None:
        return str(i)
    return note + str(i)


print(read((8, None)), read((13, "λ")))
