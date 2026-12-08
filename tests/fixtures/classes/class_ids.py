"""Type tests and dispatch through a three-level lineage read one class id."""


class Animal:
    name: str

    def __init__(self, name: str) -> None:
        self.name = name

    def sound(self) -> str:
        return "..."

    def legs(self) -> int:
        return 4

    def describe(self) -> str:
        return self.name + " says " + self.sound() + " on " + str(self.legs())


class Dog(Animal):
    def sound(self) -> str:
        return "woof"


class Puppy(Dog):
    def sound(self) -> str:
        return "yip"

    def describe(self) -> str:
        return "little " + self.name + " says " + self.sound()


class Bird(Animal):
    def sound(self) -> str:
        return "tweet"

    def legs(self) -> int:
        return 2


class Parrot(Bird):
    phrase: str

    def __init__(self, name: str, phrase: str) -> None:
        super().__init__(name)
        self.phrase = phrase

    def sound(self) -> str:
        return self.phrase


class Fish(Animal):
    def legs(self) -> int:
        return 0


def make(kind: int) -> Animal:
    if kind == 0:
        return Animal("generic")
    if kind == 1:
        return Dog("rex")
    if kind == 2:
        return Puppy("bit")
    if kind == 3:
        return Bird("wren")
    if kind == 4:
        return Parrot("polly", "hello")
    return Fish("cod")


def find(kind: int) -> Animal | None:
    if kind < 0 or kind > 5:
        return None
    return make(kind)


def lineage(animal: Animal) -> str:
    parts = []
    if isinstance(animal, Animal):
        parts.append("animal")
    if isinstance(animal, Dog):
        parts.append("dog")
    if isinstance(animal, Puppy):
        parts.append("puppy")
    if isinstance(animal, Bird):
        parts.append("bird")
    if isinstance(animal, Parrot):
        parts.append("parrot")
    if isinstance(animal, Fish):
        parts.append("fish")
    if isinstance(animal, (Puppy, Fish)):
        parts.append("small-or-wet")
    if isinstance(animal, (Dog, Bird)):
        parts.append("pet")
    if not isinstance(animal, (Dog, Bird, Fish)):
        parts.append("plain")
    return "/".join(parts)


def upward(dog: Dog) -> str:
    # A derived view is always an instance of its bases.
    base: Animal = dog
    return str(isinstance(dog, Animal)) + str(isinstance(base, Dog)) + str(isinstance(base, Puppy))


def phrase(animal: Animal) -> str:
    if isinstance(animal, Parrot):
        return animal.phrase + "!"
    if isinstance(animal, Bird):
        return "wordless " + animal.sound()
    return "none"


def narrow(candidate: Animal | None) -> str:
    if candidate is None:
        return "nothing"
    if isinstance(candidate, Puppy):
        return "puppy " + candidate.describe()
    if isinstance(candidate, Dog):
        return "dog " + candidate.describe()
    return "other " + candidate.describe()


def optional_test(candidate: Animal | None) -> str:
    return str(isinstance(candidate, Dog)) + "," + str(isinstance(candidate, Animal))


animals = [make(kind) for kind in range(6)]
for animal in animals:
    print(animal.describe(), animal.legs(), lineage(animal), phrase(animal))
print(upward(Dog("ace")), upward(Puppy("pip")))
for kind in range(-1, 7):
    found = find(kind)
    print(kind, narrow(found), optional_test(found))
total = 0
for index in range(1000):
    animal = animals[index % 6]
    total += animal.legs()
    if isinstance(animal, Bird):
        total += 100
    elif isinstance(animal, Dog):
        total += 10
print(total)
