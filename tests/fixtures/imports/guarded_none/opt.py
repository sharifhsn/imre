try:
    import nothere
except ImportError:
    nothere = None
try:
    import present_a
except ImportError:
    present_a = None


def use() -> int:
    if nothere is not None:
        return nothere.thing(1)
    return 0


def early() -> int:
    if nothere is None:
        return -1
    return nothere.thing(2)


def have() -> int:
    if present_a is not None:
        return present_a.VALUE
    return 0


def have_early() -> int:
    if present_a is None:
        return -1
    return present_a.VALUE + 1


if nothere is not None:
    print(nothere.thing(3))
elif present_a is None:
    print("neither")
else:
    print("present_a", present_a.VALUE)
if present_a is None:
    print("no present_a")
else:
    print("present_a again", present_a.VALUE)
