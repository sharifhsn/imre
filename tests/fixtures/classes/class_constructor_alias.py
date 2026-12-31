class Holder:
    construct = int


def parse(int: str) -> int:
    return Holder.construct(int)


print(parse("35"))
