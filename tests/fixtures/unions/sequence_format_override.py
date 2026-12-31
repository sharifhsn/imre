from typing import Sequence
class Parent:
    def fmt(self, seq: Sequence[str]) -> str:
        return "{items!r}".format(items=seq)
class Child(Parent):
    def fmt(self, seq: Sequence[str]) -> str:
        return "{items!s}".format(items=seq)
print(Child().fmt(("x",)))
print(Parent().fmt(["x", "y"]))
