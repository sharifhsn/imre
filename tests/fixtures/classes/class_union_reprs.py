"""A list of a union of classes prints each element with its own __repr__."""


class Cat:
    def __repr__(self) -> str:
        return "Cat()"


class Dog:
    def __repr__(self) -> str:
        return "Dog()"


def build() -> list[Cat | Dog]:
    items: list[Cat | Dog] = [Cat(), Dog()]
    items.append(Cat())
    return items


pets = build()
print(pets)
print(repr(pets[1]), str(pets[0]))
print(f"{pets[2]!r} {pets}")
