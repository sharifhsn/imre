from math import cos, sin, sqrt


class Sample:
    def __init__(self, i):
        self.x = x = sin(i)
        self.y = x * x + cos(i) * 0.25

    def rescale(self):
        factor = sqrt(self.x * self.x + self.y * self.y)
        self.x /= factor
        self.y /= factor

    def combine(self, other):
        self.x = self.x if self.x < other.x else other.x
        self.y += other.y
        return self


def reduce_samples(rows):
    first = rows[0]
    for row in rows[1:]:
        first = first.combine(row)
    return first


def build(count):
    samples = [None] * count
    for i in range(count):
        samples[i] = Sample(i)
    for item in samples:
        item.rescale()
    return reduce_samples(samples)


for n in [-3, 0, 1, 2, 9, 1000, 1 << 85]:
    try:
        value = build(n)
        value.x += 0.125
        print(value.x, value.y)
    except IndexError:
        print("empty")
    except OverflowError:
        print("overflow")


class Checked:
    def __init__(self, i):
        self.x = sqrt(4.0 - float(i))

    def invert(self):
        self.x = 1.0 / (2.0 - self.x)

    def add(self, other):
        self.x += other.x
        return self


def accumulate(values):
    first = values[0]
    for item in values[1:]:
        first = first.add(item)
    return first


def checked(count):
    terms = [None] * count
    for i in range(count):
        terms[i] = Checked(i)
    for item in terms:
        item.invert()
    return accumulate(terms)


# The first transform divides by zero, but all constructors run first.
for n in [1, 5, 6, 9]:
    try:
        print(checked(n).x)
    except ZeroDivisionError:
        print("zero")
    except ValueError:
        print("domain")
