class Record:
    tag: int
    payload: int

    def __init__(self, n: int):
        self.tag = n


first = Record(8)
second = Record(2)
print(first.tag, hasattr(first, "payload"), hasattr(second, "payload"))
try:
    first.payload += 8
except AttributeError as exc:
    print(str(exc))
first.payload = 7
first.payload += 6
print(first.payload)
