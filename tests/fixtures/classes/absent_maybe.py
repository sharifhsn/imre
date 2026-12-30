class Record:
    tag: int
    payload: str | None

    def __init__(self, n: int):
        self.tag = n


first = Record(8)
second = Record(2)
print(first.tag, hasattr(first, "payload"), hasattr(second, "payload"))
try:
    print(first.payload)
except AttributeError as exc:
    print(str(exc))
first.payload = "late"
print(first.payload, hasattr(first, "payload"), hasattr(second, "payload"))
del first.payload
print(hasattr(first, "payload"))
try:
    del first.payload
except AttributeError as exc:
    print(str(exc))
first.payload = "late"
print(first.payload)
