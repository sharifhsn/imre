def process(*extra: float) -> None:
    if not extra:
        extra = (-0.,3.)
    print(len(extra), extra[-1], extra[0])
    for value in extra:
        print(value)


process()
process(1.,2.25)
