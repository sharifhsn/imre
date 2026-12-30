"""An open context retains the original dynamic stream across rebinding."""


def show(mode: str) -> None:
    with open("example", mode) as f:
        print(f.readable(), f.writable())
        print(repr(f.read()))
    print(f.closed)


with open("example", "wt") as sink:
    sink.write("abc\n")
show("r")
show("rb")


def exercise(mode: str) -> None:
    original = open("example", mode)
    try:
        with original as current:
            current = open("example", mode)
            print(original is current, original.closed, current.closed)
            current.close()
            raise ValueError("stop")
    except ValueError as error:
        print(str(error), original.closed)
    try:
        with original as late:
            print("unexpected")
    except ValueError as error:
        print(str(error))


exercise("r")
exercise("rb")
