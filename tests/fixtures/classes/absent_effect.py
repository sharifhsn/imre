class Holder:
    handle: int

    def __init__(self):
        pass


item = Holder()
print(hasattr(item, "handle"))
first = item
second = Holder()


def lookup() -> Holder:
    print("lookup")
    return first


def supplied() -> int:
    print("value")
    first.handle = 14
    return 91


print(getattr(lookup(), "handle", supplied()))
print(hasattr(second, "handle"))
