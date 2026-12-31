from dataclasses import dataclass, field
@dataclass
class Item:
    value: int
    @classmethod
    def make(self, value: int) -> "Item":
        return Item(value)
print(Item.make(19).value)
