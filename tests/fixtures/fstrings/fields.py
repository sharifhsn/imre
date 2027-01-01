class Value:
    def __init__(self, name: str):
        self.name = name

    @property
    def tag(self) -> str:
        print("get", self.name)
        return self.name.upper()

    def display(self) -> str:
        return "{cls.__module__}.{cls.__qualname__}".format(cls=self.__class__)


class Special(Value):
    @property
    def tag(self) -> str:
        print("special", self.name)
        return self.name + "!"


def make(word: str) -> Value:
    print("make", word)
    return Special(word)


value = make("owner")
print(value.display())
print("{x.name}: {x.tag} {x.tag!r} {x.__class__.__name__}".format(
    x=make("item"), unused=make("extra")
))
print("{0[1]} {0[١]} {0[0]}".format("λ🙂"))
print("{[1].name} {data[answer]:0{width[0]}d}".format(
    [value, Value("normal")], data={"answer": 23}, width=(5, 6)
))
print("{0[1][key]} {0[0][key]}".format([{"key": "left"}, {"key": "right"}]))
try:
    print("{x.tag} {missing.value}".format(x=value))
except KeyError as exc:
    print("missing", str(exc))
try:
    print("{x.tag.}".format(x=value))
except ValueError as exc:
    print("invalid", str(exc))
try:
    print("{0[9]}".format(["item"]))
except IndexError as exc:
    print("bounds", str(exc))
