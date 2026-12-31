class Holder:
    handle: int

    def __init__(self):
        pass


item = Holder()
print(hasattr(item, "handle"))
match item:
    case Holder(handle=v):
        print("wrong", v)
    case _:
        print("not set")
item.handle = 13
match item:
    case Holder(handle=v):
        print(v)
    case _:
        print("wrong")
