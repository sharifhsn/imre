from collections.abc import Sequence


class Entry:
    def __init__(self, value: str):
        self.value = value


def observe(items: Sequence[Entry]) -> str:
    result = ""
    for item in items:
        result += item.value
    return result


class Root:
    @staticmethod
    def show(items: Sequence[Entry]) -> str:
        return observe(items)

    def collect(self, items: Sequence[Entry]) -> str:
        return observe(items)


class Derived(Root):
    @staticmethod
    def show(items: Sequence[Entry]) -> str:
        return "derived " + observe(items)


a = Entry("a")
b = Entry("b")
values = [a, b]
original = (a, b)
print(Root.show(original))
print(Derived.show(values))
values.append(Entry("c"))
print(Derived.show(original))
print(Root.show(values))

print(Root().collect(original), Derived().collect(values))
