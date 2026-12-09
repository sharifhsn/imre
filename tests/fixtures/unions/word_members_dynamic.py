# A value only the running program knows is checked where the word is unwrapped:
# a value that is none of the declared members raises TypeError.
def shout(label: int | str | bytes) -> str:
    if isinstance(label, int):
        return str(label + 1)
    if isinstance(label, str):
        return label.upper()
    return label.decode("ascii").upper()


def pick(index: int) -> object:
    values: list[object] = ["text", b"bytes", 3.5, 41]
    return values[index]


for index in range(4):
    try:
        print(shout(pick(index)))
    except (TypeError, AttributeError) as error:
        print("refused", index)
