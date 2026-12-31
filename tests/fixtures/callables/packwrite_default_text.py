def process(*extra: str) -> None:
    if not extra:
        extra = ("•","y")
    print(len(extra), extra[-1], extra[0])
    for value in extra:
        print(value)


process()
process("t","á")
