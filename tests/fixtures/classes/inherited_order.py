class Model:
    label: int

    def __init__(self, label: int) -> None:
        self.label = label


class Counter(Model):
    hits: int


counter = Counter(5)
def choose() -> Counter:
    print("receiver")
    return counter


def value() -> int:
    print("value", hasattr(counter, "hits"))
    counter.hits = 7
    return 100


print(getattr(choose(), "hits", value()))
setattr(choose(), "hits", value())
print(counter.hits)
delattr(choose(), "hits")
print(hasattr(counter, "hits"))
