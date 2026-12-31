class Factory:
    parse = int


def receiver(bad: bool) -> Factory:
    print("receiver", bad)
    if bad:
        raise ValueError("receiver")
    return Factory()


def source() -> str:
    print("argument")
    return "70"


for bad in [False, True]:
    try:
        print(receiver(bad).parse(source()))
    except ValueError as exc:
        print(str(exc))
