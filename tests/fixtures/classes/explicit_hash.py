from dataclasses import dataclass


@dataclass
class Meter:
    value: int

    def __hash__(self) -> int:
        print("hash", self.value)
        if self.value == 99:
            raise ValueError("cannot hash")
        return self.value


m = Meter(5)
print(m == Meter(5), m == Meter(3))
print(hash(m), m.__hash__())
m.value = -1
print(hash(m), m.__hash__())
m.value = 2 ** 113
print(hash(m))
try:
    print(hash(Meter(99)))
except ValueError as err:
    print(str(err))
