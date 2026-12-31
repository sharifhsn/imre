class Record:
    tag: int
    payload: int

    def __init__(self, n: int):
        self.tag = n


first = Record(8)
second = Record(2)
print(first.tag, hasattr(first, "payload"), hasattr(second, "payload"))
print(getattr(first, "payload", -1))
setattr(first, "payload", 13)
print(getattr(first, "payload"), getattr(second, "payload", None))
delattr(first, "payload")
print(hasattr(first, "payload"))
