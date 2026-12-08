"""Attribute stores and class-typed method results through a union of classes."""


class Cat:
    name: str
    lives: int

    def __init__(self, name: str) -> None:
        self.name = name
        self.lives = 9

    def partner(self) -> "Cat":
        return Cat(self.name + "'s kitten")


class Dog:
    name: str
    tricks: int
    lives: int

    def __init__(self, name: str) -> None:
        self.name = name
        self.tricks = 2
        self.lives = 1

    def partner(self) -> "Dog":
        return Dog(self.name + "'s pup")


class Puppy(Dog):
    def partner(self) -> "Dog":
        return Puppy(self.name + " jr")


class Kennel:
    guest: Cat | Dog
    spare: Cat | Dog | None

    def __init__(self, guest: Cat | Dog) -> None:
        self.guest = guest
        self.spare = None


def rename(flag: bool) -> str:
    # The two arms are unrelated classes; the local holds either one.
    pet = Cat("tom") if flag else Dog("rex")
    pet.name = pet.name + "!"
    return pet.name


def fallback(flag: bool) -> str:
    first = Cat("tom") if flag else None
    pet = first or Dog("rex")
    pet.name = pet.name.upper()
    return pet.name


def age(pet: Cat | Dog, years: int) -> int:
    pet.lives -= years
    pet.lives *= 2
    return pet.lives


def relabel(pets: list[Cat | Dog]) -> None:
    for index, pet in enumerate(pets):
        pet.name = str(index) + ":" + pet.name


def pair(pet: Cat | Dog) -> str:
    # Each member returns its own class, so the result is again a union.
    other = pet.partner()
    other.name = other.name + "?"
    return other.name + " " + str(isinstance(other, Cat)) + str(isinstance(other, Puppy))


def chosen(flag: bool) -> Cat | Dog:
    print("choose")
    if flag:
        return Cat("c")
    return Dog("d")


def label() -> str:
    print("label")
    return "L"


print(rename(True))
print(rename(False))
print(fallback(True))
print(fallback(False))
print(age(Cat("a"), 2), age(Dog("b"), 3), age(Puppy("c"), -4))
pets: list[Cat | Dog] = [Cat("tom"), Dog("rex"), Puppy("bit")]
relabel(pets)
print([pet.name for pet in pets])
print(pair(pets[0]), "|", pair(pets[1]), "|", pair(pets[2]))
# The right-hand side runs before the receiver.
chosen(True).name = label()
kennel = Kennel(pets[1])
kennel.guest.name = "guest"
kennel.guest.lives += 5
print(pets[1].name, pets[1].lives, kennel.guest.name)
kennel.guest = pets[0]
kennel.guest.name = "moved"
print(pets[0].name, pets[1].name)
spare = kennel.spare
if spare is None:
    kennel.spare = Puppy("spare")
spare = kennel.spare
if spare is not None:
    spare.name = spare.name + "+"
    spare.lives += 1
    print(spare.name, spare.lives)
