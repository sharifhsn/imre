"""Dataclass members of a class union keep their own repr, equality and methods."""

from dataclasses import dataclass


@dataclass
class Cat:
    name: str
    lives: int = 9

    def speak(self) -> str:
        return self.name + " meows"


@dataclass
class Dog:
    name: str
    tricks: int = 0

    def speak(self) -> str:
        return self.name + " barks"


@dataclass
class Puppy(Dog):
    def speak(self) -> str:
        return self.name + " yips"


class Fish:
    name: str

    def __init__(self, name: str) -> None:
        self.name = name

    def speak(self) -> str:
        return "..."


def adopt(kind: str, name: str) -> Cat | Dog | None:
    if kind == "cat":
        return Cat(name)
    if kind == "dog":
        return Dog(name, 2)
    if kind == "puppy":
        return Puppy(name)
    return None


def greet(pet: Cat | Dog | Fish) -> str:
    return pet.name + ": " + pet.speak()


def pick(pets: list[Cat | Dog], index: int) -> Cat | Dog:
    return pets[index]


def both(pair: tuple[Cat | Dog, Cat | Dog | None]) -> str:
    first, second = pair
    if second is None:
        return first.speak()
    return first.speak() + " & " + second.speak()


def count_dogs(pets: list[Cat | Dog | Fish]) -> int:
    total = 0
    for pet in pets:
        if isinstance(pet, Dog):
            total += 1 + pet.tricks
        elif isinstance(pet, Cat):
            total += 0 * pet.lives
    return total


pets: list[Cat | Dog] = []
for kind, name in [("cat", "Tom"), ("dog", "Rex"), ("puppy", "Bit"), ("eel", "Zap")]:
    pet = adopt(kind, name)
    if pet is None:
        print("no", kind)
        continue
    pets.append(pet)
    print(pet.name, pet.speak(), isinstance(pet, Dog), isinstance(pet, Puppy), isinstance(pet, Cat))
    print(pet)
    print(f"{pet.name!r} says {pet.speak()}")

print([pet.name for pet in pets], len(pets))
print(pick(pets, 0) == Cat("Tom"), pick(pets, 0) == pick(pets, 1), pick(pets, 1) == Dog("Rex", 2))
print(pick(pets, 0) is pets[0], pick(pets, 0) is pets[1], pets[2] == Dog("Bit"), pets[2] == Puppy("Bit"))
print(both((pets[0], pets[1])), "|", both((pets[2], None)))
mixed: list[Cat | Dog | Fish] = [Fish("Wanda"), Cat("Kit"), Dog("Old", 5), Puppy("New")]
print(count_dogs(mixed))
for item in mixed:
    print(greet(item))
table: dict[str, Cat | Dog | None] = {"a": Cat("A"), "b": None, "c": Puppy("C")}
for key in sorted(table):
    entry = table[key]
    if entry is None:
        print(key, "empty")
    elif isinstance(entry, Cat):
        print(key, "cat", entry.lives)
    else:
        print(key, "dog", entry.tricks, entry.speak())
current: Cat | Dog | None = None
for index in range(5):
    if index % 2 == 0:
        current = Cat("c" + str(index))
    elif index == 1:
        current = Puppy("p")
    else:
        current = None
    if current is not None:
        print(index, current.speak())
    else:
        print(index, "none")
stack: list[Cat | Dog] = [Cat("x"), Dog("y")]
last = stack.pop()
print(last.speak(), len(stack), stack[0].speak())
swap: Cat | Dog = stack[0]
swap = last if isinstance(swap, Cat) else swap
print(swap.speak())
