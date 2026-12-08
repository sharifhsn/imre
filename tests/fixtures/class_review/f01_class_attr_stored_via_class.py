# The class attribute is only ever stored through the class name; `self.total`
# is a read. The facts module reports `total` as stored on instances.
class Counter:
    total = 0

    def bump(self) -> int:
        Counter.total = self.total + 1
        return Counter.total


a = Counter()
b = Counter()
print(a.bump(), b.bump(), a.total, b.total)
