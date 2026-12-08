"""Class ids through a second base: tests on a mixin compare extra id ranges."""


class Named:
    def describe(self) -> str:
        return "named"


class Loud:
    def volume(self) -> int:
        return 11


class Animal:
    legs: int

    def __init__(self, legs: int) -> None:
        self.legs = legs


class Dog(Animal, Named):
    pass


class Robot(Named):
    pass


class Puppy(Dog, Loud):
    pass


def kind(animal: Animal) -> str:
    return str(isinstance(animal, Dog)) + str(isinstance(animal, Puppy)) + str(isinstance(animal, Animal))


def named(value: Named) -> str:
    return value.describe() + str(isinstance(value, Dog)) + str(isinstance(value, Robot)) + str(isinstance(value, Puppy))


def loud(value: Loud) -> str:
    return str(value.volume()) + str(isinstance(value, Puppy))


print(kind(Animal(4)), kind(Dog(4)), kind(Puppy(4)))
print(named(Dog(4)), named(Robot()), named(Puppy(4)), named(Named()))
print(loud(Puppy(4)), loud(Loud()))
